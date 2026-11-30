use crate::dex_type::DexType;
use crate::pool::math::FeeTier;
use alloy::primitives::{Address, U256};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::LazyLock;

/// Serde helpers for `Option<Arc<str>>` fields.
pub(crate) mod arc_str_opt {
    use serde::de::Deserializer;
    use serde::ser::Serializer;
    use std::sync::Arc;

    pub fn serialize<S: Serializer>(v: &Option<Arc<str>>, s: S) -> Result<S::Ok, S::Error> {
        <Option<&str> as serde::Serialize>::serialize(&v.as_deref(), s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Arc<str>>, D::Error> {
        <Option<String> as serde::Deserialize>::deserialize(d).map(|opt| opt.map(Arc::from))
    }
}

#[derive(Deserialize)]
struct TokenLists {
    fee_on_transfer: Vec<String>,
    rebase: Vec<String>,
}

static TOKEN_LISTS: LazyLock<TokenLists> = LazyLock::new(|| {
    // Bundled asset: invalid JSON is a build-time content bug, not runtime fallibility.
    #[allow(clippy::expect_used)]
    {
        serde_json::from_str(include_str!("../../../data/fot_tokens.json"))
            .expect("invalid fot_tokens.json")
    }
});

static FOT_TOKENS: LazyLock<HashSet<Address>> = LazyLock::new(|| {
    TOKEN_LISTS
        .fee_on_transfer
        .iter()
        .filter_map(|s| s.parse::<Address>().ok())
        .collect()
});

static REBASE_TOKENS: LazyLock<HashSet<Address>> = LazyLock::new(|| {
    TOKEN_LISTS
        .rebase
        .iter()
        .filter_map(|s| s.parse::<Address>().ok())
        .collect()
});

/// Returns true if the given token is a known fee-on-transfer token.
pub fn is_fee_on_transfer_token(token: &Address) -> bool {
    FOT_TOKENS.contains(token)
}

/// First address from the static rebase registry, for tests only.
#[cfg(test)]
pub(crate) fn test_rebase_token() -> Option<Address> {
    TOKEN_LISTS
        .rebase
        .iter()
        .filter_map(|s| s.parse::<Address>().ok())
        .next()
}

/// Returns true if the given token is a known rebase token.
pub fn is_rebase_token(token: &Address) -> bool {
    REBASE_TOKENS.contains(token)
}

/// Static pool information loaded from the discovery cache.
///
/// `PoolInfo` is deserialized from the discovery cache (SQLite) after
/// pools are discovered via on-chain `eth_getLogs` factory-event scanning.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PoolInfo {
    pub address: Address,
    pub token0: Address,
    pub token1: Address,
    pub fee: u32,
    pub name: Option<Arc<str>>,
    #[serde(rename = "type")]
    pub dex_type: DexType,
    #[serde(default)]
    pub tick_spacing: Option<u32>,
    #[serde(default)]
    pub creation_block: u64,
    /// Balancer V2 pool ID (bytes32), used to query vault for token balances.
    #[serde(default)]
    pub pool_id: Option<[u8; 32]>,
    /// Factory address that created this pool (fork-aware V2 storage slots).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub factory: Option<Address>,
    /// Whether the pool is a stable-swap pool (Solidly/Camelot).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_stable: Option<bool>,
    /// Whether either token in the pool is a fee-on-transfer token.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_fot: Option<bool>,
    /// Whether either token in the pool is a rebase token.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_rebase: Option<bool>,
    /// Full token list for multi-token pools (Curve 3+, Balancer 2-8, Pendle).
    /// `token0`/`token1` remain as primary pair for display; this provides the full set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub underlying_tokens: Option<Vec<Address>>,
    /// Balancer pool type from PoolRegistered event (0=Weighted, 1=Weighted2Tokens, 3=ComposableStable).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub balancer_pool_type: Option<u8>,
    /// Uniswap V4 hook contract address (derived from pool key).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hook_address: Option<Address>,
    /// Trader Joe LB bin step in basis points.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bin_step: Option<u32>,
    /// Pendle Finance market maturity timestamp (unix seconds).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub maturity_timestamp: Option<u64>,
    /// Human-readable DEX protocol name (e.g. "QuickSwap", "SushiSwap", "Velodrome").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dex_name: Option<Arc<str>>,
    /// Inference-rule version this row's `dex_type` was derived under. `None` =
    /// written before versioning existed (or family never inferred), so the
    /// registry loader re-derives from `dex_name` instead of trusting it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub derivation_version: Option<u32>,
    /// Token0 symbol (e.g. "WETH", "USDC").
    #[serde(default, skip_serializing_if = "Option::is_none", with = "arc_str_opt")]
    pub token0_symbol: Option<Arc<str>>,
    /// Token1 symbol (e.g. "WETH", "USDC").
    #[serde(default, skip_serializing_if = "Option::is_none", with = "arc_str_opt")]
    pub token1_symbol: Option<Arc<str>>,
    /// USD TVL from remote sources (subgraph / aggregator). `None` = unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tvl_usd: Option<f64>,
    /// Rolling 24h USD volume from remote sources.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub volume_usd_24h: Option<f64>,
    /// Rolling 30d USD volume from remote sources.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub volume_usd_30d: Option<f64>,
}

impl PoolInfo {
    /// Tick spacing for concentrated-liquidity pools, or the V3 default when unset.
    pub fn tick_spacing_or_default(&self) -> i32 {
        self.tick_spacing
            .unwrap_or(crate::pool::math::consts::DEFAULT_V3_TICK_SPACING as u32) as i32
    }
}

impl Default for PoolInfo {
    fn default() -> Self {
        PoolInfo {
            address: Address::ZERO,
            token0: Address::ZERO,
            token1: Address::ZERO,
            fee: 0,
            name: None,
            // Fail-closed: a default-constructed pool has no established family.
            dex_type: DexType::Unknown,
            tick_spacing: None,
            creation_block: 0,
            pool_id: None,
            factory: None,
            is_stable: None,
            is_fot: None,
            is_rebase: None,
            underlying_tokens: None,
            balancer_pool_type: None,
            hook_address: None,
            bin_step: None,
            maturity_timestamp: None,
            dex_name: None,
            derivation_version: None,
            token0_symbol: None,
            token1_symbol: None,
            tvl_usd: None,
            volume_usd_24h: None,
            volume_usd_30d: None,
        }
    }
}

impl PoolInfo {
    /// Canonical fee interpretation for this pool (unit derived from
    /// `dex_type`, see `FeeTier::from_raw`). All quoting math goes through
    /// this accessor instead of reading `fee`'s implied unit per match arm.
    pub fn fee_tier(&self) -> FeeTier {
        FeeTier::from_raw(self.dex_type, self.fee)
    }
}

/// Runtime state for a Uniswap V2 constant-product pool.
///
/// Tracks the two reserve balances that define the pool's invariant `x * y = k`.
/// Reserves are updated on every Swap or Sync event during block replay.
#[derive(Debug, Clone)]
pub struct UniswapV2PoolState {
    pub info: PoolInfo,
    pub reserve0: u128,
    pub reserve1: u128,
}

/// Runtime state for a Uniswap V3 concentrated-liquidity pool.
///
/// Tracks sqrt price, current tick, global liquidity, and per-tick liquidity
/// deltas. The `ticks` map is updated on Mint/Burn events and consulted
/// during V3 swap quoting (`v3_quote.rs`).
#[derive(Debug, Clone)]
pub struct UniswapV3PoolState {
    pub info: PoolInfo,
    pub sqrt_price_x96: U256,
    pub tick: i32,
    pub liquidity: u128,
    /// Ticks with position liquidity (tick_idx → net_liquidity_delta from all positions)
    pub ticks: std::collections::BTreeMap<i32, i128>,
    /// Cumulative fee growth per unit of liquidity for token0 (Q128 format).
    /// Updated on each Swap event: feeGrowthGlobal0 += fee_amount0 * 2^128 / liquidity
    pub fee_growth_global_0_x128: U256,
    /// Cumulative fee growth per unit of liquidity for token1 (Q128 format).
    pub fee_growth_global_1_x128: U256,
}

impl UniswapV3PoolState {
    pub fn new(info: PoolInfo) -> Self {
        UniswapV3PoolState {
            info,
            sqrt_price_x96: U256::ZERO,
            tick: 0,
            liquidity: 0,
            ticks: std::collections::BTreeMap::new(),
            fee_growth_global_0_x128: U256::ZERO,
            fee_growth_global_1_x128: U256::ZERO,
        }
    }
}

/// Uniswap V4 uses the same concentrated-liquidity state as V3.
pub type UniswapV4PoolState = UniswapV3PoolState;

/// Pancake Infinity CL pools share the same concentrated-liquidity state as V3/V4.
pub type PancakeInfinityPoolState = UniswapV3PoolState;

/// Runtime state for a Trader Joe V2 LB (Liquidity Book) pool.
///
/// LB pools use discrete bins with a configurable bin step.
/// Each bin holds a single asset (tokenX or tokenY), and the active bin
/// holds both. State is initialized via `getActiveId` and `getBin(activeId)`.
#[derive(Debug, Clone)]
pub struct TraderJoeLBPoolState {
    pub info: PoolInfo,
    /// Current active bin ID.
    pub active_id: u32,
    /// Bin step in basis points.
    pub bin_step: u32,
    /// Reserve of tokenX in the active bin.
    pub reserve_x: u128,
    /// Reserve of tokenY in the active bin.
    pub reserve_y: u128,
}

impl TraderJoeLBPoolState {
    pub fn new(info: PoolInfo, active_id: u32, bin_step: u32) -> Self {
        TraderJoeLBPoolState {
            info,
            active_id,
            bin_step,
            reserve_x: 0,
            reserve_y: 0,
        }
    }
}

/// Runtime state for a Pendle Finance AMM market.
///
/// Pendle uses a modified logistic UAMM for PT/SY yield trading.
/// State is initialized via `readState(address)` on the market contract,
/// which returns totalPt, totalSy, totalLp, reserve, effectiveFeeRate.
#[derive(Debug, Clone)]
pub struct PendlePoolState {
    pub info: PoolInfo,
    /// Address of the PT (Principal Token) for this market.
    pub pt_address: Address,
    /// Address of the SY (Standardized Yield) token for this market.
    pub sy_address: Address,
    /// Total PT tokens in the AMM reserve.
    pub total_pt: u128,
    /// Total SY tokens in the AMM reserve.
    pub total_sy: u128,
}

impl PendlePoolState {
    pub fn new(info: PoolInfo) -> Self {
        PendlePoolState {
            info,
            pt_address: Address::ZERO,
            sy_address: Address::ZERO,
            total_pt: 0,
            total_sy: 0,
        }
    }
}

/// Curve pool variant — determines which quoting formula to use.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, strum::Display)]
pub enum CurvePoolVariant {
    #[default]
    /// Standard StableSwap (Plain or Lending pools).
    Plain,
    /// Metapool — wraps a base pool LP token; needs base-pool nesting for quotes.
    Meta,
    /// CryptoSwap V2 (Tricrypto, Two-Asset, etc.) — uses gamma, price_scale, dynamic fee.
    Crypto,
    /// Catch-all for unsupported variants.
    Other,
}

/// Runtime state for a Curve pool (stable-swap / crypto).
#[derive(Debug, Clone)]
pub struct CurvePoolState {
    pub info: PoolInfo,
    pub balances: Vec<u128>,
    pub token_index: HashMap<Address, usize>,
    /// Amplification coefficient (A). Defaults to 100 if unknown.
    pub a_coeff: u128,
    /// Pool variant — determines which quoting formula to use.
    pub pool_variant: CurvePoolVariant,
    /// Gamma parameter for CryptoSwap V2 pools (price-invariant-convergence).
    pub gamma: Option<u128>,
    /// Price scale for CryptoSwap V2 pools (one per non-first token).
    pub price_scale: Vec<u128>,
    /// Base pool address for metapools (None for plain/crypto pools).
    pub base_pool: Option<Address>,
}

/// Balancer pool variant — determines which quoting formula to use.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, strum::Display)]
pub enum BalancerPoolVariant {
    #[default]
    Weighted,
    Stable,
    /// Composable Stable (same math as Stable, but with BPT in token list and scaling factors).
    ComposableStable,
    /// Catch-all for unsupported variants (Gyro, LBP, Managed, etc.).
    Other,
}

/// Runtime state for a Balancer V2 weighted/stable pool.
#[derive(Debug, Clone)]
pub struct BalancerPoolState {
    pub info: PoolInfo,
    pub balances: Vec<u128>,
    pub token_index: HashMap<Address, usize>,
    pub pool_id: Option<[u8; 32]>,
    /// Weights for each token (same order as balances, basis points = 1e18).
    /// If empty, equal weights are assumed.
    pub weights: Vec<u128>,
    /// Pool variant — determines which quoting formula to use.
    pub pool_variant: BalancerPoolVariant,
    /// Amplification parameter for Stable pools (None for Weighted pools).
    pub amplification: Option<u128>,
    /// Scaling factors for each token (Composable Stable / Boosted pools).
    pub scaling_factors: Vec<u128>,
    /// Index of the pool's own BPT token in the token list (None for non-composable).
    pub bpt_index: Option<usize>,
    /// Rate provider addresses for each token (same order as balances).
    /// Used by strategy 7.7 (Balancer rate provider staleness).
    pub rate_providers: Vec<Option<Address>>,
    /// Last `TokenRateCacheUpdated` value per token index (evidence for the
    /// staleness tag; quoting keeps using `scaling_factors`).
    pub rate_cache: Vec<Option<RateCacheEntry>>,
}

/// Last cached Balancer token rate observed from a `TokenRateCacheUpdated` log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RateCacheEntry {
    pub rate_wad: u128,
    pub block: u64,
}

