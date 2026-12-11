//! Shared arbitrage-detection helpers used by both front-ends: the analytical
//! [`super::two_hop`] detector and the numeric [`super::multi_hop`] detector.
#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used))]
//!
//! Unifies the duplicated opportunity builder, profit normalization,
//! slippage evaluation, dominant-DEX gas blend, per-block dedup gate and
//! monotone-quote inversion — so a profit-normalization bug stays in one place
//! instead of two.
use std::collections::HashMap;

use alloy::primitives::{Address, U256, U512};

use crate::dex_type::DexType;
use crate::pool::state::{check_dedup_key, PoolManager, PoolState};
use crate::types::gas::GasCalibrationSnapshot;
use crate::types::{MevOpportunity, Strategy};

/// Percentage multipliers for the ±1%/±2% slippage evaluation.
const PCT_P1: u128 = 101;
const PCT_M1: u128 = 99;
const PCT_P2: u128 = 102;
const PCT_M2: u128 = 98;

/// Profits at ±1%/±2% slippage around the optimal input.
pub(super) struct SlippageProfits {
    pub(super) p1: Option<U256>,
    pub(super) m1: Option<U256>,
    pub(super) p2: Option<U256>,
    pub(super) m2: Option<U256>,
}

/// Evaluates the profit function at ±1%/±2% of `input`. Any single evaluation
/// returning `None` is reported as `None` (unprofitable/unknowable at that size).
pub(super) fn slippage_profits(
    input: u128,
    eval: impl Fn(u128) -> Option<U256>,
) -> SlippageProfits {
    if input == 0 {
        return SlippageProfits {
            p1: None,
            m1: None,
            p2: None,
            m2: None,
        };
    }
    SlippageProfits {
        p1: eval(input.saturating_mul(PCT_P1) / 100),
        m1: eval(input.saturating_mul(PCT_M1) / 100),
        p2: eval(input.saturating_mul(PCT_P2) / 100),
        m2: eval(input.saturating_mul(PCT_M2) / 100),
    }
}

/// Normalize an arbitrage profit to wrapped native when `token_in != token_out`,
/// falling back to `output_native - input_native` when direct normalization is
/// unavailable. A same-token cycle's profit is denominated in `token_in`,
/// so it is converted to native too — identity for the native token itself,
/// with an as-is fallback when no pricing path exists.
pub(crate) fn normalize_profit(
    pm: &PoolManager,
    token_in: Address,
    token_out: Address,
    profit: u128,
    input_amount: u128,
) -> (U256, Option<U256>) {
    if token_in == token_out {
        let native = pm.normalize_to_native(token_in, profit).unwrap_or(profit);
        (U256::from(native), None)
    } else {
        let raw = U256::from(profit);
        let native_profit = normalize_profit_native(pm, token_in, token_out, profit, input_amount)
            .unwrap_or_else(|| U256::from(profit));
        (U256::from(native_profit), Some(raw))
    }
}

/// The same normalization, but `None` instead of a raw-amount fallback when
/// neither direct nor double-hop native pricing is available. Slippage probes
/// use this so an unpriceable point becomes an absent datapoint rather than a
/// phantom same-token number — `ref_input` is the optimal input whose native
/// value anchors the fallback difference.
pub(crate) fn normalize_profit_native(
    pm: &PoolManager,
    token_in: Address,
    token_out: Address,
    profit: u128,
    ref_input: u128,
) -> Option<U256> {
    if token_in == token_out {
        return Some(U256::from(
            pm.normalize_to_native(token_in, profit).unwrap_or(profit),
        ));
    }
    pm.normalize_to_native(token_out, profit)
        .or_else(|| {
            let total_output = ref_input.saturating_add(profit);
            let native_in = pm.normalize_to_native(token_in, ref_input)?;
            let native_out = pm.normalize_to_native(token_out, total_output)?;
            native_out.checked_sub(native_in)
        })
        .map(U256::from)
}

