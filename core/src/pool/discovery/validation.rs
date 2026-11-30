//! Evidence-backed on-chain validation for discovered pools.
//!
//! The old `health` probe answered "is some word non-zero?". Stage 4 replaces
//! that with protocol-correct identity/state reads: V2 reserves, V3 slot0,
//! V4/Infinity manager + full PoolId, Balancer vault PoolId + tokens, Curve
//! coin/balance indices, LB active id, and Pendle PT→SY. Metric, Fluid and
//! unknown families stay unsupported instead of being guessed.
//!
//! Every outcome carries a family-specific capability scope. A successful
//! validation never makes a pool globally Quoteable: that also requires a
//! scoped quote probe with freshness.

use std::collections::HashMap;

use alloy::primitives::{Address, Bytes, U256};

use crate::cache::{
    CapabilityState, QuoteProbe, TokenCache, TokenPrice, ValidationEvidence, ValidationState,
};
use crate::dex_type::DexType;
use crate::pool::identity::PoolKey;
use crate::pool::math::quote_exact_in;
use crate::pool::selectors::{
    BALANCER_GET_POOL, CURVE_BALANCES_U256, CURVE_COINS_U256, FEE, GET_POOL_TOKENS, GET_RESERVES,
    INF_CL_LIQUIDITY, INF_CL_SLOT0, LB_GET_ACTIVE_ID, PENDLE_READ_STATE, PENDLE_SY, TICK_SPACING,
    TOKEN0, TOKEN1, TRADER_JOE_TOKEN_X, TRADER_JOE_TOKEN_Y, V3_LIQUIDITY, V3_SLOT0,
};
use crate::pool::state::{PoolInfo, PoolManager, PoolState};
use crate::rpc::RpcClient;

use super::DiscoveredPool;