/// Runtime state for a Fluid DEX pool (Instadapp unified liquidity).
///
/// Reserves live in the shared Liquidity layer (BigMath-encoded), not in the
/// pool contract, so full state reconstruction needs `eth_call` reads (Q13).
/// From swap logs alone we track the last observed swap direction and amounts
/// (`Swap(bool swap0to1, uint256 amountIn, uint256 amountOut, address to)`),
/// which is enough for flow visibility but not for quoting.
#[derive(Debug, Clone)]
pub struct FluidPoolState {
    pub info: PoolInfo,
    /// Direction of the last observed swap: true = token0 → token1.
    pub last_swap0to1: bool,
    /// Amount in (token sold into the pool) of the last observed swap.
    pub last_amount_in: u128,
    /// Amount out (token paid by the pool) of the last observed swap.
    pub last_amount_out: u128,
}

impl FluidPoolState {
    pub fn new(info: PoolInfo) -> Self {
        FluidPoolState {
            info,
            last_swap0to1: false,
            last_amount_in: 0,
            last_amount_out: 0,
        }
    }
}

/// Runtime state for a Metric V2 pool (oracle-anchored tick/bin AMM).
///
/// Bin bounds derive from a per-pool `IPriceProvider` oracle mid-price stored
/// as Q64.64 — not reproducible from swap logs alone. We track the
/// last observed tick / active-bin position from the custom Swap event for
/// state visibility; quoting stays disabled until the oracle ABI is verified.
#[derive(Debug, Clone)]
pub struct MetricPoolState {
    pub info: PoolInfo,
    /// Last observed active tick from the pool's Swap event.
    pub tick: i16,
    /// Last observed position within the active bin (uint104 from the event).
    pub position_in_bin: u128,
}

