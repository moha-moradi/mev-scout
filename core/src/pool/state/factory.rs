use std::collections::HashMap;
use std::sync::Arc;

use alloy::primitives::{Address, Bytes, U256};
use futures::future::{join3, join_all};
use tokio::sync::Semaphore;

use crate::cache::SqliteStore;
use crate::dex_type::DexType;
use crate::pool::math::consts::{
    BALANCER_FEE_ETHER_DIVISOR, BPS_DENOMINATOR, MAX_V2_RESERVE_RATIO,
};
use crate::pool::selectors::{
    CURVE_A, CURVE_BALANCES_I128, CURVE_BALANCES_U256, CURVE_BASE_POOL, CURVE_COINS_I128,
    CURVE_COINS_U256, CURVE_FEE, CURVE_GAMMA, CURVE_GET_A, CURVE_PRICE_SCALE, FEE,
    GET_AMPLIFICATION_PARAMETER, GET_NORMALIZED_WEIGHTS, GET_POOL_TOKENS, GET_RATE_PROVIDER,
    GET_RESERVES, GET_SCALING_FACTORS, GET_SWAP_FEE_PERCENTAGE, INF_CL_LIQUIDITY, INF_CL_SLOT0,
    LB_GET_ACTIVE_ID, LB_GET_BIN, LB_GET_BIN_STEP, PENDLE_READ_STATE, PENDLE_READ_TOKENS,
    PENDLE_SY, TICK_SPACING, TOKEN0, TOKEN1, V3_LIQUIDITY, V3_SLOT0, V3_TICKS, V3_TICK_BITMAP,
};
use crate::pool::state::manager::PoolManager;
use crate::pool::state::pool_types::{
    BalancerPoolState, BalancerPoolVariant, CurvePoolState, CurvePoolVariant,
    PancakeInfinityPoolState, PendlePoolState, PoolInfo, PoolState, TraderJoeLBPoolState,
    UniswapV2PoolState, UniswapV3PoolState, UniswapV4PoolState,
};
use crate::rpc::{BlockRef, RpcClient};
use crate::utils::{abi_decode_address, abi_word_i32, abi_word_u32, u128_from_be_bytes};
/// Snapshot of pool metadata captured before spawning refresh tasks.
#[derive(Clone, Copy)]
struct PoolMeta {
    address: Address,
    dex_type: DexType,
    pool_id: Option<[u8; 32]>,
    tick_spacing: i32,
    factory: Option<Address>,
    needs_init: bool,
    balancer_pool_type: Option<u8>,
}

struct FetchCtx<'a> {
    rpc: &'a RpcClient,
    vault: Option<Address>,
    br: BlockRef,
    cache: Option<&'a SqliteStore>,
    pre_fetched_tokens: Option<Vec<Address>>,
}

impl PoolMeta {
    /// Default snapshot with the common `needs_init` case and empty metadata;
    /// construction sites override the fields they carry.
    fn defaults() -> Self {
        PoolMeta {
            address: Address::ZERO,
            dex_type: DexType::UniswapV2,
            pool_id: None,
            tick_spacing: 0,
            factory: None,
            needs_init: true,
            balancer_pool_type: None,
        }
    }

    fn from_state(addr: Address, ps: Option<&PoolState>) -> Self {
        let Some(ps) = ps else {
            return PoolMeta {
                address: addr,
                ..PoolMeta::defaults()
            };
        };
        match ps {
            PoolState::UniswapV2(s) => PoolMeta {
                address: addr,
                dex_type: DexType::UniswapV2,
                factory: s.info.factory,
                ..PoolMeta::defaults()
            },
            PoolState::UniswapV3(state) => PoolMeta {
                address: addr,
                dex_type: DexType::UniswapV3,
                tick_spacing: state.info.tick_spacing_or_default(),
                ..PoolMeta::defaults()
            },
            PoolState::UniswapV4(state) => PoolMeta {
                address: addr,
                dex_type: DexType::UniswapV4,
                pool_id: state.info.pool_id,
                factory: state.info.factory,
                tick_spacing: state.info.tick_spacing_or_default(),
                ..PoolMeta::defaults()
            },
            PoolState::PancakeInfinity(state) => PoolMeta {
                address: addr,
                dex_type: DexType::PancakeInfinity,
                pool_id: state.info.pool_id,
                tick_spacing: state.info.tick_spacing_or_default(),
                factory: state.info.factory,
                ..PoolMeta::defaults()
            },
            PoolState::Curve(s)
                if s.info.dex_type == DexType::Solidly || s.info.dex_type == DexType::Camelot =>
            {
                PoolMeta {
                    address: addr,
                    dex_type: s.info.dex_type,
                    factory: s.info.factory,
                    ..PoolMeta::defaults()
                }
            }
            PoolState::Curve(_) => PoolMeta {
                address: addr,
                dex_type: DexType::Curve,
                ..PoolMeta::defaults()
            },
            PoolState::Balancer(b) => PoolMeta {
                address: addr,
                dex_type: DexType::Balancer,
                pool_id: b.pool_id.or(b.info.pool_id),
                factory: b.info.factory,
                balancer_pool_type: b.info.balancer_pool_type,
                ..PoolMeta::defaults()
            },
            PoolState::TraderJoeLB(s) => PoolMeta {
                address: addr,
                dex_type: DexType::TraderJoeLB,
                factory: s.info.factory,
                ..PoolMeta::defaults()
            },
            PoolState::Pendle(s) => PoolMeta {
                address: addr,
                dex_type: DexType::Pendle,
                factory: s.info.factory,
                ..PoolMeta::defaults()
            },
            PoolState::Metric(s) => PoolMeta {
                address: addr,
                dex_type: DexType::Metric,
                factory: s.info.factory,
                needs_init: false,
                ..PoolMeta::defaults()
            },
            PoolState::Fluid(s) => PoolMeta {
                address: addr,
                dex_type: DexType::Fluid,
                factory: s.info.factory,
                needs_init: false,
                ..PoolMeta::defaults()
            },
        }
    }
}
pub struct BalancerInit {
    pub pool_id: [u8; 32],
    pub tokens: Vec<Address>,
    pub balances: Vec<u128>,
    pub weights: Vec<u128>,
    pub fee_bps: u32,
    pub variant: BalancerPoolVariant,
    pub amplification: Option<u128>,
    pub scaling_factors: Vec<u128>,
    pub bpt_index: Option<usize>,
    pub rate_providers: Vec<Option<Address>>,
}

pub struct CurveInit {
    pub tokens: Vec<Address>,
    pub balances: Vec<u128>,
    pub a_coeff: u128,
    pub fee_bps: u32,
    pub variant: CurvePoolVariant,
    pub gamma: Option<u128>,
    pub price_scale: Vec<u128>,
    pub base_pool: Option<Address>,
}

pub enum PoolInitResult {
    V2Reserves {
        reserve0: u128,
        reserve1: u128,
    },
    V3State {
        sqrt_price_x96: U256,
        tick: i32,
        liquidity: u128,
        initialized_ticks: std::collections::BTreeMap<i32, i128>,
    },
    /// V4 uses the same state structure as V3.
    V4State {
        sqrt_price_x96: U256,
        tick: i32,
        liquidity: u128,
        initialized_ticks: std::collections::BTreeMap<i32, i128>,
    },
    BalancerState(BalancerInit),
    CurveState(CurveInit),
    LBState {
        active_id: u32,
        bin_step: u32,
        reserve_x: u128,
        reserve_y: u128,
    },
    PendleState {
        total_pt: u128,
        total_sy: u128,
        sy_address: Address,
    },
}

trait ConcentratedPoolState {
    fn set_concentrated_state(
        &mut self,
        sqrt: U256,
        tick: i32,
        liq: u128,
        ticks: std::collections::BTreeMap<i32, i128>,
    );
}

impl ConcentratedPoolState for UniswapV3PoolState {
    fn set_concentrated_state(
        &mut self,
        sqrt: U256,
        tick: i32,
        liq: u128,
        ticks: std::collections::BTreeMap<i32, i128>,
    ) {
        self.sqrt_price_x96 = sqrt;
        self.tick = tick;
        self.liquidity = liq;
        self.ticks = ticks;
    }
}

impl PoolManager {
    pub async fn init_from_rpc(
        &mut self,
        rpc: &RpcClient,
        block_num: u64,
        cache: Option<&SqliteStore>,
    ) {
        let br: BlockRef = if self.use_latest {
            BlockRef::Latest
        } else {
            BlockRef::Number(block_num)
        };

        // ── Metadata repair ──
        // Remote-sourced pools (GeckoTerminal / DexScreener) carry fee=0,
        // tick_spacing=None and sometimes zero token addresses. Quoting with
        // such metadata silently produces wrong prices, so repair from chain
        // first and drop pools that stay unresolved.
        self.repair_pool_metadata(rpc, br).await;

        let pool_addrs: Vec<Address> = self.pools.keys().copied().collect();
        let max_concurrent = self.concurrency_limit as usize;
        let cap = pool_addrs.len().clamp(1, max_concurrent);
        let semaphore = Arc::new(Semaphore::new(cap));

        // Snapshot pool metadata before spawning tasks
        let vault = self.balancer_vault;
        let pool_meta: Vec<PoolMeta> = pool_addrs
            .iter()
            .map(|addr| PoolMeta::from_state(*addr, self.pools.get(addr)))
            .collect();

        let tasks: Vec<_> = pool_meta
            .iter()
            .filter(|m| m.needs_init)
            .map(|meta| {
                let rpc = rpc.clone();
                let sem = Arc::clone(&semaphore);
                let meta = *meta;
                let pre_fetched = self.pools.get(&meta.address).and_then(|ps| match ps {
                    PoolState::Curve(s) => s.info.underlying_tokens.clone(),
                    PoolState::Balancer(s) => s.info.underlying_tokens.clone(),
                    _ => None,
                });
                async move {
                    match sem.acquire_owned().await {
                        Ok(_permit) => {}
                        Err(e) => {
                            tracing::warn!("pool-state semaphore closed; running unbounded: {e}");
                        }
                    }
                    let ctx = FetchCtx {
                        rpc: &rpc,
                        vault,
                        br,
                        cache,
                        pre_fetched_tokens: pre_fetched,
                    };
                    (meta.address, Self::fetch_pool_state(&meta, &ctx).await)
                }
            })
            .collect();

        let results = join_all(tasks).await;

        for (addr, result) in results {
            self.apply_init_result(addr, result, rpc, br).await;
        }

        // Remove unhealthy pools (zero reserves / zero sqrtPrice / empty ticks).
        // This replaces the separate `health_check_pools` call for pools already in state,
        // avoiding duplicate RPC calls at different blocks.
        let removed_count = self.remove_unhealthy_pools();
        self.rebuild_token_index();

        if removed_count > 0 {
            tracing::info!(
                "Removed {} unhealthy pools during init ({} remaining)",
                removed_count,
                self.pools.len()
            );
        }
    }

