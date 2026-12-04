use super::scan_factory_creation_events_pinned;
use super::{DiscoveredPool, ScanBatchResult, ScanContext};
use super::{SOLIDLY_PAIR_CREATED_TOPIC, SOLIDLY_POOL_CREATED_TOPIC};
use crate::dex_type::DexType;
use crate::utils::{abi_word_address, topic_address};
use alloy::primitives::Address;

/// Decode a legacy Solidly `PairCreated(address,address,bool,address)` log.
pub(super) fn decode_solidly_pair_created(
    log: &alloy::rpc::types::Log,
    fee: u32,
) -> Option<(Address, DiscoveredPool)> {
    let log_data = log.data();
    let topics = log.topics();
    if log_data.data.len() < 64 || topics.len() < 3 {
        return None;
    }
    let pair_addr = abi_word_address(&log_data.data, 1);
    let token0 = topic_address(topics[1]);
    let token1 = topic_address(topics[2]);
    let is_stable = log_data.data[31] != 0;
    let creation_block = log.block_number.unwrap_or(0);
    Some((
        pair_addr,
        DiscoveredPool::new(
            pair_addr,
            token0,
            token1,
            fee,
            DexType::Solidly,
            creation_block,
        )
        .with_factory(Some(log.address()))
        .with_is_stable(Some(is_stable)),
    ))
}

/// Decode an Aerodrome/Velodrome V2 `PoolCreated(address indexed token0,
/// address indexed token1, bool indexed stable, address pool, uint256)` log.
/// `stable` is `topics[3]`; the non-indexed data is `(pool, allPoolsLength)`.
pub(super) fn decode_solidly_pool_created(
    log: &alloy::rpc::types::Log,
    fee: u32,
) -> Option<(Address, DiscoveredPool)> {
    let log_data = log.data();
    let topics = log.topics();
    if log_data.data.len() < 64 || topics.len() < 4 {
        return None;
    }
    let pair_addr = abi_word_address(&log_data.data, 0);
    let token0 = topic_address(topics[1]);
    let token1 = topic_address(topics[2]);
    let is_stable = topics[3][31] != 0;
    let creation_block = log.block_number.unwrap_or(0);
    Some((
        pair_addr,
        DiscoveredPool::new(
            pair_addr,
            token0,
            token1,
            fee,
            DexType::Solidly,
            creation_block,
        )
        .with_factory(Some(log.address()))
        .with_is_stable(Some(is_stable)),
    ))
}

pub(crate) async fn scan_solidly_batch(ctx: &ScanContext<'_>) -> ScanBatchResult {
    let ScanContext {
        rpc,
        config,
        current,
        batch_end,
        provider_idx,
    } = *ctx;
    if let Some(factories) = config.solidly_factories {
        let fee = config
            .solidly_fee_bps
            .or(config.v2_fee_override)
            .unwrap_or(30);
        let mut out = scan_factory_creation_events_pinned(
            rpc,
            factories,
            *SOLIDLY_PAIR_CREATED_TOPIC,
            current,
            batch_end,
            provider_idx,
            |log| decode_solidly_pair_created(log, fee),
        )
        .await;
        out.merge(
            scan_factory_creation_events_pinned(
                rpc,
                factories,
                *SOLIDLY_POOL_CREATED_TOPIC,
                current,
                batch_end,
                provider_idx,
                |log| decode_solidly_pool_created(log, fee),
            )
            .await,
        );
        return out;
    }
    ScanBatchResult::default()
}