/// Route filter for taxed tokens.
///
/// Static-registry FoT tokens carry no measured bps, so they are always
/// excluded: without a rate the quote cannot be corrected and would overstate
/// output. Dynamically measured taxes are applied per leg by
/// [`quote_leg_taxed`]; when `[live] fot_quote = false` those tokens fall back
/// to exclusion instead (the conservative pre-tax behavior).
pub(super) fn excludes_taxed_route(pm: &PoolManager, tokens: &[Address]) -> bool {
    tokens.iter().any(|t| {
        crate::pool::state::is_fee_on_transfer_token(t)
            || (!pm.tax_quoting() && pm.tax_bps(t).is_some())
    })
}

/// Measured transfer tax applied to a quote leg, or 0 when quoting is off or
/// the token is untaxed.
fn tax_bps_for(pm: &PoolManager, token: Address) -> u128 {
    if !pm.tax_quoting() {
        return 0;
    }
    pm.tax_bps(&token)
        .map(|bps| (bps as u128).min(9_999))
        .unwrap_or(0)
}

/// One exact-in leg with both transfers taxed:
/// the pool receives `amount·(10000−in_bps)/10000`, the taker receives
/// `gross_out·(10000−out_bps)/10000` of the pool's quote.
pub(super) fn quote_leg_taxed(
    pm: &PoolManager,
    pool: &crate::pool::state::PoolState,
    token_in: Address,
    token_out: Address,
    amount: u128,
) -> Option<u128> {
    let in_bps = tax_bps_for(pm, token_in);
    let out_bps = tax_bps_for(pm, token_out);
    let pool_in = amount.saturating_sub(amount.saturating_mul(in_bps) / 10_000);
    if pool_in == 0 {
        return None;
    }
    let gross = pool.quote_dir(pool_in, token_in, token_out)?;
    Some(gross.saturating_sub(gross.saturating_mul(out_bps) / 10_000))
}

/// Canonical same-block dedup key.
///
/// Singleton pools carry a full bytes32 PoolId whose synthetic EVM address is
/// only its trailing 20 bytes; two distinct PoolIds can therefore share an
/// address. When either leg is a singleton, the key uses full `PoolKey`s.
/// Ordinary address pools keep the legacy `pool_a|pool_b|token_in|token_out`
/// form so existing diagnostic keys do not churn.
pub(super) fn canonical_dedup_key(
    pm: &PoolManager,
    pool_a: Address,
    pool_b: Address,
    token_in: Address,
    token_out: Address,
) -> String {
    if let (Some(a), Some(b)) = (pm.pool_key(&pool_a), pm.pool_key(&pool_b)) {
        let is_singleton =
            |key: &crate::pool::PoolKey| !matches!(key, crate::pool::PoolKey::EvmPool { .. });
        if is_singleton(&a) || is_singleton(&b) {
            return format!("{a}|{b}|{token_in:#x}|{token_out:#x}");
        }
    }
    format!("{pool_a:#x}|{pool_b:#x}|{token_in:#x}|{token_out:#x}")
}

/// Per-block dedup gate: returns `true` when the opportunity should be emitted.
/// The same `(pool_a, pool_b, token_in, token_out)` key is emitted at most once
/// per block unless pool reserves shift by >0.1%, which clears the gate.
pub(super) fn dedup_arb(
    seen: &mut HashMap<String, (u128, u128)>,
    pm: &PoolManager,
    opp: &MevOpportunity,
) -> bool {
    let key = canonical_dedup_key(pm, opp.pool_a, opp.pool_b, opp.token_in, opp.token_out);
    check_dedup_key(seen, &key, pm, opp.pool_a, opp.pool_b)
}

/// Most frequent DEX type among the participating pools (tie → UniswapV2).
pub(super) fn dominant_dex_type(counts: &HashMap<DexType, usize>) -> DexType {
    counts
        .iter()
        .max_by_key(|(_, &c)| c)
        .map(|(&d, _)| d)
        .unwrap_or(DexType::UniswapV2)
}

/// Blend a structural gas estimate with the calibrated observation for the
/// dominant DEX shape when enough samples are available.
pub(super) fn blend_gas_limit(
    calibration: &GasCalibrationSnapshot,
    dex_counts: &HashMap<DexType, usize>,
    hop_count: usize,
    analytic: u64,
) -> u64 {
    calibration.blended_gas_limit(dominant_dex_type(dex_counts), hop_count, analytic)
}