    /// Repair missing pool metadata (tokens / fee / tickSpacing / binStep) via eth_call.
    ///
    /// Remote-sourced pools (aggregators) often carry `fee = 0`,
    /// `tick_spacing = None`, or zero token addresses. Quoting with such
    /// metadata silently produces wrong prices (e.g. fee-free V3 swaps), so
    /// this phase fills the gaps from chain state before the per-DEX init
    /// runs. Pools whose token pair remains unresolved afterwards are dropped
    /// rather than quoted incorrectly.
    async fn repair_pool_metadata(&mut self, rpc: &RpcClient, br: BlockRef) {
        struct RepairJob {
            addr: Address,
            dex_type: DexType,
            pendle_tokens: bool,
            tokens: bool,
            fee: bool,
            tick_spacing: bool,
            bin_step: bool,
        }

        let mut jobs: Vec<RepairJob> = Vec::new();
        for (addr, ps) in &self.pools {
            let info = ps.info();
            let dt = info.dex_type;
            // Curve/Balancer resolve their own tokens + fees during init.
            if matches!(ps, PoolState::Balancer(_))
                || (matches!(ps, PoolState::Curve(_)) && dt == DexType::Curve)
            {
                continue;
            }
            let pendle_tokens =
                dt == DexType::Pendle && (info.token0.is_zero() || info.token1.is_zero());
            let tokens = dt != DexType::Pendle && (info.token0.is_zero() || info.token1.is_zero());
            let fee = matches!(dt, DexType::UniswapV3 | DexType::UniswapV4) && info.fee == 0;
            let tick_spacing = matches!(dt, DexType::UniswapV3 | DexType::UniswapV4)
                && info.tick_spacing.is_none();
            let bin_step = dt == DexType::TraderJoeLB && info.bin_step.is_none();
            if pendle_tokens || tokens || fee || tick_spacing || bin_step {
                jobs.push(RepairJob {
                    addr: *addr,
                    dex_type: dt,
                    pendle_tokens,
                    tokens,
                    fee,
                    tick_spacing,
                    bin_step,
                });
            }
        }
        if jobs.is_empty() {
            return;
        }
        tracing::info!(
            "Metadata repair: {} pool(s) missing tokens/fee/tickSpacing — fetching from chain",
            jobs.len()
        );

        let semaphore = Arc::new(Semaphore::new(self.concurrency_limit as usize));
        let tasks = jobs.into_iter().map(|job| {
            let rpc = rpc.clone();
            let sem = Arc::clone(&semaphore);
            async move {
                match sem.acquire_owned().await {
                    Ok(_permit) => {}
                    Err(e) => {
                        tracing::warn!("pool-state semaphore closed; running unbounded: {e}");
                    }
                }
                let mut t0 = None;
                let mut t1 = None;
                let mut fee = None;
                let mut ts = None;
                let mut bin_step = None;
                if job.pendle_tokens {
                    // readTokens returns (SY, PT, YT); convention here: token0=PT, token1=SY
                    if let Ok(res) =
                        Self::call_once(&rpc, job.addr, PENDLE_READ_TOKENS.clone(), br).await
                    {
                        if res.len() >= 96 {
                            t1 = abi_decode_address(&res, 0);
                            t0 = abi_decode_address(&res, 32);
                        }
                    }
                } else if job.tokens {
                    t0 = Self::call_once(&rpc, job.addr, TOKEN0.clone(), br)
                        .await
                        .ok()
                        .and_then(|b| abi_decode_address(&b, 0));
                    t1 = Self::call_once(&rpc, job.addr, TOKEN1.clone(), br)
                        .await
                        .ok()
                        .and_then(|b| abi_decode_address(&b, 0));
                }
                if job.fee {
                    fee = Self::call_once(&rpc, job.addr, FEE.clone(), br)
                        .await
                        .ok()
                        .and_then(|b| abi_word_u32(&b, 0));
                }
                if job.tick_spacing {
                    ts = Self::call_once(&rpc, job.addr, TICK_SPACING.clone(), br)
                        .await
                        .ok()
                        .and_then(|b| abi_word_i32(&b, 0));
                }
                if job.bin_step {
                    bin_step = Self::call_once(&rpc, job.addr, LB_GET_BIN_STEP.clone(), br)
                        .await
                        .ok()
                        .and_then(|b| abi_word_u32(&b, 0));
                }
                (job.addr, job.dex_type, t0, t1, fee, ts, bin_step)
            }
        });
        let results = join_all(tasks).await;

        // Apply repairs; drop pools that stay unquotable.
        let mut repaired = 0usize;
        let mut dropped: Vec<Address> = Vec::new();
        for (addr, dt, t0, t1, fee, ts, bin_step) in results {
            let Some(ps) = self.pools.get_mut(&addr) else {
                continue;
            };
            let info = ps.info_mut();
            let mut changed = false;
            if let Some(v) = t0 {
                if info.token0.is_zero() {
                    info.token0 = v;
                    changed = true;
                }
            }
            if let Some(v) = t1 {
                if info.token1.is_zero() {
                    info.token1 = v;
                    changed = true;
                }
            }
            if let Some(v) = fee {
                if info.fee == 0 {
                    info.fee = v;
                    changed = true;
                }
            }
            if let Some(v) = ts {
                if info.tick_spacing.is_none() {
                    info.tick_spacing = Some(v as u32);
                    changed = true;
                }
            }
            if let Some(v) = bin_step {
                if info.bin_step.is_none() {
                    info.bin_step = Some(v);
                    changed = true;
                }
            }
            let still_unresolved = dt != DexType::Curve
                && dt != DexType::Balancer
                && (info.token0.is_zero() || info.token1.is_zero());
            if changed {
                repaired += 1;
            }
            if still_unresolved {
                dropped.push(addr);
            }
        }
        for addr in &dropped {
            self.pools.remove(addr);
        }
        if repaired > 0 {
            tracing::info!("Metadata repair: patched {} pool(s)", repaired);
        }
        if !dropped.is_empty() {
            tracing::warn!(
                "Metadata repair: dropped {} pool(s) with unresolvable token pairs",
                dropped.len()
            );
        }
    }

    /// Apply concentrated liquidity pool state (shared by V3/V4 init arms).
    fn process_concentrated_result<T: ConcentratedPoolState>(
        state: &mut T,
        sqrt: U256,
        tick: i32,
        liq: u128,
        ticks: std::collections::BTreeMap<i32, i128>,
        label: &str,
        addr: Address,
    ) {
        let tick_count = ticks.len();
        state.set_concentrated_state(sqrt, tick, liq, ticks);
        if tick_count == 0 {
            tracing::warn!("{} pool {} initialized with empty tick map", label, addr);
        } else {
            tracing::debug!(
                "{} pool {} initialized with {} ticks",
                label,
                addr,
                tick_count
            );
        }
        if sqrt.is_zero() {
            tracing::warn!("{} pool {} initialized with zero sqrt price", label, addr);
        }
    }

    async fn apply_init_result(
        &mut self,
        addr: Address,
        result: Option<PoolInitResult>,
        rpc: &RpcClient,
        br: BlockRef,
    ) {
        match result {
            Some(PoolInitResult::V2Reserves {
                reserve0: r0,
                reserve1: r1,
            }) => self.apply_v2_reserves(addr, r0, r1),
            Some(PoolInitResult::V3State {
                sqrt_price_x96: sqrt,
                tick,
                liquidity: liq,
                initialized_ticks,
            }) => {
                if let Some(PoolState::UniswapV3(state)) = self.pools.get_mut(&addr) {
                    Self::process_concentrated_result(
                        state,
                        sqrt,
                        tick,
                        liq,
                        initialized_ticks,
                        "V3",
                        addr,
                    );
                }
            }
            Some(PoolInitResult::V4State {
                sqrt_price_x96: sqrt,
                tick,
                liquidity: liq,
                initialized_ticks,
            }) => {
                if let Some(PoolState::UniswapV4(state)) = self.pools.get_mut(&addr) {
                    Self::process_concentrated_result(
                        state,
                        sqrt,
                        tick,
                        liq,
                        initialized_ticks,
                        "V4",
                        addr,
                    );
                } else if let Some(PoolState::PancakeInfinity(state)) = self.pools.get_mut(&addr) {
                    Self::process_concentrated_result(
                        state,
                        sqrt,
                        tick,
                        liq,
                        initialized_ticks,
                        "Infinity CL",
                        addr,
                    );
                }
            }
            Some(PoolInitResult::BalancerState(init)) => self.apply_balancer_state(addr, init),
            Some(PoolInitResult::CurveState(init)) => self.apply_curve_state(addr, init),
            Some(PoolInitResult::LBState {
                active_id,
                bin_step,
                reserve_x,
                reserve_y,
            }) => self.apply_lb_state(addr, active_id, bin_step, reserve_x, reserve_y),
            Some(PoolInitResult::PendleState {
                total_pt,
                total_sy,
                sy_address,
            }) => {
                self.apply_pendle_state(addr, total_pt, total_sy, sy_address, rpc, br)
                    .await;
            }
            None => {
                tracing::warn!("Failed to fetch state for pool {}", addr);
            }
        }
    }

