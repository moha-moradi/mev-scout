//! Paper-session data contracts (virtual-fund bot P&L).
use alloy::primitives::{Address, B256};
use serde::{Deserialize, Serialize};

use crate::explorer::reject::RejectReason;

/// Why a detected opportunity was not taken as a paper fill.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum FillSkipReason {
    /// Profit is not native-normalized.
    NotNativeUnit,
    /// `expected_profit <= gas_cost_wei`.
    NonPositiveNet,
    /// Gas cost exceeds wallet surplus (`wallet - reserve_wei`).
    InsufficientGas,
    /// Shares a pool with an already-accepted fill in the same block.
    PoolConflict,
    /// Hit `max_fills_per_block` safety cap.
    MaxFillsPerBlock,
    /// Lost the same-block inclusion auction to a competitor; nothing booked.
    Outbid,
    /// The bid would have left no positive profit above `min_profit_wei`.
    BidUnprofitable,
    /// State snapshot missing for this candidate under `--sim state`.
    SimNotQuotable,
    /// Re-quoted net ≤ 0 after earlier fills moved the market.
    SimPriceConsumed,
    /// `out < in + flash fee` after re-quote.
    SimRepayShortfall,
    /// A leg's pool is absent from the snapshot or not simulatable (non-V2/V3-family).
    SimPathUnavailable,
    /// Strategy is not state-simulatable (e.g. JIT under `--sim state`).
    SimStrategyUnsupported,
    /// On-chain / revm execution reverted or halted.
    ExecRevert,
    /// Calldata or pool path could not be built.
    ExecBuildFailed,
    /// Strategy is outside the flash executor (JIT, and anything non-V2/V3).
    ExecStrategyUnsupported,
    /// Route touches a venue with no executor leg in this build.
    ExecVenueUnsupported,
    /// A-07/A-08/A-09: forensic row outside core atomic arb (GMX/sAVAX/Pendle).
    /// Kept for evidence but excluded from sim/exec/ranking.
    OutOfCore,
}

impl FillSkipReason {
    /// Every variant, for exhaustiveness tests and the `RejectReason` mapping.
    pub const ALL: [FillSkipReason; 17] = [
        Self::NotNativeUnit,
        Self::NonPositiveNet,
        Self::InsufficientGas,
        Self::PoolConflict,
        Self::MaxFillsPerBlock,
        Self::Outbid,
        Self::BidUnprofitable,
        Self::SimNotQuotable,
        Self::SimPriceConsumed,
        Self::SimRepayShortfall,
        Self::SimPathUnavailable,
        Self::SimStrategyUnsupported,
        Self::ExecRevert,
        Self::ExecBuildFailed,
        Self::ExecStrategyUnsupported,
        Self::ExecVenueUnsupported,
        Self::OutOfCore,
    ];

    /// Map a paper skip reason onto the shared explorer rejection vocabulary.
    /// The mapping is intentionally many-to-one: `RejectReason` is the stable
    /// cross-job label, while `FillSkipReason` keeps the ledger-specific detail.
    pub fn reject_reason(self) -> RejectReason {
        use RejectReason as R;
        match self {
            Self::NotNativeUnit => R::Other,
            Self::NonPositiveNet => R::QuoteNonpositive,
            Self::InsufficientGas => R::BalanceInsufficient,
            Self::PoolConflict => R::MaxCandidates,
            Self::MaxFillsPerBlock => R::MaxCandidates,
            Self::Outbid => R::BuilderTip,
            Self::BidUnprofitable => R::BelowMinProfit,
            Self::SimNotQuotable => R::SimFailed,
            Self::SimPriceConsumed => R::QuoteDrift,
            Self::SimRepayShortfall => R::RepayFailed,
            Self::SimPathUnavailable => R::NoPath,
            Self::SimStrategyUnsupported => R::NoPath,
            Self::ExecRevert => R::SimFailed,
            Self::ExecBuildFailed => R::SimFailed,
            Self::ExecStrategyUnsupported => R::NoPath,
            Self::ExecVenueUnsupported => R::NoPath,
            Self::OutOfCore => R::Other,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotNativeUnit => "not_native_unit",
            Self::NonPositiveNet => "non_positive_net",
            Self::InsufficientGas => "insufficient_gas",
            Self::PoolConflict => "pool_conflict",
            Self::MaxFillsPerBlock => "max_fills_per_block",
            Self::Outbid => "outbid",
            Self::BidUnprofitable => "bid_unprofitable",
            Self::SimNotQuotable => "sim_not_quotable",
            Self::SimPriceConsumed => "sim_price_consumed",
            Self::SimRepayShortfall => "sim_repay_shortfall",
            Self::SimPathUnavailable => "sim_path_unavailable",
            Self::SimStrategyUnsupported => "sim_strategy_unsupported",
            Self::ExecRevert => "exec_revert",
            Self::ExecBuildFailed => "exec_build_failed",
            Self::ExecStrategyUnsupported => "exec_strategy_unsupported",
            Self::ExecVenueUnsupported => "exec_venue_unsupported",
            Self::OutOfCore => "out_of_core",
        }
    }
}