#[derive(Debug, Clone)]
pub struct ObservedCapability {
    pub capability: &'static str,
    pub scope: &'static str,
    pub state: CapabilityState,
    pub block_number: Option<u64>,
    pub reason: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ObservedMetric {
    pub metric: &'static str,
    pub value: Option<f64>,
    pub value_text: Option<String>,
    pub block_number: Option<u64>,
    pub source: &'static str,
    pub provenance: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ValidationOutcome {
    pub state: ValidationState,
    pub reason: Option<String>,
    pub block_number: u64,
    pub block_hash: Option<String>,
    pub capabilities: Vec<ObservedCapability>,
    pub metrics: Vec<ObservedMetric>,
}

impl ValidationOutcome {
    /// Bind the pure on-chain outcome to a persisted observation before it is
    /// written through the Stage 4 inventory APIs.
    pub fn into_evidence(&self, pool_key: PoolKey, observation_id: i64) -> ValidationEvidence {
        ValidationEvidence {
            pool_key: pool_key.clone(),
            state: self.state,
            reason: self.reason.clone(),
            observation_id: Some(observation_id),
            block_number: Some(self.block_number),
            block_hash: self.block_hash.clone(),
            capabilities: self
                .capabilities
                .iter()
                .map(|cap| crate::cache::CapabilityEvidence {
                    pool_key: pool_key.clone(),
                    capability: cap.capability,
                    scope: cap.scope,
                    state: cap.state,
                    evidence_observation_id: Some(observation_id),
                    block_number: cap.block_number,
                    reason: cap.reason.clone(),
                })
                .collect(),
            metrics: self
                .metrics
                .iter()
                .map(|metric| crate::cache::MetricEvidence {
                    observation_id,
                    metric: metric.metric,
                    value: metric.value,
                    value_text: metric.value_text.clone(),
                    block_number: metric.block_number,
                    source: metric.source,
                    provenance: metric.provenance.clone(),
                })
                .collect(),
        }
    }
}

pub fn validation_scope(family: DexType) -> &'static str {
    match family {
        DexType::UniswapV2 | DexType::Solidly | DexType::Camelot => "amm_v2",
        DexType::UniswapV3 => "cl_v3",
        DexType::UniswapV4 => "singleton_v4",
        DexType::PancakeInfinity => "singleton_infinity",
        DexType::Balancer => "balancer_v2",
        DexType::Curve => "curve",
        DexType::TraderJoeLB => "lb",
        DexType::Pendle => "pendle",
        DexType::Metric | DexType::Fluid | DexType::Unknown => "unsupported",
    }
}

fn word_address(address: Address) -> [u8; 32] {
    let mut word = [0u8; 32];
    word[12..].copy_from_slice(address.as_slice());
    word
}

fn word_u256(value: U256) -> [u8; 32] {
    value.to_be_bytes::<32>()
}

fn call_data(selector: &[u8], words: &[[u8; 32]]) -> Bytes {
    let mut data = Vec::with_capacity(4 + words.len() * 32);
    data.extend_from_slice(selector);
    for word in words {
        data.extend_from_slice(word);
    }
    Bytes::from(data)
}

fn word_at(data: &[u8], index: usize) -> Option<&[u8]> {
    let start = index.checked_mul(32)?;
    let end = start.checked_add(32)?;
    data.get(start..end)
}

fn address_at(data: &[u8], index: usize) -> Option<Address> {
    let word = word_at(data, index)?;
    Some(Address::from_slice(&word[12..32]))
}

fn u256_at(data: &[u8], index: usize) -> Option<U256> {
    Some(U256::from_be_slice(word_at(data, index)?))
}

fn u128_at(data: &[u8], index: usize) -> Option<u128> {
    u128::try_from(u256_at(data, index)?).ok()
}

fn usize_word(data: &[u8], start: usize) -> Option<usize> {
    let word = data.get(start..start.checked_add(32)?)?;
    usize::try_from(U256::from_be_slice(word)).ok()
}

fn state_capabilities(family: DexType, block: u64, ok: bool) -> Vec<ObservedCapability> {
    let scope = validation_scope(family);
    let init = if ok {
        CapabilityState::Verified
    } else {
        CapabilityState::Unknown
    };
    let quote = if ok && !matches!(family, DexType::Metric | DexType::Fluid | DexType::Unknown) {
        CapabilityState::Verified
    } else {
        CapabilityState::Unknown
    };
    let replay = if ok && !matches!(family, DexType::Metric | DexType::Fluid | DexType::Unknown) {
        CapabilityState::Verified
    } else {
        CapabilityState::Unsupported
    };
    vec![
        ObservedCapability {
            capability: "state_init",
            scope,
            state: init,
            block_number: Some(block),
            reason: ok.then(|| format!("{scope} state read decoded")),
        },
        ObservedCapability {
            capability: "quote_math",
            scope,
            state: quote,
            block_number: Some(block),
            reason: None,
        },
        ObservedCapability {
            capability: "swap_replay",
            scope,
            state: replay,
            block_number: Some(block),
            reason: (replay == CapabilityState::Unsupported)
                .then(|| "family has no verified swap replay decoder".to_string()),
        },
        ObservedCapability {
            capability: "execution",
            scope,
            state: CapabilityState::Unsupported,
            block_number: Some(block),
            reason: Some("execution route is evaluated by the Live policy".to_string()),
        },
    ]
}

fn unsupported(family: DexType, block: u64, reason: &str) -> ValidationOutcome {
    let scope = validation_scope(family);
    ValidationOutcome {
        state: ValidationState::Unsupported,
        reason: Some(reason.to_string()),
        block_number: block,
        block_hash: None,
        capabilities: ["state_init", "quote_math", "swap_replay", "execution"]
            .into_iter()
            .map(|capability| ObservedCapability {
                capability,
                scope,
                state: CapabilityState::Unsupported,
                block_number: Some(block),
                reason: Some(reason.to_string()),
            })
            .collect(),
        metrics: Vec::new(),
    }
}

fn rejected(family: DexType, block: u64, reason: &str) -> ValidationOutcome {
    let mut outcome = unsupported(family, block, reason);
    outcome.state = ValidationState::Rejected;
    outcome
}

fn token_matches(observed: Address, expected: Address) -> bool {
    expected.is_zero() || observed == expected
}

async fn has_code(rpc: &RpcClient, address: Address, block: u64) -> anyhow::Result<bool> {
    Ok(!rpc.get_code(address, block).await?.is_empty())
}

/// Validate a discovered pool against protocol-correct on-chain reads at a
/// concrete block. Failures become `Rejected`/`Unsupported` outcomes; they are
/// never silently promoted to "verified" by discovery authority.
pub async fn validate_pool(
    rpc: &RpcClient,
    pool: &DiscoveredPool,
    block: u64,
    block_hash: Option<String>,
) -> ValidationOutcome {
    match pool.dex_type {
        DexType::Metric | DexType::Fluid | DexType::Unknown => {
            return unsupported(
                pool.dex_type,
                block,
                "family has no verified on-chain state probe",
            );
        }
        _ => {}
    }

    let outcome = match pool.dex_type {
        DexType::UniswapV2 | DexType::Solidly | DexType::Camelot => {
            validate_v2(rpc, pool, block).await
        }
        DexType::UniswapV3 => validate_v3(rpc, pool, block).await,
        DexType::UniswapV4 | DexType::PancakeInfinity => validate_singleton(rpc, pool, block).await,
        DexType::Balancer => validate_balancer(rpc, pool, block).await,
        DexType::Curve => validate_curve(rpc, pool, block).await,
        DexType::TraderJoeLB => validate_lb(rpc, pool, block).await,
        DexType::Pendle => validate_pendle(rpc, pool, block).await,
        DexType::Metric | DexType::Fluid | DexType::Unknown => unreachable!(),
    };
    let mut outcome = outcome;
    outcome.block_hash = block_hash;
    outcome
}

async fn validate_v2(rpc: &RpcClient, pool: &DiscoveredPool, block: u64) -> ValidationOutcome {
    if !has_code(rpc, pool.address, block).await.unwrap_or(false) {
        return rejected(pool.dex_type, block, "no contract code at pool address");
    }
    let tokens = tokio::try_join!(
        rpc.call(pool.address, call_data(&TOKEN0, &[]), block),
        rpc.call(pool.address, call_data(&TOKEN1, &[]), block),
        rpc.call(pool.address, call_data(&GET_RESERVES, &[]), block),
    );
    let Ok((t0, t1, reserves)) = tokens else {
        return rejected(pool.dex_type, block, "V2 identity/state call failed");
    };
    let Some(token0) = address_at(&t0, 0) else {
        return rejected(pool.dex_type, block, "V2 token0 decode failed");
    };
    let Some(token1) = address_at(&t1, 0) else {
        return rejected(pool.dex_type, block, "V2 token1 decode failed");
    };
    let Some(reserve0) = u128_at(&reserves, 0) else {
        return rejected(pool.dex_type, block, "V2 reserve decode failed");
    };
    let Some(reserve1) = u128_at(&reserves, 1) else {
        return rejected(pool.dex_type, block, "V2 reserve decode failed");
    };
    if !token_matches(token0, pool.token0) || !token_matches(token1, pool.token1) {
        return rejected(pool.dex_type, block, "V2 token identity mismatch");
    }
    ValidationOutcome {
        state: ValidationState::Verified,
        reason: Some("V2 token pair and reserves read on-chain".to_string()),
        block_number: block,
        block_hash: None,
        capabilities: state_capabilities(pool.dex_type, block, true),
        metrics: vec![
            ObservedMetric {
                metric: "reserve0",
                value: Some(reserve0 as f64),
                value_text: Some(reserve0.to_string()),
                block_number: Some(block),
                source: "onchain",
                provenance: Some("getReserves()".to_string()),
            },
            ObservedMetric {
                metric: "reserve1",
                value: Some(reserve1 as f64),
                value_text: Some(reserve1.to_string()),
                block_number: Some(block),
                source: "onchain",
                provenance: Some("getReserves()".to_string()),
            },
        ],
    }
}

async fn validate_v3(rpc: &RpcClient, pool: &DiscoveredPool, block: u64) -> ValidationOutcome {
    if !has_code(rpc, pool.address, block).await.unwrap_or(false) {
        return rejected(pool.dex_type, block, "no contract code at pool address");
    }
    let Ok((t0, t1, slot0, liquidity, fee, spacing)) = tokio::try_join!(
        rpc.call(pool.address, call_data(&TOKEN0, &[]), block),
        rpc.call(pool.address, call_data(&TOKEN1, &[]), block),
        rpc.call(pool.address, call_data(&V3_SLOT0, &[]), block),
        rpc.call(pool.address, call_data(&V3_LIQUIDITY, &[]), block),
        rpc.call(pool.address, call_data(&FEE, &[]), block),
        rpc.call(pool.address, call_data(&TICK_SPACING, &[]), block),
    ) else {
        return rejected(pool.dex_type, block, "V3 identity/state call failed");
    };
    let Some(token0) = address_at(&t0, 0) else {
        return rejected(pool.dex_type, block, "V3 token0 decode failed");
    };
    let Some(token1) = address_at(&t1, 0) else {
        return rejected(pool.dex_type, block, "V3 token1 decode failed");
    };
    let Some(sqrt_price) = u256_at(&slot0, 0) else {
        return rejected(pool.dex_type, block, "V3 slot0 decode failed");
    };
    let Some(liquidity) = u128_at(&liquidity, 0) else {
        return rejected(pool.dex_type, block, "V3 liquidity decode failed");
    };
    if !token_matches(token0, pool.token0) || !token_matches(token1, pool.token1) {
        return rejected(pool.dex_type, block, "V3 token identity mismatch");
    }
    ValidationOutcome {
        state: ValidationState::Verified,
        reason: Some("V3 token pair, slot0 and liquidity read on-chain".to_string()),
        block_number: block,
        block_hash: None,
        capabilities: state_capabilities(pool.dex_type, block, true),
        metrics: vec![
            ObservedMetric {
                metric: "sqrt_price_x96",
                value: None,
                value_text: Some(sqrt_price.to_string()),
                block_number: Some(block),
                source: "onchain",
                provenance: Some("slot0()".to_string()),
            },
            ObservedMetric {
                metric: "liquidity",
                value: Some(liquidity as f64),
                value_text: Some(liquidity.to_string()),
                block_number: Some(block),
                source: "onchain",
                provenance: Some("liquidity()".to_string()),
            },
            ObservedMetric {
                metric: "fee",
                value: u128_at(&fee, 0).map(|v| v as f64),
                value_text: u128_at(&fee, 0).map(|v| v.to_string()),
                block_number: Some(block),
                source: "onchain",
                provenance: Some("fee()".to_string()),
            },
            ObservedMetric {
                metric: "tick_spacing",
                value: u128_at(&spacing, 0).map(|v| v as f64),
                value_text: u128_at(&spacing, 0).map(|v| v.to_string()),
                block_number: Some(block),
                source: "onchain",
                provenance: Some("tickSpacing()".to_string()),
            },
        ],
    }
}

async fn validate_singleton(
    rpc: &RpcClient,
    pool: &DiscoveredPool,
    block: u64,
) -> ValidationOutcome {
    let (Some(manager), Some(pool_id)) = (pool.factory, pool.pool_id) else {
        return unsupported(
            pool.dex_type,
            block,
            "singleton pool requires manager and full PoolId",
        );
    };
    if !has_code(rpc, manager, block).await.unwrap_or(false) {
        return rejected(
            pool.dex_type,
            block,
            "no contract code at singleton manager",
        );
    }
    let Ok((slot0, liquidity)) = tokio::try_join!(
        rpc.call(manager, call_data(&INF_CL_SLOT0, &[pool_id]), block,),
        rpc.call(manager, call_data(&INF_CL_LIQUIDITY, &[pool_id]), block,),
    ) else {
        return rejected(
            pool.dex_type,
            block,
            "singleton getSlot0/getLiquidity failed",
        );
    };
    let Some(sqrt_price) = u256_at(&slot0, 0) else {
        return rejected(pool.dex_type, block, "singleton slot0 decode failed");
    };
    let Some(liquidity) = u128_at(&liquidity, 0) else {
        return rejected(pool.dex_type, block, "singleton liquidity decode failed");
    };
    ValidationOutcome {
        state: ValidationState::Verified,
        reason: Some("singleton manager state read with full PoolId".to_string()),
        block_number: block,
        block_hash: None,
        capabilities: state_capabilities(pool.dex_type, block, true),
        metrics: vec![
            ObservedMetric {
                metric: "sqrt_price_x96",
                value: None,
                value_text: Some(sqrt_price.to_string()),
                block_number: Some(block),
                source: "onchain",
                provenance: Some("getSlot0(bytes32)".to_string()),
            },
            ObservedMetric {
                metric: "liquidity",
                value: Some(liquidity as f64),
                value_text: Some(liquidity.to_string()),
                block_number: Some(block),
                source: "onchain",
                provenance: Some("getLiquidity(bytes32)".to_string()),
            },
        ],
    }
}

async fn validate_balancer(
    rpc: &RpcClient,
    pool: &DiscoveredPool,
    block: u64,
) -> ValidationOutcome {
    let (Some(vault), Some(pool_id)) = (pool.factory, pool.pool_id) else {
        return unsupported(
            pool.dex_type,
            block,
            "Balancer pool requires vault and full PoolId",
        );
    };
    if !has_code(rpc, vault, block).await.unwrap_or(false) {
        return rejected(pool.dex_type, block, "no contract code at Balancer vault");
    }
    let Ok((pool_id_result, tokens_result)) = tokio::try_join!(
        rpc.call(
            vault,
            call_data(&BALANCER_GET_POOL, &[word_address(pool.address)]),
            block,
        ),
        rpc.call(vault, call_data(&GET_POOL_TOKENS, &[pool_id]), block,),
    ) else {
        return rejected(pool.dex_type, block, "Balancer vault call failed");
    };
    let Some(returned_id) = word_at(&pool_id_result, 0) else {
        return rejected(pool.dex_type, block, "Balancer getPool decode failed");
    };
    if returned_id != pool_id {
        return rejected(pool.dex_type, block, "Balancer PoolId mismatch");
    }
    let Some(tokens_offset) = usize_word(&tokens_result, 0) else {
        return rejected(pool.dex_type, block, "Balancer token offset decode failed");
    };
    let Some(token_count) = usize_word(&tokens_result, 32 + tokens_offset) else {
        return rejected(pool.dex_type, block, "Balancer token count decode failed");
    };
    if token_count < 2 {
        return rejected(
            pool.dex_type,
            block,
            "Balancer pool has fewer than two tokens",
        );
    }
    let tokens_start = 32 + tokens_offset + 32;
    let Some(token0) = address_at(&tokens_result, tokens_start / 32) else {
        return rejected(pool.dex_type, block, "Balancer token0 decode failed");
    };
    let Some(token1) = address_at(&tokens_result, tokens_start / 32 + 1) else {
        return rejected(pool.dex_type, block, "Balancer token1 decode failed");
    };
    if !token_matches(token0, pool.token0) || !token_matches(token1, pool.token1) {
        return rejected(pool.dex_type, block, "Balancer token identity mismatch");
    }
    let balances_offset = usize_word(&tokens_result, 32).unwrap_or(64);
    let balances_start = 32 + balances_offset + 32;
    let reserve0 = u128_at(&tokens_result, balances_start / 32).unwrap_or(0);
    let reserve1 = u128_at(&tokens_result, balances_start / 32 + 1).unwrap_or(0);
    ValidationOutcome {
        state: ValidationState::Verified,
        reason: Some("Balancer PoolId and vault token balances verified".to_string()),
        block_number: block,
        block_hash: None,
        capabilities: state_capabilities(pool.dex_type, block, true),
        metrics: vec![
            ObservedMetric {
                metric: "balance0",
                value: Some(reserve0 as f64),
                value_text: Some(reserve0.to_string()),
                block_number: Some(block),
                source: "onchain",
                provenance: Some("getPoolTokens(bytes32)".to_string()),
            },
            ObservedMetric {
                metric: "balance1",
                value: Some(reserve1 as f64),
                value_text: Some(reserve1.to_string()),
                block_number: Some(block),
                source: "onchain",
                provenance: Some("getPoolTokens(bytes32)".to_string()),
            },
        ],
    }
}

async fn validate_curve(rpc: &RpcClient, pool: &DiscoveredPool, block: u64) -> ValidationOutcome {
    if !has_code(rpc, pool.address, block).await.unwrap_or(false) {
        return rejected(pool.dex_type, block, "no contract code at Curve pool");
    }
    let Ok((coin0, coin1, balance0, balance1)) = tokio::try_join!(
        rpc.call(
            pool.address,
            call_data(&CURVE_COINS_U256, &[word_u256(U256::ZERO)]),
            block,
        ),
        rpc.call(
            pool.address,
            call_data(&CURVE_COINS_U256, &[word_u256(U256::from(1))]),
            block,
        ),
        rpc.call(
            pool.address,
            call_data(&CURVE_BALANCES_U256, &[word_u256(U256::ZERO)]),
            block,
        ),
        rpc.call(
            pool.address,
            call_data(&CURVE_BALANCES_U256, &[word_u256(U256::from(1))]),
            block,
        ),
    ) else {
        return rejected(pool.dex_type, block, "Curve coin/balance call failed");
    };
    let Some(token0) = address_at(&coin0, 0) else {
        return rejected(pool.dex_type, block, "Curve coin0 decode failed");
    };
    let Some(token1) = address_at(&coin1, 0) else {
        return rejected(pool.dex_type, block, "Curve coin1 decode failed");
    };
    let Some(balance0) = u128_at(&balance0, 0) else {
        return rejected(pool.dex_type, block, "Curve balance0 decode failed");
    };
    let Some(balance1) = u128_at(&balance1, 0) else {
        return rejected(pool.dex_type, block, "Curve balance1 decode failed");
    };
    if !token_matches(token0, pool.token0) || !token_matches(token1, pool.token1) {
        return rejected(pool.dex_type, block, "Curve token identity mismatch");
    }
    ValidationOutcome {
        state: ValidationState::Verified,
        reason: Some("Curve coins and balances read on-chain".to_string()),
        block_number: block,
        block_hash: None,
        capabilities: state_capabilities(pool.dex_type, block, true),
        metrics: vec![
            ObservedMetric {
                metric: "balance0",
                value: Some(balance0 as f64),
                value_text: Some(balance0.to_string()),
                block_number: Some(block),
                source: "onchain",
                provenance: Some("balances(uint256)".to_string()),
            },
            ObservedMetric {
                metric: "balance1",
                value: Some(balance1 as f64),
                value_text: Some(balance1.to_string()),
                block_number: Some(block),
                source: "onchain",
                provenance: Some("balances(uint256)".to_string()),
            },
        ],
    }
}

async fn validate_lb(rpc: &RpcClient, pool: &DiscoveredPool, block: u64) -> ValidationOutcome {
    if !has_code(rpc, pool.address, block).await.unwrap_or(false) {
        return rejected(pool.dex_type, block, "no contract code at LB pair");
    }
    let Ok((token_x, token_y, active_id)) = tokio::try_join!(
        rpc.call(pool.address, call_data(&TRADER_JOE_TOKEN_X, &[]), block),
        rpc.call(pool.address, call_data(&TRADER_JOE_TOKEN_Y, &[]), block),
        rpc.call(pool.address, call_data(&LB_GET_ACTIVE_ID, &[]), block),
    ) else {
        return rejected(pool.dex_type, block, "LB identity/state call failed");
    };
    let Some(token0) = address_at(&token_x, 0) else {
        return rejected(pool.dex_type, block, "LB tokenX decode failed");
    };
    let Some(token1) = address_at(&token_y, 0) else {
        return rejected(pool.dex_type, block, "LB tokenY decode failed");
    };
    let Some(active_id) = u128_at(&active_id, 0) else {
        return rejected(pool.dex_type, block, "LB active id decode failed");
    };
    if !token_matches(token0, pool.token0) || !token_matches(token1, pool.token1) {
        return rejected(pool.dex_type, block, "LB token identity mismatch");
    }
    ValidationOutcome {
        state: ValidationState::Verified,
        reason: Some("LB token pair and active bin read on-chain".to_string()),
        block_number: block,
        block_hash: None,
        capabilities: state_capabilities(pool.dex_type, block, true),
        metrics: vec![ObservedMetric {
            metric: "active_id",
            value: Some(active_id as f64),
            value_text: Some(active_id.to_string()),
            block_number: Some(block),
            source: "onchain",
            provenance: Some("getActiveId()".to_string()),
        }],
    }
}

async fn validate_pendle(rpc: &RpcClient, pool: &DiscoveredPool, block: u64) -> ValidationOutcome {
    if !has_code(rpc, pool.address, block).await.unwrap_or(false) {
        return rejected(pool.dex_type, block, "no contract code at Pendle market");
    }
    if pool.token0.is_zero() {
        return rejected(pool.dex_type, block, "Pendle PT address missing");
    }
    let pt = pool.token0;
    let Ok((sy, state)) = tokio::try_join!(
        rpc.call(pt, call_data(&PENDLE_SY, &[]), block),
        rpc.call(
            pool.address,
            call_data(&PENDLE_READ_STATE, &[word_address(Address::ZERO)]),
            block,
        ),
    ) else {
        return rejected(pool.dex_type, block, "Pendle SY/readState call failed");
    };
    let Some(sy_address) = address_at(&sy, 0) else {
        return rejected(pool.dex_type, block, "Pendle SY decode failed");
    };
    if !token_matches(sy_address, pool.token1) {
        return rejected(pool.dex_type, block, "Pendle SY token identity mismatch");
    }
    if state.is_empty() {
        return rejected(pool.dex_type, block, "Pendle readState returned no data");
    }
    ValidationOutcome {
        state: ValidationState::Verified,
        reason: Some("Pendle PT→SY and market state read on-chain".to_string()),
        block_number: block,
        block_hash: None,
        capabilities: state_capabilities(pool.dex_type, block, true),
        metrics: vec![ObservedMetric {
            metric: "sy_address",
            value: None,
            value_text: Some(format!("{sy_address:?}")),
            block_number: Some(block),
            source: "onchain",
            provenance: Some("PT.SY()".to_string()),
        }],
    }
}

pub fn onchain_tvl_metric(
    state: &PoolState,
    prices: &HashMap<Address, TokenPrice>,
    token_cache: &TokenCache,
    block: u64,
) -> Option<ObservedMetric> {
    let (amounts, method, active_only) = match state {
        PoolState::UniswapV2(v2) => (
            vec![(v2.info.token0, v2.reserve0), (v2.info.token1, v2.reserve1)],
            "getReserves",
            false,
        ),
        PoolState::UniswapV3(v3) | PoolState::UniswapV4(v3) | PoolState::PancakeInfinity(v3) => {
            if v3.sqrt_price_x96.is_zero() || v3.liquidity == 0 {
                return Some(ObservedMetric {
                    metric: "tvl_usd_onchain_active",
                    value: Some(0.0),
                    value_text: Some("0".to_string()),
                    block_number: Some(block),
                    source: "onchain",
                    provenance: Some("active CL liquidity is zero".to_string()),
                });
            }
            let q96 = U256::from(1u8) << 96;
            let liquidity = U256::from(v3.liquidity);
            let amount0 = u128::try_from(liquidity * q96 / v3.sqrt_price_x96).ok()?;
            let amount1 = u128::try_from(liquidity * v3.sqrt_price_x96 / q96).ok()?;
            (
                vec![(v3.info.token0, amount0), (v3.info.token1, amount1)],
                "active CL liquidity at slot0",
                true,
            )
        }
        PoolState::Curve(curve) => {
            let tokens = curve
                .info
                .underlying_tokens
                .clone()
                .unwrap_or_else(|| vec![curve.info.token0, curve.info.token1]);
            (
                tokens
                    .into_iter()
                    .zip(curve.balances.iter().copied())
                    .collect(),
                "curve balances",
                false,
            )
        }
        PoolState::Balancer(balancer) => {
            let tokens = balancer
                .info
                .underlying_tokens
                .clone()
                .unwrap_or_else(|| vec![balancer.info.token0, balancer.info.token1]);
            (
                tokens
                    .into_iter()
                    .zip(balancer.balances.iter().copied())
                    .collect(),
                "vault balances",
                false,
            )
        }
        PoolState::TraderJoeLB(lb) => (
            vec![
                (lb.info.token0, lb.reserve_x),
                (lb.info.token1, lb.reserve_y),
            ],
            "active bin reserves",
            false,
        ),
        PoolState::Pendle(pendle) => (
            vec![
                (pendle.pt_address, pendle.total_pt),
                (pendle.sy_address, pendle.total_sy),
            ],
            "readState totals",
            false,
        ),
        PoolState::Metric(_) | PoolState::Fluid(_) => return None,
    };
    let mut usd = 0.0;
    let mut timestamps = Vec::new();
    for (token, amount) in amounts {
        if amount == 0 || token.is_zero() {
            continue;
        }
        let price = prices.get(&token)?;
        let decimals = token_cache.get_meta(&token)?.decimals?;
        if !(0..=255).contains(&decimals) {
            return None;
        }
        usd += amount as f64 / 10f64.powi(decimals) * price.usd;
        timestamps.push(price.timestamp);
    }
    let timestamp = timestamps.into_iter().max().unwrap_or(0);
    Some(ObservedMetric {
        metric: if active_only {
            "tvl_usd_onchain_active"
        } else {
            "tvl_usd_onchain"
        },
        value: Some(usd),
        value_text: Some(usd.to_string()),
        block_number: Some(block),
        source: "onchain+defillama",
        provenance: Some(format!("defillama@{timestamp};{method}")),
    })
}

pub async fn fetch_validated_state(
    rpc: &RpcClient,
    pool: &DiscoveredPool,
    block: u64,
    balancer_vault: Option<Address>,
) -> Option<PoolState> {
    let info: PoolInfo = pool.clone().into();
    let mut manager = PoolManager::new();
    if let Some(vault) = balancer_vault {
        manager = manager.with_balancer_vault(vault);
    }
    manager.add_pool(PoolState::from_info(info)?);
    manager.refetch_pool_state(rpc, &pool.address, block).await
}

pub fn quote_probes_from_state(
    chain_id: u64,
    state: &PoolState,
    amount_in: u128,
    block_number: u64,
    block_hash: Option<String>,
    scope: &str,
) -> Vec<QuoteProbe> {
    let info = state.info();
    [(info.token0, info.token1), (info.token1, info.token0)]
        .into_iter()
        .filter(|(token_in, token_out)| {
            !token_in.is_zero() && !token_out.is_zero() && token_in != token_out
        })
        .filter_map(|(token_in, token_out)| {
            quote_probe_from_state(
                chain_id,
                state,
                token_in,
                token_out,
                amount_in,
                block_number,
                block_hash.clone(),
                scope,
            )
        })
        .collect()
}

/// Build a persisted quote probe from a state observation. Unsupported routes
/// return `None`: no quote probe can be fabricated where quote math rejects the
/// route.
pub fn quote_probe_from_state(
    chain_id: u64,
    pool_state: &PoolState,
    token_in: Address,
    token_out: Address,
    amount_in: u128,
    block_number: u64,
    block_hash: Option<String>,
    scope: &str,
) -> Option<QuoteProbe> {
    let amount_out = quote_exact_in(pool_state, token_in, token_out, amount_in)?;
    let info = match pool_state {
        PoolState::UniswapV2(s) => &s.info,
        PoolState::UniswapV3(s) => &s.info,
        PoolState::UniswapV4(s) => &s.info,
        PoolState::PancakeInfinity(s) => &s.info,
        PoolState::Curve(s) => &s.info,
        PoolState::Balancer(s) => &s.info,
        PoolState::TraderJoeLB(s) => &s.info,
        PoolState::Pendle(s) => &s.info,
        PoolState::Metric(s) => &s.info,
        PoolState::Fluid(s) => &s.info,
    };
    Some(QuoteProbe {
        pool_key: PoolKey::from_pool_info(chain_id, info),
        scope: scope.to_string(),
        direction: format!("{token_in:?}->{token_out:?}"),
        amount_in: amount_in.to_string(),
        amount_out: amount_out.to_string(),
        slippage_bps: 0,
        block_number,
        block_hash,
        capability: "quote_math".to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pool::state::{PoolInfo, UniswapV2PoolState};
    use alloy::primitives::address;

    #[test]
    fn quote_probes_cover_both_directions_without_inventing_a_route() {
        let pool = DiscoveredPool::new(
            address!("1111111111111111111111111111111111111111"),
            address!("2222222222222222222222222222222222222222"),
            address!("3333333333333333333333333333333333333333"),
            3000,
            DexType::UniswapV2,
            100,
        );
        let info: PoolInfo = pool.into();
        let state = PoolState::UniswapV2(UniswapV2PoolState {
            info,
            reserve0: 1_000_000_000_000,
            reserve1: 2_000_000_000_000,
        });
        let probes = quote_probes_from_state(
            43114,
            &state,
            1_000_000,
            500,
            Some("0xabc".to_string()),
            "amm_v2",
        );
        assert_eq!(probes.len(), 2);
        assert!(probes
            .iter()
            .all(|probe| probe.amount_out.parse::<u128>().unwrap() > 0));
        assert!(probes.iter().all(|probe| probe.scope == "amm_v2"));
        assert!(probes.iter().all(|probe| probe.block_number == 500));
    }

    #[test]
    fn onchain_tvl_uses_token_price_and_decimal_provenance() {
        let pool = DiscoveredPool::new(
            address!("4444444444444444444444444444444444444444"),
            address!("5555555555555555555555555555555555555555"),
            address!("6666666666666666666666666666666666666666"),
            30,
            DexType::UniswapV2,
            100,
        );
        let info: PoolInfo = pool.clone().into();
        let state = PoolState::UniswapV2(UniswapV2PoolState {
            info,
            reserve0: 10,
            reserve1: 20,
        });
        let prices = HashMap::from([
            (
                pool.token0,
                TokenPrice {
                    usd: 2.0,
                    timestamp: 100,
                    source: "defillama",
                },
            ),
            (
                pool.token1,
                TokenPrice {
                    usd: 1.0,
                    timestamp: 101,
                    source: "defillama",
                },
            ),
        ]);
        let mut tokens = TokenCache::default();
        for token in [pool.token0, pool.token1] {
            tokens.upsert_meta(
                token,
                crate::cache::CachedToken {
                    symbol: "T".to_string(),
                    decimals: Some(0),
                    name: None,
                    icon_url: None,
                },
            );
        }
        let metric = onchain_tvl_metric(&state, &prices, &tokens, 500).unwrap();
        assert_eq!(metric.metric, "tvl_usd_onchain");
        assert_eq!(metric.value, Some(40.0));
        assert!(metric
            .provenance
            .as_deref()
            .unwrap()
            .contains("defillama@101"));
    }

    #[test]
    fn replay_capability_is_family_scoped() {
        let v2 = state_capabilities(DexType::UniswapV2, 500, true);
        assert_eq!(
            v2.iter()
                .find(|cap| cap.capability == "swap_replay")
                .unwrap()
                .state,
            CapabilityState::Verified
        );
        let v4 = state_capabilities(DexType::UniswapV4, 500, true);
        assert_eq!(
            v4.iter()
                .find(|cap| cap.capability == "swap_replay")
                .unwrap()
                .state,
            CapabilityState::Verified
        );
        assert_eq!(
            v4.iter()
                .find(|cap| cap.capability == "quote_math")
                .unwrap()
                .state,
            CapabilityState::Verified
        );
    }
}