    fn apply_v2_reserves(&mut self, addr: Address, r0: u128, r1: u128) {
        if let Some(PoolState::UniswapV2(state)) = self.pools.get_mut(&addr) {
            state.reserve0 = r0;
            state.reserve1 = r1;
        }
        // Solidly/Camelot stable pools stored as CurvePoolState
        if let Some(PoolState::Curve(state)) = self.pools.get_mut(&addr) {
            if (state.info.dex_type == DexType::Solidly || state.info.dex_type == DexType::Camelot)
                && state.balances.len() >= 2
            {
                state.balances[0] = r0;
                state.balances[1] = r1;
            }
        }
    }

    fn apply_balancer_state(&mut self, addr: Address, init: BalancerInit) {
        let BalancerInit {
            pool_id,
            tokens,
            balances,
            weights,
            fee_bps,
            variant,
            amplification,
            scaling_factors,
            bpt_index,
            rate_providers,
        } = init;
        if let Some(PoolState::Balancer(state)) = self.pools.get_mut(&addr) {
            // The full PoolId is identity evidence for singleton-capable
            // Balancer pools; never drop it after vault state is hydrated.
            state.pool_id = Some(pool_id);
            state.info.pool_id = Some(pool_id);
            state.balances = balances;
            state.weights = weights;
            state.info.fee = fee_bps;
            state.pool_variant = variant;
            state.amplification = amplification;
            state.scaling_factors = scaling_factors;
            state.bpt_index = bpt_index;
            state.rate_providers = rate_providers;
            state.rate_cache = vec![None; tokens.len()];
            if tokens.len() >= 2 {
                state.info.token0 = tokens[0];
                state.info.token1 = tokens[1];
            }
            state.info.underlying_tokens = Some(tokens.clone());
            state.token_index.clear();
            for (i, token) in tokens.iter().enumerate() {
                state.token_index.insert(*token, i);
            }
        }
    }

    fn apply_curve_state(&mut self, addr: Address, init: CurveInit) {
        let CurveInit {
            tokens,
            balances,
            a_coeff,
            fee_bps,
            variant,
            gamma,
            price_scale,
            base_pool,
        } = init;
        if let Some(PoolState::Curve(state)) = self.pools.get_mut(&addr) {
            state.balances = balances;
            state.a_coeff = a_coeff;
            state.info.fee = fee_bps;
            state.pool_variant = variant;
            state.gamma = gamma;
            state.price_scale = price_scale;
            state.base_pool = base_pool;
            state.info.underlying_tokens = Some(tokens.clone());
            state.token_index.clear();
            for (i, token) in tokens.iter().enumerate() {
                state.token_index.insert(*token, i);
                if i == 0 {
                    state.info.token0 = *token;
                } else if i == 1 {
                    state.info.token1 = *token;
                }
            }
        }
    }

    fn apply_lb_state(
        &mut self,
        addr: Address,
        active_id: u32,
        bin_step: u32,
        reserve_x: u128,
        reserve_y: u128,
    ) {
        if let Some(PoolState::TraderJoeLB(state)) = self.pools.get_mut(&addr) {
            state.active_id = active_id;
            state.bin_step = bin_step;
            state.reserve_x = reserve_x;
            state.reserve_y = reserve_y;
            state.info.bin_step = Some(bin_step);
            if reserve_x > 0 || reserve_y > 0 {
                tracing::debug!(
                    "LB pool {} initialized: active_id={}, reserves=({},{})",
                    addr,
                    active_id,
                    reserve_x,
                    reserve_y
                );
            }
        }
    }

    async fn apply_pendle_state(
        &mut self,
        addr: Address,
        total_pt: u128,
        total_sy: u128,
        sy_addr: Address,
        rpc: &RpcClient,
        br: BlockRef,
    ) {
        if let Some(PoolState::Pendle(state)) = self.pools.get_mut(&addr) {
            state.total_pt = total_pt;
            state.total_sy = total_sy;
            // token0 is the PT address from discovery
            state.pt_address = state.info.token0;
            // Resolve SY token if token1 is still ZERO
            if state.info.token1.is_zero() && !state.info.token0.is_zero() {
                let mut sy_calldata = Vec::with_capacity(4);
                sy_calldata.extend_from_slice(&PENDLE_SY);
                if let Ok(result) = Self::call_once(rpc, addr, Bytes::from(sy_calldata), br).await {
                    if let Some(resolved_sy) = abi_decode_address(&result, 0) {
                        if !resolved_sy.is_zero() {
                            state.info.token1 = resolved_sy;
                            state.sy_address = resolved_sy;
                        }
                    }
                }
            } else if !sy_addr.is_zero() {
                state.sy_address = sy_addr;
            } else {
                state.sy_address = state.info.token1;
            }
            if total_pt > 0 || total_sy > 0 {
                tracing::debug!(
                    "Pendle pool {} initialized: pt={}, sy={}",
                    addr,
                    total_pt,
                    total_sy
                );
            }
        }
    }

    fn remove_unhealthy_pools(&mut self) -> usize {
        let unhealthy: Vec<Address> = self
            .pools
            .iter()
            .filter_map(|(addr, ps)| ps.is_unhealthy().then_some(*addr))
            .collect();
        let removed_count = unhealthy.len();
        for addr in &unhealthy {
            self.pools.remove(addr);
        }
        removed_count
    }

    pub(crate) fn rebuild_token_index(&mut self) {
        self.rebuild_key_index();
        self.known_set = self.pools.keys().copied().collect();
        for state in self.pools.values() {
            if matches!(
                state.info().dex_type,
                crate::dex_type::DexType::UniswapV4
                    | crate::dex_type::DexType::PancakeInfinity
                    | crate::dex_type::DexType::Balancer
            ) {
                if let Some(emitter) = state.info().factory {
                    self.known_set.insert(emitter);
                }
            }
        }
        self.token_index.clear();
        for (addr, ps) in &self.pools {
            for token in ps.tokens() {
                if !token.is_zero() {
                    self.token_index.entry(token).or_default().push(*addr);
                }
            }
        }
    }

    /// Filter pools to only those that have non-empty bytecode at the target block.
    /// Uses concurrent `eth_getCode` calls bounded by the concurrency limit.
    /// Pools with empty code (not yet deployed or self-destructed) are excluded.
    pub async fn filter_existing_pools(
        rpc: &RpcClient,
        pools: &[PoolInfo],
        block_num: u64,
        concurrency_limit: usize,
    ) -> Vec<PoolInfo> {
        if pools.is_empty() {
            return Vec::new();
        }
        let cap = pools.len().clamp(1, concurrency_limit);
        let semaphore = Arc::new(Semaphore::new(cap));

        let tasks: Vec<_> = pools
            .iter()
            .map(|info| {
                let rpc = rpc.clone();
                let sem = Arc::clone(&semaphore);
                let addr = info.address;
                let info = info.clone();
                async move {
                    match sem.acquire_owned().await {
                        Ok(_permit) => {}
                        Err(e) => {
                            tracing::warn!("pool-state semaphore closed; running unbounded: {e}");
                        }
                    }
                    match rpc.get_code(addr, block_num).await {
                        Ok(code) if !code.is_empty() => Some(info),
                        _ => None,
                    }
                }
            })
            .collect();

        let results = join_all(tasks).await;
        results.into_iter().flatten().collect()
    }

    // ── Per-DEX init functions ──

    async fn init_v2_pool(
        rpc: &RpcClient,
        pool: Address,
        br: BlockRef,
        factory: Option<Address>,
    ) -> Option<PoolInitResult> {
        let (r0, r1) = Self::fetch_v2_reserves(rpc, pool, br, factory).await?;
        Some(PoolInitResult::V2Reserves {
            reserve0: r0,
            reserve1: r1,
        })
    }

    async fn init_v3_pool(
        rpc: &RpcClient,
        pool: Address,
        br: BlockRef,
        tick_spacing: i32,
        cache: Option<&SqliteStore>,
    ) -> Option<PoolInitResult> {
        let (sqrt, tick, liq, ticks) =
            Self::fetch_v3_state(rpc, pool, br, tick_spacing, cache).await?;
        Some(PoolInitResult::V3State {
            sqrt_price_x96: sqrt,
            tick,
            liquidity: liq,
            initialized_ticks: ticks,
        })
    }

    async fn init_v4_pool(
        rpc: &RpcClient,
        _pool: Address,
        manager: Option<Address>,
        pool_id: Option<[u8; 32]>,
        br: BlockRef,
    ) -> Option<PoolInitResult> {
        // A Uniswap V4 pool is a synthetic address. Reading `slot0()` there
        // reads nothing: state lives in the PoolManager under the full PoolId.
        let manager = manager?;
        let pool_id = pool_id?;
        let (sqrt, tick, liq) = Self::fetch_infinity_cl_state(rpc, manager, pool_id, br).await?;
        Some(PoolInitResult::V4State {
            sqrt_price_x96: sqrt,
            tick,
            liquidity: liq,
            initialized_ticks: std::collections::BTreeMap::new(),
        })
    }

