//! Per-head reconciliation for the paper bot.
//!
//! The live loop already tracks the canonical head, but that state used to be a
//! local variable inside `run_loop` and the reorg response was spread across
//! discovery, registry and ledger code. [`PaperReconciler`] is the single owner
//! of "what was the last head we accepted?" so duplicate heads are idempotent
//! and a replacement chain always produces the same rewind decision.
//!
//! The reconciler is a pure state machine: it does not touch RPC or the wallet.
//! `jobs/live.rs` feeds it observations and applies the returned
//! [`HeadTransition`] (ledger rollback, session pruning, replay cursor).

use crate::chain::head::{canonical_head_transition, HeadObservation, HeadTransition};
use crate::paper::ledger::REORG_MAX_ROLLBACK_DEPTH;
use alloy::primitives::B256;

/// Tracks the last accepted canonical head and counts reorgs.
#[derive(Debug, Clone)]
pub struct PaperReconciler {
    last_head: Option<HeadObservation>,
    /// Maximum rewind depth treated as a normal reorg. Deeper rewinds are
    /// flagged by [`Self::is_too_deep`] so the caller can escalate.
    safety_depth: u64,
    reorgs: u64,
}

impl Default for PaperReconciler {
    fn default() -> Self {
        Self::new()
    }
}

impl PaperReconciler {
    pub fn new() -> Self {
        Self {
            last_head: None,
            safety_depth: REORG_MAX_ROLLBACK_DEPTH,
            reorgs: 0,
        }
    }

    /// Override the reorg depth above which [`Self::is_too_deep`] fires. Zero is
    /// legal and makes every reorg "too deep".
    pub fn with_safety_depth(mut self, depth: u64) -> Self {
        self.safety_depth = depth;
        self
    }

    pub fn head(&self) -> Option<HeadObservation> {
        self.last_head
    }

    pub fn reorgs(&self) -> u64 {
        self.reorgs
    }

    pub fn safety_depth(&self) -> u64 {
        self.safety_depth
    }

    /// Classify a freshly fetched head and remember it.
    ///
    /// Feeding the same head twice returns [`HeadTransition::Unchanged`] and
    /// never re-counts a reorg, so a duplicated poll is a no-op.
    pub fn observe(
        &mut self,
        current: HeadObservation,
        ancestor_hash: Option<B256>,
    ) -> HeadTransition {
        let transition = canonical_head_transition(self.last_head, current, ancestor_hash);
        if matches!(transition, HeadTransition::Reorg { .. }) {
            self.reorgs = self.reorgs.saturating_add(1);
        }
        self.last_head = Some(current);
        transition
    }

    /// `true` when the replacement chain is deeper than the safety window.
    pub fn is_too_deep(&self, head_block: u64, rewind_to: u64) -> bool {
        head_block.saturating_sub(rewind_to) > self.safety_depth
    }

    /// Forget the tracked head (e.g. after an RPC outage made provenance
    /// unreliable). The next observation classifies as `First`.
    pub fn reset(&mut self) {
        self.last_head = None;
    }
}

/// How the virtual wallet is funded. `Production` is a real-money posture and
/// is a boot error in paper mode; `ZeroBalance` forces flash financing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CapitalPosture {
    Production,
    SelfFund,
    ZeroBalance,
}

impl CapitalPosture {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "production" | "prod" => Some(Self::Production),
            "self_fund" | "self-fund" | "self" => Some(Self::SelfFund),
            "zero_balance" | "zero-balance" | "zero" => Some(Self::ZeroBalance),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Production => "production",
            Self::SelfFund => "self_fund",
            Self::ZeroBalance => "zero_balance",
        }
    }

    /// Zero balance cannot pay a flash-loan premium, so it must borrow.
    pub fn requires_flash(self) -> bool {
        matches!(self, Self::ZeroBalance)
    }
}

/// A failure class, not a free-form string, so policy is explicit per class.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailureBucket {
    /// `eth_blockNumber` / head-hash read failed.
    RpcGap,
    /// Fetch/backfill of a range failed.
    FetchFailed,
    /// Detection/backtest of a fetched range failed.
    BacktestFailed,
    /// Pools no longer match the snapshot the seeds were built from.
    PoolStateDesync,
    /// Ledger accounting invariant was violated.
    LedgerInvariant,
    /// Reorg deeper than the safety window.
    ReorgTooDeep,
    /// Kill-switch file exists.
    KillSwitch,
}

