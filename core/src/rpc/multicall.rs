#![allow(dead_code)]
//! Multicall3 batched `eth_call` helper — resolves pool metadata in bulk.
//!
//! Multicall3 is deployed at the same deterministic address on every supported
//! chain (`0xcA11bde05977b3631167028862bE2a173976CA11`), so no per-chain
//! configuration is needed. One `eth_call` to `aggregate3((address,bool,bytes)[])`
//! resolves `token0/token1/fee/tickSpacing` for ~25 pools (100 subcalls),
//! turning "N×4 calls" into "⌈N/25⌉×1 calls" for remote-sourced
//! concentrated-liquidity pools whose fee/tickSpacing the aggregators omit.
//!
//! Sub-calls use `allowFailure = true`: a reverted member (e.g. an address that
//! is not actually a CL pool) returns empty data for its slot instead of failing
//! the whole batch.
use crate::utils::{abi_word_i32, abi_word_u32, topic_address};
use std::collections::HashMap;

use alloy::primitives::{address, Address, Bytes};

use crate::rpc::RpcClient;

/// Multicall3 — identical address on all supported chains.
pub const MULTICALL3: Address = address!("cA11bde05977b3631167028862bE2a173976CA11");

const TOKEN0_SELECTOR: [u8; 4] = [0x0d, 0xfe, 0x16, 0x81];
const TOKEN1_SELECTOR: [u8; 4] = [0xd2, 0x12, 0x20, 0xa7];
const FEE_SELECTOR: [u8; 4] = [0xdd, 0xca, 0x3f, 0x43];
const TICK_SPACING_SELECTOR: [u8; 4] = [0x37, 0xcf, 0xda, 0xca];
/// `decimals` selector (ERC-20 metadata).
const DECIMALS_SELECTOR: [u8; 4] = [0x31, 0x3c, 0xe5, 0x67];

/// `aggregate3((address,bool,bytes)[])` selector (verified keccak256 prefix).
const AGGREGATE3_SELECTOR: [u8; 4] = [0x82, 0xad, 0x56, 0xcb];

/// Pools per Multicall3 batch: 4 subcalls each keeps batches at ~100 subcalls,
/// comfortably within public-RPC gas and response-size limits.
const POOLS_PER_BATCH: usize = 25;

/// Tokens per decimals batch: one `decimals` subcall per token.
const TOKENS_PER_BATCH: usize = 100;

/// Resolved on-chain metadata for one concentrated-liquidity pool.
#[derive(Debug, Clone, Default)]
pub struct PoolMetadata {
    pub token0: Option<Address>,
    pub token1: Option<Address>,
    pub fee: Option<u32>,
    pub tick_spacing: Option<i32>,
}

struct SubCall {
    target: Address,
    data: Bytes,
}

fn push_word_u64(buf: &mut Vec<u8>, v: u64) {
    buf.extend_from_slice(&[0u8; 24]);
    buf.extend_from_slice(&v.to_be_bytes());
}

/// ABI-encode `aggregate3((address,bool,bytes)[])` with `allowFailure=true`.
///
/// Layout after the 4-byte selector:
/// ```text
/// word 0: 0x20 (array param offset)
/// word 1: N (array length)
/// words 2..2+N: one offset per element (relative to the array content start,
///                i.e. the byte after the length word)
/// tails: per element `{ target | allowFailure=1 | bytesOffset=0x60 | len | data }`
/// ```
/// Each element is a dynamic tuple (`bytes` member), so its array head is a
/// single offset word and the tuple body follows all head words. The tuple's
/// own `bytes` offset is relative to the tuple start (always 0x60).
fn encode_aggregate3(calls: &[SubCall]) -> Bytes {
    let n = calls.len();

    // Pre-compute element offsets relative to the array content start.
    let mut tail_offsets = Vec::with_capacity(n);
    let mut offset = n * 32; // one head word per dynamic tuple
    for call in calls {
        tail_offsets.push(offset as u64);
        let padded = call.data.len().div_ceil(32) * 32;
        offset += 96 + 32 + padded;
    }

    let mut buf = Vec::with_capacity(4 + 64 + n * 32 + offset);
    buf.extend_from_slice(&AGGREGATE3_SELECTOR);
    push_word_u64(&mut buf, 0x20); // array param offset
    push_word_u64(&mut buf, n as u64); // array length

    // Element heads.
    for tail_offset in tail_offsets {
        push_word_u64(&mut buf, tail_offset);
    }

    // Element tuples.
    for call in calls {
        buf.extend_from_slice(&[0u8; 12]);
        buf.extend_from_slice(call.target.as_slice());
        buf.extend_from_slice(&[0u8; 31]);
        buf.push(1); // allowFailure = true
        push_word_u64(&mut buf, 0x60); // bytes offset relative to tuple start
        push_word_u64(&mut buf, call.data.len() as u64);
        let mut d = call.data.to_vec();
        d.resize(d.len().div_ceil(32) * 32, 0);
        buf.extend_from_slice(&d);
    }

    Bytes::from(buf)
}