/// One virtual execution attempt. `fail` is set when the tx was not a success
/// the ledger should book; `status == false` is also treated as a revert.
#[derive(Debug, Clone)]
pub struct ExecAttempt {
    pub status: bool,
    pub net_wei: i128,
    pub gas_used: u64,
    pub gas_wei: u128,
    pub tx_hash: Option<String>,
    pub fail: Option<FillSkipReason>,
}

impl ExecAttempt {
    pub fn failed(reason: FillSkipReason) -> Self {
        Self {
            status: false,
            net_wei: 0,
            gas_used: 0,
            gas_wei: 0,
            tx_hash: None,
            fail: Some(reason),
        }
    }

    pub fn ran(
        status: bool,
        net_wei: i128,
        gas_used: u64,
        gas_wei: u128,
        tx_hash: Option<String>,
    ) -> Self {
        Self {
            status,
            net_wei,
            gas_used,
            gas_wei,
            tx_hash,
            fail: None,
        }
    }

    /// Receipt timeout / unknown failure treated as a revert that burned gas.
    pub fn reverted(gas_used: u64, gas_wei: u128, tx_hash: Option<String>) -> Self {
        Self {
            status: false,
            net_wei: 0,
            gas_used,
            gas_wei,
            tx_hash,
            fail: Some(FillSkipReason::ExecRevert),
        }
    }
}

impl std::fmt::Display for FillSkipReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Paper session mode for persistence / CLI.
///
/// Distinct from [`SimMode`]: this is the *job kind* that wrote the session
/// (`run` / `live` / legacy `sim` label). Do not overload with fill verification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PaperMode {
    Run,
    Live,
    Sim,
}

impl PaperMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Run => "run",
            Self::Live => "live",
            Self::Sim => "sim",
        }
    }
}

impl std::fmt::Display for PaperMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// How paper fills were verified against pool state.
///
/// Distinct from [`PaperMode`]: this is fill-verification policy (`assumed` vs
/// `state`), not which job wrote the session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum SimMode {
    /// Credit detector `expected_profit − gas` without re-quoting (default).
    #[default]
    Assumed,
    /// Re-derive fill net from pool snapshots + liquidity consumption.
    StateSim,
}

impl SimMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Assumed => "assumed",
            Self::StateSim => "state",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "assumed" => Some(Self::Assumed),
            "state" | "state-sim" | "statesim" => Some(Self::StateSim),
            _ => None,
        }
    }
}

impl std::fmt::Display for SimMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// How the accepted trade size was chosen.
///
/// The report must never call a size "optimal": a bounded grid sweep has a best
/// point but no proof it is the global optimum, so the label says exactly what
/// was searched. `steps` is stored numerically so "best of 9 points" is honest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum SizingEvidence {
    /// Detector's own quote, no further search.
    #[default]
    DetectorQuote,
    /// Bounded grid sweep; `steps` is the number of points evaluated.
    GridBounded { steps: u16 },
    /// Closed-form, proven solution (reserved for future solvers).
    ClosedForm,
}

