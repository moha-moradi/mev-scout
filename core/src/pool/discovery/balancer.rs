use super::BALANCER_POOL_REGISTERED_TOPIC;
use super::{DiscoveredPool, PoolHit, PoolHitCandidate, ScanBatchResult, ScanContext};
use crate::dex_type::DexType;
use crate::pipeline::topics;
use crate::pool::selectors::{BALANCER_GET_POOL_ID, GET_POOL_TOKENS};
use crate::rpc::RpcClient;
use crate::utils::topic_address;
use alloy::primitives::{Address, Bytes, U256};
use alloy::rpc::types::Filter;

/// Balancer activity: swaps emit from the singleton Vault; the poolId in
/// topics[1] encodes the pool address (top 20 bytes). The token pair is
/// indexed as topics[2]/topics[3] when the event carries non-empty slots.
pub(super) fn classify_activity(log: &alloy::rpc::types::Log) -> Option<PoolHitCandidate> {
    let Some(t0) = super::topic0(log) else {
        return None;
    };
    if t0 != *topics::BALANCER_SWAP {
        return None;
    }
    let t = log.topics();
    if t.len() >= 4 {
        let mut pool_id = [0u8; 32];
        pool_id.copy_from_slice(t[1].as_slice());
        let pool_addr = Address::from_slice(&pool_id[..20]);
        let token_in = topic_address(t[2]);
        let token_out = topic_address(t[3]);
        Some(PoolHitCandidate {
            pool_id: Some(pool_id),
            tokens: Some((token_in, token_out)),
            addr_override: Some(pool_addr),
            ..PoolHitCandidate::simple(DexType::Balancer)
        })
    } else {
        Some(PoolHitCandidate::simple(DexType::Balancer))
    }
}

/// Decode a Balancer `PoolRegistered(bytes32,address,uint8)` log from the Vault.
pub(super) fn decode_balancer_pool_registered(
    log: &alloy::rpc::types::Log,
    vault: Address,
) -> Option<(Address, DiscoveredPool)> {
    let topics = log.topics();
    if topics.len() < 4 {
        return None;
    }
    let pool_type = topics[3][31];
    if pool_type == 2 || pool_type > 3 {
        return None;
    }
    let mut pool_id = [0u8; 32];
    pool_id.copy_from_slice(topics[1].as_slice());
    let pool_addr = topic_address(topics[2]);
    let creation_block = log.block_number.unwrap_or(0);
    Some((
        pool_addr,
        DiscoveredPool::new(
            pool_addr,
            Address::ZERO,
            Address::ZERO,
            0,
            DexType::Balancer,
            creation_block,
        )
        .with_pool_id(Some(pool_id))
        .with_factory(Some(vault))
        .with_balancer_pool_type(Some(pool_type)),
    ))
}

pub(crate) async fn scan_balancer_batch(ctx: &ScanContext<'_>) -> ScanBatchResult {
    let ScanContext {
        rpc,
        config,
        current,
        batch_end,
        provider_idx,
    } = *ctx;
    let mut out = ScanBatchResult::default();
    if let Some(vault) = config.balancer_vault {
        let filter = Filter::new()
            .address(vault)
            .event_signature(*BALANCER_POOL_REGISTERED_TOPIC)
            .from_block(current)
            .to_block(batch_end);
        match get_logs_pinned!(rpc, &filter, provider_idx) {
            Ok(logs) => {
                for log in &logs {
                    if let Some(bn) = log.block_number {
                        out.active_blocks.insert(bn);
                    }
                    if let Some((addr, pool)) = decode_balancer_pool_registered(log, vault) {
                        out.pool_hits.entry(addr).or_insert(PoolHit {
                            dex_type: DexType::Balancer,
                            pool_id: pool.pool_id,
                            tokens: None,
                            first_seen_block: pool.creation_block,
                            last_seen_block: 0,
                        });
                        out.factory_pools.entry(addr).or_insert(pool);
                    }
                }
            }
            Err(e) => {
                tracing::warn!("Balancer vault scan failed for {current}..{batch_end}: {e:#}");
            }
        }
    }
    out
}

/// Resolve missing `pool_id`s for Balancer pools discovered via Swap events.
/// Events occasionally carry truncated topics. The pool contract itself
/// exposes `getPoolId()`; the vault then supplies the registered token list
/// via `getPoolTokens(bytes32)`. (The vault has no `getPool(address)`.)
pub(super) async fn resolve_pool_ids(
    rpc: &RpcClient,
    vault: Address,
    addrs: Vec<Address>,
    concurrency: usize,
) -> Vec<(Address, [u8; 32], Option<Vec<Address>>)> {
    use futures::stream::{self, StreamExt};

    let resolve_tasks: Vec<_> = addrs
        .into_iter()
        .map(|addr| {
            let rpc = rpc.clone();
            async move {
                let id_result = rpc
                    .call_latest(addr, Bytes::from(BALANCER_GET_POOL_ID.to_vec()))
                    .await
                    .ok()?;
                if id_result.0.len() < 32 {
                    return None;
                }
                let mut pool_id = [0u8; 32];
                pool_id.copy_from_slice(&id_result.0[..32]);
                let mut calldata = Vec::with_capacity(36);
                calldata.extend_from_slice(&GET_POOL_TOKENS);
                calldata.extend_from_slice(&pool_id);
                let tokens = match rpc.call_latest(vault, Bytes::from(calldata)).await {
                    Ok(result) => decode_get_pool_tokens(&result.0),
                    Err(_) => None,
                };
                Some((addr, pool_id, tokens))
            }
        })
        .collect();

    stream::iter(resolve_tasks)
        .buffer_unordered(concurrency)
        .filter_map(|hit| async move { hit })
        .collect()
        .await
}