impl MetricPoolState {
    pub fn new(info: PoolInfo) -> Self {
        MetricPoolState {
            info,
            tick: 0,
            position_in_bin: 0,
        }
    }
}

/// Runtime state for any tracked pool.
///
/// Enum variants correspond to supported DEX types.
/// Each variant wraps the type-specific state struct defined above.
#[derive(Debug, Clone)]
pub enum PoolState {
    UniswapV2(UniswapV2PoolState),
    UniswapV3(UniswapV3PoolState),
    UniswapV4(UniswapV4PoolState),
    /// Pancake Infinity centralized-liquidity pools (singleton CLPoolManager on
    /// BSC). Same concentrated-liquidity state model as V3/V4.
    PancakeInfinity(PancakeInfinityPoolState),
    Curve(CurvePoolState),
    Balancer(BalancerPoolState),
    /// DODO pools (passive discovery only — no MEV detection support)
    TraderJoeLB(TraderJoeLBPoolState),
    /// Pendle Finance AMM markets (PT/SY yield trading)
    Pendle(PendlePoolState),
    /// Metric V2 pools (oracle-anchored tick/bin AMM)
    Metric(MetricPoolState),
    /// Fluid DEX pools (unified-liquidity; log-only flow tracking)
    Fluid(FluidPoolState),
}