impl SizingEvidence {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::DetectorQuote => "detector_quote",
            Self::GridBounded { .. } => "grid_bounded",
            Self::ClosedForm => "closed_form",
        }
    }

    /// DB form: `detector_quote`, `grid_bounded:<steps>`, or `closed_form`.
    pub fn db_label(self) -> String {
        match self {
            Self::DetectorQuote => "detector_quote".to_string(),
            Self::GridBounded { steps } => format!("grid_bounded:{steps}"),
            Self::ClosedForm => "closed_form".to_string(),
        }
    }

    /// Report wording. Never says "optimal".
    pub fn report_label(self) -> String {
        match self {
            Self::DetectorQuote => "detector quote".to_string(),
            Self::GridBounded { steps } => format!("best of {steps}-point grid"),
            Self::ClosedForm => "closed-form".to_string(),
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        let s = s.trim();
        if s == "detector_quote" {
            return Some(Self::DetectorQuote);
        }
        if s == "closed_form" {
            return Some(Self::ClosedForm);
        }
        if let Some(n) = s.strip_prefix("grid_bounded:") {
            return n.parse::<u16>().ok().map(|steps| Self::GridBounded { steps });
        }
        None
    }
}

impl std::fmt::Display for SizingEvidence {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.db_label())
    }
}

/// Closed decision vocabulary for one opportunity frame.
///
/// `RejectReason` (the explorer's cross-job label) is the single reason source;
/// this enum only adds the operational *shape* of the outcome. A `Bid` is only
/// emitted after every gate passed, so the ledger never re-rejects it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Decision {
    Bid {
        order_id: String,
        bid_wei: u128,
        max_priority_fee_wei: u128,
    },
    Observe {
        reason: RejectReason,
    },
    Drop {
        reason: RejectReason,
    },
}

impl Decision {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Bid { .. } => "bid",
            Self::Observe { .. } => "observe",
            Self::Drop { .. } => "drop",
        }
    }

    pub fn reason(&self) -> Option<RejectReason> {
        match self {
            Self::Bid { .. } => None,
            Self::Observe { reason } | Self::Drop { reason } => Some(*reason),
        }
    }

    pub fn is_bid(&self) -> bool {
        matches!(self, Self::Bid { .. })
    }

    pub fn bid(order_id: impl Into<String>, bid_wei: u128, max_priority_fee_wei: u128) -> Self {
        Self::Bid {
            order_id: order_id.into(),
            bid_wei,
            max_priority_fee_wei,
        }
    }

    /// Operational shape of a rejection: transient/state reasons are
    /// `Observe` (the frame may become actionable on a later head), hard
    /// reasons are `Drop`. This is the only place the mapping lives.
    pub fn from_reject(reason: RejectReason) -> Self {
        if reason.is_observe() {
            Self::Observe { reason }
        } else {
            Self::Drop { reason }
        }
    }

    /// `true` for a decision that did not bid but should be re-evaluated.
    pub fn is_observe(&self) -> bool {
        matches!(self, Self::Observe { .. })
    }
}

/// Session counts of the closed decision vocabulary.
///
/// The ledger only ever emits `Bid` for an order that passed every gate, so a
/// `bid` count is exactly the fill count; `observe`/`drop` split the skips by
/// whether the frame can become actionable on a later head.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DecisionTally {
    pub bid: u64,
    pub observe: u64,
    pub drop: u64,
}

impl DecisionTally {
    pub fn record(&mut self, decision: &Decision) {
        match decision {
            Decision::Bid { .. } => self.bid = self.bid.saturating_add(1),
            Decision::Observe { .. } => self.observe = self.observe.saturating_add(1),
            Decision::Drop { .. } => self.drop = self.drop.saturating_add(1),
        }
    }

    pub fn total(&self) -> u64 {
        self.bid
            .saturating_add(self.observe)
            .saturating_add(self.drop)
    }

    pub fn is_empty(&self) -> bool {
        self.total() == 0
    }
}