    async fn init_infinity_cl_pool(
        rpc: &RpcClient,
        _pool: Address,
        pool_id: Option<[u8; 32]>,
        manager: Option<Address>,
        br: BlockRef,
    ) -> Option<PoolInitResult> {
        let manager = manager?;
        let pool_id = pool_id?;
        let (sqrt, tick, liq) = Self::fetch_infinity_cl_state(rpc, manager, pool_id, br).await?;
        Some(PoolInitResult::V4State {
            sqrt_price_x96: sqrt,
            tick,
            liquidity: liq,
            initialized_ticks: std::collections::BTreeMap::new(),
        })
    }

    async fn init_balancer_pool(
        rpc: &RpcClient,
        vault: Address,
        pool: Address,
        pool_id: &[u8; 32],
        br: BlockRef,
        balancer_pool_type: Option<u8>,
        pre_fetched_tokens: Option<Vec<Address>>,
    ) -> Option<PoolInitResult> {
        Self::fetch_balancer_state(
            rpc,
            vault,
            pool,
            pool_id,
            br,
            balancer_pool_type,
            pre_fetched_tokens,
        )
        .await
        .ok()
    }

    async fn init_curve_pool(
        rpc: &RpcClient,
        pool: Address,
        br: BlockRef,
        pre_fetched_tokens: Option<Vec<Address>>,
    ) -> Option<PoolInitResult> {
        Self::fetch_curve_state(rpc, pool, br, pre_fetched_tokens).await
    }

    async fn init_solidly_camelot_pool(
        rpc: &RpcClient,
        pool: Address,
        br: BlockRef,
        factory: Option<Address>,
    ) -> Option<PoolInitResult> {
        let (r0, r1) = Self::fetch_v2_reserves(rpc, pool, br, factory).await?;
        Some(PoolInitResult::V2Reserves {
            reserve0: r0,
            reserve1: r1,
        })
    }

    async fn init_lb_pool(rpc: &RpcClient, pool: Address, br: BlockRef) -> Option<PoolInitResult> {
        Self::fetch_lb_state(rpc, pool, br).await
    }

    async fn init_pendle_pool(
        rpc: &RpcClient,
        pool: Address,
        br: BlockRef,
    ) -> Option<PoolInitResult> {
        Self::fetch_pendle_state(rpc, pool, br).await
    }

    /// Dispatch to the per-DEX init function based on pool type.
    async fn fetch_pool_state(meta: &PoolMeta, ctx: &FetchCtx<'_>) -> Option<PoolInitResult> {
        let pool = meta.address;
        match meta.dex_type {
            DexType::UniswapV2 => Self::init_v2_pool(ctx.rpc, pool, ctx.br, meta.factory).await,
            DexType::UniswapV3 => {
                Self::init_v3_pool(ctx.rpc, pool, ctx.br, meta.tick_spacing, ctx.cache).await
            }
            DexType::UniswapV4 => {
                Self::init_v4_pool(ctx.rpc, pool, meta.factory, meta.pool_id, ctx.br).await
            }
            DexType::PancakeInfinity => {
                Self::init_infinity_cl_pool(ctx.rpc, pool, meta.pool_id, meta.factory, ctx.br).await
            }
            DexType::Balancer => {
                let vault = ctx.vault?;
                let pool_id = meta.pool_id?;
                Self::init_balancer_pool(
                    ctx.rpc,
                    vault,
                    pool,
                    &pool_id,
                    ctx.br,
                    meta.balancer_pool_type,
                    ctx.pre_fetched_tokens.clone(),
                )
                .await
            }
            DexType::Curve => {
                Self::init_curve_pool(ctx.rpc, pool, ctx.br, ctx.pre_fetched_tokens.clone()).await
            }
            DexType::Solidly | DexType::Camelot => {
                Self::init_solidly_camelot_pool(ctx.rpc, pool, ctx.br, meta.factory).await
            }
            DexType::TraderJoeLB => Self::init_lb_pool(ctx.rpc, pool, ctx.br).await,
            DexType::Pendle => Self::init_pendle_pool(ctx.rpc, pool, ctx.br).await,
            DexType::Metric | DexType::Fluid => None,
            DexType::Unknown => None,
        }
    }

    /// Execute an `eth_call` at a `BlockRef` (numeric block or latest tag).
    async fn call_once(
        rpc: &RpcClient,
        pool: Address,
        data: Bytes,
        br: BlockRef,
    ) -> anyhow::Result<Bytes> {
        rpc.call_ref(pool, data, br).await
    }

    /// Fetch a storage slot at a `BlockRef` (numeric block or latest tag).
    async fn storage_once(
        rpc: &RpcClient,
        pool: Address,
        slot: U256,
        br: BlockRef,
    ) -> anyhow::Result<U256> {
        rpc.get_storage_at_ref(pool, slot, br).await
    }

    async fn fetch_v2_reserves(
        rpc: &RpcClient,
        pool: Address,
        br: BlockRef,
        factory: Option<Address>,
    ) -> Option<(u128, u128)> {
        let slots: Vec<U256> = crate::types::v2_storage_slots_for_factory(factory)
            .iter()
            .map(|&s| U256::from(s))
            .collect();

        // eth_getStorageAt is primary path (cheaper, works on more nodes).
        // eth_call getReserves is the fallback.
        if let Some(reserves) = Self::fetch_v2_reserves_storage(rpc, pool, br, &slots).await {
            if Self::validate_v2_reserves(reserves) {
                return Some(reserves);
            }
            tracing::trace!(
                "storage reserves failed validation ({},{}), trying eth_call",
                reserves.0,
                reserves.1
            );
        }

        // Fallback: eth_call getReserves
        let data = Bytes::copy_from_slice(&GET_RESERVES);
        if let Ok(result) = Self::call_once(rpc, pool, data, br).await {
            if result.len() >= 64 {
                let r0 = u128_from_be_bytes(&result[..32]);
                let r1 = u128_from_be_bytes(&result[32..64]);
                let reserves = (r0, r1);
                if Self::validate_v2_reserves(reserves) {
                    return Some(reserves);
                }
                tracing::trace!(
                    "eth_call reserves failed validation ({},{}), returning raw",
                    r0,
                    r1
                );
                return Some(reserves);
            }
        }
        tracing::trace!("eth_call getReserves() failed for {}", pool);
        None
    }

    /// Validate V2 reserves: both > 0 and ratio is within 100x.
    fn validate_v2_reserves(reserves: (u128, u128)) -> bool {
        let (r0, r1) = reserves;
        if r0 == 0 || r1 == 0 {
            return false;
        }
        // Reject extreme ratios (>100:1) which indicate corrupted data
        let (big, small) = if r0 > r1 { (r0, r1) } else { (r1, r0) };
        if small == 0 {
            return false;
        }
        let ratio = big / small;
        ratio < MAX_V2_RESERVE_RATIO
    }

    /// Given raw slot 6 (packed uint112 reserve0 | uint112 reserve1 | uint32 blockTimestampLast),
    /// decode reserve0 and reserve1.
    fn decode_v2_reserves_from_storage(raw: U256) -> (u128, u128) {
        let mask: U256 = (U256::from(1u128) << 112) - U256::from(1u128);
        let masked_r0 = raw & mask;
        let masked_r1 = (raw >> U256::from(112u64)) & mask;
        let lo_r0 = masked_r0.as_limbs();
        let lo_r1 = masked_r1.as_limbs();
        let r0 = (lo_r0[0] as u128) | ((lo_r0[1] as u128) << 64);
        let r1 = (lo_r1[0] as u128) | ((lo_r1[1] as u128) << 64);
        (r0, r1)
    }

    /// Fallback: fetch V2 reserves via eth_getStorageAt.
    /// Tries the given storage slots and returns the first that decodes to non-zero.
    /// If all slots return zero, falls back to the first slot as last resort.
    async fn fetch_v2_reserves_storage(
        rpc: &RpcClient,
        pool: Address,
        br: BlockRef,
        slots: &[U256],
    ) -> Option<(u128, u128)> {
        for &slot in slots {
            if let Ok(raw) = Self::storage_once(rpc, pool, slot, br).await {
                let (r0, r1) = Self::decode_v2_reserves_from_storage(raw);
                if r0 > 0 || r1 > 0 {
                    return Some((r0, r1));
                }
            }
        }
        // Last resort: try the first slot even if zero
        let first = slots.first().copied().unwrap_or(U256::from(6u64));
        let raw = Self::storage_once(rpc, pool, first, br).await.ok()?;
        Some(Self::decode_v2_reserves_from_storage(raw))
    }