impl PoolState {
    pub fn from_info(info: PoolInfo) -> Option<Self> {
        match info.dex_type {
            DexType::UniswapV2 => Some(Self::UniswapV2(UniswapV2PoolState {
                info,
                reserve0: 0,
                reserve1: 0,
            })),
            DexType::UniswapV3 => Some(Self::UniswapV3(UniswapV3PoolState::new(info))),
            DexType::UniswapV4 => Some(Self::UniswapV4(UniswapV4PoolState::new(info))),
            DexType::PancakeInfinity => {
                Some(Self::PancakeInfinity(PancakeInfinityPoolState::new(info)))
            }
            DexType::Curve => Some(Self::Curve(CurvePoolState {
                info,
                balances: Vec::new(),
                token_index: HashMap::new(),
                a_coeff: 100,
                pool_variant: CurvePoolVariant::Plain,
                gamma: None,
                price_scale: Vec::new(),
                base_pool: None,
            })),
            DexType::Balancer => Some(Self::Balancer(BalancerPoolState {
                pool_id: info.pool_id,
                info,
                balances: Vec::new(),
                token_index: HashMap::new(),
                weights: Vec::new(),
                pool_variant: BalancerPoolVariant::Weighted,
                amplification: None,
                scaling_factors: Vec::new(),
                bpt_index: None,
                rate_providers: Vec::new(),
                rate_cache: Vec::new(),
            })),
            DexType::TraderJoeLB => {
                let bin_step = info.bin_step.unwrap_or(0);
                Some(Self::TraderJoeLB(TraderJoeLBPoolState::new(
                    info, 0, bin_step,
                )))
            }
            DexType::Pendle => {
                let pt_address = info.token0;
                let sy_address = info.token1;
                let mut state = PendlePoolState::new(info);
                state.pt_address = pt_address;
                state.sy_address = sy_address;
                Some(Self::Pendle(state))
            }
            DexType::Solidly | DexType::Camelot if info.is_stable == Some(true) => {
                let a_coeff = if info.dex_type == DexType::Solidly {
                    200
                } else {
                    100
                };
                let token_index = HashMap::from([(info.token0, 0), (info.token1, 1)]);
                Some(Self::Curve(CurvePoolState {
                    info,
                    balances: vec![0, 0],
                    token_index,
                    a_coeff,
                    pool_variant: CurvePoolVariant::Plain,
                    gamma: None,
                    price_scale: Vec::new(),
                    base_pool: None,
                }))
            }
            DexType::Solidly | DexType::Camelot => Some(Self::UniswapV2(UniswapV2PoolState {
                info,
                reserve0: 0,
                reserve1: 0,
            })),
            DexType::Metric => Some(Self::Metric(MetricPoolState::new(info))),
            DexType::Fluid => Some(Self::Fluid(FluidPoolState::new(info))),
            DexType::Unknown => None,
        }
    }