/// Lifecycle state of one paper order.
///
/// Mirrors degenbot's submission ledger (`Signed → Broadcast → Landed / Stale /
/// Orphaned`) without a wire: `Planned → Simulated → Accepted → Settled`, with
/// `Stale` / `Orphaned` for reorgs and `Dropped` for a rejected decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PaperOrderState {
    Planned,
    Simulated { net_wei: i128, gas_used: u64 },
    Accepted { wallet_before: u128, wallet_after: u128 },
    Settled { block: u64, net_wei: i128 },
    /// Reorg rewound past this order's block; it was canonical before.
    Stale { at_block: u64 },
    /// Parent block vanished before the order settled; revert its profit.
    Orphaned { ancestor: u64 },
    Dropped(RejectReason),
}

impl PaperOrderState {
    pub fn label(self) -> &'static str {
        match self {
            Self::Planned => "planned",
            Self::Simulated { .. } => "simulated",
            Self::Accepted { .. } => "accepted",
            Self::Settled { .. } => "settled",
            Self::Stale { .. } => "stale",
            Self::Orphaned { .. } => "orphaned",
            Self::Dropped(_) => "dropped",
        }
    }

    /// A state that still expects a later transition.
    pub fn is_open(self) -> bool {
        matches!(
            self,
            Self::Planned | Self::Simulated { .. } | Self::Accepted { .. }
        )
    }

    /// `Stale` / `Orphaned` / `Dropped` never transition again.
    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Stale { .. } | Self::Orphaned { .. } | Self::Dropped(_)
        )
    }
}

fn order_transition_allowed(from: PaperOrderState, to: PaperOrderState) -> bool {
    use PaperOrderState as S;
    match (from, to) {
        (S::Planned, S::Simulated { .. })
        | (S::Planned, S::Accepted { .. })
        | (S::Planned, S::Settled { .. })
        | (S::Simulated { .. }, S::Accepted { .. })
        | (S::Simulated { .. }, S::Settled { .. })
        | (S::Accepted { .. }, S::Settled { .. })
        | (S::Settled { .. }, S::Stale { .. }) => true,
        // Any not-yet-terminal order can be dropped or orphaned.
        (from, S::Dropped(_)) | (from, S::Orphaned { .. }) => from.is_open(),
        // An accepted-but-not-settled order can also go stale on a rewind.
        (S::Accepted { .. }, S::Stale { .. }) => true,
        _ => false,
    }
}

/// One paper order from planning to its final fate.
///
/// `PaperOrder` is the order truth; `paper_fills` is the accounting truth. They
/// are reconciled per head and never merged into a single row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaperOrder {
    pub order_id: String,
    pub session_id: String,
    pub block_number: u64,
    /// Hash of the block whose state the decision was made on (reorg matching).
    pub parent_hash: B256,
    pub canonical_id: Option<String>,
    pub strategy: String,
    pub state: PaperOrderState,
    pub planned_net_wei: i128,
    pub borrowed_wei: u128,
    pub sizing: SizingEvidence,
    pub updated_at: u64,
}

impl PaperOrder {
    #[allow(clippy::too_many_arguments)]
    pub fn planned(
        session_id: impl Into<String>,
        order_id: impl Into<String>,
        block_number: u64,
        parent_hash: B256,
        canonical_id: Option<String>,
        strategy: impl Into<String>,
        planned_net_wei: i128,
        borrowed_wei: u128,
        sizing: SizingEvidence,
        updated_at: u64,
    ) -> Self {
        Self {
            order_id: order_id.into(),
            session_id: session_id.into(),
            block_number,
            parent_hash,
            canonical_id,
            strategy: strategy.into(),
            state: PaperOrderState::Planned,
            planned_net_wei,
            borrowed_wei,
            sizing,
            updated_at,
        }
    }

    pub fn is_open(&self) -> bool {
        self.state.is_open()
    }

    pub fn is_terminal(&self) -> bool {
        self.state.is_terminal()
    }