/// Read a big-endian 32-byte word as u64, rejecting oversized values.
fn word_to_u64(word: &[u8]) -> Option<u64> {
    if word.len() != 32 || word[..24].iter().any(|&b| b != 0) {
        return None;
    }
    Some(u64::from_be_bytes(word[24..32].try_into().ok()?))
}

/// Decode the `Result[]` return of `aggregate3` into per-slot optional
/// payloads. Multicall3 returns `Result[] memory` where
/// `Result { bool success; bytes returnData; }`, so the layout is:
/// word 0 = offset to the array, then length, one offset per element, then
/// each tuple `{ success | bytesOffset | len | data }`.
fn decode_aggregate3(result: &[u8]) -> Option<Vec<Option<Bytes>>> {
    let arr_off = word_to_u64(result.get(0..32)?)? as usize;
    let count = word_to_u64(result.get(arr_off..arr_off.checked_add(32)?)?)? as usize;
    let content = arr_off.checked_add(32)?;
    if result.len() < content.checked_add(count.checked_mul(32)?)? {
        return None;
    }
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let off_pos = content + i * 32;
        let rel = word_to_u64(result.get(off_pos..off_pos + 32)?)? as usize;
        let tuple = content.checked_add(rel)?;
        let success = word_to_u64(result.get(tuple..tuple.checked_add(32)?)?)? != 0;
        if !success {
            out.push(None);
            continue;
        }
        let bytes_rel = word_to_u64(result.get(tuple + 32..tuple + 64)?)? as usize;
        let bytes_at = tuple.checked_add(bytes_rel)?;
        let len = word_to_u64(result.get(bytes_at..bytes_at.checked_add(32)?)?)? as usize;
        let data_start = bytes_at.checked_add(32)?;
        if len == 0 || result.len() < data_start.checked_add(len)? {
            out.push(None);
            continue;
        }
        out.push(Some(Bytes::copy_from_slice(&result[data_start..data_start + len])));
    }
    Some(out)
}

/// Run one aggregate3 batch over pre-built subcalls.
async fn run_batch(rpc: &RpcClient, calls: Vec<SubCall>) -> anyhow::Result<Vec<Option<Bytes>>> {
    let calldata = encode_aggregate3(&calls);
    let result = rpc.call_latest(MULTICALL3, calldata).await?;
    decode_aggregate3(&result.0)
        .ok_or_else(|| anyhow::anyhow!("malformed Multicall3 aggregate3 response"))
}