    /// Fetch V3 pool slot0 + liquidity + tick data at a historical block.
    /// Also bootstraps the tick map from on-chain via `tickBitmap` and `ticks` calls,
    /// fixing pre-existing LP positions are now visible from the first block.
    async fn fetch_v3_state(
        rpc: &RpcClient,
        pool: Address,
        br: BlockRef,
        tick_spacing: i32,
        cache: Option<&SqliteStore>,
    ) -> Option<(U256, i32, u128, std::collections::BTreeMap<i32, i128>)> {
        let slot0_result = Self::call_once(rpc, pool, V3_SLOT0.clone(), br).await;
        let liq_result = Self::call_once(rpc, pool, V3_LIQUIDITY.clone(), br).await;
        if let (Ok(slot0), Ok(liq)) = (slot0_result.as_ref(), liq_result.as_ref()) {
            if slot0.len() >= 96 && liq.len() >= 32 {
                let mut buf = [0u8; 32];
                buf.copy_from_slice(&slot0[..32]);
                let sqrt_price_x96 = U256::from_be_bytes(buf);
                let mut tick_bytes = [0u8; 4];
                tick_bytes.copy_from_slice(&slot0[60..64]);
                let tick = i32::from_be_bytes(tick_bytes);
                let liquidity = u128_from_be_bytes(&liq[..32]);

                // Bootstrap tick data from on-chain tick bitmap + per-tick queries
                // This makes pre-existing LP positions visible from the first block.
                let initialized_ticks =
                    Self::fetch_v3_initialized_ticks(rpc, pool, tick, tick_spacing, br, cache)
                        .await;

                return Some((sqrt_price_x96, tick, liquidity, initialized_ticks));
            }
        }
        if slot0_result.is_err() {
            tracing::trace!("eth_call slot0() failed for {}", pool);
        }
        if liq_result.is_err() {
            tracing::trace!("eth_call liquidity() failed for {}", pool);
        }
        if let Ok(slot0) = slot0_result.as_ref() {
            if slot0.len() < 96 {
                tracing::trace!("eth_call slot0() returned short result for {}", pool);
            }
        }
        if let Ok(liq) = liq_result.as_ref() {
            if liq.len() < 32 {
                tracing::trace!("eth_call liquidity() returned short result for {}", pool);
            }
        }
        tracing::trace!("falling back to storage for V3 pool {}", pool);
        let (sqrt, tick, liq) = Self::fetch_v3_state_storage(rpc, pool, br).await?;
        let initialized_ticks =
            Self::fetch_v3_initialized_ticks(rpc, pool, tick, tick_spacing, br, cache).await;
        Some((sqrt, tick, liq, initialized_ticks))
    }

    /// Fetch Pancake Infinity CL pool state via eth_call on the singleton
    /// manager: `getSlot0(bytes32 poolId)` -> (sqrtPriceX96, tick,
    /// protocolFee, lpFee) and `getLiquidity(bytes32 poolId)` -> uint128.
    /// There is no contract at the synthetic pool address, so state must be
    /// read from the CLPoolManager with the full 32-byte PoolId.
    async fn fetch_infinity_cl_state(
        rpc: &RpcClient,
        manager: Address,
        pool_id: [u8; 32],
        br: BlockRef,
    ) -> Option<(U256, i32, u128)> {
        let mut slot0_calldata = INF_CL_SLOT0.to_vec();
        slot0_calldata.extend_from_slice(&pool_id);
        let slot0_result = Self::call_once(rpc, manager, Bytes::from(slot0_calldata), br)
            .await
            .ok()?;
        let mut liq_calldata = INF_CL_LIQUIDITY.to_vec();
        liq_calldata.extend_from_slice(&pool_id);
        let liq_result = Self::call_once(rpc, manager, Bytes::from(liq_calldata), br)
            .await
            .ok()?;
        if slot0_result.len() < 64 || liq_result.len() < 32 {
            tracing::trace!(
                "eth_call getSlot0/getLiquidity returned short result for Infinity CL pool {manager}"
            );
            return None;
        }
        let sqrt_price_x96 = U256::from_be_slice(&slot0_result[12..32]);
        let tick = i32::from_be_bytes([
            slot0_result[60],
            slot0_result[61],
            slot0_result[62],
            slot0_result[63],
        ]);
        let liquidity = u128::try_from(U256::from_be_slice(&liq_result[16..32])).ok()?;
        Some((sqrt_price_x96, tick, liquidity))
    }

    /// Fetch initialized tick liquidity nets from a V3 pool contract.
    ///
    /// Queries the tick bitmap for 5 word positions centered around the current
    /// tick (~1280 tick range), then fetches `liquidityNet` for each initialized
    /// tick found (up to 200 ticks). This bootstraps pre-existing LP positions
    /// so that V3 quoting in the first block is accurate (fix).
    async fn fetch_v3_initialized_ticks(
        rpc: &RpcClient,
        pool: Address,
        current_tick: i32,
        tick_spacing: i32,
        br: BlockRef,
        cache: Option<&SqliteStore>,
    ) -> std::collections::BTreeMap<i32, i128> {
        let max_ticks = 200usize;
        let mut ticks = std::collections::BTreeMap::new();

        // Compressed tick: floor division that handles negatives
        let compressed = if current_tick < 0 && current_tick % tick_spacing != 0 {
            current_tick / tick_spacing - 1
        } else {
            current_tick / tick_spacing
        };
        let center_word = compressed >> 8;

        // Reuse a previously-bootstrapped tick map when the scan window
        // (tick-bitmap center word) hasn't moved. This makes resyncs and
        // restarts near-instant instead of re-querying the chain for up to
        // 200 ticks per pool.
        if let Some((cached_spacing, cached)) = cache
            .and_then(|c| c.get_v3_tick_cache(&pool, center_word).ok())
            .flatten()
        {
            if cached_spacing == tick_spacing && !cached.is_empty() {
                tracing::trace!(
                    "Reusing cached ticks for V3 pool {} (window {})",
                    pool,
                    center_word
                );
                return cached;
            }
        }

        // Scan 5 word positions (~1280 tick range) centered on current tick
        for word_offset in -2i16..=2i16 {
            if ticks.len() >= max_ticks {
                break;
            }
            let w = center_word.wrapping_add(word_offset as i32);

            // Build calldata for tickBitmap(int16)
            let mut calldata = Vec::with_capacity(36);
            calldata.extend_from_slice(&V3_TICK_BITMAP);
            let mut arg = [0u8; 32];
            let w_i16 = w as i16;
            let w_be = w_i16.to_be_bytes();
            arg[30..32].copy_from_slice(&w_be);
            if w_i16 < 0 {
                arg[..30].fill(0xFF);
            }
            calldata.extend_from_slice(&arg);

            let bitmap_bytes = match Self::call_once(rpc, pool, Bytes::from(calldata), br).await {
                Ok(b) if b.len() >= 32 => b,
                _ => continue,
            };

            let bitmap = U256::from_be_slice(&bitmap_bytes[..32]);
            if bitmap.is_zero() {
                continue;
            }

            // Iterate over set bits in the 256-bit bitmap
            let mut bits_remaining = bitmap;
            for bit_pos in 0u8..=255u8 {
                if ticks.len() >= max_ticks {
                    break;
                }
                if !bits_remaining.bit(bit_pos as usize) {
                    continue;
                }
                bits_remaining &= !(U256::from(1u128) << bit_pos as usize);

                // Decode tick index: compressed = w * 256 + bit_pos. For
                // negative words the i32 left-shift keeps the sign, so no
                // extra sign-extension is needed.
                let compressed_tick = (w << 8) | (bit_pos as i32);
                let actual_tick = compressed_tick.wrapping_mul(tick_spacing);

                // Fetch liquidityNet for this tick via ticks(int24)
                if let Some(liq_net) =
                    Self::fetch_v3_tick_liquidity_net(rpc, pool, actual_tick, br).await
                {
                    if liq_net != 0 {
                        ticks.insert(actual_tick, liq_net);
                    }
                }
            }
        }

        if !ticks.is_empty() {
            tracing::debug!(
                "Bootstrapped {} initialized ticks for V3 pool {} at {:?}",
                ticks.len(),
                pool,
                br,
            );
        }

        // Persist the bootstrapped tick map for future inits/resyncs.
        if let Some(c) = cache {
            if let Err(e) = c.put_v3_tick_cache(&pool, center_word, tick_spacing, &ticks) {
                tracing::debug!("Failed to cache V3 ticks for {}: {}", pool, e);
            }
        }

        ticks
    }

    /// Fetch liquidityNet for a single tick from a V3 pool via `ticks(int24)`.
    async fn fetch_v3_tick_liquidity_net(
        rpc: &RpcClient,
        pool: Address,
        tick: i32,
        br: BlockRef,
    ) -> Option<i128> {
        // Build calldata for ticks(int24)
        let mut calldata = Vec::with_capacity(36);
        calldata.extend_from_slice(&V3_TICKS);
        let mut arg = [0u8; 32];
        let tick_bytes = tick.to_be_bytes();
        arg[29..32].copy_from_slice(&tick_bytes[1..4]);
        if tick < 0 {
            arg[..29].fill(0xFF);
        }
        calldata.extend_from_slice(&arg);

        let result = Self::call_once(rpc, pool, Bytes::from(calldata), br)
            .await
            .ok()?;

        // ABI decode: (uint128 liquidityGross, int128 liquidityNet,...)
        // ABI decode: (uint128 liquidityGross, int128 liquidityNet,...)
        // Tuple with ABIEncoderV2: 8 fields × 32 bytes = 256 bytes
        if result.len() < 64 {
            return None;
        }

        // Check initialized flag (8th element, last 32-byte slot)
        let init_byte = result[result.len() - 1];
        if init_byte == 0 {
            return None;
        }

        // Decode int128 liquidityNet from bytes 48..64 (second 32-byte slot, lower 16 bytes)
        let mut net_bytes = [0u8; 16];
        net_bytes.copy_from_slice(&result[48..64]);
        let liq_net = i128::from_be_bytes(net_bytes);

        Some(liq_net)
    }

    /// Given raw slot0 + slot1, decode sqrtPriceX96, tick, and liquidity.
    fn decode_v3_state_from_storage(slot0_raw: U256, slot1_raw: U256) -> (U256, i32, u128) {
        let bytes = slot0_raw.to_be_bytes::<32>();
        let sqrt_price_x96 = U256::from_be_bytes({
            let mut buf = [0u8; 32];
            buf[12..32].copy_from_slice(&bytes[12..32]);
            buf
        });
        let mut tick_buf = [0u8; 4];
        tick_buf[1..4].copy_from_slice(&bytes[9..12]);
        if tick_buf[1] & 0x80 != 0 {
            tick_buf[0] = 0xFF;
        }
        let tick = i32::from_be_bytes(tick_buf);

        let bytes = slot1_raw.to_be_bytes::<32>();
        let liquidity = u128::from_be_bytes({
            let mut buf = [0u8; 16];
            buf.copy_from_slice(&bytes[16..32]);
            buf
        });

        (sqrt_price_x96, tick, liquidity)
    }

