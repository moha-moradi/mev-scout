//! Pure paper ledger — gas wallet + greedy per-block fill selection.
//!
//! No I/O. Wallet delta per fill is a **single** subtraction:
//! `wallet += expected_profit - gas_cost_wei` (never debit gas then credit net).
use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap, HashSet};

use alloy::primitives::{Address, U256};

use crate::paper::inclusion::{BidPolicy, InclusionOutcome};
use crate::paper::sim::{commit_outcome, pools_of_opp, simulate_candidate, SimPolicy, SimSeeds};
use crate::paper::types::{
    ExecAttempt, FillSkipReason, LedgerResult, PaperFill, PaperSkip, SimMode,
};
use crate::types::{MevOpportunity, Strategy};

/// Hard safety cap so a pathological block cannot produce a huge session.
pub const HARD_MAX_FILLS_PER_BLOCK: usize = 32;

/// A-07/A-08/A-09: forensic rows flagged `out_of_core` (GMX/sAVAX/Pendle) are
/// excluded from core sim/exec/ranking. Detection keeps them with their
/// mechanism tags; the ledger records a counted `OutOfCore` skip so the
/// disposition is visible instead of a silent drop.
fn is_out_of_core(opp: &MevOpportunity) -> bool {
    opp.has_tag(crate::types::tags::OUT_OF_CORE)
}

/// The full admission decision for one opportunity against the *current*
/// wallet and per-block fill state. Shared by the batch [`LedgerPolicy::apply`]
/// and the incremental [`crate::paper::PaperLedgerState`] so the two engines
/// cannot drift apart.
pub(super) enum FillDecision {
    Skip(FillSkipReason),
    Fill {
        gross: u128,
        gas: u128,
        net: i128,
        pools: Vec<Address>,
    },
}

/// Ledger knobs (from `[paper]` config + CLI).
#[derive(Debug, Clone, Copy)]
pub struct LedgerPolicy {
    pub starting_gas_wei: u128,
    pub reserve_wei: u128,
    /// Soft cap; also clamped to [`HARD_MAX_FILLS_PER_BLOCK`].
    pub max_fills_per_block: usize,
}

impl Default for LedgerPolicy {
    fn default() -> Self {
        Self {
            starting_gas_wei: default_starting_gas_wei(),
            reserve_wei: 0,
            max_fills_per_block: HARD_MAX_FILLS_PER_BLOCK,
        }
    }
}

/// Default: 10 native units (10 × 10^18 wei).
pub fn default_starting_gas_wei() -> u128 {
    10 * 10u128.pow(18)
}

/// Strategies whose `expected_profit` is native-normalized for paper accounting.
pub fn is_native_eligible(strategy: Strategy) -> bool {
    matches!(
        strategy,
        Strategy::TwoHopArb | Strategy::MultiHopArb | Strategy::Jit | Strategy::Backrun
    )
}

fn u256_to_u128(v: U256) -> u128 {
    // Saturate on overflow — paper ledger is research accounting, not consensus.
    if v > U256::from(u128::MAX) {
        u128::MAX
    } else {
        v.to::<u128>()
    }
}

fn net_wei(opp: &MevOpportunity) -> i128 {
    let gross = u256_to_u128(opp.expected_profit) as i128;
    let gas = opp.gas_cost_wei as i128;
    gross - gas
}

/// Gate order is load-bearing: the cheapest/most-decisive rejection wins, and
/// the wallet check reads the balance *before* any fill in this block.
pub(super) fn decide_fill(
    opp: &MevOpportunity,
    wallet: u128,
    reserve_wei: u128,
    used_pools: &HashSet<Address>,
    fills_this_block: usize,
    max_fills: usize,
) -> FillDecision {
    if is_out_of_core(opp) {
        return FillDecision::Skip(FillSkipReason::OutOfCore);
    }
    if !is_native_eligible(opp.strategy) {
        return FillDecision::Skip(FillSkipReason::NotNativeUnit);
    }
    let net = net_wei(opp);
    if net <= 0 {
        return FillDecision::Skip(FillSkipReason::NonPositiveNet);
    }
    if fills_this_block >= max_fills {
        return FillDecision::Skip(FillSkipReason::MaxFillsPerBlock);
    }
    let surplus = wallet.saturating_sub(reserve_wei);
    if opp.gas_cost_wei > surplus {
        return FillDecision::Skip(FillSkipReason::InsufficientGas);
    }
    let pools = pools_of(opp);
    if pools.iter().any(|p| used_pools.contains(p)) {
        return FillDecision::Skip(FillSkipReason::PoolConflict);
    }
    FillDecision::Fill {
        gross: u256_to_u128(opp.expected_profit),
        gas: opp.gas_cost_wei,
        net,
        pools,
    }
}

/// Flash fee already netted into each simulated fill's `sim_gross_wei`.
/// Exposed for reporting/attribution only — subtracting it from the ledger
/// again would double-count (C-05).
fn funding_fee_of(fills: &[PaperFill], sim: &SimPolicy) -> u128 {
    fills
        .iter()
        .filter(|f| f.repay_ok && f.borrowed_wei > 0)
        .map(|f| sim.flash_loan_fee(f.borrowed_wei))
        .fold(0u128, |acc, fee| acc.saturating_add(fee))
}

fn exec_skip(
    block: u64,
    tx_index: Option<usize>,
    cid: &Option<String>,
    strategy: &str,
    reason: FillSkipReason,
) -> PaperSkip {
    PaperSkip {
        block_number: block,
        tx_index,
        canonical_id: cid.clone(),
        strategy: strategy.to_string(),
        reason,
    }
}

fn apply_wallet_delta(wallet: &mut u128, peak: &mut u128, max_drawdown: &mut u128, delta: i128) {
    *wallet = wallet.saturating_add_signed(delta);
    if *wallet > *peak {
        *peak = *wallet;
    } else {
        let dd = peak.saturating_sub(*wallet);
        if dd > *max_drawdown {
            *max_drawdown = dd;
        }
    }
}

fn pools_of(opp: &MevOpportunity) -> Vec<Address> {
    let mut pools = Vec::new();
    if !opp.pool_a.is_zero() {
        pools.push(opp.pool_a);
    }
    if !opp.pool_b.is_zero() {
        pools.push(opp.pool_b);
    }
    if let Some(path) = &opp.path {
        for p in path {
            if !p.is_zero() && !pools.contains(p) {
                pools.push(*p);
            }
        }
    }
    pools
}

/// Sort key: higher net first; then tx-anchored before mempool; then (tx_index, canonical_id).
fn sort_key(opp: &MevOpportunity) -> (i128, u8, usize, String) {
    let net = net_wei(opp);
    let mempool_rank = if opp.mempool_only { 1 } else { 0 };
    let cid = opp.canonical_id.clone().unwrap_or_default();
    // Negate net for ascending sort → descending net via BTreeMap reverse, or sort_by.
    (net, mempool_rank, opp.tx_index, cid)
}

/// Descending net, then tx-anchored before mempool, then (tx_index, canonical_id).
/// Must match the comparator inlined in the batch engine so the incremental
/// ledger books the same winner.
fn compare_opps(a: &MevOpportunity, b: &MevOpportunity) -> Ordering {
    sort_key(b)
        .0
        .cmp(&sort_key(a).0)
        .then_with(|| sort_key(a).1.cmp(&sort_key(b).1))
        .then_with(|| sort_key(a).2.cmp(&sort_key(b).2))
        .then_with(|| sort_key(a).3.cmp(&sort_key(b).3))
}

/// Stable per-order identity for a paper session.
///
/// The incremental ledger keys on this so an order is applied exactly once even
/// if a detector re-emits it (replay, pending re-quote). `canonical_id` is the
/// detector's stable identity; block/tx are folded in so the same route on a
/// different block (or a reorged block) stays a distinct order.
pub fn order_id(opp: &MevOpportunity) -> String {
    match &opp.canonical_id {
        Some(cid) => format!("{cid}|{}|{}", opp.block_number, opp.tx_index),
        None => format!(
            "{}|{}|{}|{}|{}",
            opp.strategy, opp.block_number, opp.tx_index, opp.pool_a, opp.pool_b
        ),
    }
}

/// Sizing provenance for one fill. The optimizer stamps the opportunity; a
/// detector quote stays the honest default.
fn sizing_of(opp: &MevOpportunity) -> crate::paper::SizingEvidence {
    opp.sizing_evidence
        .as_deref()
        .and_then(crate::paper::SizingEvidence::parse)
        .unwrap_or_default()
}

/// Running virtual wallet. Mirrors the batch engine's single-delta accounting
/// and high-water drawdown tracking, but carries state across passes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PaperWallet {
    pub starting_wei: u128,
    pub balance_wei: u128,
    pub peak_wei: u128,
    pub max_drawdown_wei: u128,
}

impl PaperWallet {
    pub fn new(starting_wei: u128) -> Self {
        Self {
            starting_wei,
            balance_wei: starting_wei,
            peak_wei: starting_wei,
            max_drawdown_wei: 0,
        }
    }

    /// Apply a signed wei delta (same arithmetic as `apply_wallet_delta`).
    pub fn apply(&mut self, delta: i128) {
        apply_wallet_delta(
            &mut self.balance_wei,
            &mut self.peak_wei,
            &mut self.max_drawdown_wei,
            delta,
        );
    }

    pub fn surplus(&self, reserve_wei: u128) -> u128 {
        self.balance_wei.saturating_sub(reserve_wei)
    }
}

/// Per-block fill accounting carried for the whole session, so a block that is
/// revisited (reorg or a late pass) keeps its fill cap and pool conflict set.
#[derive(Debug, Default)]
struct BlockLedger {
    used_pools: HashSet<Address>,
    fills: usize,
}

/// Deepest reorg the paper ledger will reconcile without flagging the session
/// as unsafe. Aligned with the pool-state reorg journal depth
/// (`DEFAULT_ANCESTOR_DEPTH = 64`): a deeper rewrite means the discovery state
/// we trusted may itself be inconsistent, so the caller should surface it.
pub const REORG_MAX_ROLLBACK_DEPTH: u64 = 64;

/// Outcome of a reorg rollback. `net_reverted_wei` is the signed profit removed
/// from the session by dropping orphan-block orders.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RollbackReport {
    pub last_trusted_block: u64,
    pub fills_removed: usize,
    pub skips_removed: usize,
    pub net_reverted_wei: i128,
    /// `head - last_trusted_block > REORG_MAX_ROLLBACK_DEPTH`.
    pub too_deep: bool,
}