    /// Move to `next` if the transition is legal. Returns `false` (and leaves
    /// the order untouched) otherwise, so duplicate/late events are harmless.
    pub fn transition(&mut self, next: PaperOrderState, updated_at: u64) -> bool {
        if !order_transition_allowed(self.state, next) {
            return false;
        }
        self.state = next;
        self.updated_at = updated_at;
        true
    }
}

/// One accepted paper fill (virtual execution).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PaperFill {
    pub block_number: u64,
    pub tx_index: Option<usize>,
    pub canonical_id: Option<String>,
    pub strategy: String,
    /// Stable order id (`paper/ledger.rs::order_id`) linking this fill to its
    /// `paper_orders` row. `None` on rows written before the column existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order_id: Option<String>,
    /// How the trade size was chosen; never claims optimality.
    #[serde(default)]
    pub sizing: SizingEvidence,
    pub gross_wei: u128,
    pub gas_wei: u128,
    pub net_wei: i128,
    /// Builder tip paid for inclusion, already included in `gas_wei`
    /// (`net_wei = gross_wei - gas_wei`). Informational sub-component under the
    /// auction model; `0` when competition modelling is off.
    #[serde(default)]
    pub bid_wei: u128,
    pub wallet_before: u128,
    pub wallet_after: u128,
    pub pools: Vec<Address>,
    pub mempool_only: bool,
    /// Verification mode that produced this fill.
    pub sim_mode: SimMode,
    /// Native gross after sim (identity with `gross_wei` under `assumed`).
    pub sim_gross_wei: u128,
    /// Native net after sim (identity with `net_wei` under `assumed`).
    pub sim_net_wei: i128,
    /// Flash-loan borrow size used for repay check (`0` under assumed).
    pub borrowed_wei: u128,
    /// Whether `out ≥ borrowed + fee` held (`true` under assumed).
    pub repay_ok: bool,
    /// Overlay used a pool state written by an earlier fill (co-impact).
    pub state_drift: bool,
    /// `revm` / `anvil` when this fill was booked from execution.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exec_mode: Option<String>,
    /// `ok` when the executor tx succeeded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exec_status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exec_gas_used: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exec_net_wei: Option<i128>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tx_hash: Option<String>,
    /// ArbAtomic attribution tags carried from the opportunity.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
}

impl PaperFill {
    /// Fill sim_* fields as identity with claimed gross/net (assumed path).
    pub fn with_assumed_sim(mut self) -> Self {
        self.sim_mode = SimMode::Assumed;
        self.sim_gross_wei = self.gross_wei;
        self.sim_net_wei = self.net_wei;
        self.borrowed_wei = 0;
        self.repay_ok = true;
        self.state_drift = false;
        self
    }
}

/// One skipped candidate with reason.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PaperSkip {
    pub block_number: u64,
    pub tx_index: Option<usize>,
    pub canonical_id: Option<String>,
    pub strategy: String,
    pub reason: FillSkipReason,
}

impl PaperFill {
    /// The decision that produced this fill. A fill only exists after every
    /// gate and the inclusion auction passed, so this is always `Bid`.
    pub fn decision(&self) -> Decision {
        let order_id = self.order_id.clone().unwrap_or_else(|| {
            format!("{}|{}|{:?}", self.strategy, self.block_number, self.tx_index)
        });
        Decision::bid(order_id, self.bid_wei, self.bid_wei)
    }
}

impl PaperSkip {
    /// Map the ledger's skip detail onto the closed decision vocabulary. The
    /// `Observe`/`Drop` split lives in [`Decision::from_reject`].
    pub fn decision(&self) -> Decision {
        Decision::from_reject(self.reason.reject_reason())
    }
}

/// Fraction helper for backtest rates. A missing population is reported as
/// `0.0`, never `NaN`/`inf`, so a zero-gas session stays JSON-safe.
pub fn metric_ratio(numerator: u128, denominator: u128) -> f64 {
    if denominator == 0 {
        0.0
    } else {
        numerator as f64 / denominator as f64
    }
}