    /// Fallback: fetch V3 state via eth_getStorageAt.
    async fn fetch_v3_state_storage(
        rpc: &RpcClient,
        pool: Address,
        br: BlockRef,
    ) -> Option<(U256, i32, u128)> {
        let slot0_raw = Self::storage_once(rpc, pool, U256::ZERO, br).await.ok()?;
        let slot1_raw = Self::storage_once(rpc, pool, U256::from(1), br)
            .await
            .ok()?;
        Some(Self::decode_v3_state_from_storage(slot0_raw, slot1_raw))
    }

    /// Process a list of executed logs from a single transaction, updating pool state
    /// for any Swap or Sync events emitted by tracked pools.
    async fn fetch_balancer_state(
        rpc: &RpcClient,
        vault: Address,
        pool: Address,
        pool_id: &[u8; 32],
        br: BlockRef,
        pool_type_hint: Option<u8>,
        _pre_fetched_tokens: Option<Vec<Address>>,
    ) -> anyhow::Result<PoolInitResult> {
        // --- Step 1: getPoolTokens from vault ---
        // Note: we still call vault even with pre_fetched_tokens because
        // getPoolTokens returns both tokens AND balances in one RPC call.
        let data = {
            let mut calldata = Vec::with_capacity(36);
            calldata.extend_from_slice(&GET_POOL_TOKENS);
            calldata.extend_from_slice(pool_id);
            Bytes::from(calldata)
        };

        let result = Self::call_once(rpc, vault, data, br).await?;
        let return_data = result.0;
        if return_data.len() < 96 {
            anyhow::bail!("balancer getPoolTokens returned too short data");
        }

        // ABI decode: (address[], uint256[], uint256). Standard head offsets
        // point at each array's length word; every read is bounds-checked so
        // a malformed response fails closed instead of panicking or inventing
        // zero balances.
        let tokens_offset = U256::from_be_slice(&return_data[..32]).as_limbs()[0] as usize;
        let balances_offset = U256::from_be_slice(&return_data[32..64]).as_limbs()[0] as usize;
        if tokens_offset % 32 != 0 || balances_offset % 32 != 0 {
            anyhow::bail!("balancer getPoolTokens offsets are unaligned");
        }
        let count_word = |offset: usize| -> anyhow::Result<usize> {
            let word = return_data
                .get(offset..offset + 32)
                .ok_or_else(|| anyhow::anyhow!("balancer getPoolTokens truncated array head"))?;
            Ok(U256::from_be_slice(word).as_limbs()[0] as usize)
        };
        let token_count = count_word(tokens_offset)?;
        let balance_count = count_word(balances_offset)?;
        if balance_count != token_count {
            anyhow::bail!("balancer getPoolTokens balance count does not match token count");
        }

        let tokens_start = tokens_offset + 32;
        let mut tokens = Vec::with_capacity(token_count.min(8));
        for i in 0..token_count {
            let off = tokens_start + i * 32;
            let Some(addr) = abi_decode_address(return_data.as_ref(), off) else {
                anyhow::bail!("balancer getPoolTokens truncated token array");
            };
            tokens.push(addr);
        }

        let balances_start = balances_offset + 32;
        let mut balances = Vec::with_capacity(token_count.min(8));
        for i in 0..token_count {
            let off = balances_start + i * 32;
            let word = return_data
                .get(off..off + 32)
                .ok_or_else(|| anyhow::anyhow!("balancer getPoolTokens truncated balance array"))?;
            let bal = U256::from_be_slice(word);
            balances.push(u128::try_from(bal).unwrap_or(u128::MAX));
        }

        if balances.len() < 2 {
            anyhow::bail!("balancer pool has fewer than 2 tokens");
        }

        // --- Steps 2-4: Fetch weights, fee, scaling factors in parallel ---
        let (weights, fee_bps, scaling_factors) = join3(
            async {
                let mut calldata = Vec::with_capacity(4);
                calldata.extend_from_slice(&GET_NORMALIZED_WEIGHTS);
                match Self::call_once(rpc, pool, Bytes::from(calldata), br).await {
                    Ok(result) if result.0.len() >= 32 => {
                        let w_off = U256::from_be_slice(&result.0[..32]).as_limbs()[0] as usize;
                        let w_count = if w_off + 32 <= result.0.len() {
                            U256::from_be_slice(&result.0[w_off..w_off + 32]).as_limbs()[0] as usize
                        } else {
                            0
                        };
                        let w_start = w_off + 32;
                        let mut w = Vec::with_capacity(w_count);
                        for j in 0..w_count {
                            let off = w_start + j * 32;
                            if off + 32 <= result.0.len() {
                                w.push(
                                    U256::from_be_slice(&result.0[off..off + 32]).as_limbs()[0]
                                        as u128,
                                );
                            }
                        }
                        w
                    }
                    _ => vec![],
                }
            },
            async {
                let mut calldata = Vec::with_capacity(4);
                calldata.extend_from_slice(&GET_SWAP_FEE_PERCENTAGE);
                match Self::call_once(rpc, pool, Bytes::from(calldata), br).await {
                    Ok(result) if result.0.len() >= 32 => {
                        let chain_fee = U256::from_be_slice(&result.0[..32]).as_limbs()[0] as u128;
                        // Balancer returns fee in 1e18 scale; convert to PoolInfo bps (1e6 = 100%)
                        (chain_fee / BALANCER_FEE_ETHER_DIVISOR) as u32
                    }
                    _ => 0,
                }
            },
            async {
                let mut calldata = Vec::with_capacity(4);
                calldata.extend_from_slice(&GET_SCALING_FACTORS);
                match Self::call_once(rpc, pool, Bytes::from(calldata), br).await {
                    Ok(result) if result.0.len() >= 64 => {
                        let off = U256::from_be_slice(&result.0[..32]).as_limbs()[0] as usize;
                        let count = if off + 32 <= result.0.len() {
                            U256::from_be_slice(&result.0[off..off + 32]).as_limbs()[0] as usize
                        } else {
                            0
                        };
                        let start = off + 32;
                        let mut sf = Vec::with_capacity(count);
                        for j in 0..count {
                            let pos = start + j * 32;
                            if pos + 32 <= result.0.len() {
                                sf.push(
                                    U256::from_be_slice(&result.0[pos..pos + 32]).as_limbs()[0]
                                        as u128,
                                );
                            }
                        }
                        sf
                    }
                    _ => vec![],
                }
            },
        )
        .await;

        // --- Step 4.5: Fetch rate providers from pool contract ---
        let rate_providers = {
            let mut rp = Vec::with_capacity(token_count);
            for i in 0..token_count {
                let mut calldata = Vec::with_capacity(36);
                calldata.extend_from_slice(&GET_RATE_PROVIDER);
                calldata.extend_from_slice(&U256::from(i).to_be_bytes::<32>());
                match Self::call_once(rpc, pool, Bytes::from(calldata), br).await {
                    Ok(result) => {
                        let addr = abi_decode_address(&result.0, 0).unwrap_or(Address::ZERO);
                        rp.push((!addr.is_zero()).then_some(addr));
                    }
                    _ => rp.push(None),
                }
            }
            rp
        };

        // --- Step 5: Determine pool variant, amplification, and BPT index ---
        let (variant, amplification, bpt_index) = if let Some(pt) = pool_type_hint {
            // Use event-level hint to avoid redundant RPC calls
            match pt {
                0 | 1 => (BalancerPoolVariant::Weighted, None, None),
                3 => {
                    let bpt_idx = tokens.iter().position(|t| *t == pool);
                    (BalancerPoolVariant::ComposableStable, None, bpt_idx)
                }
                _ => (BalancerPoolVariant::Other, None, None),
            }
        } else if !weights.is_empty() {
            // Has normalized weights → Weighted pool
            (BalancerPoolVariant::Weighted, None, None)
        } else {
            // No weights → try amplification parameter to detect Stable pool
            let mut calldata = Vec::with_capacity(4);
            calldata.extend_from_slice(&GET_AMPLIFICATION_PARAMETER);
            match Self::call_once(rpc, pool, Bytes::from(calldata), br).await {
                Ok(result) if result.0.len() >= 96 => {
                    let value = U256::from_be_slice(&result.0[..32]).as_limbs()[0] as u128;
                    let precision = U256::from_be_slice(&result.0[64..96]).as_limbs()[0] as u128;
                    let effective_a = value.checked_div(precision).unwrap_or(value);

                    // Detect ComposableStable: has scaling factors and one token matches pool address
                    let bpt_idx = if scaling_factors.len() == token_count {
                        tokens.iter().position(|t| *t == pool)
                    } else {
                        None
                    };

                    let variant = if bpt_idx.is_some() {
                        BalancerPoolVariant::ComposableStable
                    } else {
                        BalancerPoolVariant::Stable
                    };

                    (variant, Some(effective_a), bpt_idx)
                }
                _ => (BalancerPoolVariant::Other, None, None),
            }
        };

        Ok(PoolInitResult::BalancerState(BalancerInit {
            pool_id: *pool_id,
            tokens,
            balances,
            weights,
            fee_bps,
            variant,
            amplification,
            scaling_factors,
            bpt_index,
            rate_providers,
        }))
    }