/// `getPoolTokens` returns `(address[] tokens, uint256[] balances, uint256
/// lastChangeBlock)`; decode the token array from its standard ABI head
/// offset. Any truncation or misalignment fails closed to `None`.
fn decode_get_pool_tokens(data: &[u8]) -> Option<Vec<Address>> {
    let offset = usize::try_from(U256::from_be_slice(data.get(0..32)?)).ok()?;
    if offset % 32 != 0 {
        return None;
    }
    let len = usize::try_from(U256::from_be_slice(
        data.get(offset..offset.checked_add(32)?)?,
    ))
    .ok()?;
    let mut tokens = Vec::with_capacity(len.min(8));
    for i in 0..len {
        let pos = offset.checked_add(32)?.checked_add(i.checked_mul(32)?)?;
        let word = data.get(pos..pos.checked_add(32)?)?;
        tokens.push(Address::from_slice(&word[12..32]));
    }
    (!tokens.is_empty()).then_some(tokens)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloy::primitives::address;

    fn encode_pool_tokens(tokens: &[Address]) -> Vec<u8> {
        let mut out = vec![0u8; 96];
        out[..32].copy_from_slice(&U256::from(96).to_be_bytes::<32>());
        let balances_offset = 96 + 32 + tokens.len() * 32;
        out[32..64].copy_from_slice(&U256::from(balances_offset).to_be_bytes::<32>());
        out.extend_from_slice(&U256::from(tokens.len()).to_be_bytes::<32>());
        for token in tokens {
            let mut word = [0u8; 32];
            word[12..].copy_from_slice(token.as_slice());
            out.extend_from_slice(&word);
        }
        out.extend_from_slice(&U256::from(tokens.len()).to_be_bytes::<32>());
        for _ in tokens {
            out.extend_from_slice(&U256::from(1_000).to_be_bytes::<32>());
        }
        out
    }

    #[test]
    fn decode_get_pool_tokens_reads_standard_abi_offsets() {
        let tokens = vec![
            address!("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"),
            address!("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"),
        ];
        let decoded = decode_get_pool_tokens(&encode_pool_tokens(&tokens)).unwrap();
        assert_eq!(decoded, tokens);
    }

    #[test]
    fn decode_get_pool_tokens_fails_closed_on_malformed_responses() {
        let tokens = vec![
            address!("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"),
            address!("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"),
        ];
        let full = encode_pool_tokens(&tokens);
        // Truncated token element (second token word missing).
        assert!(decode_get_pool_tokens(&full[..160]).is_none());
        // Empty and short responses.
        assert!(decode_get_pool_tokens(&[]).is_none());
        assert!(decode_get_pool_tokens(&[0u8; 32]).is_none());
        // Unaligned offset.
        let mut unaligned = full.clone();
        unaligned[..32].copy_from_slice(&U256::from(97).to_be_bytes::<32>());
        assert!(decode_get_pool_tokens(&unaligned).is_none());
    }

    #[tokio::test]
    async fn resolve_pool_ids_reads_pool_get_pool_id_then_vault_tokens() {
        use serde_json::{json, Value};
        use wiremock::matchers::method;
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let pool_addr = address!("1111111111111111111111111111111111111111");
        let vault = address!("2222222222222222222222222222222222222222");
        let pool_id = [0x5cu8; 32];
        let tokens = vec![
            address!("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"),
            address!("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"),
        ];
        let tokens_response = encode_pool_tokens(&tokens);

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(move |request: &wiremock::Request| {
                let call: Value = serde_json::from_slice(&request.body).unwrap();
                let id = call["id"].clone();
                let to = call["params"][0]["to"].as_str().unwrap_or("");
                let data = call["params"][0]["input"].as_str().unwrap_or("");
                let result = if call["method"] == "eth_call"
                    && to.eq_ignore_ascii_case(&format!("{pool_addr:?}"))
                    && data.starts_with("0x38fff2d0")
                {
                    json!(format!("0x{}", alloy::primitives::hex::encode(pool_id)))
                } else if call["method"] == "eth_call"
                    && to.eq_ignore_ascii_case(&format!("{vault:?}"))
                    && data.starts_with("0xf94d4668")
                {
                    json!(format!(
                        "0x{}",
                        alloy::primitives::hex::encode(&tokens_response)
                    ))
                } else {
                    json!("0x")
                };
                ResponseTemplate::new(200).set_body_json(json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": result,
                }))
            })
            .mount(&server)
            .await;
        let rpc = RpcClient::from_urls(&[&server.uri()], 43114).unwrap();
        let resolved = resolve_pool_ids(&rpc, vault, vec![pool_addr], 2).await;
        assert_eq!(resolved.len(), 1);
        assert_eq!(resolved[0].0, pool_addr);
        assert_eq!(resolved[0].1, pool_id);
        assert_eq!(resolved[0].2, Some(tokens));
    }
}
