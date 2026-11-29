//! On-chain factory/registry enumeration adapter.
//!
//! Event/log discovery is authoritative, but some factories expose direct
//! enumeration. This adapter records what each protocol family actually
//! supports and offers explicit `eth_call` helpers for those methods. A
//! protocol without enumeration is reported as unsupported instead of
//! producing a partial result that could be mistaken for chain coverage.

use alloy::primitives::{keccak256, Address, Bytes, U256};
use anyhow::Context;

use crate::rpc::RpcClient;

/// Enumeration primitive offered by a protocol family.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnumerationSupport {
    /// `allPairsLength()` + `allPairs(uint256)` or equivalent pair array.
    PairArray,
    /// Deterministic pair lookup such as `getPool(token0, token1, fee)`;
    /// requires an external token/fee candidate list, so it is not exhaustive.
    PairLookup,
    /// Registry listing such as `pool_count()` + `pool_list(uint256)`.
    RegistryList,
    /// No exhaustive on-chain enumeration (singleton or event-only pools).
    Unsupported,
}

/// One row of the explicit per-protocol support matrix used by the enumeration
/// adapter. `exhaustive` distinguishes an array/list from a lookup helper.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FactoryEnumerationSupport {
    pub protocol: &'static str,
    pub support: EnumerationSupport,
    pub exhaustive: bool,
}

/// Support matrix. This is deliberately conservative: `PairLookup` and
/// `Unsupported` never count as chain-level completion for another factory.
pub const SUPPORT_MATRIX: &[FactoryEnumerationSupport] = &[
    FactoryEnumerationSupport {
        protocol: "uniswap_v2",
        support: EnumerationSupport::PairArray,
        exhaustive: true,
    },
    FactoryEnumerationSupport {
        protocol: "solidly",
        support: EnumerationSupport::PairArray,
        exhaustive: true,
    },
    FactoryEnumerationSupport {
        protocol: "camelot_v2",
        support: EnumerationSupport::PairArray,
        exhaustive: true,
    },
    FactoryEnumerationSupport {
        protocol: "uniswap_v3",
        support: EnumerationSupport::PairLookup,
        exhaustive: false,
    },
    FactoryEnumerationSupport {
        protocol: "algebra_v3",
        support: EnumerationSupport::PairLookup,
        exhaustive: false,
    },
    FactoryEnumerationSupport {
        protocol: "curve_ng",
        support: EnumerationSupport::RegistryList,
        exhaustive: true,
    },
    FactoryEnumerationSupport {
        protocol: "balancer_v2",
        support: EnumerationSupport::Unsupported,
        exhaustive: false,
    },
    FactoryEnumerationSupport {
        protocol: "uniswap_v4",
        support: EnumerationSupport::Unsupported,
        exhaustive: false,
    },
    FactoryEnumerationSupport {
        protocol: "pancake_infinity",
        support: EnumerationSupport::Unsupported,
        exhaustive: false,
    },
];

/// Look up a protocol's declared enumeration behavior. Unknown protocols are
/// unsupported: an unlabeled factory must never inherit another factory's
/// coverage claim.
pub fn support_for(protocol: &str) -> FactoryEnumerationSupport {
    SUPPORT_MATRIX
        .iter()
        .find(|row| row.protocol.eq_ignore_ascii_case(protocol))
        .copied()
        .unwrap_or(FactoryEnumerationSupport {
            protocol: "unknown",
            support: EnumerationSupport::Unsupported,
            exhaustive: false,
        })
}

fn selector(signature: &[u8]) -> [u8; 4] {
    let hash = keccak256(signature);
    [hash[0], hash[1], hash[2], hash[3]]
}

fn word(data: &[u8], index: usize) -> anyhow::Result<[u8; 32]> {
    let start = index.checked_mul(32).context("ABI word index overflow")?;
    let slice = data
        .get(start..start.saturating_add(32))
        .context("short eth_call return data")?;
    let mut out = [0u8; 32];
    out.copy_from_slice(slice);
    Ok(out)
}