/// Shared arbitrary-arbitrage opportunity fields; the front-ends supply only
/// their differentiating values (strategy, address endpoints, path).
pub(super) struct ArbOpportunityInput<'a> {
    pub(super) strategy: Strategy,
    pub(super) block_number: u64,
    pub(super) tx_index: usize,
    pub(super) timestamp: u64,
    pub(super) pool_a: Address,
    pub(super) pool_b: Address,
    pub(super) token_in: Address,
    pub(super) token_out: Address,
    pub(super) input_amount: u128,
    pub(super) expected_profit: U256,
    pub(super) raw_profit: Option<U256>,
    pub(super) slippage: SlippageProfits,
    pub(super) gas_cost_wei: u128,
    pub(super) path: Option<Vec<Address>>,
    pub(super) route_tokens: Option<Vec<Address>>,
    /// Pool manager used to derive singleton-aware route identity. Detectors
    /// always supply it; unit tests may omit it to build a bare opportunity.
    pub(super) pool_manager: Option<&'a PoolManager>,
}

/// Canonical route identity for an arb opportunity.
///
/// Returns the full `PoolKey` strings (only when every leg resolves) and the
/// canonical dedup id derived from them. Ordinary address pools keep the legacy
/// two-address canonical component, so historical IDs stay byte-identical; a
/// singleton leg replaces both with its full 32-byte PoolId.
fn canonical_route_identity(
    pm: &PoolManager,
    strategy: Strategy,
    route: &[Address],
    token_in: Address,
    token_out: Address,
) -> (Option<Vec<String>>, Option<String>) {
    if route.is_empty() {
        return (None, None);
    }
    let keys: Vec<String> = route
        .iter()
        .filter_map(|address| pm.pool_key(address))
        .map(|key| key.to_string())
        .collect();
    // A partial key list would change the canonical component for singleton
    // routes, so only emit identity when every leg was resolvable.
    if keys.len() != route.len() {
        return (None, None);
    }
    let pool_keys = keys
        .iter()
        .any(|key| key.contains(":evm_singleton"))
        .then_some(keys.clone());
    let canonical_id = crate::types::compute_canonical_id(crate::types::CanonicalIdParts {
        strategy,
        pool_a: route[0],
        pool_b: *route.last().unwrap_or(&route[0]),
        token_in,
        token_out,
        pool_keys: pool_keys.clone(),
        underlying_pools_hash: None,
        router_version: None,
        funding_source: None,
    });
    (pool_keys, Some(canonical_id))
}

/// Build a fully-populated `MevOpportunity` from the shared arb fields.
pub(super) fn build_arb_opportunity(input: ArbOpportunityInput<'_>) -> MevOpportunity {
    let (pool_keys, canonical_id) = match input.pool_manager {
        Some(pm) => {
            let route = input
                .path
                .clone()
                .unwrap_or_else(|| vec![input.pool_a, input.pool_b]);
            canonical_route_identity(pm, input.strategy, &route, input.token_in, input.token_out)
        }
        None => (None, None),
    };
    MevOpportunity {
        canonical_id,
        block_number: input.block_number,
        tx_index: input.tx_index,
        strategy: input.strategy,
        pool_a: input.pool_a,
        pool_b: input.pool_b,
        pool_keys,
        token_in: input.token_in,
        token_out: input.token_out,
        input_amount: U256::from(input.input_amount),
        expected_profit: input.expected_profit,
        raw_profit: input.raw_profit,
        profit_slippage_p1: input.slippage.p1,
        profit_slippage_m1: input.slippage.m1,
        profit_slippage_p2: input.slippage.p2,
        profit_slippage_m2: input.slippage.m2,
        gas_cost_wei: input.gas_cost_wei,
        timestamp: input.timestamp,
        path: input.path,
        tick_lower: None,
        tick_upper: None,
        liquidity_amount: None,
        victim_tx_index: None,
        backrun_tx_index: None,
        mempool_only: false,
        confidence: None,
        sender: None,
        tx_hash: None,
        detection_path: Some(super::DetectionPath::Replay),
        tags: Vec::new(),
        route_tokens: input.route_tokens,
        savax_route: None,
        details: None,
        quote_expires_at: None,
        underlying_pools_hash: None,
        router_version: None,
        sim_block: None,
        basefee_wei: None,
        priority_fee_wei: None,
        nonce: None,
        balance_wei: None,
        allowance_wei: None,
        risk_flags: Vec::new(),
        optimal_amount: None,
        sizing_evidence: None,
        revert_gas_cost_wei: None,
        funding_source: None,
        net_profit_wei: None,
        builder_bid: None,
    }
}