/// WP6 (C-08) backtest quality metrics persisted once per live session.
///
/// Rate fields are fractions (`0.12` reads as 12%). Revert gas is a share of
/// all gas spent, so its denominator is accepted-fill gas plus revert gas;
/// the other gas shares use accepted-fill gas as their basis. Raw counters are
/// retained so the dashboard can aggregate several sessions without averaging
/// already-averaged rates.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct BacktestMetrics {
    pub quote_drift_failure_rate: f64,
    pub quote_expiry_failure_rate: f64,
    pub same_block_competition_loss_rate: f64,
    pub funding_fee_share_of_gas: f64,
    pub revert_gas_share: f64,

    #[serde(default)]
    pub quote_gate_attempts: u64,
    #[serde(default)]
    pub quote_drift_fails: u64,
    #[serde(default)]
    pub quote_expiry_fails: u64,
    #[serde(default)]
    pub gas_basis_wei: u128,
    #[serde(default)]
    pub competition_loss_wei: u128,
}

impl BacktestMetrics {
    #[allow(clippy::too_many_arguments)]
    pub fn from_parts(
        quote_gate_attempts: u64,
        quote_drift_fails: u64,
        quote_expiry_fails: u64,
        gas_basis_wei: u128,
        funding_fee_wei: u128,
        revert_gas_wei: u128,
        competition_loss_wei: u128,
    ) -> Self {
        let attempts = u128::from(quote_gate_attempts);
        Self {
            quote_drift_failure_rate: metric_ratio(u128::from(quote_drift_fails), attempts),
            quote_expiry_failure_rate: metric_ratio(u128::from(quote_expiry_fails), attempts),
            same_block_competition_loss_rate: metric_ratio(competition_loss_wei, gas_basis_wei),
            funding_fee_share_of_gas: metric_ratio(funding_fee_wei, gas_basis_wei),
            revert_gas_share: metric_ratio(
                revert_gas_wei,
                gas_basis_wei.saturating_add(revert_gas_wei),
            ),
            quote_gate_attempts,
            quote_drift_fails,
            quote_expiry_fails,
            gas_basis_wei,
            competition_loss_wei,
        }
    }
}

/// Result of applying the ledger over a batch of opportunities.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LedgerResult {
    pub starting_gas_wei: u128,
    pub ending_gas_wei: u128,
    pub reserve_wei: u128,
    /// Peak drop from a running high-water mark of the wallet (wei).
    pub max_drawdown_wei: u128,
    pub fills: Vec<PaperFill>,
    pub skips: Vec<PaperSkip>,
    pub gross_wei: u128,
    pub gas_wei: u128,
    pub net_profit_wei: i128,
    pub best_net_wei: i128,
    pub start_block: Option<u64>,
    pub end_block: Option<u64>,
    /// Session verification mode (defaults to Assumed for legacy callers).
    #[serde(default)]
    pub sim_mode: SimMode,
    /// Blocks scanned via full revm replay (optional session counter).
    #[serde(default)]
    pub replay_blocks: u64,
    /// Blocks scanned via log-only sync (optional session counter).
    #[serde(default)]
    pub log_only_blocks: u64,
    /// Seed budget per block (`sim_max_candidates_per_block`).
    #[serde(default)]
    pub seed_budget: usize,
    /// Snapshots retained this session.
    #[serde(default)]
    pub seeds_recorded: usize,
    /// Simulatable candidates skipped because the seed budget was full.
    #[serde(default)]
    pub seeds_capped: usize,
    /// `none` unless `--exec` booked the fills.
    #[serde(default = "default_exec_mode_label")]
    pub exec_mode: String,
    #[serde(default)]
    pub exec_ok: u64,
    #[serde(default)]
    pub exec_revert: u64,
    /// Native wei burned on reverted attempts.
    #[serde(default)]
    pub revert_gas_wei: u128,
    /// Absolute loss booked on successful txs with non-positive net.
    #[serde(default)]
    pub exec_loss_wei: u128,
    /// Executor deploy overhead (observe-only; not booked as a fill).
    #[serde(default)]
    pub setup_gas_wei: u128,
    /// Set when `--sim state` ran beside `--exec`. State-sim claims vs executed net.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recon_pass: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recon_fail: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recon_unverifiable: Option<u64>,
    /// Flash-loan fee already netted inside `sim_gross_wei`. Reporting only:
    /// subtracting it again would double-count (WP1/C-05).
    #[serde(default)]
    pub funding_fee_wei: u128,
    /// Explicit alias of `revert_gas_wei` for the net-profit formula.
    #[serde(default)]
    pub revert_gas_cost_wei: u128,
    /// Gas inputs tied to `sim_block` (Avalanche: no PBS builder tip).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub basefee_wei: Option<u128>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority_fee_wei: Option<u128>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sim_block: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_usd: Option<f64>,
    #[serde(default)]
    pub manipulation_risk: bool,
}