/// Execute `aggregate3` (with `allowFailure = true`) at a specific historical
/// block. `calls` are `(target, calldata)` pairs; the result holds one slot per
/// call in order, where `None` means that subcall reverted.
///
/// Used by factory enumeration to read hundreds of `allPools(uint256)` /
/// `allPairs(uint256)` entries per round trip instead of one `eth_call` per
/// index (a ~30k-pool factory otherwise needs ~30k sequential round trips).
pub async fn aggregate3_at(
    rpc: &RpcClient,
    calls: &[(Address, Bytes)],
    block: u64,
) -> anyhow::Result<Vec<Option<Bytes>>> {
    if calls.is_empty() {
        return Ok(Vec::new());
    }
    let subcalls: Vec<SubCall> = calls
        .iter()
        .map(|(target, data)| SubCall {
            target: *target,
            data: data.clone(),
        })
        .collect();
    let calldata = encode_aggregate3(&subcalls);
    let result = rpc.call(MULTICALL3, calldata, block).await?;
    let decoded = decode_aggregate3(&result.0)
        .ok_or_else(|| anyhow::anyhow!("malformed Multicall3 aggregate3 response"))?;
    if decoded.len() != calls.len() {
        anyhow::bail!(
            "Multicall3 returned {} slots for {} call(s)",
            decoded.len(),
            calls.len()
        );
    }
    Ok(decoded)
}

/// Resolve `token0/token1/fee/tickSpacing` for a batch of pool addresses using
/// Multicall3. Pools are chunked into groups of [`POOLS_PER_BATCH`]; each chunk
/// costs exactly one `eth_call`. Failed subcalls yield `None` fields.
///
/// Callers should only pass pools whose metadata is genuinely missing (the
/// results are meant to be persisted once and never re-fetched).
pub async fn resolve_pool_metadata(
    rpc: &RpcClient,
    pools: &[Address],
    concurrency: usize,
) -> anyhow::Result<HashMap<Address, PoolMetadata>> {
    use futures::stream::{self, StreamExt};

    if pools.is_empty() {
        return Ok(HashMap::new());
    }

    let selectors: [[u8; 4]; 4] = [
        TOKEN0_SELECTOR,
        TOKEN1_SELECTOR,
        FEE_SELECTOR,
        TICK_SPACING_SELECTOR,
    ];

    struct Chunk {
        pool: Address,
        calls: Vec<SubCall>,
    }
    let chunks: Vec<Chunk> = pools
        .chunks(POOLS_PER_BATCH)
        .flat_map(|group| {
            group.iter().map(move |&pool| Chunk {
                pool,
                calls: selectors
                    .iter()
                    .map(|sel| SubCall {
                        target: pool,
                        data: Bytes::copy_from_slice(sel),
                    })
                    .collect(),
            })
        })
        .collect();

    tracing::info!(
        "Multicall3: resolving metadata for {} pool(s) via {} eth_call batch(es)",
        pools.len(),
        chunks.len()
    );

    let results: Vec<(Address, Vec<Option<Bytes>>)> = stream::iter(chunks)
        .map(|c| {
            let rpc = rpc.clone();
            async move {
                match run_batch(&rpc, c.calls).await {
                    Ok(ret) => Some((c.pool, ret)),
                    Err(e) => {
                        tracing::warn!("Multicall3 batch failed for {}: {e:#}", c.pool);
                        None
                    }
                }
            }
        })
        .buffer_unordered(concurrency.max(1))
        .filter_map(|r| async move { r })
        .collect()
        .await;

    let mut out = HashMap::with_capacity(pools.len());
    for (pool, slots) in results {
        // Slots are laid out token0, token1, fee, tickSpacing per pool.
        if slots.len() < 4 {
            continue;
        }
        let parse_word = |i: usize| -> Option<[u8; 32]> {
            let b = slots.get(i)?.as_ref()?;
            (b.len() >= 32).then(|| b[..32].try_into().ok())?
        };
        let addr_at = |w: Option<[u8; 32]>| w.map(topic_address);
        let uint_at = |w: Option<[u8; 32]>| {
            w.filter(|b| b[..28].iter().all(|&x| x == 0))
                .and_then(|b| abi_word_u32(b, 0))
                .filter(|v| *v != 0)
        };
        let int_at = |w: Option<[u8; 32]>| {
            w.filter(|b| b[..28].iter().all(|&x| x == 0))
                .and_then(|b| abi_word_i32(b, 0))
                .filter(|v| *v != 0)
        };
        let token0 = addr_at(parse_word(0)).filter(|a| !a.is_zero());
        let token1 = addr_at(parse_word(1)).filter(|a| !a.is_zero());
        let fee = uint_at(parse_word(2));
        let tick_spacing = int_at(parse_word(3));
        if token0.is_none() && token1.is_none() && fee.is_none() && tick_spacing.is_none() {
            continue; // whole pool failed — nothing to record
        }
        out.insert(
            pool,
            PoolMetadata {
                token0,
                token1,
                fee,
                tick_spacing,
            },
        );
    }

    tracing::info!(
        "Multicall3: resolved metadata for {}/{} pool(s)",
        out.len(),
        pools.len()
    );
    Ok(out)
}