/// Smallest x in [1, max_input] whose monotone-increasing quote reaches `target`.
pub(super) fn invert_monotone_quote(
    quote: &impl Fn(u128) -> Option<u128>,
    target: u128,
    max_input: u128,
) -> Option<u128> {
    if target == 0 {
        return None;
    }
    if quote(max_input)? < target {
        return None;
    }
    let mut lo = 1u128;
    let mut hi = max_input;
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        if quote(mid).unwrap_or(0) >= target {
            hi = mid;
        } else {
            lo = mid + 1;
        }
    }
    Some(lo)
}

// ----------------------------------------------------------------------
// Spot-price prefilter (shared safety net)
// ----------------------------------------------------------------------

/// Safety margin applied on top of the combined-fee break-even in the spot
/// pre-filter: +2 bps. Absorbs integer truncation so only provably aligned
/// prices are skipped.
const PREFILTER_SAFETY_NUM: u64 = 100_002;
const PREFILTER_SAFETY_DEN: u64 = 100_000;

/// Spot-price pre-filter: returns `false` only when the marginal cycle rate is
/// *provably* below the fee break-even (plus safety margin), meaning no input
/// size can be profitable and the numeric optimizer can be skipped entirely.
///
/// Compares the marginal spot price of `shared_token` quoted in each pool's
/// other token: V2-style reserve ratios and V3 `sqrtRatioX96²`, in exact
/// integer arithmetic. Returns `true` when either price is unavailable.
///
/// Primary user is the analytical [`super::two_hop`] front-end; the numeric
/// [`super::multi_hop`] front-end also gates 2-pool cycles through it.
pub(super) fn passes_spot_prefilter(
    pool_a: &PoolState,
    pool_b: &PoolState,
    shared_token: Address,
) -> bool {
    let (Some((cost_n, cost_d)), Some((yield_n, yield_d))) = (
        marginal_price_fraction(pool_a, shared_token),
        marginal_price_fraction(pool_b, shared_token),
    ) else {
        return true;
    };
    let (Some((fa_n, fa_d)), Some((fb_n, fb_d))) = (fee_fraction(pool_a), fee_fraction(pool_b))
    else {
        return true;
    };

    // Gross cycle rate = (yield_n·cost_d) / (yield_d·cost_n), scaled by the
    // fee factors ((fa_d−fa_n)/fa_d)·((fb_d−fb_n)/fb_d). Require it to beat
    // the safety ratio SAFETY_NUM/SAFETY_DEN:
    //   yield_n·cost_d·(fa_d−fa_n)·(fb_d−fb_n)·SAFETY_DEN
    //     > yield_d·cost_n·fa_d·fb_d·SAFETY_NUM
    let lhs = U512::from(yield_n)
        * U512::from(cost_d)
        * U512::from(fa_d - fa_n.min(fa_d))
        * U512::from(fb_d - fb_n.min(fb_d))
        * U512::from(PREFILTER_SAFETY_DEN);
    let rhs = U512::from(yield_d)
        * U512::from(cost_n)
        * U512::from(fa_d)
        * U512::from(fb_d)
        * U512::from(PREFILTER_SAFETY_NUM);
    lhs > rhs
}