impl RollbackReport {
    pub fn touched(&self) -> bool {
        self.fills_removed > 0 || self.skips_removed > 0
    }
}

/// Carried, incremental paper ledger for the live loop.
///
/// [`LedgerPolicy::apply`] recomputes the wallet from `starting_gas_wei` over an
/// ever-growing opportunity list — correct as a snapshot, but a backtest replay
/// rather than a bot that carries state. This type holds the wallet, per-block
/// gates, and an applied-order set across passes, and applies each new order
/// exactly once. The batch engine stays for `run`/backtest, where a single
/// ordered pass is the natural shape.
#[derive(Debug)]
pub struct PaperLedgerState {
    policy: LedgerPolicy,
    wallet: PaperWallet,
    /// Applied order id → block it was booked on. The block lets a reorg drop
    /// exactly the dedup keys it rewinds.
    seen: HashMap<String, u64>,
    blocks: BTreeMap<u64, BlockLedger>,
    fills: Vec<PaperFill>,
    skips: Vec<PaperSkip>,
    gross_total: u128,
    gas_total: u128,
    net_total: i128,
    best_net: i128,
    funding_fee_wei: u128,
    /// Fixed once a state-sim pass runs; used to rebuild the funding-fee total
    /// after a rollback (the fee is otherwise only folded into `sim_gross_wei`).
    sim: Option<SimPolicy>,
    /// Same-block auction model for live admission. `Off` reproduces the
    /// legacy unconditional-win ledger.
    bid: BidPolicy,
    start_block: Option<u64>,
    end_block: Option<u64>,
}

impl PaperLedgerState {
    pub fn new(policy: LedgerPolicy) -> Self {
        Self {
            wallet: PaperWallet::new(policy.starting_gas_wei),
            policy,
            seen: HashMap::new(),
            blocks: BTreeMap::new(),
            fills: Vec::new(),
            skips: Vec::new(),
            gross_total: 0,
            gas_total: 0,
            net_total: 0,
            best_net: 0,
            funding_fee_wei: 0,
            sim: None,
            bid: BidPolicy::off(),
            start_block: None,
            end_block: None,
        }
    }

    /// Attach the same-block auction policy. Must be called before ingesting;
    /// the ledger does not retroactively re-price already-booked orders.
    pub fn with_bid(mut self, bid: BidPolicy) -> Self {
        self.bid = bid;
        self
    }

    pub fn wallet(&self) -> PaperWallet {
        self.wallet
    }

    fn max_fills(&self) -> usize {
        self.policy
            .max_fills_per_block
            .clamp(1, HARD_MAX_FILLS_PER_BLOCK)
    }

    fn note_block(&mut self, block: u64) {
        self.start_block = Some(self.start_block.map_or(block, |b| b.min(block)));
        self.end_block = Some(self.end_block.map_or(block, |b| b.max(block)));
    }

    /// Roll back all paper state above `last_trusted_block`.
    ///
    /// Used by the live loop when `HeadTransition::Reorg` reports a rewind.
    /// The rollback follows `rewind_to` (dynamic), so orphan profit is always
    /// removed. When the rewind is deeper than [`REORG_MAX_ROLLBACK_DEPTH`] the
    /// report is flagged as `too_deep` so the caller can escalate (pause/mark the
    /// session unsafe), because pool/discovery state may not be trustworthy beyond
    /// that window — but the ledger itself is still made consistent.
    ///
    /// Wallet/gross/gas/net/drawdown are rebuilt from the surviving fills so the
    /// accounting stays consistent with the single-delta model.
    pub fn rollback_after(&mut self, head_block: u64, last_trusted_block: u64) -> RollbackReport {
        let depth = head_block.saturating_sub(last_trusted_block);
        let too_deep = depth > REORG_MAX_ROLLBACK_DEPTH;

        let fills_before = self.fills.len();
        let skips_before = self.skips.len();
        let net_before = self.net_total;

        self.fills.retain(|f| f.block_number <= last_trusted_block);
        self.skips.retain(|s| s.block_number <= last_trusted_block);
        self.blocks.retain(|block, _| *block <= last_trusted_block);
        self.seen.retain(|_, block| *block <= last_trusted_block);

        let fills_removed = fills_before - self.fills.len();
        let skips_removed = skips_before - self.skips.len();
        if fills_removed > 0 || skips_removed > 0 {
            self.rebuild_totals();
        }

        RollbackReport {
            last_trusted_block,
            fills_removed,
            skips_removed,
            net_reverted_wei: net_before - self.net_total,
            too_deep,
        }
    }

    fn rebuild_totals(&mut self) {
        self.wallet = PaperWallet::new(self.policy.starting_gas_wei);
        self.gross_total = 0;
        self.gas_total = 0;
        self.net_total = 0;
        self.best_net = 0;
        self.funding_fee_wei = 0;
        self.start_block = None;
        self.end_block = None;

        for fill in &self.fills {
            let block = fill.block_number;
            self.start_block = Some(self.start_block.map_or(block, |b| b.min(block)));
            self.end_block = Some(self.end_block.map_or(block, |b| b.max(block)));
            self.wallet.apply(fill.net_wei);
            self.gross_total = self.gross_total.saturating_add(fill.gross_wei);
            self.gas_total = self.gas_total.saturating_add(fill.gas_wei);
            self.net_total += fill.net_wei;
            if fill.net_wei > self.best_net {
                self.best_net = fill.net_wei;
            }
            if fill.borrowed_wei > 0 && fill.sim_mode == SimMode::StateSim {
                if let Some(sim) = self.sim {
                    self.funding_fee_wei = self
                        .funding_fee_wei
                        .saturating_add(sim.flash_loan_fee(fill.borrowed_wei));
                }
            }
        }
        // Preserve block span known from surviving skips too (a block can be all-skips).
        for skip in &self.skips {
            let block = skip.block_number;
            self.start_block = Some(self.start_block.map_or(block, |b| b.min(block)));
            self.end_block = Some(self.end_block.map_or(block, |b| b.max(block)));
        }
    }

    fn skip(
        &mut self,
        block: u64,
        tx_index: Option<usize>,
        canonical_id: Option<String>,
        strategy: &str,
        reason: FillSkipReason,
    ) {
        self.skips.push(exec_skip(
            block,
            tx_index,
            &canonical_id,
            strategy,
            reason,
        ));
    }

    /// Apply new opportunities with the assumed (no re-quote) engine.
    ///
    /// Only orders not yet seen are considered; a repeated ingest of the same
    /// slice is a no-op and never re-credits profit.
    pub fn ingest_assumed(&mut self, opps: &[MevOpportunity]) -> LedgerResult {
        let mut by_block: BTreeMap<u64, Vec<&MevOpportunity>> = BTreeMap::new();
        for opp in opps {
            if self.seen.contains_key(&order_id(opp)) {
                continue;
            }
            by_block.entry(opp.block_number).or_default().push(opp);
        }
        for (block, mut block_opps) in by_block {
            block_opps.sort_by(|a, b| compare_opps(a, b));
            self.note_block(block);
            let max_fills = self.max_fills();
            for opp in block_opps {
                if self.seen.insert(order_id(opp), block).is_some() {
                    continue;
                }
                self.apply_assumed_one(block, opp, max_fills);
            }
        }
        self.result()
    }

    fn apply_assumed_one(&mut self, block: u64, opp: &MevOpportunity, max_fills: usize) {
        let strategy = opp.strategy.to_string();
        let cid = opp.canonical_id.clone();
        let tx_index = if opp.mempool_only {
            None
        } else {
            Some(opp.tx_index)
        };
        let fills_this_block = self.blocks.entry(block).or_default().fills;
        let decision = {
            let block_state = self.blocks.entry(block).or_default();
            decide_fill(
                opp,
                self.wallet.balance_wei,
                self.policy.reserve_wei,
                &block_state.used_pools,
                fills_this_block,
                max_fills,
            )
        };
        match decision {
            FillDecision::Skip(reason) => {
                self.skip(block, tx_index, cid, &strategy, reason);
            }
            FillDecision::Fill {
                gross,
                gas,
                net,
                pools,
            } => {
                let order = order_id(opp);
                let bid_wei = match self.bid.decide(&order, gross, net) {
                    InclusionOutcome::Won { bid_wei } => bid_wei,
                    InclusionOutcome::Outbid { .. } => {
                        self.skip(block, tx_index, cid, &strategy, FillSkipReason::Outbid);
                        return;
                    }
                    InclusionOutcome::NotIncluded => {
                        self.skip(
                            block,
                            tx_index,
                            cid,
                            &strategy,
                            FillSkipReason::BidUnprofitable,
                        );
                        return;
                    }
                };
                // The bid is paid on top of gas, so it is part of the cost
                // basis; the credited delta is `net - bid`.
                let total_gas = gas.saturating_add(bid_wei);
                let delta = net - bid_wei as i128;
                let wallet_before = self.wallet.balance_wei;
                self.wallet.apply(delta);
                let wallet_after = self.wallet.balance_wei;
                let block_state = self.blocks.entry(block).or_default();
                for p in &pools {
                    block_state.used_pools.insert(*p);
                }
                block_state.fills += 1;
                self.fills.push(PaperFill {
                    block_number: block,
                    tx_index,
                    canonical_id: cid,
                    strategy,
                    order_id: Some(order.clone()),
                    sizing: sizing_of(opp),
                    gross_wei: gross,
                    gas_wei: total_gas,
                    net_wei: delta,
                    bid_wei,
                    wallet_before,
                    wallet_after,
                    pools,
                    mempool_only: opp.mempool_only,
                    sim_mode: SimMode::Assumed,
                    sim_gross_wei: gross,
                    sim_net_wei: net,
                    borrowed_wei: 0,
                    repay_ok: true,
                    state_drift: false,
                    exec_mode: None,
                    exec_status: None,
                    exec_gas_used: None,
                    exec_net_wei: None,
                    tx_hash: None,
                    tags: opp.tags.clone(),
                });
                self.gross_total = self.gross_total.saturating_add(gross);
                self.gas_total = self.gas_total.saturating_add(total_gas);
                self.net_total += delta;
                if delta > self.best_net {
                    self.best_net = delta;
                }
            }
        }
    }