    pub fn address(&self) -> Address {
        match self {
            PoolState::UniswapV2(s) => s.info.address,
            PoolState::UniswapV3(s) => s.info.address,
            PoolState::UniswapV4(s) => s.info.address,
            PoolState::PancakeInfinity(s) => s.info.address,
            PoolState::Curve(s) => s.info.address,
            PoolState::Balancer(s) => s.info.address,
            PoolState::TraderJoeLB(s) => s.info.address,
            PoolState::Pendle(s) => s.info.address,
            PoolState::Metric(s) => s.info.address,
            PoolState::Fluid(s) => s.info.address,
        }
    }

    pub fn info(&self) -> &PoolInfo {
        match self {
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
        }
    }

    pub fn info_mut(&mut self) -> &mut PoolInfo {
        match self {
            PoolState::UniswapV2(s) => &mut s.info,
            PoolState::UniswapV3(s) => &mut s.info,
            PoolState::UniswapV4(s) => &mut s.info,
            PoolState::PancakeInfinity(s) => &mut s.info,
            PoolState::Curve(s) => &mut s.info,
            PoolState::Balancer(s) => &mut s.info,
            PoolState::TraderJoeLB(s) => &mut s.info,
            PoolState::Pendle(s) => &mut s.info,
            PoolState::Metric(s) => &mut s.info,
            PoolState::Fluid(s) => &mut s.info,
        }
    }