/// Marginal spot price of `shared_token` expressed in the pool's other token,
/// as an exact fraction `(numerator, denominator)`:
/// - V2-family: reserve ratio of the other token over the shared-token reserve
/// - V3/V4: `sqrtPriceX96² / 2^192` (token1 per token0), pre-shifted by 2^64
///   on both sides to keep cross-multiplications compact
///
/// Returns `None` for pool types without a local closed-form spot price; the
/// caller then skips filtering for that pair.
fn marginal_price_fraction(pool: &PoolState, shared_token: Address) -> Option<(U256, U256)> {
    match pool {
        PoolState::UniswapV2(v2) => {
            if v2.reserve0 == 0 || v2.reserve1 == 0 {
                return None;
            }
            if v2.info.token0 == shared_token {
                Some((U256::from(v2.reserve1), U256::from(v2.reserve0)))
            } else if v2.info.token1 == shared_token {
                Some((U256::from(v2.reserve0), U256::from(v2.reserve1)))
            } else {
                None
            }
        }
        PoolState::TraderJoeLB(lb) => {
            if lb.reserve_x == 0 || lb.reserve_y == 0 {
                return None;
            }
            if lb.info.token0 == shared_token {
                Some((U256::from(lb.reserve_y), U256::from(lb.reserve_x)))
            } else if lb.info.token1 == shared_token {
                Some((U256::from(lb.reserve_x), U256::from(lb.reserve_y)))
            } else {
                None
            }
        }
        PoolState::Pendle(p) => {
            if p.total_pt == 0 || p.total_sy == 0 {
                return None;
            }
            if p.info.token0 == shared_token {
                Some((U256::from(p.total_sy), U256::from(p.total_pt)))
            } else if p.info.token1 == shared_token {
                Some((U256::from(p.total_pt), U256::from(p.total_sy)))
            } else {
                None
            }
        }
        PoolState::UniswapV3(_) | PoolState::UniswapV4(_) => {
            let sqrt_price_x96 = v3_style_sqrt_price_x96(pool)?;
            let (token0, token1) = pool.token_pair();
            // Guard against absurd prices (≥ 2^128 would overflow the compact
            // fraction below); skip filtering instead.
            if sqrt_price_x96.is_zero() || sqrt_price_x96 >= (U256::from(1u8) << 128usize) {
                return None;
            }
            // p01 = sqrtP²/2^192, rescaled: numerator = sqrtP² >> 128 (< 2^128),
            // denominator = 2^64 — relative truncation error ≤ 2^-64, ample for a filter.
            let s = U512::from(sqrt_price_x96);
            let sq = ((s * s) >> 128usize).to::<u128>();
            if sq == 0 {
                return None;
            }
            if token0 == shared_token {
                Some((U256::from(sq), U256::from(1u128 << 64)))
            } else if token1 == shared_token {
                Some((U256::from(1u128 << 64), U256::from(sq)))
            } else {
                None
            }
        }
        _ => None,
    }
}

/// `sqrtPriceX96` for concentrated-liquidity variants that share the V3 field
/// layout; `None` for every other pool type.
fn v3_style_sqrt_price_x96(pool: &PoolState) -> Option<U256> {
    match pool {
        PoolState::UniswapV3(p) => Some(p.sqrt_price_x96),
        PoolState::UniswapV4(p) => Some(p.sqrt_price_x96),
        PoolState::PancakeInfinity(p) => Some(p.sqrt_price_x96),
        _ => None,
    }
}