    /// Apply new opportunities with overlay re-quote (state sim).
    ///
    /// Each ingest call opens a fresh overlay per block, matching the batch
    /// engine (a pass handles a contiguous new range). Gates mirror
    /// [`LedgerPolicy::apply_simulated`] exactly.
    pub fn ingest_simulated(
        &mut self,
        opps: &[MevOpportunity],
        seeds: &SimSeeds,
        sim: &SimPolicy,
        pm: Option<&crate::pool::state::PoolManager>,
    ) -> LedgerResult {
        self.sim = Some(*sim);
        let mut by_block: BTreeMap<u64, Vec<&MevOpportunity>> = BTreeMap::new();
        for opp in opps {
            if self.seen.contains_key(&order_id(opp)) {
                continue;
            }
            by_block.entry(opp.block_number).or_default().push(opp);
        }
        for (block, mut block_opps) in by_block {
            block_opps.sort_by(|a, b| compare_opps(a, b));
            self.note_block(block);
            let max_fills = self.max_fills();
            let mut overlay: HashMap<Address, crate::pool::state::PoolState> = HashMap::new();
            let mut overlay_tx: HashMap<Address, usize> = HashMap::new();
            for opp in block_opps {
                if self.seen.insert(order_id(opp), block).is_some() {
                    continue;
                }
                self.apply_simulated_one(
                    block,
                    opp,
                    max_fills,
                    seeds,
                    sim,
                    pm,
                    &mut overlay,
                    &mut overlay_tx,
                );
            }
        }
        self.result()
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_simulated_one(
        &mut self,
        block: u64,
        opp: &MevOpportunity,
        max_fills: usize,
        seeds: &SimSeeds,
        sim: &SimPolicy,
        pm: Option<&crate::pool::state::PoolManager>,
        overlay: &mut HashMap<Address, crate::pool::state::PoolState>,
        overlay_tx: &mut HashMap<Address, usize>,
    ) {
        let strategy = opp.strategy.to_string();
        let cid = opp.canonical_id.clone();
        let tx_index = if opp.mempool_only {
            None
        } else {
            Some(opp.tx_index)
        };
        let fills_this_block = self.blocks.entry(block).or_default().fills;

        if is_out_of_core(opp) {
            self.skip(block, tx_index, cid, &strategy, FillSkipReason::OutOfCore);
            return;
        }
        if !is_native_eligible(opp.strategy) {
            self.skip(
                block,
                tx_index,
                cid,
                &strategy,
                FillSkipReason::NotNativeUnit,
            );
            return;
        }
        if net_wei(opp) <= 0 {
            self.skip(
                block,
                tx_index,
                cid,
                &strategy,
                FillSkipReason::NonPositiveNet,
            );
            return;
        }
        if fills_this_block >= max_fills {
            self.skip(
                block,
                tx_index,
                cid,
                &strategy,
                FillSkipReason::MaxFillsPerBlock,
            );
            return;
        }
        if opp.gas_cost_wei > self.wallet.surplus(self.policy.reserve_wei) {
            self.skip(
                block,
                tx_index,
                cid,
                &strategy,
                FillSkipReason::InsufficientGas,
            );
            return;
        }

        let outcome = match simulate_candidate(opp, seeds, overlay, overlay_tx, sim, pm) {
            Ok(outcome) => outcome,
            Err(fail) => {
                self.skip(block, tx_index, cid, &strategy, fail.to_skip());
                return;
            }
        };

        let net = outcome.sim_net_wei;
        let gross = outcome.sim_gross_wei;
        let gas = opp.gas_cost_wei;
        let order = order_id(opp);
        let bid_wei = match self.bid.decide(&order, gross, net) {
            InclusionOutcome::Won { bid_wei } => bid_wei,
            InclusionOutcome::Outbid { .. } => {
                self.skip(block, tx_index, cid, &strategy, FillSkipReason::Outbid);
                return;
            }
            InclusionOutcome::NotIncluded => {
                self.skip(
                    block,
                    tx_index,
                    cid,
                    &strategy,
                    FillSkipReason::BidUnprofitable,
                );
                return;
            }
        };
        // Only a won auction commits the overlay: an outbid/unprofitable order
        // never hit the chain, so the market is not moved by us.
        let total_gas = gas.saturating_add(bid_wei);
        let delta = net - bid_wei as i128;
        let wallet_before = self.wallet.balance_wei;
        self.wallet.apply(delta);
        let wallet_after = self.wallet.balance_wei;
        commit_outcome(overlay, overlay_tx, &outcome, opp.tx_index);
        let pools = pools_of_opp(opp);
        self.blocks.entry(block).or_default().fills += 1;
        if outcome.repay_ok && outcome.borrowed_wei > 0 {
            self.funding_fee_wei = self
                .funding_fee_wei
                .saturating_add(sim.flash_loan_fee(outcome.borrowed_wei));
        }
        self.fills.push(PaperFill {
            block_number: block,
            tx_index,
            canonical_id: cid,
            strategy,
            order_id: Some(order.clone()),
            sizing: crate::paper::types::SizingEvidence::DetectorQuote,
            gross_wei: gross,
            gas_wei: total_gas,
            net_wei: delta,
            bid_wei,
            wallet_before,
            wallet_after,
            pools,
            mempool_only: opp.mempool_only,
            sim_mode: SimMode::StateSim,
            sim_gross_wei: outcome.sim_gross_wei,
            sim_net_wei: outcome.sim_net_wei,
            borrowed_wei: outcome.borrowed_wei,
            repay_ok: outcome.repay_ok,
            state_drift: outcome.state_drift,
            exec_mode: None,
            exec_status: None,
            exec_gas_used: None,
            exec_net_wei: None,
            tx_hash: None,
            tags: opp.tags.clone(),
        });
        self.gross_total = self.gross_total.saturating_add(gross);
        self.gas_total = self.gas_total.saturating_add(total_gas);
        self.net_total += delta;
        if delta > self.best_net {
            self.best_net = delta;
        }
    }

    /// Snapshot the accumulated ledger. Cloning keeps the returned value usable
    /// by the existing report/persist callers without borrowing the state.
    pub fn result(&self) -> LedgerResult {
        LedgerResult {
            starting_gas_wei: self.policy.starting_gas_wei,
            ending_gas_wei: self.wallet.balance_wei,
            reserve_wei: self.policy.reserve_wei,
            max_drawdown_wei: self.wallet.max_drawdown_wei,
            fills: self.fills.clone(),
            skips: self.skips.clone(),
            gross_wei: self.gross_total,
            gas_wei: self.gas_total,
            net_profit_wei: self.net_total,
            best_net_wei: self.best_net,
            start_block: self.start_block,
            end_block: self.end_block,
            sim_mode: SimMode::Assumed,
            replay_blocks: 0,
            log_only_blocks: 0,
            seed_budget: 0,
            seeds_recorded: 0,
            seeds_capped: 0,
            exec_mode: "none".to_string(),
            exec_ok: 0,
            exec_revert: 0,
            revert_gas_wei: 0,
            exec_loss_wei: 0,
            setup_gas_wei: 0,
            recon_pass: None,
            recon_fail: None,
            recon_unverifiable: None,
            funding_fee_wei: self.funding_fee_wei,
            revert_gas_cost_wei: 0,
            basefee_wei: None,
            priority_fee_wei: None,
            sim_block: None,
            native_usd: None,
            manipulation_risk: false,
        }
    }
}

impl LedgerPolicy {
    /// Apply the ledger over `opportunities`. Pure — no I/O.
    pub fn apply(&self, opportunities: &[MevOpportunity]) -> LedgerResult {
        let max_fills = self.max_fills_per_block.clamp(1, HARD_MAX_FILLS_PER_BLOCK);
        let mut wallet = self.starting_gas_wei;
        let mut peak = wallet;
        let mut max_drawdown: u128 = 0;
        let mut fills: Vec<PaperFill> = Vec::new();
        let mut skips: Vec<PaperSkip> = Vec::new();
        let mut gross_total: u128 = 0;
        let mut gas_total: u128 = 0;
        let mut net_total: i128 = 0;
        let mut best_net: i128 = 0;
        let mut start_block: Option<u64> = None;
        let mut end_block: Option<u64> = None;

        // Group by block (BTreeMap keeps chronological order).
        let mut by_block: BTreeMap<u64, Vec<&MevOpportunity>> = BTreeMap::new();
        for opp in opportunities {
            by_block.entry(opp.block_number).or_default().push(opp);
            start_block = Some(start_block.map_or(opp.block_number, |b| b.min(opp.block_number)));
            end_block = Some(end_block.map_or(opp.block_number, |b| b.max(opp.block_number)));
        }

        for (block, mut opps) in by_block {
            opps.sort_by(|a, b| {
                // Descending net, then mempool last, then tx_index, then canonical_id.
                sort_key(b)
                    .0
                    .cmp(&sort_key(a).0)
                    .then_with(|| sort_key(a).1.cmp(&sort_key(b).1))
                    .then_with(|| sort_key(a).2.cmp(&sort_key(b).2))
                    .then_with(|| sort_key(a).3.cmp(&sort_key(b).3))
            });

            let mut used_pools: HashSet<Address> = HashSet::new();
            let mut fills_this_block = 0usize;

            for opp in opps {
                let strategy = opp.strategy.to_string();
                let cid = opp.canonical_id.clone();
                let tx_index = if opp.mempool_only {
                    None
                } else {
                    Some(opp.tx_index)
                };

                if is_out_of_core(opp) {
                    skips.push(PaperSkip {
                        block_number: block,
                        tx_index,
                        canonical_id: cid,
                        strategy,
                        reason: FillSkipReason::OutOfCore,
                    });
                    continue;
                }

                if !is_native_eligible(opp.strategy) {
                    skips.push(PaperSkip {
                        block_number: block,
                        tx_index,
                        canonical_id: cid,
                        strategy,
                        reason: FillSkipReason::NotNativeUnit,
                    });
                    continue;
                }

                let net = net_wei(opp);
                if net <= 0 {
                    skips.push(PaperSkip {
                        block_number: block,
                        tx_index,
                        canonical_id: cid,
                        strategy,
                        reason: FillSkipReason::NonPositiveNet,
                    });
                    continue;
                }

                if fills_this_block >= max_fills {
                    skips.push(PaperSkip {
                        block_number: block,
                        tx_index,
                        canonical_id: cid,
                        strategy,
                        reason: FillSkipReason::MaxFillsPerBlock,
                    });
                    continue;
                }

                let surplus = wallet.saturating_sub(self.reserve_wei);
                if opp.gas_cost_wei > surplus {
                    skips.push(PaperSkip {
                        block_number: block,
                        tx_index,
                        canonical_id: cid,
                        strategy,
                        reason: FillSkipReason::InsufficientGas,
                    });
                    continue;
                }

                let pools = pools_of(opp);
                if pools.iter().any(|p| used_pools.contains(p)) {
                    skips.push(PaperSkip {
                        block_number: block,
                        tx_index,
                        canonical_id: cid,
                        strategy,
                        reason: FillSkipReason::PoolConflict,
                    });
                    continue;
                }

                // Single wallet delta: expected_profit - gas (never debit+credit).
                let gross = u256_to_u128(opp.expected_profit);
                let gas = opp.gas_cost_wei;
                let wallet_before = wallet;
                // net is positive here; apply as signed then clamp.
                if net >= 0 {
                    wallet = wallet.saturating_add(net as u128);
                } else {
                    wallet = wallet.saturating_sub((-net) as u128);
                }
                let wallet_after = wallet;

                if wallet_after > peak {
                    peak = wallet_after;
                } else {
                    let dd = peak.saturating_sub(wallet_after);
                    if dd > max_drawdown {
                        max_drawdown = dd;
                    }
                }

                for p in &pools {
                    used_pools.insert(*p);
                }
                fills_this_block += 1;
                fills.push(PaperFill {
                    block_number: block,
                    tx_index,
                    canonical_id: cid,
                    strategy,
                    order_id: Some(order_id(opp)),
                    sizing: sizing_of(opp),
                    gross_wei: gross,
                    gas_wei: gas,
                    net_wei: net,
                    bid_wei: 0,
                    wallet_before,
                    wallet_after,
                    pools,
                    mempool_only: opp.mempool_only,
                    sim_mode: SimMode::Assumed,
                    sim_gross_wei: gross,
                    sim_net_wei: net,
                    borrowed_wei: 0,
                    repay_ok: true,
                    state_drift: false,
                    exec_mode: None,
                    exec_status: None,
                    exec_gas_used: None,
                    exec_net_wei: None,
                    tx_hash: None,
                    tags: opp.tags.clone(),
                });
                gross_total = gross_total.saturating_add(gross);
                gas_total = gas_total.saturating_add(gas);
                net_total += net;
                if net > best_net {
                    best_net = net;
                }
            }
        }

        LedgerResult {
            starting_gas_wei: self.starting_gas_wei,
            ending_gas_wei: wallet,
            reserve_wei: self.reserve_wei,
            max_drawdown_wei: max_drawdown,
            fills,
            skips,
            gross_wei: gross_total,
            gas_wei: gas_total,
            net_profit_wei: net_total,
            best_net_wei: best_net,
            start_block,
            end_block,
            sim_mode: SimMode::Assumed,
            replay_blocks: 0,
            log_only_blocks: 0,
            seed_budget: 0,
            seeds_recorded: 0,
            seeds_capped: 0,
            exec_mode: "none".to_string(),
            exec_ok: 0,
            exec_revert: 0,
            revert_gas_wei: 0,
            exec_loss_wei: 0,
            setup_gas_wei: 0,
            recon_pass: None,
            recon_fail: None,
            recon_unverifiable: None,
            funding_fee_wei: 0,
            revert_gas_cost_wei: 0,
            basefee_wei: None,
            priority_fee_wei: None,
            sim_block: None,
            native_usd: None,
            manipulation_risk: false,
        }
    }