    pub fn dex_label(&self) -> String {
        self.info().dex_type.to_string()
    }

    /// Estimated gas cost for a single swap on this pool type.
    /// Empirical benchmarks:
    /// - V2 swap: ~80k (Uniswap V2 swap)
    /// - V3 swap (base, few tick crossings): ~120k average (use `estimate_v3_swap_gas` for per-direction estimate)
    /// - Curve swap: ~100k
    /// - Balancer swap: ~100k
    pub fn gas_estimate(&self) -> u64 {
        use crate::pool::math::consts::{DEFAULT_POOL_GAS, STABLE_POOL_GAS, V3_POOL_GAS};
        match self {
            PoolState::UniswapV2(_) => DEFAULT_POOL_GAS,
            PoolState::UniswapV3(_) => V3_POOL_GAS,
            PoolState::UniswapV4(_) => V3_POOL_GAS,
            PoolState::PancakeInfinity(_) => V3_POOL_GAS,
            PoolState::Curve(_) => STABLE_POOL_GAS,
            PoolState::Balancer(_) => STABLE_POOL_GAS,
            PoolState::TraderJoeLB(_) => STABLE_POOL_GAS,
            PoolState::Pendle(_) => STABLE_POOL_GAS,
            PoolState::Metric(_) => V3_POOL_GAS,
            PoolState::Fluid(_) => DEFAULT_POOL_GAS,
        }
    }

    pub fn is_unhealthy(&self) -> bool {
        match self {
            PoolState::UniswapV2(s) => s.reserve0 == 0 && s.reserve1 == 0,
            PoolState::UniswapV3(s) => s.sqrt_price_x96.is_zero(),
            PoolState::UniswapV4(s) => s.sqrt_price_x96.is_zero(),
            PoolState::PancakeInfinity(s) => s.sqrt_price_x96.is_zero(),
            PoolState::Balancer(s) => s.balances.iter().all(|&b| b == 0),
            PoolState::Curve(s) => s.balances.iter().all(|&b| b == 0),
            PoolState::TraderJoeLB(s) => s.reserve_x == 0 && s.reserve_y == 0,
            PoolState::Pendle(s) => s.total_pt == 0 && s.total_sy == 0,
            PoolState::Metric(_) | PoolState::Fluid(_) => false,
        }
    }

    pub fn tokens(&self) -> Vec<Address> {
        match self {
            PoolState::UniswapV2(s) => vec![s.info.token0, s.info.token1],
            PoolState::UniswapV3(s) => vec![s.info.token0, s.info.token1],
            PoolState::UniswapV4(s) => vec![s.info.token0, s.info.token1],
            PoolState::PancakeInfinity(s) => vec![s.info.token0, s.info.token1],
            PoolState::Balancer(s) => s.info.underlying_tokens.clone().unwrap_or_default(),
            PoolState::Curve(s) => s.info.underlying_tokens.clone().unwrap_or_default(),
            PoolState::TraderJoeLB(s) => vec![s.info.token0, s.info.token1],
            PoolState::Pendle(s) => vec![s.info.token0, s.info.token1],
            PoolState::Metric(s) => vec![s.info.token0, s.info.token1],
            PoolState::Fluid(s) => vec![s.info.token0, s.info.token1],
        }
    }
}

/// Estimate calldata gas cost for a transaction involving `pool_count` pool addresses.
/// Base tx cost: 21,000 gas. Each warm address read in calldata: ~2,800 gas.
/// (Include calldata cost in per-opportunity gas estimation.)
pub fn calldata_gas_estimate(pool_count: usize) -> u64 {
    21_000 + (pool_count as u64) * 2_800
}
