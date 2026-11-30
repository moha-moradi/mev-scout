use super::LB_PAIR_CREATED_TOPIC;
use super::{
    resolve_dex_name, DiscoveredPool, PoolHit, PoolHitCandidate, ScanBatchResult, ScanContext,
};
use crate::dex_type::DexType;
use crate::pipeline::topics;
use crate::utils::topic_address;
use alloy::primitives::Address;
use alloy::rpc::types::Filter;

/// Trader Joe / LFJ V2 activity: LBPair contracts are per-pool and emit their
/// own Swap events.
pub(super) fn classify_activity(log: &alloy::rpc::types::Log) -> Option<PoolHitCandidate> {
    let Some(t0) = super::topic0(log) else {
        return None;
    };
    if t0 == *topics::TRADER_JOE_LB_SWAP || t0 == *topics::TRADER_JOE_LB_SWAP_LEGACY {
        Some(PoolHitCandidate::simple(DexType::TraderJoeLB))
    } else {
        None
    }
}

/// Decode a Trader Joe / LFJ `LBPairCreated(address,address,address,uint256,address[])` log.
pub(super) fn decode_lb_pair_created(
    log: &alloy::rpc::types::Log,
    factory: Address,
) -> Option<(Address, DiscoveredPool)> {
    let topics = log.topics();
    let log_data = log.data();
    if topics.len() < 4 || log_data.data.len() < 64 {
        return None;
    }
    let lb_pair = topic_address(topics[1]);
    let token0 = topic_address(topics[2]);
    let token1 = topic_address(topics[3]);
    let creation_block = log.block_number.unwrap_or(0);
    Some((
        lb_pair,
        DiscoveredPool::new(
            lb_pair,
            token0,
            token1,
            0,
            DexType::TraderJoeLB,
            creation_block,
        )
        .with_factory(Some(factory))
        .with_dex_name(Some(resolve_dex_name(Some(factory), "TraderJoeLB"))),
    ))
}

pub(crate) async fn scan_trader_joe_batch(ctx: &ScanContext<'_>) -> ScanBatchResult {
    let ScanContext {
        rpc,
        config,
        current,
        batch_end,
        provider_idx,
    } = *ctx;
    let mut out = ScanBatchResult::default();
    if let Some(factories) = config.trader_joe_factories {
        for &factory in factories {
            let filter = Filter::new()
                .address(factory)
                .event_signature(*LB_PAIR_CREATED_TOPIC)
                .from_block(current)
                .to_block(batch_end);
            match get_logs_pinned!(rpc, &filter, provider_idx) {
                Ok(logs) => {
                    for log in &logs {
                        if let Some(bn) = log.block_number {
                            out.active_blocks.insert(bn);
                        }
                        if let Some((addr, pool)) = decode_lb_pair_created(log, factory) {
                            out.pool_hits.entry(addr).or_insert(PoolHit {
                                dex_type: DexType::TraderJoeLB,
                                pool_id: None,
                                tokens: None,
                                first_seen_block: pool.creation_block,
                                last_seen_block: 0,
                            });
                            out.factory_pools.entry(addr).or_insert(pool);
                        }
                    }
                }
                Err(e) => {
                    tracing::warn!(
                        "Trader Joe LB factory ({factory}) scan failed for {current}..{batch_end}: {e:#}"
                    );
                }
            }
        }
    }
    out
}