    /// Re-fetch a pool's on-chain state at a given block number for fact-check support.
    ///
    /// Returns a fresh `PoolState` with data read directly from the chain via `eth_call`,
    /// bypassing the in-memory state. This is used by the EVM-based fact-check to verify
    /// opportunities against the actual on-chain state rather than the potentially-diverged
    /// cached state.
    pub async fn refetch_pool_state(
        &self,
        rpc: &RpcClient,
        addr: &Address,
        block: u64,
    ) -> Option<PoolState> {
        let pool = self.pools.get(addr)?;
        match pool {
            PoolState::UniswapV2(v2) => {
                let (r0, r1) =
                    Self::fetch_v2_reserves(rpc, *addr, BlockRef::Number(block), v2.info.factory)
                        .await?;
                Some(PoolState::UniswapV2(UniswapV2PoolState {
                    info: v2.info.clone(),
                    reserve0: r0,
                    reserve1: r1,
                }))
            }
            PoolState::UniswapV3(v3) => {
                let spacing = v3.info.tick_spacing_or_default();
                let (sqrt, tick, liq, ticks) =
                    Self::fetch_v3_state(rpc, *addr, BlockRef::Number(block), spacing, None)
                        .await?;
                Some(PoolState::UniswapV3(UniswapV3PoolState {
                    info: v3.info.clone(),
                    sqrt_price_x96: sqrt,
                    tick,
                    liquidity: liq,
                    ticks,
                    fee_growth_global_0_x128: U256::ZERO,
                    fee_growth_global_1_x128: U256::ZERO,
                }))
            }
            PoolState::UniswapV4(v4) => {
                let manager = v4.info.factory?;
                let pool_id = v4.info.pool_id?;
                let (sqrt, tick, liq) =
                    Self::fetch_infinity_cl_state(rpc, manager, pool_id, BlockRef::Number(block))
                        .await?;
                Some(PoolState::UniswapV4(UniswapV4PoolState {
                    info: v4.info.clone(),
                    sqrt_price_x96: sqrt,
                    tick,
                    liquidity: liq,
                    ticks: std::collections::BTreeMap::new(),
                    fee_growth_global_0_x128: U256::ZERO,
                    fee_growth_global_1_x128: U256::ZERO,
                }))
            }
            PoolState::PancakeInfinity(inf) => {
                let manager = inf.info.factory?;
                let pool_id = inf.info.pool_id?;
                let (sqrt, tick, liq) =
                    Self::fetch_infinity_cl_state(rpc, manager, pool_id, BlockRef::Number(block))
                        .await?;
                Some(PoolState::PancakeInfinity(PancakeInfinityPoolState {
                    info: inf.info.clone(),
                    sqrt_price_x96: sqrt,
                    tick,
                    liquidity: liq,
                    ticks: std::collections::BTreeMap::new(),
                    fee_growth_global_0_x128: U256::ZERO,
                    fee_growth_global_1_x128: U256::ZERO,
                }))
            }
            PoolState::Curve(curve) => {
                // Solidly/Camelot stable pools stored as CurvePoolState use V2 reserves
                if curve.info.dex_type == DexType::Solidly
                    || curve.info.dex_type == DexType::Camelot
                {
                    let (r0, r1) = Self::fetch_v2_reserves(
                        rpc,
                        *addr,
                        BlockRef::Number(block),
                        curve.info.factory,
                    )
                    .await?;
                    let mut balances = curve.balances.clone();
                    if balances.len() >= 2 {
                        balances[0] = r0;
                        balances[1] = r1;
                    } else {
                        balances = vec![r0, r1];
                    }
                    return Some(PoolState::Curve(CurvePoolState {
                        info: curve.info.clone(),
                        balances,
                        token_index: curve.token_index.clone(),
                        a_coeff: curve.a_coeff,
                        pool_variant: curve.pool_variant,
                        gamma: curve.gamma,
                        price_scale: curve.price_scale.clone(),
                        base_pool: curve.base_pool,
                    }));
                }
                let result =
                    Self::fetch_curve_state(rpc, *addr, BlockRef::Number(block), None).await?;
                match result {
                    PoolInitResult::CurveState(CurveInit {
                        tokens,
                        balances,
                        a_coeff,
                        fee_bps,
                        variant,
                        gamma,
                        price_scale,
                        base_pool,
                    }) => {
                        let token_index: HashMap<Address, usize> =
                            tokens.iter().enumerate().map(|(i, t)| (*t, i)).collect();
                        let mut info = curve.info.clone();
                        info.fee = fee_bps;
                        info.underlying_tokens = Some(tokens);
                        Some(PoolState::Curve(CurvePoolState {
                            info,
                            balances,
                            token_index,
                            a_coeff,
                            pool_variant: variant,
                            gamma,
                            price_scale,
                            base_pool,
                        }))
                    }
                    _ => None,
                }
            }
            PoolState::Balancer(bal) => {
                let vault = self.balancer_vault?;
                let pool_id = bal.pool_id?;
                let result = Self::fetch_balancer_state(
                    rpc,
                    vault,
                    *addr,
                    &pool_id,
                    BlockRef::Number(block),
                    bal.info.balancer_pool_type,
                    None,
                )
                .await
                .ok()?;
                match result {
                    PoolInitResult::BalancerState(BalancerInit {
                        pool_id: _,
                        tokens,
                        balances,
                        weights,
                        fee_bps,
                        variant,
                        amplification,
                        scaling_factors,
                        bpt_index,
                        rate_providers,
                    }) => {
                        let token_index: HashMap<Address, usize> =
                            tokens.iter().enumerate().map(|(i, t)| (*t, i)).collect();
                        let mut info = bal.info.clone();
                        info.fee = fee_bps;
                        info.underlying_tokens = Some(tokens);
                        Some(PoolState::Balancer(BalancerPoolState {
                            info,
                            balances,
                            token_index,
                            pool_id: Some(pool_id),
                            weights,
                            pool_variant: variant,
                            amplification,
                            scaling_factors,
                            bpt_index,
                            rate_providers: rate_providers.clone(),
                            rate_cache: vec![None; rate_providers.len()],
                        }))
                    }
                    _ => None,
                }
            }
            PoolState::TraderJoeLB(lb) => {
                let result = Self::fetch_lb_state(rpc, *addr, BlockRef::Number(block)).await?;
                match result {
                    PoolInitResult::LBState {
                        active_id,
                        bin_step,
                        reserve_x,
                        reserve_y,
                    } => Some(PoolState::TraderJoeLB(TraderJoeLBPoolState {
                        info: lb.info.clone(),
                        active_id,
                        bin_step,
                        reserve_x,
                        reserve_y,
                    })),
                    _ => None,
                }
            }
            PoolState::Pendle(pendle) => {
                let result = Self::fetch_pendle_state(rpc, *addr, BlockRef::Number(block)).await?;
                match result {
                    PoolInitResult::PendleState {
                        total_pt, total_sy, ..
                    } => Some(PoolState::Pendle(PendlePoolState {
                        info: pendle.info.clone(),
                        pt_address: pendle.pt_address,
                        sy_address: pendle.sy_address,
                        total_pt,
                        total_sy,
                    })),
                    _ => None,
                }
            }
            PoolState::Metric(m) => Some(PoolState::Metric(m.clone())),
            PoolState::Fluid(f) => Some(PoolState::Fluid(f.clone())),
        }
    }

    /// Fetch Trader Joe LB pool state via `getActiveId`, `getBinStep`, and `getBin(activeId)`.
    async fn fetch_lb_state(
        rpc: &RpcClient,
        pool: Address,
        br: BlockRef,
    ) -> Option<PoolInitResult> {
        // Step 1: getActiveId
        let active_id = {
            let result = Self::call_once(rpc, pool, LB_GET_ACTIVE_ID.clone(), br)
                .await
                .ok()?;
            if result.len() < 32 {
                return None;
            }
            U256::from_be_slice(&result[..32]).to::<u64>() as u32
        };

        // Step 2: getBinStep — immutable (set at pool creation), so it is
        // fetched at the `latest` tag, which any full node serves, instead of
        // requiring historical archive state.
        let bin_step = {
            let result = rpc
                .call_latest(pool, Bytes::copy_from_slice(&LB_GET_BIN_STEP))
                .await
                .ok()
                .unwrap_or_default();
            if result.len() >= 32 {
                U256::from_be_slice(&result[..32]).to::<u64>() as u32
            } else {
                0
            }
        };

        // Step 3: getBin(activeId)
        let (reserve_x, reserve_y) = {
            let mut calldata = Vec::with_capacity(36);
            calldata.extend_from_slice(&LB_GET_BIN);
            let mut arg = [0u8; 32];
            let id_bytes = (active_id as u64).to_be_bytes();
            arg[24..32].copy_from_slice(&id_bytes);
            calldata.extend_from_slice(&arg);
            match Self::call_once(rpc, pool, Bytes::from(calldata), br).await {
                Ok(result) if result.len() >= 64 => {
                    let rx = U256::from_be_slice(&result[..32]).as_limbs()[0] as u128;
                    let ry = U256::from_be_slice(&result[32..64]).as_limbs()[0] as u128;
                    (rx, ry)
                }
                _ => (0u128, 0u128),
            }
        };

        Some(PoolInitResult::LBState {
            active_id,
            bin_step,
            reserve_x,
            reserve_y,
        })
    }