    /// State-sim ledger: same gates 1–4 as [`Self::apply`], gate 5 replaced by
    /// overlay re-quote. Consideration order stays net-descending; overlay
    /// commits on accept.
    pub fn apply_simulated(
        &self,
        opportunities: &[MevOpportunity],
        seeds: &SimSeeds,
        sim: &SimPolicy,
        pm: Option<&crate::pool::state::PoolManager>,
    ) -> LedgerResult {
        let max_fills = self.max_fills_per_block.clamp(1, HARD_MAX_FILLS_PER_BLOCK);
        let mut wallet = self.starting_gas_wei;
        let mut peak = wallet;
        let mut max_drawdown: u128 = 0;
        let mut fills: Vec<PaperFill> = Vec::new();
        let mut skips: Vec<PaperSkip> = Vec::new();
        let mut gross_total: u128 = 0;
        let mut gas_total: u128 = 0;
        let mut net_total: i128 = 0;
        let mut best_net: i128 = 0;
        let mut start_block: Option<u64> = None;
        let mut end_block: Option<u64> = None;

        let mut by_block: BTreeMap<u64, Vec<&MevOpportunity>> = BTreeMap::new();
        for opp in opportunities {
            by_block.entry(opp.block_number).or_default().push(opp);
            start_block = Some(start_block.map_or(opp.block_number, |b| b.min(opp.block_number)));
            end_block = Some(end_block.map_or(opp.block_number, |b| b.max(opp.block_number)));
        }

        for (block, mut opps) in by_block {
            opps.sort_by(|a, b| {
                sort_key(b)
                    .0
                    .cmp(&sort_key(a).0)
                    .then_with(|| sort_key(a).1.cmp(&sort_key(b).1))
                    .then_with(|| sort_key(a).2.cmp(&sort_key(b).2))
                    .then_with(|| sort_key(a).3.cmp(&sort_key(b).3))
            });

            let mut overlay: HashMap<Address, crate::pool::state::PoolState> = HashMap::new();
            let mut overlay_tx: HashMap<Address, usize> = HashMap::new();
            let mut fills_this_block = 0usize;

            for opp in opps {
                let strategy = opp.strategy.to_string();
                let cid = opp.canonical_id.clone();
                let tx_index = if opp.mempool_only {
                    None
                } else {
                    Some(opp.tx_index)
                };

                if is_out_of_core(opp) {
                    skips.push(PaperSkip {
                        block_number: block,
                        tx_index,
                        canonical_id: cid,
                        strategy,
                        reason: FillSkipReason::OutOfCore,
                    });
                    continue;
                }

                if !is_native_eligible(opp.strategy) {
                    skips.push(PaperSkip {
                        block_number: block,
                        tx_index,
                        canonical_id: cid,
                        strategy,
                        reason: FillSkipReason::NotNativeUnit,
                    });
                    continue;
                }

                // Claimed net gate (same as assumed) — avoids simulating dust.
                let claimed_net = net_wei(opp);
                if claimed_net <= 0 {
                    skips.push(PaperSkip {
                        block_number: block,
                        tx_index,
                        canonical_id: cid,
                        strategy,
                        reason: FillSkipReason::NonPositiveNet,
                    });
                    continue;
                }

                if fills_this_block >= max_fills {
                    skips.push(PaperSkip {
                        block_number: block,
                        tx_index,
                        canonical_id: cid,
                        strategy,
                        reason: FillSkipReason::MaxFillsPerBlock,
                    });
                    continue;
                }

                let surplus = wallet.saturating_sub(self.reserve_wei);
                if opp.gas_cost_wei > surplus {
                    skips.push(PaperSkip {
                        block_number: block,
                        tx_index,
                        canonical_id: cid,
                        strategy,
                        reason: FillSkipReason::InsufficientGas,
                    });
                    continue;
                }

                let outcome =
                    match simulate_candidate(opp, seeds, &mut overlay, &overlay_tx, sim, pm) {
                        Ok(o) => o,
                        Err(fail) => {
                            skips.push(PaperSkip {
                                block_number: block,
                                tx_index,
                                canonical_id: cid,
                                strategy,
                                reason: fail.to_skip(),
                            });
                            continue;
                        }
                    };

                let net = outcome.sim_net_wei;
                let gross = outcome.sim_gross_wei;
                let gas = opp.gas_cost_wei;
                let wallet_before = wallet;
                wallet = wallet.saturating_add(net as u128);
                let wallet_after = wallet;

                if wallet_after > peak {
                    peak = wallet_after;
                } else {
                    let dd = peak.saturating_sub(wallet_after);
                    if dd > max_drawdown {
                        max_drawdown = dd;
                    }
                }

                commit_outcome(&mut overlay, &mut overlay_tx, &outcome, opp.tx_index);
                let pools = pools_of_opp(opp);
                fills_this_block += 1;
                fills.push(PaperFill {
                    block_number: block,
                    tx_index,
                    canonical_id: cid,
                    strategy,
                    order_id: Some(order_id(opp)),
                    sizing: sizing_of(opp),
                    gross_wei: gross,
                    gas_wei: gas,
                    net_wei: net,
                    bid_wei: 0,
                    wallet_before,
                    wallet_after,
                    pools,
                    mempool_only: opp.mempool_only,
                    sim_mode: SimMode::StateSim,
                    sim_gross_wei: outcome.sim_gross_wei,
                    sim_net_wei: outcome.sim_net_wei,
                    borrowed_wei: outcome.borrowed_wei,
                    repay_ok: outcome.repay_ok,
                    state_drift: outcome.state_drift,
                    exec_mode: None,
                    exec_status: None,
                    exec_gas_used: None,
                    exec_net_wei: None,
                    tx_hash: None,
                    tags: opp.tags.clone(),
                });
                gross_total = gross_total.saturating_add(gross);
                gas_total = gas_total.saturating_add(gas);
                net_total += net;
                if net > best_net {
                    best_net = net;
                }
            }
        }

        // Flash fee is already inside each `sim_gross_wei`; report it only.
        let funding_fee_wei = funding_fee_of(&fills, sim);
        LedgerResult {
            starting_gas_wei: self.starting_gas_wei,
            ending_gas_wei: wallet,
            reserve_wei: self.reserve_wei,
            max_drawdown_wei: max_drawdown,
            funding_fee_wei,
            fills,
            skips,
            gross_wei: gross_total,
            gas_wei: gas_total,
            net_profit_wei: net_total,
            best_net_wei: best_net,
            start_block,
            end_block,
            sim_mode: SimMode::StateSim,
            replay_blocks: 0,
            log_only_blocks: 0,
            seed_budget: 0,
            seeds_recorded: 0,
            seeds_capped: 0,
            exec_mode: "none".to_string(),
            exec_ok: 0,
            exec_revert: 0,
            revert_gas_wei: 0,
            exec_loss_wei: 0,
            setup_gas_wei: 0,
            recon_pass: None,
            recon_fail: None,
            recon_unverifiable: None,
            revert_gas_cost_wei: 0,
            basefee_wei: None,
            priority_fee_wei: None,
            sim_block: None,
            native_usd: None,
            manipulation_risk: false,
        }
    }