impl FailureBucket {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::RpcGap => "rpc_gap",
            Self::FetchFailed => "fetch_failed",
            Self::BacktestFailed => "backtest_failed",
            Self::PoolStateDesync => "pool_state_desync",
            Self::LedgerInvariant => "ledger_invariant",
            Self::ReorgTooDeep => "reorg_too_deep",
            Self::KillSwitch => "kill_switch",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "rpc_gap" | "rpc" => Some(Self::RpcGap),
            "fetch_failed" | "fetch" => Some(Self::FetchFailed),
            "backtest_failed" | "backtest" => Some(Self::BacktestFailed),
            "pool_state_desync" | "desync" => Some(Self::PoolStateDesync),
            "ledger_invariant" | "ledger" => Some(Self::LedgerInvariant),
            "reorg_too_deep" | "reorg" => Some(Self::ReorgTooDeep),
            "kill_switch" => Some(Self::KillSwitch),
            _ => None,
        }
    }
}

/// What the loop does after a classified failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailureAction {
    /// Log and keep the loop alive; retry the same range next tick.
    Observe,
    /// Log an explicit event and keep going; the pass is abandoned.
    Event,
    /// Drop staged state for the affected block and rediscover.
    Quarantine,
    /// Stop the loop (ledger-integrity failures only, by default).
    Exit,
}

impl FailureAction {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Observe => "observe",
            Self::Event => "event",
            Self::Quarantine => "quarantine",
            Self::Exit => "exit",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "observe" => Some(Self::Observe),
            "event" | "log" => Some(Self::Event),
            "quarantine" | "quar" => Some(Self::Quarantine),
            "exit" | "stop" => Some(Self::Exit),
            _ => None,
        }
    }
}

/// Per-bucket failure policy. Lenient by default: transient RPC/fetch failures
/// retry, and only integrity failures stop the session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FailurePolicy {
    pub rpc_gap: FailureAction,
    pub fetch_failed: FailureAction,
    pub backtest_failed: FailureAction,
    pub pool_state_desync: FailureAction,
    pub ledger_invariant: FailureAction,
    pub reorg_too_deep: FailureAction,
    pub kill_switch: FailureAction,
    /// Consecutive failures after which the loop gives up even under
    /// `Observe`/`Event`. Keeps an outage from spinning forever.
    pub max_consecutive_failures: u32,
}

impl Default for FailurePolicy {
    fn default() -> Self {
        Self {
            rpc_gap: FailureAction::Observe,
            fetch_failed: FailureAction::Event,
            backtest_failed: FailureAction::Event,
            pool_state_desync: FailureAction::Quarantine,
            ledger_invariant: FailureAction::Exit,
            reorg_too_deep: FailureAction::Exit,
            kill_switch: FailureAction::Observe,
            max_consecutive_failures: 5,
        }
    }
}

impl FailurePolicy {
    pub fn action(self, bucket: FailureBucket) -> FailureAction {
        match bucket {
            FailureBucket::RpcGap => self.rpc_gap,
            FailureBucket::FetchFailed => self.fetch_failed,
            FailureBucket::BacktestFailed => self.backtest_failed,
            FailureBucket::PoolStateDesync => self.pool_state_desync,
            FailureBucket::LedgerInvariant => self.ledger_invariant,
            FailureBucket::ReorgTooDeep => self.reorg_too_deep,
            FailureBucket::KillSwitch => self.kill_switch,
        }
    }

