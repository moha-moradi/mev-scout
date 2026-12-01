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
    BALANCER_GET_POOL_BY_ID, CURVE_BALANCES_U256, CURVE_COINS_U256, FEE, GET_POOL_TOKENS,
    GET_RESERVES, INF_CL_LIQUIDITY, INF_CL_SLOT0, LB_GET_ACTIVE_ID, PENDLE_READ_STATE, PENDLE_SY,
    TICK_SPACING, TOKEN0, TOKEN1, TRADER_JOE_TOKEN_X, TRADER_JOE_TOKEN_Y, V3_LIQUIDITY, V3_SLOT0,
};
use crate::pool::state::{apply_post_state, quote_swap_post, PoolInfo, PoolManager, PoolState};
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
    // `state_init` is proven by the decoded on-chain read. `quote_math` and
    // `swap_replay` are deliberately left Unknown here: they are upgraded only
    // by `probe_backed_capabilities` when this pool's state actually produces a
    // quote and a replayable post-swap state. A family-level whitelist is not
    // evidence that a specific pool can quote or replay.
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
            state: CapabilityState::Unknown,
            block_number: Some(block),
            reason: Some("pending per-pool exact-in quote probe".to_string()),
        },
        ObservedCapability {
            capability: "swap_replay",
            scope,
            state: CapabilityState::Unknown,
            block_number: Some(block),
            reason: Some("pending per-pool swap replay probe".to_string()),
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
    let Ok((registered, tokens_result)) = tokio::try_join!(
        rpc.call(
            vault,
            call_data(&BALANCER_GET_POOL_BY_ID, &[pool_id]),
            block,
        ),
        rpc.call(vault, call_data(&GET_POOL_TOKENS, &[pool_id]), block,),
    ) else {
        return rejected(pool.dex_type, block, "Balancer vault call failed");
    };
    // Vault.getPool(bytes32) returns (address poolAddress, PoolSpecialization):
    // the PoolId must be registered to this exact pool address.
    let Some(registered_address) = address_at(&registered, 0) else {
        return rejected(pool.dex_type, block, "Balancer getPool decode failed");
    };
    if registered_address != pool.address {
        return rejected(
            pool.dex_type,
            block,
            "Balancer PoolId is registered to a different address",
        );
    }
    // getPoolTokens returns (address[] tokens, uint256[] balances,
    // uint256 lastChangeBlock) with standard ABI head offsets. Every decode
    // step fails closed: a malformed response is never Verified.
    let Some(tokens_offset) = usize_word(&tokens_result, 0) else {
        return rejected(pool.dex_type, block, "Balancer token offset decode failed");
    };
    if tokens_offset % 32 != 0 {
        return rejected(pool.dex_type, block, "Balancer token offset is unaligned");
    }
    let Some(token_count) = usize_word(&tokens_result, tokens_offset) else {
        return rejected(pool.dex_type, block, "Balancer token count decode failed");
    };
    if token_count < 2 {
        return rejected(
            pool.dex_type,
            block,
            "Balancer pool has fewer than two tokens",
        );
    }
    let tokens_start = tokens_offset + 32;
    let Some(token0) = address_at(&tokens_result, tokens_start / 32) else {
        return rejected(pool.dex_type, block, "Balancer token0 decode failed");
    };
    let Some(token1) = address_at(&tokens_result, tokens_start / 32 + 1) else {
        return rejected(pool.dex_type, block, "Balancer token1 decode failed");
    };
    if !token_matches(token0, pool.token0) || !token_matches(token1, pool.token1) {
        return rejected(pool.dex_type, block, "Balancer token identity mismatch");
    }
    let Some(balances_offset) = usize_word(&tokens_result, 32) else {
        return rejected(
            pool.dex_type,
            block,
            "Balancer balance offset decode failed",
        );
    };
    if balances_offset % 32 != 0 {
        return rejected(pool.dex_type, block, "Balancer balance offset is unaligned");
    }
    let Some(balance_count) = usize_word(&tokens_result, balances_offset) else {
        return rejected(pool.dex_type, block, "Balancer balance count decode failed");
    };
    if balance_count != token_count {
        return rejected(
            pool.dex_type,
            block,
            "Balancer balance count does not match token count",
        );
    }
    let balances_start = balances_offset + 32;
    let Some(reserve0) = u128_at(&tokens_result, balances_start / 32) else {
        return rejected(pool.dex_type, block, "Balancer balance0 decode failed");
    };
    let Some(reserve1) = u128_at(&tokens_result, balances_start / 32 + 1) else {
        return rejected(pool.dex_type, block, "Balancer balance1 decode failed");
    };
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

/// Compute an on-chain TVL metric from pool state and token prices.
///
/// `max_price_age_secs` bounds price freshness: when non-zero, any price with
/// an unknown timestamp (0) or older than the limit suppresses the metric
/// entirely instead of publishing a stale USD claim. Zero disables the rule.
pub fn onchain_tvl_metric(
    state: &PoolState,
    prices: &HashMap<Address, TokenPrice>,
    token_cache: &TokenCache,
    block: u64,
    now_secs: u64,
    max_price_age_secs: u64,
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
        if max_price_age_secs > 0
            && (price.timestamp == 0
                || now_secs.saturating_sub(price.timestamp) > max_price_age_secs)
        {
            return None;
        }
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

/// Upgrade `quote_math`/`swap_replay` from Unknown to Verified only when this
/// pool's validated state demonstrably produces an exact-in quote and a
/// replayable post-swap state. A successful state read on a whitelisted family
/// is not sufficient evidence on its own.
pub fn probe_backed_capabilities(
    state: &PoolState,
    amount_in: u128,
    block: u64,
) -> Vec<ObservedCapability> {
    let info = state.info();
    let scope = validation_scope(info.dex_type);
    let amount = amount_in.max(1);
    let quoted = [(info.token0, info.token1), (info.token1, info.token0)]
        .into_iter()
        .filter(|(token_in, token_out)| {
            !token_in.is_zero() && !token_out.is_zero() && token_in != token_out
        })
        .any(|(token_in, token_out)| {
            quote_exact_in(state, token_in, token_out, amount)
                .map(|out| out > 0)
                .unwrap_or(false)
        });
    let replayed = replay_roundtrip(state, amount);
    vec![
        ObservedCapability {
            capability: "quote_math",
            scope,
            state: if quoted {
                CapabilityState::Verified
            } else {
                CapabilityState::Unknown
            },
            block_number: Some(block),
            reason: Some(if quoted {
                format!("exact-in quote produced output for {amount} units")
            } else {
                format!("no exact-in quote produced from validated state for {amount} units")
            }),
        },
        ObservedCapability {
            capability: "swap_replay",
            scope,
            state: if replayed {
                CapabilityState::Verified
            } else {
                CapabilityState::Unknown
            },
            block_number: Some(block),
            reason: Some(if replayed {
                format!("post-swap state applied and re-quoted for {amount} units")
            } else {
                format!("no replayable post-swap state for {amount} units")
            }),
        },
    ]
}

fn replay_roundtrip(state: &PoolState, amount: u128) -> bool {
    let info = state.info();
    for (token_in, token_out) in [(info.token0, info.token1), (info.token1, info.token0)] {
        if token_in.is_zero() || token_out.is_zero() || token_in == token_out {
            continue;
        }
        let Some((amount_out, post)) = quote_swap_post(state, token_in, amount, token_out) else {
            continue;
        };
        if amount_out == 0 {
            continue;
        }
        let mut replay = state.clone();
        apply_post_state(&mut replay, &post);
        let reverse_amount = amount.min(amount_out).max(1);
        if quote_exact_in(&replay, token_out, token_in, reverse_amount)
            .map(|out| out > 0)
            .unwrap_or(false)
        {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pool::state::{PoolInfo, UniswapV2PoolState};
    use alloy::primitives::address;

    /// Standard ABI encoding of `getPoolTokens` return data:
    /// `(address[] tokens, uint256[] balances, uint256 lastChangeBlock)`.
    fn encode_get_pool_tokens(tokens: &[Address], balances: &[u128]) -> Vec<u8> {
        let mut out = vec![0u8; 96];
        out[..32].copy_from_slice(&word_u256(U256::from(96)));
        let balances_offset = 96 + 32 + tokens.len() * 32;
        out[32..64].copy_from_slice(&word_u256(U256::from(balances_offset)));
        out[64..96].copy_from_slice(&word_u256(U256::from(100)));
        out.extend_from_slice(&word_u256(U256::from(tokens.len())));
        for token in tokens {
            out.extend_from_slice(&word_address(*token));
        }
        out.extend_from_slice(&word_u256(U256::from(balances.len())));
        for balance in balances {
            out.extend_from_slice(&word_u256(U256::from(*balance)));
        }
        out
    }

    /// Mock RPC answering `eth_getCode`, `getPool(bytes32)` and
    /// `getPoolTokens(bytes32)` with caller-supplied return data.
    async fn balancer_mock_rpc(
        registered_address: Address,
        pool_tokens_response: Vec<u8>,
    ) -> (wiremock::MockServer, RpcClient) {
        use serde_json::{json, Value};
        use wiremock::matchers::method;
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        let get_pool_result = {
            let mut data = word_address(registered_address).to_vec();
            data.extend_from_slice(&word_u256(U256::ZERO)); // specialization
            data
        };
        Mock::given(method("POST"))
            .respond_with(move |request: &wiremock::Request| {
                let call: Value = serde_json::from_slice(&request.body).unwrap();
                let id = call["id"].clone();
                let result = match call["method"].as_str().unwrap_or("") {
                    "eth_getCode" => json!("0x6080604052"),
                    "eth_call" => {
                        let data = call["params"][0]["input"].as_str().unwrap_or("");
                        if data.starts_with("0xf6c00927") {
                            json!(format!(
                                "0x{}",
                                alloy::primitives::hex::encode(&get_pool_result)
                            ))
                        } else if data.starts_with("0xf94d4668") {
                            json!(format!(
                                "0x{}",
                                alloy::primitives::hex::encode(&pool_tokens_response)
                            ))
                        } else {
                            json!("0x")
                        }
                    }
                    _ => json!("0x"),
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
        (server, rpc)
    }

    fn balancer_pool() -> DiscoveredPool {
        DiscoveredPool::new(
            address!("1111111111111111111111111111111111111111"),
            address!("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"),
            address!("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"),
            0,
            DexType::Balancer,
            100,
        )
        .with_factory(Some(address!("2222222222222222222222222222222222222222")))
        .with_pool_id(Some([0x5cu8; 32]))
    }

    /// Mock RPC that answers `eth_getCode` and routes `eth_call` by its
    /// 4-byte selector. Missing selectors return `0x`, which lets tests
    /// exercise malformed/empty response handling for any family.
    async fn selector_mock_rpc(
        responses: &[(Vec<u8>, Vec<u8>)],
    ) -> (wiremock::MockServer, RpcClient) {
        use serde_json::{json, Value};
        use wiremock::matchers::method;
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let responses: std::sync::Arc<Vec<(Vec<u8>, Vec<u8>)>> =
            std::sync::Arc::new(responses.to_vec());
        let server = MockServer::start().await;
        let routes = responses.clone();
        Mock::given(method("POST"))
            .respond_with(move |request: &wiremock::Request| {
                let call: Value = serde_json::from_slice(&request.body).unwrap();
                let id = call["id"].clone();
                let result = match call["method"].as_str().unwrap_or("") {
                    "eth_getCode" => json!("0x6080604052"),
                    "eth_call" => {
                        let input = call["params"][0]["input"].as_str().unwrap_or("");
                        let input = input.strip_prefix("0x").unwrap_or(input);
                        let bytes = alloy::primitives::hex::decode(input).unwrap_or_default();
                        let matched = routes
                            .iter()
                            .find(|(selector, _)| bytes.starts_with(selector));
                        match matched {
                            Some((_, data)) => {
                                json!(format!("0x{}", alloy::primitives::hex::encode(data)))
                            }
                            None => json!("0x"),
                        }
                    }
                    _ => json!("0x"),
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
        (server, rpc)
    }

    fn singleton_pool(dex_type: DexType) -> DiscoveredPool {
        DiscoveredPool::new(
            address!("1111111111111111111111111111111111111111"),
            address!("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"),
            address!("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"),
            0,
            dex_type,
            100,
        )
        .with_factory(Some(address!("2222222222222222222222222222222222222222")))
        .with_pool_id(Some([0x5cu8; 32]))
    }

    fn word(value: u128) -> Vec<u8> {
        let mut data = vec![0u8; 32];
        data[16..].copy_from_slice(&value.to_be_bytes());
        data
    }

    #[tokio::test]
    async fn singleton_validation_reads_manager_with_full_pool_id() {
        let pool = singleton_pool(DexType::UniswapV4);
        let (server, rpc) = selector_mock_rpc(&[
            (INF_CL_SLOT0.to_vec(), word(1)),
            (INF_CL_LIQUIDITY.to_vec(), word(9)),
        ])
        .await;
        let outcome = validate_pool(&rpc, &pool, 500, None).await;
        assert_eq!(
            outcome.state,
            ValidationState::Verified,
            "reason: {:?}",
            outcome.reason
        );
        assert_eq!(
            outcome
                .metrics
                .iter()
                .find(|m| m.metric == "liquidity")
                .and_then(|m| m.value),
            Some(9.0)
        );

        // Both manager calls must carry the full 32-byte PoolId, not a
        // synthetic address.
        let expected = format!(
            "0x{}{}",
            alloy::primitives::hex::encode(INF_CL_SLOT0.to_vec()),
            alloy::primitives::hex::encode([0x5cu8; 32])
        );
        let requests = server.received_requests().await.unwrap_or_default();
        assert!(requests
            .iter()
            .any(|request| { String::from_utf8_lossy(&request.body).contains(&expected) }));
    }

    #[tokio::test]
    async fn infinity_validation_fails_closed_on_malformed_manager_response() {
        // Missing slot0/liquidity data decodes to no words.
        let (_server, rpc) = selector_mock_rpc(&[]).await;
        let outcome =
            validate_pool(&rpc, &singleton_pool(DexType::PancakeInfinity), 500, None).await;
        assert_eq!(outcome.state, ValidationState::Rejected);
        assert!(outcome.reason.as_deref().unwrap().contains("slot0 decode"));

        // Slot0 decodes but liquidity is empty.
        let (_server, rpc) = selector_mock_rpc(&[(INF_CL_SLOT0.to_vec(), word(1))]).await;
        let outcome = validate_pool(&rpc, &singleton_pool(DexType::UniswapV4), 500, None).await;
        assert_eq!(outcome.state, ValidationState::Rejected);
        assert!(outcome
            .reason
            .as_deref()
            .unwrap()
            .contains("liquidity decode"));
    }

    #[tokio::test]
    async fn curve_validation_fails_closed_on_malformed_or_mismatched_coins() {
        let pool = DiscoveredPool::new(
            address!("1111111111111111111111111111111111111111"),
            address!("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"),
            address!("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"),
            4,
            DexType::Curve,
            100,
        );

        // Empty coin responses.
        let (_server, rpc) = selector_mock_rpc(&[]).await;
        let outcome = validate_pool(&rpc, &pool, 500, None).await;
        assert_eq!(outcome.state, ValidationState::Rejected);
        assert!(outcome.reason.as_deref().unwrap().contains("coin0 decode"));

        // Wrong coin address.
        let (_server, rpc) = selector_mock_rpc(&[
            (
                CURVE_COINS_U256.to_vec(),
                word_address(address!("9999999999999999999999999999999999999999")).to_vec(),
            ),
            (CURVE_BALANCES_U256.to_vec(), word(1)),
        ])
        .await;
        let outcome = validate_pool(&rpc, &pool, 500, None).await;
        assert_eq!(outcome.state, ValidationState::Rejected);
        assert!(
            outcome
                .reason
                .as_deref()
                .unwrap()
                .contains("token identity mismatch"),
            "reason: {:?}",
            outcome.reason
        );

        // Coins decode but balances are empty.
        let (_server, rpc) = selector_mock_rpc(&[(
            CURVE_COINS_U256.to_vec(),
            word_address(pool.token0).to_vec(),
        )])
        .await;
        let outcome = validate_pool(&rpc, &pool, 500, None).await;
        assert_eq!(outcome.state, ValidationState::Rejected);
        assert!(outcome
            .reason
            .as_deref()
            .unwrap()
            .contains("balance0 decode"));
    }

    #[tokio::test]
    async fn lb_validation_fails_closed_on_malformed_state() {
        let pool = DiscoveredPool::new(
            address!("1111111111111111111111111111111111111111"),
            address!("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"),
            address!("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"),
            20,
            DexType::TraderJoeLB,
            100,
        );

        // TokenX decodes but the active bin is missing.
        let (_server, rpc) = selector_mock_rpc(&[
            (
                TRADER_JOE_TOKEN_X.to_vec(),
                word_address(pool.token0).to_vec(),
            ),
            (
                TRADER_JOE_TOKEN_Y.to_vec(),
                word_address(pool.token1).to_vec(),
            ),
        ])
        .await;
        let outcome = validate_pool(&rpc, &pool, 500, None).await;
        assert_eq!(outcome.state, ValidationState::Rejected);
        assert!(outcome
            .reason
            .as_deref()
            .unwrap()
            .contains("active id decode"));

        // TokenX response is empty.
        let (_server, rpc) = selector_mock_rpc(&[(
            TRADER_JOE_TOKEN_Y.to_vec(),
            word_address(pool.token1).to_vec(),
        )])
        .await;
        let outcome = validate_pool(&rpc, &pool, 500, None).await;
        assert_eq!(outcome.state, ValidationState::Rejected);
        assert!(outcome.reason.as_deref().unwrap().contains("tokenX decode"));
    }

    #[tokio::test]
    async fn pendle_validation_fails_closed_on_malformed_state() {
        let pt = address!("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
        let sy = address!("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb");
        let pool = DiscoveredPool::new(
            address!("1111111111111111111111111111111111111111"),
            pt,
            sy,
            10,
            DexType::Pendle,
            100,
        );

        // Correct SY but empty readState.
        let (_server, rpc) =
            selector_mock_rpc(&[(PENDLE_SY.to_vec(), word_address(sy).to_vec())]).await;
        let outcome = validate_pool(&rpc, &pool, 500, None).await;
        assert_eq!(outcome.state, ValidationState::Rejected);
        assert!(outcome
            .reason
            .as_deref()
            .unwrap()
            .contains("readState returned no data"));

        // SY points at a different token.
        let wrong = address!("9999999999999999999999999999999999999999");
        let (_server, rpc) = selector_mock_rpc(&[
            (PENDLE_SY.to_vec(), word_address(wrong).to_vec()),
            (PENDLE_READ_STATE.to_vec(), word(1)),
        ])
        .await;
        let outcome = validate_pool(&rpc, &pool, 500, None).await;
        assert_eq!(outcome.state, ValidationState::Rejected);
        assert!(outcome
            .reason
            .as_deref()
            .unwrap()
            .contains("SY token identity mismatch"));
    }

    #[tokio::test]
    async fn balancer_validation_verifies_pool_id_binding_and_balances() {
        let pool = balancer_pool();
        let response = encode_get_pool_tokens(&[pool.token0, pool.token1], &[1_000, 2_000]);
        let (_server, rpc) = balancer_mock_rpc(pool.address, response).await;
        let outcome = validate_pool(&rpc, &pool, 500, None).await;
        assert_eq!(
            outcome.state,
            ValidationState::Verified,
            "reason: {:?}",
            outcome.reason
        );
        let balance0 = outcome
            .metrics
            .iter()
            .find(|m| m.metric == "balance0")
            .unwrap();
        assert_eq!(balance0.value, Some(1_000.0));
        let balance1 = outcome
            .metrics
            .iter()
            .find(|m| m.metric == "balance1")
            .unwrap();
        assert_eq!(balance1.value, Some(2_000.0));
    }

    #[tokio::test]
    async fn balancer_validation_rejects_address_mismatch() {
        let pool = balancer_pool();
        let response = encode_get_pool_tokens(&[pool.token0, pool.token1], &[1_000, 2_000]);
        let (_server, rpc) = balancer_mock_rpc(
            address!("9999999999999999999999999999999999999999"),
            response,
        )
        .await;
        let outcome = validate_pool(&rpc, &pool, 500, None).await;
        assert_eq!(outcome.state, ValidationState::Rejected);
        assert!(outcome
            .reason
            .as_deref()
            .unwrap()
            .contains("registered to a different address"));
    }

    #[tokio::test]
    async fn balancer_validation_fails_closed_on_malformed_balances() {
        let pool = balancer_pool();
        // Truncated: the second balance word is missing.
        let mut response = encode_get_pool_tokens(&[pool.token0, pool.token1], &[1_000, 2_000]);
        response.truncate(response.len() - 32);
        let (_server, rpc) = balancer_mock_rpc(pool.address, response).await;
        let outcome = validate_pool(&rpc, &pool, 500, None).await;
        assert_eq!(outcome.state, ValidationState::Rejected);
        assert!(outcome
            .reason
            .as_deref()
            .unwrap()
            .contains("balance1 decode"));

        // Balance count does not match token count.
        let response = encode_get_pool_tokens(&[pool.token0, pool.token1], &[1_000]);
        let (_server, rpc) = balancer_mock_rpc(pool.address, response).await;
        let outcome = validate_pool(&rpc, &pool, 500, None).await;
        assert_eq!(outcome.state, ValidationState::Rejected);
        assert!(outcome
            .reason
            .as_deref()
            .unwrap()
            .contains("balance count does not match"));

        // Empty response: no invented zero reserves.
        let (_server, rpc) = balancer_mock_rpc(pool.address, Vec::new()).await;
        let outcome = validate_pool(&rpc, &pool, 500, None).await;
        assert_eq!(outcome.state, ValidationState::Rejected);
    }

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
        let metric = onchain_tvl_metric(&state, &prices, &tokens, 500, 0, 0).unwrap();
        assert_eq!(metric.metric, "tvl_usd_onchain");
        assert_eq!(metric.value, Some(40.0));
        assert!(metric
            .provenance
            .as_deref()
            .unwrap()
            .contains("defillama@101"));
    }

    #[test]
    fn stale_or_unknown_token_prices_suppress_onchain_tvl() {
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
        let fresh = HashMap::from([
            (
                pool.token0,
                TokenPrice {
                    usd: 2.0,
                    timestamp: 1_000,
                    source: "defillama",
                },
            ),
            (
                pool.token1,
                TokenPrice {
                    usd: 1.0,
                    timestamp: 1_000,
                    source: "defillama",
                },
            ),
        ]);
        // Within the age limit the metric is published.
        assert!(onchain_tvl_metric(&state, &fresh, &tokens, 500, 1_300, 600).is_some());
        // One stale price suppresses the whole metric.
        assert!(onchain_tvl_metric(&state, &fresh, &tokens, 500, 1_601, 600).is_none());
        // Unknown timestamps (0) are never treated as fresh.
        let unknown = HashMap::from([
            (
                pool.token0,
                TokenPrice {
                    usd: 2.0,
                    timestamp: 0,
                    source: "defillama",
                },
            ),
            (
                pool.token1,
                TokenPrice {
                    usd: 1.0,
                    timestamp: 1_000,
                    source: "defillama",
                },
            ),
        ]);
        assert!(onchain_tvl_metric(&state, &unknown, &tokens, 500, 1_300, 600).is_none());
        // Zero disables the freshness rule.
        assert!(onchain_tvl_metric(&state, &unknown, &tokens, 500, 9_999, 0).is_some());
    }

    #[test]
    fn quote_probes_cover_multiple_amounts_and_directions() {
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
        let amounts = [1_000u128, 1_000_000u128, 50_000_000u128];
        let mut probes = Vec::new();
        for amount in amounts {
            probes.extend(quote_probes_from_state(
                43114,
                &state,
                amount,
                500,
                Some("0xabc".to_string()),
                "amm_v2",
            ));
        }
        assert_eq!(probes.len(), amounts.len() * 2);
        for amount in amounts {
            let matching: Vec<_> = probes
                .iter()
                .filter(|probe| probe.amount_in == amount.to_string())
                .collect();
            assert_eq!(matching.len(), 2, "both directions for amount {amount}");
            assert_ne!(matching[0].direction, matching[1].direction);
        }
        // Distinct amounts produce distinct evidence rows, never overwrites.
        let unique: std::collections::HashSet<_> = probes
            .iter()
            .map(|probe| (probe.direction.clone(), probe.amount_in.clone()))
            .collect();
        assert_eq!(unique.len(), probes.len());
    }

    #[test]
    fn capabilities_are_probe_backed_not_family_whitelisted() {
        // A successful state read alone no longer claims quote/replay support.
        for family in [DexType::UniswapV2, DexType::UniswapV4, DexType::Curve] {
            let caps = state_capabilities(family, 500, true);
            for capability in ["quote_math", "swap_replay"] {
                assert_eq!(
                    caps.iter()
                        .find(|cap| cap.capability == capability)
                        .unwrap()
                        .state,
                    CapabilityState::Unknown,
                    "{capability} must wait for a per-pool probe"
                );
            }
        }

        // A pool whose validated state produces a quote and a replay round-trip
        // upgrades both capabilities.
        let pool = DiscoveredPool::new(
            address!("1111111111111111111111111111111111111111"),
            address!("2222222222222222222222222222222222222222"),
            address!("3333333333333333333333333333333333333333"),
            3000,
            DexType::UniswapV2,
            100,
        );
        let info: PoolInfo = pool.into();
        let live = PoolState::UniswapV2(UniswapV2PoolState {
            info: info.clone(),
            reserve0: 1_000_000_000_000,
            reserve1: 2_000_000_000_000,
        });
        let caps = probe_backed_capabilities(&live, 1_000_000, 500);
        for capability in ["quote_math", "swap_replay"] {
            assert_eq!(
                caps.iter()
                    .find(|cap| cap.capability == capability)
                    .unwrap()
                    .state,
                CapabilityState::Verified,
                "{capability} should be verified by the live state"
            );
        }

        // Zero reserves produce no quote and no replayable state.
        let drained = PoolState::UniswapV2(UniswapV2PoolState {
            info,
            reserve0: 0,
            reserve1: 0,
        });
        let caps = probe_backed_capabilities(&drained, 1_000_000, 500);
        for capability in ["quote_math", "swap_replay"] {
            assert_eq!(
                caps.iter()
                    .find(|cap| cap.capability == capability)
                    .unwrap()
                    .state,
                CapabilityState::Unknown,
                "{capability} must not be verified for a drained pool"
            );
        }
    }
}