    /// Fetch Pendle Finance market state via `readState(address(0))` and PT.SY.
    /// readState returns: totalPt, totalSy, totalLp, reserve, effectiveFeeRate.
    async fn fetch_pendle_state(
        rpc: &RpcClient,
        pool: Address,
        br: BlockRef,
    ) -> Option<PoolInitResult> {
        // Step 1: Get SY address from PT.SY — PT address is stored as token0
        // We need to know which token is PT; from discovery, token0 = PT.
        // However, at this point we don't have the PT address in the function params.
        // The PT is the token0 of the pool (the market). We'll resolve SY later via
        // readState only. For now just call readState to get totalPt/totalSy.

        // readState(address(0))
        let mut calldata = Vec::with_capacity(36);
        calldata.extend_from_slice(&PENDLE_READ_STATE);
        calldata.extend_from_slice(&[0u8; 32]); // address(0) as router
        let (total_pt, total_sy) = match Self::call_once(rpc, pool, Bytes::from(calldata), br).await
        {
            Ok(result) if result.len() >= 64 => {
                let pt = U256::from_be_slice(&result[..32]).as_limbs()[0] as u128;
                let sy = U256::from_be_slice(&result[32..64]).as_limbs()[0] as u128;
                (pt, sy)
            }
            _ => (0u128, 0u128),
        };

        if total_pt == 0 && total_sy == 0 {
            tracing::warn!("Pendle pool {} readState returned zero reserves", pool);
        }

        // SY address is unknown from readState; we resolve it via PT.SY
        // PT address is token0 of the market (set during discovery)
        // Note: we can't access the pool state here, so we return zero address for sy_address
        // The init_from_rpc handler will try to resolve it separately.
        Some(PoolInitResult::PendleState {
            total_pt,
            total_sy,
            sy_address: Address::ZERO,
        })
    }

    /// Fetch Curve pool state by calling `coins(i)` and `balances(i)` for each
    /// token index. Classic Vyper pools expose the int128 overloads while NG /
    /// forked deployments expose the uint256 ones, so both selectors are tried
    /// (uint256 first, int128 fallback — arg encoding is identical either way).
    /// Tries up to 16 token indices, stopping when a call returns zero address or fails.
    /// Detects pool variant (Plain/Meta/Crypto) and fetches variant-specific state.
    async fn fetch_curve_state(
        rpc: &RpcClient,
        pool: Address,
        br: BlockRef,
        pre_fetched_tokens: Option<Vec<Address>>,
    ) -> Option<PoolInitResult> {
        let mut tokens = Vec::new();
        let mut balances = Vec::new();
        let max_tokens = 16u8;

        if let Some(ref cached_tokens) = pre_fetched_tokens {
            // Skip coins RPC calls — use token list from discovery cache
            for (i, &token_addr) in cached_tokens.iter().enumerate() {
                if token_addr.is_zero() || i >= max_tokens as usize {
                    break;
                }
                let balance = {
                    let mut calldata = Vec::with_capacity(36);
                    calldata.extend_from_slice(&CURVE_BALANCES_U256);
                    let mut arg = [0u8; 32];
                    arg[31] = i as u8;
                    calldata.extend_from_slice(&arg);
                    match Self::call_once(rpc, pool, Bytes::from(calldata), br).await {
                        Ok(result) if result.0.len() >= 32 => {
                            U256::from_be_slice(&result.0[..32]).as_limbs()[0] as u128
                        }
                        _ => {
                            // Fallback: balances(int128) — classic Vyper pools.
                            let mut calldata = Vec::with_capacity(36);
                            calldata.extend_from_slice(&CURVE_BALANCES_I128);
                            let mut arg = [0u8; 32];
                            arg[31] = i as u8;
                            calldata.extend_from_slice(&arg);
                            match Self::call_once(rpc, pool, Bytes::from(calldata), br).await {
                                Ok(result) if result.0.len() >= 32 => {
                                    U256::from_be_slice(&result.0[..32]).as_limbs()[0] as u128
                                }
                                _ => break,
                            }
                        }
                    }
                };
                tokens.push(token_addr);
                balances.push(balance);
            }
        } else {
            for i in 0u8..max_tokens {
                let token = {
                    let mut calldata = Vec::with_capacity(36);
                    calldata.extend_from_slice(&CURVE_COINS_U256);
                    let mut arg = [0u8; 32];
                    arg[31] = i;
                    calldata.extend_from_slice(&arg);
                    match Self::call_once(rpc, pool, Bytes::from(calldata), br)
                        .await
                        .ok()
                        .and_then(|r| abi_decode_address(&r.0, 0))
                    {
                        Some(addr) if !addr.is_zero() => addr,
                        Some(_) => break,
                        None => {
                            // Fallback: coins(int128) — classic Vyper pools.
                            let mut calldata2 = Vec::with_capacity(36);
                            calldata2.extend_from_slice(&CURVE_COINS_I128);
                            let mut arg2 = [0u8; 32];
                            arg2[31] = i;
                            calldata2.extend_from_slice(&arg2);
                            match Self::call_once(rpc, pool, Bytes::from(calldata2), br)
                                .await
                                .ok()
                                .and_then(|r| abi_decode_address(&r.0, 0))
                            {
                                Some(addr) if !addr.is_zero() => addr,
                                _ => break,
                            }
                        }
                    }
                };

                let balance = {
                    let mut calldata = Vec::with_capacity(36);
                    calldata.extend_from_slice(&CURVE_BALANCES_U256);
                    let mut arg = [0u8; 32];
                    arg[31] = i;
                    calldata.extend_from_slice(&arg);
                    match Self::call_once(rpc, pool, Bytes::from(calldata), br).await {
                        Ok(result) if result.0.len() >= 32 => {
                            U256::from_be_slice(&result.0[..32]).as_limbs()[0] as u128
                        }
                        _ => {
                            // Fallback: balances(int128) — classic Vyper pools.
                            let mut calldata = Vec::with_capacity(36);
                            calldata.extend_from_slice(&CURVE_BALANCES_I128);
                            let mut arg = [0u8; 32];
                            arg[31] = i;
                            calldata.extend_from_slice(&arg);
                            match Self::call_once(rpc, pool, Bytes::from(calldata), br).await {
                                Ok(result) if result.0.len() >= 32 => {
                                    U256::from_be_slice(&result.0[..32]).as_limbs()[0] as u128
                                }
                                _ => break,
                            }
                        }
                    }
                };

                tokens.push(token);
                balances.push(balance);
            }
        }

        if tokens.len() < 2 {
            return None;
        }

        // Fetch amplification coefficient A / get_A
        let a_coeff = {
            // Try get_A first (CryptoSwap V2), fallback to A (StableSwap V1)
            let mut calldata = Vec::with_capacity(4);
            calldata.extend_from_slice(&CURVE_GET_A);
            match Self::call_once(rpc, pool, Bytes::from(calldata), br).await {
                Ok(result) if result.0.len() >= 32 => {
                    U256::from_be_slice(&result.0[..32]).as_limbs()[0] as u128
                }
                _ => {
                    // Fallback to A
                    let mut calldata2 = Vec::with_capacity(4);
                    calldata2.extend_from_slice(&CURVE_A);
                    match Self::call_once(rpc, pool, Bytes::from(calldata2), br).await {
                        Ok(result) if result.0.len() >= 32 => {
                            U256::from_be_slice(&result.0[..32]).as_limbs()[0] as u128
                        }
                        _ => 100,
                    }
                }
            }
        };

        // Fetch swap fee fee
        let fee_bps = {
            let mut calldata = Vec::with_capacity(4);
            calldata.extend_from_slice(&CURVE_FEE);
            match Self::call_once(rpc, pool, Bytes::from(calldata), br).await {
                Ok(result) if result.0.len() >= 32 => {
                    let chain_fee = U256::from_be_slice(&result.0[..32]).as_limbs()[0] as u128;
                    (chain_fee / BPS_DENOMINATOR) as u32
                }
                _ => 0,
            }
        };

        // --- Variant detection: single gamma call serves both detection and value ---
        let gamma_result = {
            let mut calldata = Vec::with_capacity(4);
            calldata.extend_from_slice(&CURVE_GAMMA);
            match Self::call_once(rpc, pool, Bytes::from(calldata), br).await {
                Ok(r) if r.0.len() >= 32 && !r.0[..32].iter().all(|&b| b == 0) => {
                    Some(U256::from_be_slice(&r.0[..32]).as_limbs()[0] as u128)
                }
                _ => None,
            }
        };
        let is_crypto = gamma_result.is_some();

        // Try base_pool — only Metapools have this
        let base_pool = if !is_crypto {
            let mut calldata = Vec::with_capacity(4);
            calldata.extend_from_slice(&CURVE_BASE_POOL);
            match Self::call_once(rpc, pool, Bytes::from(calldata), br).await {
                Ok(result) => abi_decode_address(&result.0, 0).filter(|a| !a.is_zero()),
                _ => None,
            }
        } else {
            None
        };

        // Fetch variant-specific fields
        let (variant, gamma, price_scale) = if is_crypto {
            // Price scale — returns a dynamic array of N-1 values
            let price_scales = {
                let mut calldata = Vec::with_capacity(4);
                calldata.extend_from_slice(&CURVE_PRICE_SCALE);
                match Self::call_once(rpc, pool, Bytes::from(calldata), br).await {
                    Ok(result) if result.0.len() >= 64 => {
                        let off = U256::from_be_slice(&result.0[..32]).as_limbs()[0] as usize;
                        let count = if off + 32 <= result.0.len() {
                            U256::from_be_slice(&result.0[off..off + 32]).as_limbs()[0] as usize
                        } else {
                            0
                        };
                        let start = off + 32;
                        let mut scales = Vec::with_capacity(count);
                        for j in 0..count {
                            let pos = start + j * 32;
                            if pos + 32 <= result.0.len() {
                                scales.push(
                                    U256::from_be_slice(&result.0[pos..pos + 32]).as_limbs()[0]
                                        as u128,
                                );
                            }
                        }
                        scales
                    }
                    _ => vec![],
                }
            };

            (CurvePoolVariant::Crypto, gamma_result, price_scales)
        } else if base_pool.is_some() {
            (CurvePoolVariant::Meta, None, vec![])
        } else {
            (CurvePoolVariant::Plain, None, vec![])
        };

        Some(PoolInitResult::CurveState(CurveInit {
            tokens,
            balances,
            a_coeff,
            fee_bps,
            variant,
            gamma,
            price_scale,
            base_pool,
        }))
    }
}