fn default_exec_mode_label() -> String {
    "none".to_string()
}

impl LedgerResult {
    pub fn fills_count(&self) -> usize {
        self.fills.len()
    }

    pub fn skips_count(&self) -> usize {
        self.skips.len()
    }

    /// Count the session's decisions. `bid` equals `fills_count` by
    /// construction; the split of the rest is `observe` vs `drop`.
    pub fn decision_tally(&self) -> DecisionTally {
        let mut tally = DecisionTally::default();
        for fill in &self.fills {
            tally.record(&fill.decision());
        }
        for skip in &self.skips {
            tally.record(&skip.decision());
        }
        tally
    }
}

/// Persisted paper session row.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PaperSession {
    pub session_id: String,
    pub chain: String,
    pub mode: String,
    pub linked_run_id: Option<String>,
    pub start_block: u64,
    pub end_block: u64,
    pub starting_gas_wei: String,
    pub ending_gas_wei: String,
    pub reserve_wei: String,
    pub fills: u64,
    pub skipped: u64,
    pub net_profit_wei: String,
    pub max_drawdown_wei: String,
    pub created_at: u64,
    pub sim_mode: Option<String>,
    pub replay_blocks: Option<u64>,
    pub log_only_blocks: Option<u64>,
    pub exec_mode: Option<String>,
    pub exec_ok: Option<u64>,
    pub exec_revert: Option<u64>,
    pub revert_gas_wei: Option<String>,
    pub exec_loss_wei: Option<String>,
    pub setup_gas_wei: Option<String>,
    /// Flash-loan fee already netted into simulated gross (reporting only).
    #[serde(default)]
    pub funding_fee_wei: Option<String>,
    #[serde(default)]
    pub basefee_wei: Option<String>,
    #[serde(default)]
    pub priority_fee_wei: Option<String>,
    #[serde(default)]
    pub sim_block: Option<u64>,
    #[serde(default)]
    pub native_usd: Option<f64>,
    #[serde(default)]
    pub manipulation_risk: bool,

    /// WP6 metrics. `None` on a session written before V19.
    #[serde(default)]
    pub quote_drift_failure_rate: Option<f64>,
    #[serde(default)]
    pub quote_expiry_failure_rate: Option<f64>,
    #[serde(default)]
    pub same_block_competition_loss_rate: Option<f64>,
    #[serde(default)]
    pub funding_fee_share_of_gas: Option<f64>,
    #[serde(default)]
    pub revert_gas_share: Option<f64>,
    #[serde(default)]
    pub quote_gate_attempts: Option<u64>,
    #[serde(default)]
    pub quote_drift_fails: Option<u64>,
    #[serde(default)]
    pub quote_expiry_fails: Option<u64>,
    #[serde(default)]
    pub gas_basis_wei: Option<String>,
    #[serde(default)]
    pub competition_loss_wei: Option<String>,

    /// Final operational phase (e.g. `live`, `backtest`). `None` on rows
    /// written before the ops schema existed.
    #[serde(default)]
    pub phase: Option<String>,
    /// Capital posture at boot (`self_fund` / `zero_balance`). `production`
    /// never reaches paper, so it must not appear here.
    #[serde(default)]
    pub capital: Option<String>,
    /// Per-class fill count, e.g. `detector_quote=12,grid_bounded:9=3`.
    #[serde(default)]
    pub sizing_summary: Option<String>,
}