    /// `true` when `attempts` consecutive failures (of any bucket) should stop
    /// the loop, either because the bucket says `Exit` or the retry budget ran
    /// out.
    pub fn should_stop(self, bucket: FailureBucket, attempts: u32) -> bool {
        self.action(bucket) == FailureAction::Exit
            || attempts >= self.max_consecutive_failures.max(1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloy::primitives::B256;

    fn obs(number: u64, hash_byte: u8, parent_byte: u8) -> HeadObservation {
        HeadObservation {
            number,
            hash: B256::repeat_byte(hash_byte),
            parent_hash: B256::repeat_byte(parent_byte),
        }
    }

    #[test]
    fn duplicate_head_is_idempotent_and_does_not_count_a_reorg() {
        let mut r = PaperReconciler::new();
        let head = obs(100, 1, 0);
        assert_eq!(r.observe(head, None), HeadTransition::First);
        assert_eq!(r.observe(head, None), HeadTransition::Unchanged);
        assert_eq!(r.observe(head, None), HeadTransition::Unchanged);
        assert_eq!(r.reorgs(), 0);
        assert_eq!(r.head(), Some(head));
    }

    #[test]
    fn eight_block_reorg_rewinds_to_the_trusted_block() {
        let mut r = PaperReconciler::new();
        r.observe(obs(100, 1, 0), None);
        // The tip jumps to 108 but block 100 is no longer canonical.
        let transition = r.observe(obs(108, 4, 3), Some(B256::repeat_byte(8)));
        assert_eq!(transition, HeadTransition::Reorg { rewind_to: 99 });
        assert_eq!(r.reorgs(), 1);
        // Re-observing the replacement tip does not re-trigger a rollback.
        assert_eq!(
            r.observe(obs(108, 4, 3), Some(B256::repeat_byte(8))),
            HeadTransition::Unchanged
        );
        assert_eq!(r.reorgs(), 1);
    }

    #[test]
    fn depth_is_measured_from_head_to_trusted_block() {
        let r = PaperReconciler::new().with_safety_depth(8);
        assert!(!r.is_too_deep(108, 100)); // depth 8
        assert!(r.is_too_deep(108, 99)); // depth 9
        assert!(r.is_too_deep(109, 100)); // depth 9
        assert!(r.is_too_deep(200, 0));
    }

    #[test]
    fn reset_makes_the_next_head_a_first_observation() {
        let mut r = PaperReconciler::new();
        r.observe(obs(100, 1, 0), None);
        r.reset();
        assert_eq!(r.head(), None);
        assert_eq!(r.observe(obs(100, 2, 0), None), HeadTransition::First);
        assert_eq!(r.reorgs(), 0);
    }

    #[test]
    fn default_failure_policy_is_lenient_except_for_integrity() {
        let p = FailurePolicy::default();
        assert_eq!(p.action(FailureBucket::RpcGap), FailureAction::Observe);
        assert_eq!(
            p.action(FailureBucket::FetchFailed),
            FailureAction::Event
        );
        assert_eq!(
            p.action(FailureBucket::PoolStateDesync),
            FailureAction::Quarantine
        );
        assert_eq!(
            p.action(FailureBucket::LedgerInvariant),
            FailureAction::Exit
        );
        assert_eq!(p.action(FailureBucket::ReorgTooDeep), FailureAction::Exit);
        // Integrity exits immediately; transient errors get the retry budget.
        assert!(p.should_stop(FailureBucket::LedgerInvariant, 1));
        assert!(p.should_stop(FailureBucket::ReorgTooDeep, 0));
        assert!(!p.should_stop(FailureBucket::RpcGap, 4));
        assert!(p.should_stop(FailureBucket::RpcGap, 5));
        // An operator can downgrade an integrity stop to observe-only.
        let lenient = FailurePolicy {
            reorg_too_deep: FailureAction::Observe,
            ..FailurePolicy::default()
        };
        assert!(!lenient.should_stop(FailureBucket::ReorgTooDeep, 0));
    }

    #[test]
    fn failure_and_capital_vocabularies_round_trip() {
        for bucket in [
            FailureBucket::RpcGap,
            FailureBucket::FetchFailed,
            FailureBucket::BacktestFailed,
            FailureBucket::PoolStateDesync,
            FailureBucket::LedgerInvariant,
            FailureBucket::ReorgTooDeep,
            FailureBucket::KillSwitch,
        ] {
            assert_eq!(FailureBucket::parse(bucket.as_str()), Some(bucket));
        }
        for action in [
            FailureAction::Observe,
            FailureAction::Event,
            FailureAction::Quarantine,
            FailureAction::Exit,
        ] {
            assert_eq!(FailureAction::parse(action.as_str()), Some(action));
        }
        for posture in [
            CapitalPosture::Production,
            CapitalPosture::SelfFund,
            CapitalPosture::ZeroBalance,
        ] {
            assert_eq!(CapitalPosture::parse(posture.as_str()), Some(posture));
        }
        assert!(CapitalPosture::ZeroBalance.requires_flash());
        assert!(!CapitalPosture::SelfFund.requires_flash());
    }
}