fn decode_address(data: &[u8], index: usize) -> anyhow::Result<Address> {
    let word = word(data, index)?;
    Ok(Address::from_slice(&word[12..]))
}

fn decode_u256(data: &[u8], index: usize) -> anyhow::Result<U256> {
    Ok(U256::from_be_slice(&word(data, index)?))
}

/// `allPairsLength()` for pair-array factories.
pub async fn pair_count(rpc: &RpcClient, factory: Address, block: u64) -> anyhow::Result<u64> {
    let data = rpc
        .call(
            factory,
            Bytes::from(selector(b"allPairsLength()").to_vec()),
            block,
        )
        .await?;
    let count = decode_u256(&data, 0)?;
    Ok(count.try_into().unwrap_or(u64::MAX))
}

/// `allPairs(uint256)` for pair-array factories.
pub async fn pair_at(
    rpc: &RpcClient,
    factory: Address,
    index: u64,
    block: u64,
) -> anyhow::Result<Address> {
    let mut call_data = selector(b"allPairs(uint256)").to_vec();
    call_data.extend_from_slice(&U256::from(index).to_be_bytes::<32>());
    let data = rpc.call(factory, Bytes::from(call_data), block).await?;
    decode_address(&data, 0)
}

/// Enumerate pair-array factories with a hard budget. Returns fewer than
/// `pair_count` when `max_pairs` is smaller; callers must mark such windows
/// `bounded`, never `exhaustive`.
pub async fn enumerate_pair_array(
    rpc: &RpcClient,
    factory: Address,
    block: u64,
    max_pairs: usize,
) -> anyhow::Result<(Vec<Address>, bool)> {
    let declared = pair_count(rpc, factory, block).await?;
    let budgeted = (declared as usize).min(max_pairs);
    let truncated = budgeted < declared as usize;
    let mut pairs = Vec::with_capacity(budgeted);
    for index in 0..budgeted {
        pairs.push(pair_at(rpc, factory, index as u64, block).await?);
    }
    Ok((pairs, truncated))
}

/// `getPool(address,address,uint24)` for deterministic CL factories.
pub async fn lookup_cl_pool(
    rpc: &RpcClient,
    factory: Address,
    token0: Address,
    token1: Address,
    fee: u32,
    block: u64,
) -> anyhow::Result<Option<Address>> {
    let mut call_data = selector(b"getPool(address,address,uint24)").to_vec();
    let mut token0_word = [0u8; 32];
    token0_word[12..].copy_from_slice(token0.as_slice());
    let mut token1_word = [0u8; 32];
    token1_word[12..].copy_from_slice(token1.as_slice());
    let mut fee_word = [0u8; 32];
    fee_word[28..].copy_from_slice(&fee.to_be_bytes());
    call_data.extend_from_slice(&token0_word);
    call_data.extend_from_slice(&token1_word);
    call_data.extend_from_slice(&fee_word);

    let data = rpc.call(factory, Bytes::from(call_data), block).await?;
    let address = decode_address(&data, 0)?;
    Ok((!address.is_zero()).then_some(address))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_factories_do_not_inherit_enumeration_support() {
        let unknown = support_for("mystery-factory");
        assert_eq!(unknown.support, EnumerationSupport::Unsupported);
        assert!(!unknown.exhaustive);
        assert!(support_for("UNISWAP_V2").exhaustive);
        assert!(!support_for("uniswap_v3").exhaustive);
    }

    #[test]
    fn abi_words_decode_addresses_and_counts() {
        let mut data = vec![0u8; 64];
        data[31] = 3;
        data[63] = 0x11;
        assert_eq!(decode_u256(&data, 0).unwrap(), U256::from(3));
        assert_eq!(
            decode_address(&data, 1).unwrap(),
            Address::from_slice(&[0u8; 19].iter().copied().chain([0x11]).collect::<Vec<_>>())
        );
        assert!(word(&data, 2).is_err());
    }
}