/// Decode a `decimals` return word (`uint8` in the low byte) from a
/// Multicall3 slot. Pure helper so the layout is unit-testable.
fn decode_decimals_word(b: &[u8]) -> Option<u32> {
    let w: [u8; 32] = b.get(..32)?.try_into().ok()?;
    // Strict uint8: the high 31 bytes must be zero.
    if w[..31].iter().all(|&x| x == 0) {
        Some(u32::from(w[31]))
    } else {
        None
    }
}

/// Resolve ERC-20 `decimals` for a batch of token addresses using Multicall3.
/// One `eth_call` per ~100 tokens (100 subcalls); reverted/non-token addresses
/// yield no entry. Callers should only pass tokens whose decimals are genuinely
/// unknown (long-tail price fallback).
pub async fn resolve_token_decimals(
    rpc: &RpcClient,
    tokens: &[Address],
    concurrency: usize,
) -> anyhow::Result<HashMap<Address, u32>> {
    if tokens.is_empty() {
        return Ok(HashMap::new());
    }
    use futures::stream::{self, StreamExt};

    let chunks: Vec<Vec<SubCall>> = tokens
        .chunks(TOKENS_PER_BATCH)
        .map(|group| {
            group
                .iter()
                .map(|&t| SubCall {
                    target: t,
                    data: Bytes::copy_from_slice(&DECIMALS_SELECTOR),
                })
                .collect()
        })
        .collect();

    tracing::info!(
        "Multicall3: resolving decimals for {} token(s) via {} eth_call batch(es)",
        tokens.len(),
        chunks.len()
    );

    let results: Vec<Option<Vec<Option<Bytes>>>> = stream::iter(chunks)
        .map(|calls| {
            let rpc = rpc.clone();
            async move {
                match run_batch(&rpc, calls).await {
                    Ok(ret) => Some(ret),
                    Err(e) => {
                        tracing::warn!("Multicall3 decimals batch failed: {e:#}");
                        None
                    }
                }
            }
        })
        .buffer_unordered(concurrency.max(1))
        .collect()
        .await;

    let mut out = HashMap::with_capacity(tokens.len());
    for (batch_tokens, slot) in tokens.chunks(TOKENS_PER_BATCH).zip(results) {
        let Some(slots) = slot else {
            continue; // whole batch failed — nothing to record
        };
        for (token, b) in batch_tokens.iter().zip(slots) {
            if let Some(data) = b {
                if let Some(dec) = decode_decimals_word(&data) {
                    out.insert(*token, dec);
                }
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloy::primitives::hex;

    #[test]
    fn aggregate3_encoding_layout() {
        let left_pad_one = address!("0000000000000000000000000000000000000001");
        let calls = vec![
            SubCall {
                target: left_pad_one,
                data: Bytes::from_static(&[0xaa, 0xbb]),
            },
            SubCall {
                target: Address::ZERO,
                data: Bytes::from_static(&[0xcc; 32]),
            },
        ];
        let enc = encode_aggregate3(&calls);

        // selector + args head (array offset 0x20) + array length 2
        assert_eq!(&enc[0..4], &AGGREGATE3_SELECTOR);
        assert_eq!(
            enc[4..36],
            hex!("0000000000000000000000000000000000000000000000000000000000000020")
        );
        assert_eq!(
            enc[36..68],
            hex!("0000000000000000000000000000000000000000000000000000000000000002")
        );

        // One offset word per dynamic tuple, relative to the array content start.
        let heads = 68usize;
        assert_eq!(word_to_u64(&enc[heads..heads + 32]), Some(64));
        // Tuple 0 occupies 96 + 32 + 32 = 160 bytes.
        assert_eq!(word_to_u64(&enc[heads + 32..heads + 64]), Some(224));

        let tuples = heads + 64;
        let t0 = tuples;
        assert_eq!(&enc[t0 + 12..t0 + 32], left_pad_one.as_slice());
        assert_eq!(enc[t0 + 63], 1);
        assert_eq!(word_to_u64(&enc[t0 + 64..t0 + 96]), Some(0x60)); // bytes offset
        assert_eq!(word_to_u64(&enc[t0 + 96..t0 + 128]), Some(2)); // len
        assert_eq!(&enc[t0 + 128..t0 + 130], &[0xaa, 0xbb]);

        let t1 = tuples + 160;
        assert_eq!(&enc[t1 + 12..t1 + 32], Address::ZERO.as_slice());
        assert_eq!(enc[t1 + 63], 1);
        assert_eq!(word_to_u64(&enc[t1 + 64..t1 + 96]), Some(0x60));
        assert_eq!(word_to_u64(&enc[t1 + 96..t1 + 128]), Some(32));
        assert_eq!(&enc[t1 + 128..t1 + 160], &[0xcc; 32]);

        // Total buffer exactly consumes all regions.
        assert_eq!(enc.len(), t1 + 160);
    }

    /// Synthetic `Result[]` aggregate3 return with one populated and one empty
    /// element — mirrors Multicall3's `Result { bool success; bytes returnData; }`
    /// dynamic-array layout.
    #[test]
    fn aggregate3_decode_roundtrip() {
        let push_word = |ret: &mut Vec<u8>, v: u64| {
            ret.extend_from_slice(&[0u8; 24]);
            ret.extend_from_slice(&v.to_be_bytes());
        };

        let mut ret: Vec<u8> = Vec::new();
        push_word(&mut ret, 0x20); // offset to Result[]
        push_word(&mut ret, 2); // 2 elements

        // Element offsets are relative to the array content start (after the
        // length word at byte 64). Each tuple is 96 + 32 + padded data bytes.
        push_word(&mut ret, 64); // elem 0 at content + 64
        push_word(&mut ret, 64 + 160); // elem 1 after elem 0 (160 bytes)

        // Element 0: success, bytes offset 0x40, len 1, data [0xab].
        push_word(&mut ret, 1);
        push_word(&mut ret, 0x40);
        push_word(&mut ret, 1);
        ret.extend_from_slice(&[
            0xab, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
            0, 0, 0, 0,
        ]);

        // Element 1: success, bytes offset 0x40, len 0 → empty slot.
        push_word(&mut ret, 1);
        push_word(&mut ret, 0x40);
        push_word(&mut ret, 0);

        let decoded = decode_aggregate3(&ret).unwrap();
        assert_eq!(decoded.len(), 2);
        assert_eq!(decoded[0].as_ref().unwrap().as_ref(), &[0xab]);
        assert!(decoded[1].is_none());
    }

    #[test]
    fn decode_decimals_word_roundtrip() {
        // uint8 6 → high 31 bytes zero, low byte = 0x06
        let mut w6 = [0u8; 32];
        w6[31] = 6;
        assert_eq!(decode_decimals_word(&w6), Some(6));

        // uint8 18
        let mut w18 = [0u8; 32];
        w18[31] = 18;
        assert_eq!(decode_decimals_word(&w18), Some(18));

        // uint8 0 is valid per ERC-20 (non-standard but possible)
        assert_eq!(decode_decimals_word(&[0u8; 32]), Some(0));

        // Nonzero high bytes → reject
        let mut wbad = [0u8; 32];
        wbad[30] = 1;
        assert_eq!(decode_decimals_word(&wbad), None);

        // Short buffer → None
        assert_eq!(decode_decimals_word(&[0u8; 16]), None);
    }
}
