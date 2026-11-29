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

use alloy::primitives::{Address, Bytes, U256};

use crate::cache::{CapabilityState, QuoteProbe, ValidationEvidence, ValidationState};
use crate::dex_type::DexType;
use crate::pool::identity::PoolKey;
use crate::pool::math::quote_exact_in;
use crate::pool::selectors::{
    BALANCER_GET_POOL, CURVE_BALANCES_U256, CURVE_COINS_U256, FEE, GET_POOL_TOKENS, GET_RESERVES,
    INF_CL_LIQUIDITY, INF_CL_SLOT0, LB_GET_ACTIVE_ID, PENDLE_READ_STATE, PENDLE_SY, TICK_SPACING,
    TOKEN0, TOKEN1, TRADER_JOE_TOKEN_X, TRADER_JOE_TOKEN_Y, V3_LIQUIDITY, V3_SLOT0,
};
use crate::pool::state::PoolState;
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

fn scope_for(family: DexType) -> &'static str {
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
    let scope = scope_for(family);
    let init = if ok {
        CapabilityState::Verified
    } else {
        CapabilityState::Unknown
    };
    let quote = if ok
        && matches!(
            family,
            DexType::UniswapV2
                | DexType::UniswapV3
                | DexType::UniswapV4
                | DexType::PancakeInfinity
                | DexType::Balancer
                | DexType::Curve
        ) {
        CapabilityState::Verified
    } else if matches!(family, DexType::TraderJoeLB | DexType::Pendle) {
        // Single-leg math exists, but these families are explicitly not
        // supported for two-hop routing. Never claim a global quote scope.
        CapabilityState::Unsupported
    } else {
        CapabilityState::Unknown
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
            reason: if quote == CapabilityState::Unsupported {
                Some("two-hop route math unverified".to_string())
            } else {
                None
            },
        },
        ObservedCapability {
            capability: "swap_replay",
            scope,
            state: CapabilityState::Unsupported,
            block_number: Some(block),
            reason: Some("execution replay requires Phase 5 verification".to_string()),
        },
    ]
}

fn unsupported(family: DexType, block: u64, reason: &str) -> ValidationOutcome {
    let scope = scope_for(family);
    ValidationOutcome {
        state: ValidationState::Unsupported,
        reason: Some(reason.to_string()),
        block_number: block,
        block_hash: None,
        capabilities: ["state_init", "quote_math", "swap_replay"]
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