    /// Book fills from an execution backend.
    ///
    /// Consideration order matches [`Self::apply`] (net-descending per block).
    /// Pool-conflict is not a pre-skip: `run` is invoked sequentially so the
    /// backend's committed state is what makes a later candidate revert or
    /// earn less. `run` is called only after the strategy, claimed-net, fill
    /// cap, and gas-wallet gates pass. The callback receives the current
    /// wallet balance so backends can fund the searcher realistically.
    pub fn apply_executed<F>(
        &self,
        opportunities: &[MevOpportunity],
        sim_mode: SimMode,
        exec_mode: &str,
        mut run: F,
    ) -> LedgerResult
    where
        F: FnMut(&MevOpportunity, u128 /* wallet_before */) -> ExecAttempt,
    {
        let max_fills = self.max_fills_per_block.clamp(1, HARD_MAX_FILLS_PER_BLOCK);
        let mut wallet = self.starting_gas_wei;
        let mut peak = wallet;
        let mut max_drawdown: u128 = 0;
        let mut fills: Vec<PaperFill> = Vec::new();
        let mut skips: Vec<PaperSkip> = Vec::new();
        let mut gross_total: u128 = 0;
        let mut gas_total: u128 = 0;
        let mut net_total: i128 = 0;
        let mut best_net: i128 = 0;
        let mut start_block: Option<u64> = None;
        let mut end_block: Option<u64> = None;
        let mut exec_ok: u64 = 0;
        let mut exec_revert: u64 = 0;
        let mut revert_gas_wei: u128 = 0;
        let mut exec_loss_wei: u128 = 0;

        let mut by_block: BTreeMap<u64, Vec<&MevOpportunity>> = BTreeMap::new();
        for opp in opportunities {
            by_block.entry(opp.block_number).or_default().push(opp);
            start_block = Some(start_block.map_or(opp.block_number, |b| b.min(opp.block_number)));
            end_block = Some(end_block.map_or(opp.block_number, |b| b.max(opp.block_number)));
        }

        for (block, mut opps) in by_block {
            opps.sort_by(|a, b| {
                sort_key(b)
                    .0
                    .cmp(&sort_key(a).0)
                    .then_with(|| sort_key(a).1.cmp(&sort_key(b).1))
                    .then_with(|| sort_key(a).2.cmp(&sort_key(b).2))
                    .then_with(|| sort_key(a).3.cmp(&sort_key(b).3))
            });
            let mut fills_this_block = 0usize;

            for opp in opps {
                let strategy = opp.strategy.to_string();
                let cid = opp.canonical_id.clone();
                let tx_index = if opp.mempool_only {
                    None
                } else {
                    Some(opp.tx_index)
                };

                if is_out_of_core(opp) {
                    skips.push(exec_skip(
                        block,
                        tx_index,
                        &cid,
                        &strategy,
                        FillSkipReason::OutOfCore,
                    ));
                    continue;
                }
                if !crate::paper::sim::SimPolicy::is_simulatable(opp.strategy) {
                    skips.push(exec_skip(
                        block,
                        tx_index,
                        &cid,
                        &strategy,
                        FillSkipReason::ExecStrategyUnsupported,
                    ));
                    continue;
                }
                if !is_native_eligible(opp.strategy) {
                    skips.push(exec_skip(
                        block,
                        tx_index,
                        &cid,
                        &strategy,
                        FillSkipReason::NotNativeUnit,
                    ));
                    continue;
                }
                if net_wei(opp) <= 0 {
                    skips.push(exec_skip(
                        block,
                        tx_index,
                        &cid,
                        &strategy,
                        FillSkipReason::NonPositiveNet,
                    ));
                    continue;
                }
                if fills_this_block >= max_fills {
                    skips.push(exec_skip(
                        block,
                        tx_index,
                        &cid,
                        &strategy,
                        FillSkipReason::MaxFillsPerBlock,
                    ));
                    continue;
                }
                if wallet <= self.reserve_wei {
                    skips.push(exec_skip(
                        block,
                        tx_index,
                        &cid,
                        &strategy,
                        FillSkipReason::InsufficientGas,
                    ));
                    continue;
                }
                let surplus = wallet.saturating_sub(self.reserve_wei);
                if opp.gas_cost_wei > surplus {
                    skips.push(exec_skip(
                        block,
                        tx_index,
                        &cid,
                        &strategy,
                        FillSkipReason::InsufficientGas,
                    ));
                    continue;
                }

                let attempt = run(opp, wallet);
                if let Some(reason) = attempt.fail {
                    if reason == FillSkipReason::ExecRevert {
                        exec_revert += 1;
                        if attempt.gas_wei > 0 {
                            apply_wallet_delta(
                                &mut wallet,
                                &mut peak,
                                &mut max_drawdown,
                                -(attempt.gas_wei as i128),
                            );
                            revert_gas_wei = revert_gas_wei.saturating_add(attempt.gas_wei);
                            gas_total = gas_total.saturating_add(attempt.gas_wei);
                        }
                    }
                    skips.push(exec_skip(block, tx_index, &cid, &strategy, reason));
                    continue;
                }
                if !attempt.status {
                    exec_revert += 1;
                    if attempt.gas_wei > 0 {
                        apply_wallet_delta(
                            &mut wallet,
                            &mut peak,
                            &mut max_drawdown,
                            -(attempt.gas_wei as i128),
                        );
                        revert_gas_wei = revert_gas_wei.saturating_add(attempt.gas_wei);
                        gas_total = gas_total.saturating_add(attempt.gas_wei);
                    }
                    skips.push(exec_skip(
                        block,
                        tx_index,
                        &cid,
                        &strategy,
                        FillSkipReason::ExecRevert,
                    ));
                    continue;
                }
                if attempt.net_wei <= 0 {
                    apply_wallet_delta(&mut wallet, &mut peak, &mut max_drawdown, attempt.net_wei);
                    if attempt.net_wei < 0 {
                        exec_loss_wei = exec_loss_wei.saturating_add((-attempt.net_wei) as u128);
                    }
                    gas_total = gas_total.saturating_add(attempt.gas_wei);
                    skips.push(exec_skip(
                        block,
                        tx_index,
                        &cid,
                        &strategy,
                        FillSkipReason::NonPositiveNet,
                    ));
                    continue;
                }

                let net = attempt.net_wei;
                let gas = attempt.gas_wei;
                let gross = (net as u128).saturating_add(gas);
                let wallet_before = wallet;
                apply_wallet_delta(&mut wallet, &mut peak, &mut max_drawdown, net);
                let wallet_after = wallet;
                fills_this_block += 1;
                exec_ok += 1;
                let pools = pools_of(opp);
                fills.push(PaperFill {
                    block_number: block,
                    tx_index,
                    canonical_id: cid,
                    strategy,
                    order_id: Some(order_id(opp)),
                    sizing: sizing_of(opp),
                    gross_wei: gross,
                    gas_wei: gas,
                    net_wei: net,
                    bid_wei: 0,
                    wallet_before,
                    wallet_after,
                    pools,
                    mempool_only: opp.mempool_only,
                    sim_mode,
                    sim_gross_wei: gross,
                    sim_net_wei: net,
                    borrowed_wei: u256_to_u128(opp.input_amount),
                    repay_ok: true,
                    state_drift: fills_this_block > 1,
                    exec_mode: Some(exec_mode.to_string()),
                    exec_status: Some("ok".to_string()),
                    exec_gas_used: Some(attempt.gas_used),
                    exec_net_wei: Some(net),
                    tx_hash: attempt.tx_hash,
                    tags: opp.tags.clone(),
                });
                gross_total = gross_total.saturating_add(gross);
                gas_total = gas_total.saturating_add(gas);
                net_total += net;
                if net > best_net {
                    best_net = net;
                }
            }
        }

        LedgerResult {
            starting_gas_wei: self.starting_gas_wei,
            ending_gas_wei: wallet,
            reserve_wei: self.reserve_wei,
            max_drawdown_wei: max_drawdown,
            fills,
            skips,
            gross_wei: gross_total,
            gas_wei: gas_total,
            net_profit_wei: net_total,
            best_net_wei: best_net,
            start_block,
            end_block,
            sim_mode,
            replay_blocks: 0,
            log_only_blocks: 0,
            seed_budget: 0,
            seeds_recorded: 0,
            seeds_capped: 0,
            exec_mode: exec_mode.to_string(),
            exec_ok,
            exec_revert,
            revert_gas_wei,
            exec_loss_wei,
            setup_gas_wei: 0,
            recon_pass: None,
            recon_fail: None,
            recon_unverifiable: None,
            funding_fee_wei: 0,
            revert_gas_cost_wei: revert_gas_wei,
            basefee_wei: None,
            priority_fee_wei: None,
            sim_block: None,
            native_usd: None,
            manipulation_risk: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloy::primitives::{address, U256};

    fn opp(
        block: u64,
        tx: usize,
        strategy: Strategy,
        pool_a: Address,
        pool_b: Address,
        profit: u128,
        gas: u128,
    ) -> MevOpportunity {
        let mut o = MevOpportunity::new(block, tx, strategy, pool_a, 0);
        o.pool_b = pool_b;
        o.expected_profit = U256::from(profit);
        o.gas_cost_wei = gas;
        o.canonical_id = Some(format!("{strategy}|{block}|{tx}"));
        o
    }

    #[test]
    fn wallet_delta_is_single_subtraction() {
        // Guards double-count: must be profit - gas, not profit - 2*gas.
        let policy = LedgerPolicy {
            starting_gas_wei: 1_000_000,
            reserve_wei: 0,
            max_fills_per_block: 32,
        };
        let a = address!("0x0000000000000000000000000000000000000001");
        let b = address!("0x0000000000000000000000000000000000000002");
        let opps = [opp(1, 0, Strategy::TwoHopArb, a, b, 500, 100)];
        let r = policy.apply(&opps);
        assert_eq!(r.fills.len(), 1);
        assert_eq!(r.fills[0].net_wei, 400);
        assert_eq!(r.fills[0].wallet_before, 1_000_000);
        assert_eq!(r.fills[0].wallet_after, 1_000_400);
        assert_eq!(r.ending_gas_wei, 1_000_400);
        assert_eq!(r.net_profit_wei, 400);
    }

    #[test]
    fn pool_conflict_skips_second() {
        let policy = LedgerPolicy {
            starting_gas_wei: 10_000_000,
            reserve_wei: 0,
            max_fills_per_block: 32,
        };
        let a = address!("0x0000000000000000000000000000000000000001");
        let b = address!("0x0000000000000000000000000000000000000002");
        let c = address!("0x0000000000000000000000000000000000000003");
        // Higher net first (900), then conflicting on pool_a.
        let opps = [
            opp(1, 0, Strategy::TwoHopArb, a, b, 1000, 100),
            opp(1, 1, Strategy::TwoHopArb, a, c, 800, 100),
        ];
        let r = policy.apply(&opps);
        assert_eq!(r.fills.len(), 1);
        assert_eq!(r.skips.len(), 1);
        assert_eq!(r.skips[0].reason, FillSkipReason::PoolConflict);
    }

    #[test]
    fn insufficient_gas_respects_reserve() {
        let policy = LedgerPolicy {
            starting_gas_wei: 1_000,
            reserve_wei: 500,
            max_fills_per_block: 32,
        };
        let a = address!("0x0000000000000000000000000000000000000001");
        let b = address!("0x0000000000000000000000000000000000000002");
        // surplus = 500; gas 600 > surplus
        let opps = [opp(1, 0, Strategy::TwoHopArb, a, b, 10_000, 600)];
        let r = policy.apply(&opps);
        assert!(r.fills.is_empty());
        assert_eq!(r.skips[0].reason, FillSkipReason::InsufficientGas);
    }

    /// Every runnable strategy is native-eligible, so `apply` never emits
    /// `NotNativeUnit` today. This pins the invariant: adding a strategy whose
    /// `expected_profit` is not native-normalized must also extend
    /// `is_native_eligible`'s complement deliberately, not by accident.
    #[test]
    fn every_runnable_strategy_is_native_eligible() {
        for s in Strategy::all() {
            assert!(is_native_eligible(*s), "{s} is not native-eligible");
        }
        assert_eq!(Strategy::all().len(), 4, "one entry per Strategy variant");
    }

    #[test]
    fn deterministic_tie_break_prefers_tx_anchored() {
        let policy = LedgerPolicy {
            starting_gas_wei: 10_000_000,
            reserve_wei: 0,
            max_fills_per_block: 1, // only one fill — winner must be deterministic
        };
        let a = address!("0x0000000000000000000000000000000000000001");
        let b = address!("0x0000000000000000000000000000000000000002");
        let c = address!("0x0000000000000000000000000000000000000003");
        let d = address!("0x0000000000000000000000000000000000000004");
        let mut mem = opp(1, 99, Strategy::TwoHopArb, a, b, 500, 100);
        mem.mempool_only = true;
        mem.canonical_id = Some("mempool".into());
        let mut tx = opp(1, 5, Strategy::TwoHopArb, c, d, 500, 100);
        tx.canonical_id = Some("tx".into());
        // Same net; mempool should lose to tx-anchored when only one fill allowed.
        let r = policy.apply(&[mem, tx]);
        assert_eq!(r.fills.len(), 1);
        assert!(!r.fills[0].mempool_only);
        assert_eq!(r.fills[0].canonical_id.as_deref(), Some("tx"));
    }

    #[test]
    fn max_fills_per_block_cap() {
        let policy = LedgerPolicy {
            starting_gas_wei: 100_000_000,
            reserve_wei: 0,
            max_fills_per_block: 1,
        };
        let pools: Vec<(Address, Address)> = (1u8..=4)
            .map(|i| {
                (
                    Address::repeat_byte(i),
                    Address::repeat_byte(i.wrapping_add(10)),
                )
            })
            .collect();
        let opps: Vec<_> = pools
            .iter()
            .enumerate()
            .map(|(i, (a, b))| opp(1, i, Strategy::TwoHopArb, *a, *b, 1000 - i as u128, 10))
            .collect();
        let r = policy.apply(&opps);
        assert_eq!(r.fills.len(), 1);
        assert!(r
            .skips
            .iter()
            .any(|s| s.reason == FillSkipReason::MaxFillsPerBlock));
    }

    fn v2(
        addr: Address,
        t0: Address,
        t1: Address,
        r0: u128,
        r1: u128,
    ) -> crate::pool::state::PoolState {
        use crate::dex_type::DexType;
        use crate::pool::state::{PoolInfo, UniswapV2PoolState};
        crate::pool::state::PoolState::UniswapV2(UniswapV2PoolState {
            info: PoolInfo {
                address: addr,
                token0: t0,
                token1: t1,
                fee: 30,
                dex_type: DexType::UniswapV2,
                ..Default::default()
            },
            reserve0: r0,
            reserve1: r1,
        })
    }

    #[test]
    fn assumed_reproduces_byte_for_byte_on_fixture() {
        let policy = LedgerPolicy {
            starting_gas_wei: 10_000_000,
            reserve_wei: 0,
            max_fills_per_block: 32,
        };
        let a = address!("0x0000000000000000000000000000000000000001");
        let b = address!("0x0000000000000000000000000000000000000002");
        let c = address!("0x0000000000000000000000000000000000000003");
        let opps = [
            opp(1, 0, Strategy::TwoHopArb, a, b, 1000, 100),
            opp(1, 1, Strategy::TwoHopArb, a, c, 800, 100),
        ];
        let r1 = policy.apply(&opps);
        let r2 = policy.apply(&opps);
        assert_eq!(r1.fills.len(), r2.fills.len());
        assert_eq!(r1.net_profit_wei, r2.net_profit_wei);
        assert_eq!(r1.fills[0].net_wei, r2.fills[0].net_wei);
    }

    /// A-07/A-08/A-09: out-of-core rows are kept for evidence but never filled.
    #[test]
    fn out_of_core_rows_are_counted_skips_not_fills() {
        let policy = LedgerPolicy {
            starting_gas_wei: 10_000_000,
            reserve_wei: 0,
            max_fills_per_block: 32,
        };
        let a = address!("0x0000000000000000000000000000000000000001");
        let b = address!("0x0000000000000000000000000000000000000002");
        let mut o = opp(1, 0, Strategy::TwoHopArb, a, b, 5_000, 100);
        o.add_tag(crate::types::tags::OUT_OF_CORE);

        let r = policy.apply(&[o]);
        assert!(r.fills.is_empty(), "out-of-core must not become a fill");
        assert_eq!(r.skips.len(), 1);
        assert_eq!(r.skips[0].reason, FillSkipReason::OutOfCore);
    }

    #[test]
    fn state_sim_skips_jit() {
        let policy = LedgerPolicy {
            starting_gas_wei: 10_000_000,
            reserve_wei: 0,
            max_fills_per_block: 32,
        };
        let a = address!("0x0000000000000000000000000000000000000001");
        let mut o = opp(1, 0, Strategy::Jit, a, Address::ZERO, 5_000, 100);
        o.canonical_id = Some("jit|1".into());
        let sim = SimPolicy {
            mode: SimMode::StateSim,
            flash_loan: true,
            fee_bps: 0,
            max_candidates_per_block: 32,
        };
        let r = policy.apply_simulated(&[o], &SimSeeds::new(), &sim, None);
        assert!(r.fills.is_empty());
        assert_eq!(r.skips[0].reason, FillSkipReason::SimStrategyUnsupported);
    }

    #[test]
    fn second_fill_on_consumed_pool_is_consumed_or_lower() {
        use crate::paper::sim::{PoolSnapshot, SimSeeds};
        use crate::pool::state::PoolManager;

        let t0 = address!("0x00000000000000000000000000000000000000a1");
        let t1 = address!("0x00000000000000000000000000000000000000a2");
        let p_buy = address!("0x00000000000000000000000000000000000000b1");
        let p_sell = address!("0x00000000000000000000000000000000000000b2");

        // Mispriced pair: buy cheap on p_buy, sell dear on p_sell.
        let buy = v2(p_buy, t0, t1, 1_000_000, 2_000_000);
        let sell = v2(p_sell, t0, t1, 2_000_000, 1_000_000);

        let mut pm = PoolManager::new();
        pm.add_pool(buy.clone());
        pm.add_pool(sell.clone());

        // Size a real arb input via detector math.
        let input = 50_000u128;
        let mid = buy.quote_dir(input, t0, t1).unwrap();
        let out = sell.quote_dir(mid, t1, t0).unwrap();
        assert!(out > input);
        let profit = out - input;

        let mut o1 = MevOpportunity::new(1, 0, Strategy::TwoHopArb, p_buy, 0);
        o1.pool_b = p_sell;
        o1.token_in = t0;
        o1.token_out = t0;
        o1.input_amount = U256::from(input);
        o1.expected_profit = U256::from(profit);
        o1.gas_cost_wei = 1;
        o1.canonical_id = Some("arb1".into());
        o1.path = Some(vec![p_buy, p_sell]);

        let mut o2 = o1.clone();
        o2.tx_index = 1;
        o2.canonical_id = Some("arb2".into());

        let snap = PoolSnapshot {
            block_number: 1,
            tx_index: 0,
            pools: vec![(p_buy, buy.clone()), (p_sell, sell.clone())],
        };
        let mut seeds = SimSeeds::new();
        seeds.insert("arb1".into(), snap.clone());
        seeds.insert(
            "arb2".into(),
            PoolSnapshot {
                tx_index: 1,
                ..snap
            },
        );

        let policy = LedgerPolicy {
            starting_gas_wei: 10_000_000,
            reserve_wei: 0,
            max_fills_per_block: 32,
        };
        let sim = SimPolicy {
            mode: SimMode::StateSim,
            flash_loan: true,
            fee_bps: 0,
            max_candidates_per_block: 32,
        };
        let r = policy.apply_simulated(&[o1.clone(), o2], &seeds, &sim, None);
        assert!(!r.fills.is_empty(), "first arb should fill");
        let first_net = r.fills[0].sim_net_wei;
        assert!(first_net > 0);
        assert!(first_net as u128 <= profit);

        // Second either skipped as consumed or filled with strictly lower net.
        if r.fills.len() == 1 {
            assert!(r.skips.iter().any(|s| {
                matches!(
                    s.reason,
                    FillSkipReason::SimPriceConsumed | FillSkipReason::SimRepayShortfall
                )
            }));
        } else {
            assert!(r.fills[1].sim_net_wei < first_net);
        }
    }

    #[test]
    fn seed_budget_caps_record_count() {
        use crate::paper::sim::record_seeds_for_block;
        use crate::pool::state::PoolManager;

        let t0 = address!("0x00000000000000000000000000000000000000e1");
        let t1 = address!("0x00000000000000000000000000000000000000e2");
        let p_a = address!("0x00000000000000000000000000000000000000f1");
        let p_b = address!("0x00000000000000000000000000000000000000f2");
        let mut pm = PoolManager::new();
        pm.add_pool(v2(p_a, t0, t1, 1_000_000, 1_000_000));
        pm.add_pool(v2(p_b, t0, t1, 1_000_000, 1_000_000));

        let mut opps = Vec::new();
        for i in 0..5 {
            let mut o = MevOpportunity::new(1, i, Strategy::TwoHopArb, p_a, 0);
            o.pool_b = p_b;
            o.token_in = t0;
            o.token_out = t0;
            o.canonical_id = Some(format!("cid{i}"));
            o.path = Some(vec![p_a, p_b]);
            o.expected_profit = U256::from(100u64);
            o.gas_cost_wei = 1;
            opps.push(o);
        }
        let mut seeds = SimSeeds::new();
        let (recorded, capped) = record_seeds_for_block(&mut seeds, &pm, &opps, 2);
        assert_eq!(recorded, 2);
        assert_eq!(capped, 3);
        assert_eq!(seeds.len(), 2);
    }

    #[test]
    fn fee_applied_once_lowers_gross_vs_zero_fee() {
        use crate::paper::sim::PoolSnapshot;

        let t0 = address!("0x00000000000000000000000000000000000000a1");
        let t1 = address!("0x00000000000000000000000000000000000000a2");
        let p_buy = address!("0x00000000000000000000000000000000000000b1");
        let p_sell = address!("0x00000000000000000000000000000000000000b2");
        let buy = v2(p_buy, t0, t1, 1_000_000, 2_000_000);
        let sell = v2(p_sell, t0, t1, 2_000_000, 1_000_000);
        let input = 50_000u128;
        let mid = buy.quote_dir(input, t0, t1).unwrap();
        let out = sell.quote_dir(mid, t1, t0).unwrap();
        let profit = out - input;

        let mut o = MevOpportunity::new(1, 0, Strategy::TwoHopArb, p_buy, 0);
        o.pool_b = p_sell;
        o.token_in = t0;
        o.token_out = t0;
        o.input_amount = U256::from(input);
        o.expected_profit = U256::from(profit);
        o.gas_cost_wei = 1;
        o.canonical_id = Some("fee1".into());
        o.path = Some(vec![p_buy, p_sell]);

        let mut seeds = SimSeeds::new();
        seeds.insert(
            "fee1".into(),
            PoolSnapshot {
                block_number: 1,
                tx_index: 0,
                pools: vec![(p_buy, buy), (p_sell, sell)],
            },
        );
        let policy = LedgerPolicy {
            starting_gas_wei: 10_000_000,
            reserve_wei: 0,
            max_fills_per_block: 32,
        };
        let zero = SimPolicy {
            mode: SimMode::StateSim,
            flash_loan: true,
            fee_bps: 0,
            max_candidates_per_block: 32,
        };
        let fee9 = SimPolicy { fee_bps: 9, ..zero };
        let r0 = policy.apply_simulated(&[o.clone()], &seeds, &zero, None);
        let r9 = policy.apply_simulated(&[o], &seeds, &fee9, None);
        assert_eq!(r0.fills.len(), 1);
        assert_eq!(r9.fills.len(), 1);
        assert!(
            r9.fills[0].sim_gross_wei < r0.fills[0].sim_gross_wei,
            "fee should reduce native gross once"
        );
        assert!(r0.fills[0].sim_gross_wei <= profit);
        assert!(r9.fills[0].sim_gross_wei <= profit);
    }

    #[test]
    fn repay_shortfall_never_fills() {
        use crate::paper::sim::PoolSnapshot;

        let t0 = address!("0x00000000000000000000000000000000000000c1");
        let t1 = address!("0x00000000000000000000000000000000000000c2");
        let p_a = address!("0x00000000000000000000000000000000000000d1");
        let p_b = address!("0x00000000000000000000000000000000000000d2");
        // Balanced pools → no arb; force a claimed profit so we reach sim.
        let a = v2(p_a, t0, t1, 1_000_000, 1_000_000);
        let b = v2(p_b, t0, t1, 1_000_000, 1_000_000);

        let mut o = MevOpportunity::new(1, 0, Strategy::TwoHopArb, p_a, 0);
        o.pool_b = p_b;
        o.token_in = t0;
        o.token_out = t0;
        o.input_amount = U256::from(10_000u64);
        o.expected_profit = U256::from(1_000u64);
        o.gas_cost_wei = 1;
        o.canonical_id = Some("noarb".into());
        o.path = Some(vec![p_a, p_b]);

        let mut seeds = SimSeeds::new();
        seeds.insert(
            "noarb".into(),
            PoolSnapshot {
                block_number: 1,
                tx_index: 0,
                pools: vec![(p_a, a), (p_b, b)],
            },
        );

        let policy = LedgerPolicy {
            starting_gas_wei: 10_000_000,
            reserve_wei: 0,
            max_fills_per_block: 32,
        };
        let sim = SimPolicy {
            mode: SimMode::StateSim,
            flash_loan: true,
            fee_bps: 0,
            max_candidates_per_block: 32,
        };
        let r = policy.apply_simulated(&[o], &seeds, &sim, None);
        assert!(r.fills.is_empty());
        assert!(r.skips.iter().any(|s| matches!(
            s.reason,
            FillSkipReason::SimPriceConsumed | FillSkipReason::SimRepayShortfall
        )));
    }

    #[test]
    fn apply_executed_books_positive_net_and_counts_reverts() {
        let policy = LedgerPolicy {
            starting_gas_wei: 1_000_000,
            reserve_wei: 0,
            max_fills_per_block: 32,
        };
        let good = opp(
            1,
            0,
            Strategy::TwoHopArb,
            address!("0x0000000000000000000000000000000000000011"),
            address!("0x0000000000000000000000000000000000000022"),
            500,
            100,
        );
        let mut bad = opp(
            1,
            1,
            Strategy::TwoHopArb,
            address!("0x0000000000000000000000000000000000000033"),
            address!("0x0000000000000000000000000000000000000044"),
            400,
            50,
        );
        bad.canonical_id = Some("revert-me".into());
        let jit = opp(
            1,
            2,
            Strategy::Jit,
            address!("0x0000000000000000000000000000000000000055"),
            address!("0x0000000000000000000000000000000000000066"),
            900,
            10,
        );
        let mut queued = vec![
            ExecAttempt::ran(true, 250, 80_000, 40, Some("0xabc".into())),
            ExecAttempt::ran(false, -10, 21_000, 10, Some("0xdef".into())),
        ];
        let r = policy.apply_executed(&[good, bad, jit], SimMode::Assumed, "revm", |_, _| {
            queued.remove(0)
        });
        assert_eq!(r.fills.len(), 1);
        assert_eq!(r.fills[0].net_wei, 250);
        assert_eq!(r.fills[0].tx_hash.as_deref(), Some("0xabc"));
        assert_eq!(r.fills[0].exec_mode.as_deref(), Some("revm"));
        assert_eq!(r.exec_ok, 1);
        assert_eq!(r.exec_revert, 1);
        assert_eq!(r.revert_gas_wei, 10);
        // fill +250, revert burns 10 gas
        assert_eq!(r.ending_gas_wei, 1_000_000 + 250 - 10);
        assert!(r
            .skips
            .iter()
            .any(|s| s.reason == FillSkipReason::ExecStrategyUnsupported));
        assert!(r
            .skips
            .iter()
            .any(|s| s.reason == FillSkipReason::ExecRevert));
    }

    #[test]
    fn apply_executed_passes_persistent_wallet_and_books_loss() {
        let policy = LedgerPolicy {
            starting_gas_wei: 1_000_000,
            reserve_wei: 0,
            max_fills_per_block: 32,
        };
        let a = opp(
            1,
            0,
            Strategy::TwoHopArb,
            address!("0x0000000000000000000000000000000000000011"),
            address!("0x0000000000000000000000000000000000000022"),
            500,
            100,
        );
        let b = opp(
            2,
            0,
            Strategy::TwoHopArb,
            address!("0x0000000000000000000000000000000000000033"),
            address!("0x0000000000000000000000000000000000000044"),
            400,
            50,
        );
        let mut seen = Vec::new();
        let mut queued = vec![
            ExecAttempt::ran(true, 200, 21_000, 20, Some("0x1".into())),
            // Success but non-positive net → loss booked, no fill.
            ExecAttempt::ran(true, -30, 21_000, 30, Some("0x2".into())),
        ];
        let r = policy.apply_executed(&[a, b], SimMode::Assumed, "revm", |_, wallet| {
            seen.push(wallet);
            queued.remove(0)
        });
        assert_eq!(seen, vec![1_000_000, 1_000_200]);
        assert_eq!(r.fills.len(), 1);
        assert_eq!(r.exec_loss_wei, 30);
        assert_eq!(r.ending_gas_wei, 1_000_200 - 30);
        assert!(r
            .skips
            .iter()
            .any(|s| s.reason == FillSkipReason::NonPositiveNet));
    }

    #[test]
    fn incremental_second_ingest_does_not_double_book() {
        let policy = LedgerPolicy {
            starting_gas_wei: 1_000_000,
            reserve_wei: 0,
            max_fills_per_block: 32,
        };
        let a = address!("0x0000000000000000000000000000000000000001");
        let b = address!("0x0000000000000000000000000000000000000002");
        let opps = [opp(1, 0, Strategy::TwoHopArb, a, b, 500, 100)];

        let mut state = PaperLedgerState::new(policy);
        let first = state.ingest_assumed(&opps);
        assert_eq!(first.fills.len(), 1);
        assert_eq!(first.ending_gas_wei, 1_000_400);

        // A repeated ingest of the same order must be a no-op.
        let second = state.ingest_assumed(&opps);
        assert_eq!(second.fills.len(), 1, "order booked twice");
        assert_eq!(second.ending_gas_wei, 1_000_400, "wallet re-credited");
        assert_eq!(second.net_profit_wei, 400);
        assert!(second.skips.is_empty(), "seen order must not emit a skip");
    }

    #[test]
    fn incremental_matches_batch_across_passes() {
        let policy = LedgerPolicy {
            starting_gas_wei: 10_000_000,
            reserve_wei: 0,
            max_fills_per_block: 32,
        };
        let id = Address::repeat_byte;
        let block1 = [
            opp(1, 0, Strategy::TwoHopArb, id(1), id(2), 1000, 100),
            opp(1, 1, Strategy::TwoHopArb, id(3), id(4), 800, 100),
        ];
        let block2 = [opp(2, 0, Strategy::TwoHopArb, id(5), id(6), 500, 50)];

        let mut all: Vec<MevOpportunity> = block1.to_vec();
        all.extend_from_slice(&block2);
        let batch = policy.apply(&all);

        let mut state = PaperLedgerState::new(policy);
        state.ingest_assumed(&block1);
        let inc = state.ingest_assumed(&block2);

        assert_eq!(inc.ending_gas_wei, batch.ending_gas_wei);
        assert_eq!(inc.net_profit_wei, batch.net_profit_wei);
        assert_eq!(inc.gross_wei, batch.gross_wei);
        assert_eq!(inc.gas_wei, batch.gas_wei);
        assert_eq!(inc.max_drawdown_wei, batch.max_drawdown_wei);
        assert_eq!(inc.fills.len(), batch.fills.len());
        for (i, b) in inc.fills.iter().zip(batch.fills.iter()) {
            assert_eq!(i.net_wei, b.net_wei, "net mismatch at fill");
            assert_eq!(i.wallet_after, b.wallet_after, "wallet chain mismatch");
        }
    }

    #[test]
    fn rollback_removes_orphan_fills_and_rebuilds_wallet() {
        let policy = LedgerPolicy {
            starting_gas_wei: 1_000_000,
            reserve_wei: 0,
            max_fills_per_block: 32,
        };
        let id = Address::repeat_byte;
        let b10 = [opp(10, 0, Strategy::TwoHopArb, id(1), id(2), 500, 100)]; // net +400
        let b11 = [opp(11, 0, Strategy::TwoHopArb, id(3), id(4), 700, 100)]; // net +600

        let mut state = PaperLedgerState::new(policy);
        state.ingest_assumed(&b10);
        let before = state.ingest_assumed(&b11);
        assert_eq!(before.fills.len(), 2);
        assert_eq!(before.ending_gas_wei, 1_001_000);

        let report = state.rollback_after(11, 10);
        assert!(!report.too_deep);
        assert_eq!(report.fills_removed, 1);
        assert_eq!(report.net_reverted_wei, 600);

        let after = state.result();
        assert_eq!(after.fills.len(), 1);
        assert_eq!(after.ending_gas_wei, 1_000_400);
        assert_eq!(after.net_profit_wei, 400);
        assert_eq!(after.end_block, Some(10));
    }

    #[test]
    fn rollback_allows_reingest_of_orphan_order_on_replacement_block() {
        let policy = LedgerPolicy {
            starting_gas_wei: 1_000_000,
            reserve_wei: 0,
            max_fills_per_block: 32,
        };
        let a = address!("0x0000000000000000000000000000000000000001");
        let b = address!("0x0000000000000000000000000000000000000002");
        let o = opp(11, 0, Strategy::TwoHopArb, a, b, 500, 100);

        let mut state = PaperLedgerState::new(policy);
        state.ingest_assumed(&[o.clone()]);
        state.rollback_after(11, 10);

        // Same order identity reappears after rewind (replacement block) — must book again.
        let r = state.ingest_assumed(&[o]);
        assert_eq!(r.fills.len(), 1);
        assert_eq!(r.ending_gas_wei, 1_000_400);
    }

    #[test]
    fn rollback_deep_reorg_still_removes_orphan_but_flags_too_deep() {
        let policy = LedgerPolicy {
            starting_gas_wei: 1_000_000,
            reserve_wei: 0,
            max_fills_per_block: 32,
        };
        let id = Address::repeat_byte;
        // Fill at block 5, then a reorg claims to trust block 0 at head 200.
        let o = opp(5, 0, Strategy::TwoHopArb, id(1), id(2), 500, 100);
        let mut state = PaperLedgerState::new(policy);
        state.ingest_assumed(&[o]);

        let report = state.rollback_after(200, 0);
        assert!(report.too_deep);
        // Ledger must still be consistent (orphan profit removed), even if the
        // caller escalates the too-deep condition.
        assert_eq!(report.last_trusted_block, 0);
        assert_eq!(report.fills_removed, 1);
        assert_eq!(state.result().ending_gas_wei, 1_000_000);
    }

    #[test]
    fn incremental_simulated_matches_batch_and_is_idempotent() {
        use crate::paper::sim::{PoolSnapshot, SimSeeds};

        let t0 = address!("0x00000000000000000000000000000000000000a1");
        let t1 = address!("0x00000000000000000000000000000000000000a2");
        let p_buy = address!("0x00000000000000000000000000000000000000b1");
        let p_sell = address!("0x00000000000000000000000000000000000000b2");
        let buy = v2(p_buy, t0, t1, 1_000_000, 2_000_000);
        let sell = v2(p_sell, t0, t1, 2_000_000, 1_000_000);
        let input = 50_000u128;
        let mid = buy.quote_dir(input, t0, t1).unwrap();
        let out = sell.quote_dir(mid, t1, t0).unwrap();
        let profit = out - input;

        let mut o = MevOpportunity::new(1, 0, Strategy::TwoHopArb, p_buy, 0);
        o.pool_b = p_sell;
        o.token_in = t0;
        o.token_out = t0;
        o.input_amount = U256::from(input);
        o.expected_profit = U256::from(profit);
        o.gas_cost_wei = 1;
        o.canonical_id = Some("incsim".into());
        o.path = Some(vec![p_buy, p_sell]);

        let mut seeds = SimSeeds::new();
        seeds.insert(
            "incsim".into(),
            PoolSnapshot {
                block_number: 1,
                tx_index: 0,
                pools: vec![(p_buy, buy), (p_sell, sell)],
            },
        );
        let policy = LedgerPolicy {
            starting_gas_wei: 10_000_000,
            reserve_wei: 0,
            max_fills_per_block: 32,
        };
        let sim = SimPolicy {
            mode: SimMode::StateSim,
            flash_loan: true,
            fee_bps: 0,
            max_candidates_per_block: 32,
        };

        let batch = policy.apply_simulated(&[o.clone()], &seeds, &sim, None);
        let mut state = PaperLedgerState::new(policy);
        let inc = state.ingest_simulated(&[o.clone()], &seeds, &sim, None);

        assert_eq!(inc.fills.len(), batch.fills.len());
        assert_eq!(inc.net_profit_wei, batch.net_profit_wei);
        assert_eq!(inc.ending_gas_wei, batch.ending_gas_wei);
        assert_eq!(inc.gross_wei, batch.gross_wei);

        // Re-ingest is a no-op even with the same seeds/overlay inputs.
        let again = state.ingest_simulated(&[o], &seeds, &sim, None);
        assert_eq!(again.fills.len(), 1, "simulated order booked twice");
        assert_eq!(again.net_profit_wei, inc.net_profit_wei);
        assert_eq!(again.ending_gas_wei, inc.ending_gas_wei);
    }

    fn auction_policy(share: f64) -> BidPolicy {
        BidPolicy {
            model: crate::paper::inclusion::CompetitionModel::AlwaysWin,
            bid_share: share,
            min_profit_wei: 0,
            seed: 0,
        }
    }

    #[test]
    fn bid_off_preserves_net_and_zero_bid() {
        let policy = LedgerPolicy {
            starting_gas_wei: 1_000_000,
            reserve_wei: 0,
            max_fills_per_block: 32,
        };
        let a = address!("0x0000000000000000000000000000000000000001");
        let b = address!("0x0000000000000000000000000000000000000002");
        let mut state = PaperLedgerState::new(policy);
        let r = state.ingest_assumed(&[opp(1, 0, Strategy::TwoHopArb, a, b, 500, 100)]);

        assert_eq!(r.fills.len(), 1);
        let f = &r.fills[0];
        assert_eq!(f.bid_wei, 0);
        assert_eq!(f.gas_wei, 100);
        assert_eq!(f.net_wei, 400);
        assert_eq!(r.ending_gas_wei, 1_000_400);
        assert_eq!(r.net_profit_wei, 400);
    }

    #[test]
    fn always_win_bid_is_deducted_from_net_and_folded_into_cost() {
        let policy = LedgerPolicy {
            starting_gas_wei: 1_000_000,
            reserve_wei: 0,
            max_fills_per_block: 32,
        };
        let a = address!("0x0000000000000000000000000000000000000001");
        let b = address!("0x0000000000000000000000000000000000000002");
        let mut state = PaperLedgerState::new(policy).with_bid(auction_policy(0.5));
        let r = state.ingest_assumed(&[opp(1, 0, Strategy::TwoHopArb, a, b, 500, 100)]);

        // gross 500, gas 100, net 400; bid = 50% of gross = 250.
        assert_eq!(r.fills.len(), 1);
        let f = &r.fills[0];
        assert_eq!(f.bid_wei, 250);
        assert_eq!(f.gas_wei, 350, "bid must be part of the cost basis");
        assert_eq!(f.net_wei, 150, "credited delta is net - bid");
        assert_eq!(f.gross_wei, 500);
        assert_eq!(r.gross_wei - r.gas_wei, r.net_profit_wei as u128);
        assert_eq!(r.ending_gas_wei, 1_000_150);
    }

    #[test]
    fn probabilistic_auction_books_only_won_orders() {
        let policy = LedgerPolicy {
            starting_gas_wei: 100_000_000,
            reserve_wei: 0,
            max_fills_per_block: 32,
        };
        let bid = BidPolicy {
            model: crate::paper::inclusion::CompetitionModel::Probabilistic,
            bid_share: 0.3,
            min_profit_wei: 0,
            seed: 7,
        };
        let a = address!("0x0000000000000000000000000000000000000001");
        let b = address!("0x0000000000000000000000000000000000000002");
        let opps: Vec<MevOpportunity> = (0..200u64)
            .map(|block| opp(block, 0, Strategy::TwoHopArb, a, b, 10_000, 100))
            .collect();

        let mut state = PaperLedgerState::new(policy).with_bid(bid);
        let r = state.ingest_assumed(&opps);
        let outbid = r
            .skips
            .iter()
            .filter(|s| s.reason == FillSkipReason::Outbid)
            .count();

        assert_eq!(
            r.fills.len() + outbid,
            opps.len(),
            "every order is either booked or lost to an outbid"
        );
        assert!(
            r.fills.len() > 0 && outbid > 0,
            "expected a mix of wins and losses"
        );
        for f in &r.fills {
            // gross 10_000, gas 100, bid = 30% of gross = 3_000.
            assert_eq!(f.bid_wei, 3_000);
            assert_eq!(f.gas_wei, 3_100);
            assert_eq!(f.net_wei, 6_900);
        }
        let net: i128 = r.fills.iter().map(|f| f.net_wei).sum();
        assert_eq!(r.net_profit_wei, net);
        assert_eq!(r.ending_gas_wei, 100_000_000 + net as u128);

        // Idempotent: re-ingesting the same slice must not rebook winners.
        let again = state.ingest_assumed(&opps);
        assert_eq!(again.fills.len(), r.fills.len());
        assert_eq!(again.net_profit_wei, r.net_profit_wei);
    }
}