/// Optional operational context written beside a session row.
///
/// Kept out of [`crate::paper::LedgerResult`]: the ledger is pure accounting,
/// while phase/capital are boot decisions that only the job knows.
#[derive(Debug, Clone, Default)]
pub struct PaperSessionContext {
    pub phase: Option<String>,
    pub capital: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::explorer::reject::RejectReason;

    #[test]
    fn decision_maps_transient_reasons_to_observe_and_hard_to_drop() {
        let observe = Decision::from_reject(RejectReason::QuoteDrift);
        assert!(observe.is_observe());
        assert_eq!(observe.reason(), Some(RejectReason::QuoteDrift));
        assert_eq!(observe.as_str(), "observe");

        let drop = Decision::from_reject(RejectReason::NoPool);
        assert!(!drop.is_observe());
        assert_eq!(drop.as_str(), "drop");
        assert_eq!(drop.reason(), Some(RejectReason::NoPool));

        let bid = Decision::bid("o1", 7, 3);
        assert!(bid.is_bid());
        assert_eq!(bid.reason(), None);
    }

    #[test]
    fn sizing_evidence_db_and_report_never_claim_optimality() {
        let grid = SizingEvidence::GridBounded { steps: 9 };
        assert_eq!(grid.db_label(), "grid_bounded:9");
        assert_eq!(SizingEvidence::parse("grid_bounded:9"), Some(grid));
        assert!(!grid.report_label().to_ascii_lowercase().contains("optimal"));
        assert_eq!(
            SizingEvidence::parse(&grid.db_label()),
            Some(SizingEvidence::GridBounded { steps: 9 })
        );
        assert_eq!(SizingEvidence::parse("nonsense"), None);
    }

    #[test]
    fn decision_tally_splits_skips_and_counts_fills_as_bids() {
        let mut tally = DecisionTally::default();
        tally.record(&Decision::bid("o1", 5, 5));
        // QuoteDrift is transient -> observe.
        tally.record(&Decision::from_reject(RejectReason::QuoteDrift));
        // NoPool is hard -> drop.
        tally.record(&Decision::from_reject(RejectReason::NoPool));
        assert_eq!(
            tally,
            DecisionTally {
                bid: 1,
                observe: 1,
                drop: 1
            }
        );
        assert_eq!(tally.total(), 3);
        assert!(!tally.is_empty());
        assert!(DecisionTally::default().is_empty());
    }

    #[test]
    fn skip_decision_uses_the_shared_reject_mapping() {
        let observe = PaperSkip {
            block_number: 1,
            tx_index: None,
            canonical_id: None,
            strategy: "TwoHopArb".into(),
            reason: FillSkipReason::ExecRevert,
        };
        assert!(observe.decision().is_observe());
        assert_eq!(
            observe.decision().reason(),
            Some(RejectReason::SimFailed)
        );

        let drop = PaperSkip {
            block_number: 1,
            tx_index: None,
            canonical_id: None,
            strategy: "TwoHopArb".into(),
            reason: FillSkipReason::NonPositiveNet,
        };
        assert_eq!(drop.decision().as_str(), "drop");
        assert_eq!(
            drop.decision().reason(),
            Some(RejectReason::QuoteNonpositive)
        );
    }

    #[test]
    fn order_fsm_rejects_terminal_and_backwards_moves() {
        let mut o = PaperOrder::planned(
            "s",
            "o",
            1,
            B256::ZERO,
            None,
            "TwoHopArb",
            0,
            0,
            SizingEvidence::DetectorQuote,
            0,
        );
        assert!(o.transition(
            PaperOrderState::Settled {
                block: 1,
                net_wei: 5
            },
            1
        ));
        // Settled -> planned is not legal.
        assert!(!o.transition(PaperOrderState::Planned, 2));
        // Settled -> stale is the reorg edge.
        assert!(o.transition(PaperOrderState::Stale { at_block: 1 }, 3));
        // Terminal states never move again.
        assert!(!o.transition(PaperOrderState::Dropped(RejectReason::Other), 4));
        assert!(o.is_terminal());
    }
}