/// Pool fee as an exact fraction, unit resolved by the canonical
/// [`FeeTier`] map (see [`PoolInfo::fee_tier`]). Pendle is simulated fee-free
/// upstream. Returns `None` for pool types without a quoted fee.
fn fee_fraction(pool: &PoolState) -> Option<(u64, u64)> {
    match pool {
        PoolState::UniswapV2(_)
        | PoolState::TraderJoeLB(_)
        | PoolState::UniswapV3(_)
        | PoolState::UniswapV4(_)
        | PoolState::Pendle(_) => {
            let (num, den) = pool.info().fee_tier().fraction();
            Some((num as u64, den as u64))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mev::detectors::DetectionPath;

    #[test]
    fn build_arb_opportunity_stamps_replay_path() {
        let opp = build_arb_opportunity(ArbOpportunityInput {
            strategy: Strategy::TwoHopArb,
            block_number: 1,
            tx_index: 0,
            timestamp: 100,
            pool_a: Address::repeat_byte(1),
            pool_b: Address::repeat_byte(2),
            token_in: Address::repeat_byte(3),
            token_out: Address::repeat_byte(4),
            input_amount: 1_000,
            expected_profit: U256::from(10u64),
            raw_profit: None,
            slippage: SlippageProfits {
                p1: None,
                m1: None,
                p2: None,
                m2: None,
            },
            gas_cost_wei: 21_000,
            path: None,
            route_tokens: None,
            pool_manager: None,
        });
        assert_eq!(opp.detection_path, Some(DetectionPath::Replay));
        assert_eq!(opp.strategy, Strategy::TwoHopArb);
    }

    fn pancake_infinity_pool(
        singleton: Address,
        pool_id: [u8; 32],
        token0: Address,
        token1: Address,
    ) -> PoolState {
        use crate::pool::state::{PoolInfo, UniswapV3PoolState};
        let synthetic = Address::from_slice(&pool_id[12..]);
        PoolState::PancakeInfinity(UniswapV3PoolState {
            info: PoolInfo {
                address: synthetic,
                token0,
                token1,
                fee: 3000,
                dex_type: DexType::PancakeInfinity,
                pool_id: Some(pool_id),
                factory: Some(singleton),
                ..Default::default()
            },
            sqrt_price_x96: U256::from(1u64) << 96,
            tick: 0,
            liquidity: 1_000_000,
            ticks: std::collections::BTreeMap::new(),
            fee_growth_global_0_x128: U256::ZERO,
            fee_growth_global_1_x128: U256::ZERO,
        })
    }

    #[test]
    fn singleton_route_identity_uses_full_pool_ids() {
        let singleton = Address::repeat_byte(0x44);
        let mut id_a = [0u8; 32];
        id_a[0] = 1;
        id_a[31] = 0xaa;
        let mut id_b = [0u8; 32];
        id_b[0] = 2;
        id_b[31] = 0xbb;
        let token_in = Address::repeat_byte(0x11);
        let token_out = Address::repeat_byte(0x22);
        let mut pm = PoolManager::new().with_chain_id(97);
        let state_a = pancake_infinity_pool(singleton, id_a, token_in, token_out);
        let state_b = pancake_infinity_pool(singleton, id_b, token_out, token_in);
        let addr_a = state_a.info().address;
        let addr_b = state_b.info().address;
        pm.add_pool(state_a);
        pm.add_pool(state_b);

        let opp = build_arb_opportunity(ArbOpportunityInput {
            strategy: Strategy::TwoHopArb,
            block_number: 1,
            tx_index: 0,
            timestamp: 100,
            pool_a: addr_a,
            pool_b: addr_b,
            token_in,
            token_out,
            input_amount: 1_000,
            expected_profit: U256::from(10u64),
            raw_profit: None,
            slippage: SlippageProfits {
                p1: None,
                m1: None,
                p2: None,
                m2: None,
            },
            gas_cost_wei: 21_000,
            path: None,
            route_tokens: None,
            pool_manager: Some(&pm),
        });

        let keys = opp.pool_keys.expect("singleton route keys");
        assert_eq!(keys.len(), 2);
        assert!(keys
            .iter()
            .all(|key| key.contains("evm_singleton_typed_pool")));
        assert!(keys.iter().all(|key| !key.ends_with(&"0".repeat(40))));
        let canonical = opp.canonical_id.expect("canonical id");
        assert!(canonical.contains(&keys[0]));
        assert!(canonical.contains(&keys[1]));
        assert_ne!(keys[0], keys[1]);
    }

    #[test]
    fn slippage_profits_zero_input_is_all_none() {
        let s = slippage_profits(0, |_| Some(U256::from(1u64)));
        assert!(s.p1.is_none() && s.m1.is_none() && s.p2.is_none() && s.m2.is_none());
    }
}
