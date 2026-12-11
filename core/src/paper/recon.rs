//! Paper ↔ executed-profit reconciliation (MEV-VERIFICATION §B.2).
//!
//! `paper`'s claim is a single subtraction: `net_wei = expected_profit −
//! gas_cost_wei` (pure over analytic quotes, never executed — the modeled gas
//! from `types::gas`, not revm gas). This module compares each fill's claimed
//! net against its executed counterpart produced by the what-if executor
//! ([`crate::replay::whatif`]): the on-chain tx (or hypothetical bundle)
//! re-executed through revm, measured as the native balance delta (gas
//! included, coinbase excluded).
//!
//! Only one of the two sides is required to be present for a *decision*: a
//! fill with no executed counterpart is `Unverifiable` (degraded coverage, not
//! a failure) — e.g. a mempool-only op that never landed on-chain or a tx
//! index outside the replayed window. An executed revert is decisive `Fail`
//! evidence, not `Unverifiable`: paper booked a profit that execution would
//! not have produced.
use serde::Serialize;
use std::collections::BTreeMap;

use crate::paper::types::{FillSkipReason, LedgerResult, PaperFill};
use crate::replay::whatif::{ExecutedNet, ExecutedNetMap};

/// Relative error allowed when comparing a state-sim net to an executed net.
pub const RECON_TOLERANCE_PCT: f64 = 20.0;
/// Absolute wei band used when the state-sim net is zero.
pub const RECON_ABS_WEI_TOL: i128 = 5_000_000_000_000_000;

/// Outcome of reconciling one paper fill against its executed result.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub enum ReconVerdict {
    /// Paper and executed agree within tolerance.
    Pass,
    /// Paper over/under-claims the executed result beyond tolerance, or the
    /// executed tx reverted/halted (paper booked a profit execution would not
    /// have produced).
    Fail(String),
    /// No executed counterpart exists for this fill — degraded coverage.
    Unverifiable(String),
}

impl ReconVerdict {
    pub fn as_str(&self) -> &'static str {
        match self {
            ReconVerdict::Pass => "pass",
            ReconVerdict::Fail(_) => "fail",
            ReconVerdict::Unverifiable(_) => "unverifiable",
        }
    }

    pub fn reason(&self) -> Option<&str> {
        match self {
            ReconVerdict::Pass => None,
            ReconVerdict::Fail(r) | ReconVerdict::Unverifiable(r) => Some(r),
        }
    }
}

impl std::fmt::Display for ReconVerdict {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ReconVerdict::Pass => write!(f, "pass"),
            ReconVerdict::Fail(r) => write!(f, "fail: {r}"),
            ReconVerdict::Unverifiable(r) => write!(f, "unverifiable: {r}"),
        }
    }
}

/// One reconciled paper fill with both sides of the comparison surfaced.
#[derive(Debug, Clone, Serialize)]
pub struct ReconFill {
    pub canonical_id: Option<String>,
    pub tx_index: Option<usize>,
    pub block_number: u64,
    pub strategy: String,
    /// Paper-side net (called `net_wei` on the fill).
    pub paper_net_wei: Option<i128>,
    /// What-if executed native net (gas-inclusive), when a counterpart exists.
    pub executed_net_wei: Option<i128>,
    pub executed_gas_used: Option<u64>,
    pub executed_status: Option<bool>,
    /// `(paper − executed) / |paper| × 100`; `None` when undefined (paper ≈ 0)
    /// or one side is missing.
    pub err_pct: Option<f64>,
    pub verdict: ReconVerdict,
}

/// Reconciliation report over a ledger's fills, matching the strict
/// Pass/Fail/Unverifiable convention of the `mev` verdict gate.
#[derive(Debug, Clone, Serialize)]
pub struct ReconReport {
    pub fills: Vec<ReconFill>,
    pub pass: usize,
    pub fail: usize,
    pub unverifiable: usize,
}

impl ReconReport {
    pub fn fill_count(&self) -> usize {
        self.fills.len()
    }

    /// `pass / (pass + fail)` over verifiable fills — the metric the corpus
    /// asserts a floor against. `None` when nothing was verifiable.
    pub fn verifiable_pass_rate(&self) -> Option<f64> {
        let verifiable = self.pass + self.fail;
        if verifiable == 0 {
            None
        } else {
            Some(self.pass as f64 / verifiable as f64)
        }
    }

    /// `pass / (pass + fail)` per strategy, so a floor can be asserted per kind
    /// instead of only in aggregate. A kind whose fills are all `Unverifiable`
    /// is omitted rather than reported as `None` — it has no rate to judge, and
    /// the global [`Self::verifiable_pass_rate`] already covers "nothing was
    /// verifiable at all".
    ///
    /// `BTreeMap` so record output is ordered, not hash-ordered.
    pub fn pass_rate_by_strategy(&self) -> BTreeMap<&str, f64> {
        let mut tally: BTreeMap<&str, (usize, usize)> = BTreeMap::new();
        for f in &self.fills {
            let (p, fl) = tally.entry(f.strategy.as_str()).or_default();
            match f.verdict {
                ReconVerdict::Pass => *p += 1,
                ReconVerdict::Fail(_) => *fl += 1,
                ReconVerdict::Unverifiable(_) => {}
            }
        }
        tally
            .into_iter()
            .filter_map(|(k, (p, fl))| {
                let verifiable = p + fl;
                (verifiable > 0).then(|| (k, p as f64 / verifiable as f64))
            })
            .collect()
    }

    /// Fills that are anchored to a real transaction (`tx_index` is set) and
    /// therefore *must* have an executed counterpart — the corpus asserts
    /// `fills ⊆ executed set` over this set. Mempool-only / un-anchored fills
    /// are excluded: they are `Unverifiable` by design, not a coverage gap.
    pub fn anchored_fills(&self) -> impl Iterator<Item = &ReconFill> {
        self.fills.iter().filter(|f| f.tx_index.is_some())
    }
}

/// Pure verdict for one fill — the offline-testable core (mirrors the five-case
/// matrix of `mev::verdict` for the paper domain).
fn fill_verdict(
    fill: &PaperFill,
    executed: Option<(i128, u64, bool)>,
    tolerance_pct: f64,
    abs_wei_tol: i128,
) -> ReconVerdict {
    let (executed_wei, gas_used, status) = match executed {
        Some(e) => e,
        None => {
            return ReconVerdict::Unverifiable(
                "no executed counterpart for this fill — mempool-only or unanchored op".to_string(),
            );
        }
    };
    if !status {
        return ReconVerdict::Fail(format!(
            "what-if execution reverted/halted (status=false, gas_used={gas_used}) — paper booked \
             a net of {} wei that execution would not have produced",
            fill.net_wei
        ));
    }
    let paper = fill.net_wei;
    let err_pct = if paper != 0 {
        Some((paper - executed_wei) as f64 / paper.abs() as f64 * 100.0)
    } else {
        None
    };
    match err_pct {
        Some(pct) if pct.abs() <= tolerance_pct => ReconVerdict::Pass,
        Some(pct) => {
            let direction = if pct > 0.0 {
                "over-estimate"
            } else {
                "under-estimate"
            };
            ReconVerdict::Fail(format!(
                "paper profit_error_pct {pct:+.1}% exceeds tolerance ±{tolerance_pct:.1}% \
                 (paper {direction} vs executed result)"
            ))
        }
        None => {
            let diff = (paper - executed_wei).abs();
            if diff <= abs_wei_tol {
                ReconVerdict::Pass
            } else {
                ReconVerdict::Fail(format!(
                    "paper ≈ 0 but |paper − executed| = {diff} wei > {abs_wei_tol} wei absolute \
                     tolerance"
                ))
            }
        }
    }
}

/// Compare a state-sim ledger to an exec ledger and stamp the counts on `exec`.
///
/// Paper side is the state-sim fill net. Executed side is `exec_net_wei` on a
/// booked fill, or a revert skip. State-sim fills the executor never ran stay
/// unverifiable. Also copies state-sim quote fields onto the matching exec fill
/// so the booked row keeps both numbers.
pub fn reconcile_sim_vs_exec(exec: &mut LedgerResult, sim: &LedgerResult) {
    for fill in &mut exec.fills {
        let Some(src) = sim.fills.iter().find(|s| same_fill(s, fill)) else {
            continue;
        };
        fill.sim_mode = crate::paper::SimMode::StateSim;
        fill.sim_gross_wei = src.sim_gross_wei;
        fill.sim_net_wei = src.sim_net_wei;
        fill.borrowed_wei = src.borrowed_wei;
        fill.repay_ok = src.repay_ok;
        fill.state_drift = src.state_drift;
    }
    let report = paper_vs_executed(
        sim,
        &executed_from(exec),
        RECON_TOLERANCE_PCT,
        RECON_ABS_WEI_TOL,
    );
    exec.recon_pass = Some(report.pass as u64);
    exec.recon_fail = Some(report.fail as u64);
    exec.recon_unverifiable = Some(report.unverifiable as u64);
}

fn same_fill(a: &PaperFill, b: &PaperFill) -> bool {
    match (&a.canonical_id, &b.canonical_id) {
        (Some(x), Some(y)) if !x.is_empty() && !y.is_empty() => x == y,
        _ => {
            a.block_number == b.block_number && a.tx_index == b.tx_index && a.strategy == b.strategy
        }
    }
}

fn executed_from(exec: &LedgerResult) -> ExecutedNetMap {
    let mut map = ExecutedNetMap::new();
    for fill in &exec.fills {
        let Some(cid) = fill.canonical_id.clone() else {
            continue;
        };
        map.insert(
            cid,
            ExecutedNet {
                net_wei: fill.exec_net_wei.unwrap_or(fill.net_wei),
                gas_used: fill.exec_gas_used.unwrap_or(0),
                status: true,
            },
        );
    }
    for skip in &exec.skips {
        if skip.reason != FillSkipReason::ExecRevert {
            continue;
        }
        let Some(cid) = skip.canonical_id.clone() else {
            continue;
        };
        map.entry(cid).or_insert(ExecutedNet {
            net_wei: 0,
            gas_used: 0,
            status: false,
        });
    }
    map
}

/// Reconcile every ledger fill against the executed map (keyed by
/// `canonical_id`). Pure — no I/O.
pub fn paper_vs_executed(
    ledger: &LedgerResult,
    executed: &ExecutedNetMap,
    tolerance_pct: f64,
    abs_wei_tol: i128,
) -> ReconReport {
    let mut report = ReconReport {
        fills: Vec::with_capacity(ledger.fills.len()),
        pass: 0,
        fail: 0,
        unverifiable: 0,
    };
    for fill in &ledger.fills {
        let executed_side = fill
            .canonical_id
            .as_deref()
            .and_then(|cid| executed.get(cid))
            .map(|e| (e.net_wei, e.gas_used, e.status));
        let verdict = fill_verdict(fill, executed_side, tolerance_pct, abs_wei_tol);
        match &verdict {
            ReconVerdict::Pass => report.pass += 1,
            ReconVerdict::Fail(_) => report.fail += 1,
            ReconVerdict::Unverifiable(_) => report.unverifiable += 1,
        }
        let (executed_wei, _, _) = executed_side.unwrap_or((0, 0, false));
        let err_pct = (fill.net_wei != 0 && executed_side.is_some())
            .then(|| (fill.net_wei - executed_wei) as f64 / fill.net_wei.abs() as f64 * 100.0);
        report.fills.push(ReconFill {
            canonical_id: fill.canonical_id.clone(),
            tx_index: fill.tx_index,
            block_number: fill.block_number,
            strategy: fill.strategy.clone(),
            paper_net_wei: Some(fill.net_wei),
            executed_net_wei: executed_side.map(|(w, _, _)| w),
            executed_gas_used: executed_side.map(|(_, g, _)| g),
            executed_status: executed_side.map(|(_, _, s)| s),
            err_pct,
            verdict,
        });
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paper::types::{LedgerResult, PaperFill};
    use crate::replay::whatif::ExecutedNet;

    fn fill(cid: &str, net: i128, block: u64, tx: usize) -> PaperFill {
        PaperFill {
            block_number: block,
            tx_index: Some(tx),
            canonical_id: Some(cid.to_string()),
            strategy: "TwoHopArb".into(),
            order_id: Some(format!("{cid}|{block}|{tx}")),
            sizing: crate::paper::types::SizingEvidence::DetectorQuote,
            gross_wei: 0,
            gas_wei: 0,
            net_wei: net,
            bid_wei: 0,
            wallet_before: 0,
            wallet_after: 0,
            pools: vec![],
            mempool_only: false,
            sim_mode: crate::paper::SimMode::Assumed,
            sim_gross_wei: 0,
            sim_net_wei: net,
            borrowed_wei: 0,
            repay_ok: true,
            state_drift: false,
            exec_mode: None,
            exec_status: None,
            exec_gas_used: None,
            exec_net_wei: None,
            tx_hash: None,
            tags: Vec::new(),
        }
    }

    fn ledger(fills: Vec<PaperFill>) -> LedgerResult {
        let net = fills.iter().map(|f| f.net_wei).sum();
        LedgerResult {
            starting_gas_wei: 0,
            ending_gas_wei: 0,
            reserve_wei: 0,
            max_drawdown_wei: 0,
            fills,
            skips: vec![],
            gross_wei: 0,
            gas_wei: 0,
            net_profit_wei: net,
            best_net_wei: 0,
            start_block: None,
            end_block: None,
            sim_mode: crate::paper::SimMode::Assumed,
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

    const TOL: f64 = 20.0;
    const ABS: i128 = 5_000_000_000_000_000;
    const WEI: i128 = 1_000_000_000_000_000_000;

    #[test]
    fn recon_passes_within_tolerance() {
        let l = ledger(vec![fill("a", WEI, 1, 0)]);
        let mut exec = ExecutedNetMap::new();
        exec.insert(
            "a".into(),
            ExecutedNet {
                net_wei: WEI - WEI / 10,
                gas_used: 21_000,
                status: true,
            },
        );
        let r = paper_vs_executed(&l, &exec, TOL, ABS);
        assert_eq!(r.pass, 1);
        assert_eq!(r.fail, 0);
        assert!(matches!(r.fills[0].verdict, ReconVerdict::Pass));
    }

    #[test]
    fn recon_fails_over_claim() {
        let l = ledger(vec![fill("a", WEI, 1, 0)]);
        let mut exec = ExecutedNetMap::new();
        exec.insert(
            "a".into(),
            ExecutedNet {
                net_wei: WEI / 2,
                gas_used: 21_000,
                status: true,
            },
        );
        let r = paper_vs_executed(&l, &exec, TOL, ABS);
        assert_eq!(r.fail, 1);
        let ReconVerdict::Fail(msg) = &r.fills[0].verdict else {
            unreachable!()
        };
        assert!(msg.contains("over-estimate"), "{msg}");
    }

    #[test]
    fn recon_fails_under_claim() {
        let l = ledger(vec![fill("a", WEI, 1, 0)]);
        let mut exec = ExecutedNetMap::new();
        exec.insert(
            "a".into(),
            ExecutedNet {
                net_wei: 2 * WEI,
                gas_used: 21_000,
                status: true,
            },
        );
        let r = paper_vs_executed(&l, &exec, TOL, ABS);
        let ReconVerdict::Fail(msg) = &r.fills[0].verdict else {
            unreachable!()
        };
        assert!(msg.contains("under-estimate"), "{msg}");
    }

    #[test]
    fn recon_uses_abs_band_when_paper_near_zero() {
        let l = ledger(vec![fill("a", 0, 1, 0)]);
        let mut exec = ExecutedNetMap::new();
        exec.insert(
            "a".into(),
            ExecutedNet {
                net_wei: ABS - 1,
                gas_used: 21_000,
                status: true,
            },
        );
        let r = paper_vs_executed(&l, &exec, TOL, ABS);
        assert_eq!(r.pass, 1);
        let mut exec2 = ExecutedNetMap::new();
        exec2.insert(
            "a".into(),
            ExecutedNet {
                net_wei: WEI,
                gas_used: 21_000,
                status: true,
            },
        );
        let r2 = paper_vs_executed(&l, &exec2, TOL, ABS);
        assert_eq!(r2.fail, 1);
    }

    #[test]
    fn recon_unverifiable_without_executed_counterpart() {
        // Mempool-only fill with no executed row → degraded coverage, NOT a fail.
        let mut f = fill("a", WEI, 1, 1);
        f.mempool_only = true;
        let l = ledger(vec![f]);
        let r = paper_vs_executed(&l, &ExecutedNetMap::new(), TOL, ABS);
        assert_eq!(r.unverifiable, 1);
        assert_eq!(r.fail, 0);
        assert!(!r.fills[0].verdict.reason().unwrap().is_empty());
    }

    #[test]
    fn recon_fails_executed_revert() {
        let l = ledger(vec![fill("a", WEI, 1, 0)]);
        let mut exec = ExecutedNetMap::new();
        exec.insert(
            "a".into(),
            ExecutedNet {
                net_wei: 0,
                gas_used: 15_000,
                status: false,
            },
        );
        let r = paper_vs_executed(&l, &exec, TOL, ABS);
        assert_eq!(r.fail, 1);
        let ReconVerdict::Fail(msg) = &r.fills[0].verdict else {
            unreachable!()
        };
        assert!(msg.contains("reverted/halted"), "{msg}");
    }

    #[test]
    fn recon_pass_rate_is_over_verifiable_only() {
        let l = ledger(vec![
            fill("a", WEI, 1, 0),
            fill("b", WEI, 1, 1),
            fill("c", WEI, 1, 2),
        ]);
        let mut exec = ExecutedNetMap::new();
        exec.insert(
            "a".into(),
            ExecutedNet {
                net_wei: WEI,
                gas_used: 21_000,
                status: true,
            },
        );
        exec.insert(
            "b".into(),
            ExecutedNet {
                net_wei: WEI / 2,
                gas_used: 21_000,
                status: true,
            },
        );
        // "c" has no executed counterpart.
        let r = paper_vs_executed(&l, &exec, TOL, ABS);
        assert_eq!((r.pass, r.fail, r.unverifiable), (1, 1, 1));
        assert_eq!(r.verifiable_pass_rate(), Some(0.5));
    }

    /// A fill with an explicit strategy, for the per-kind floor.
    fn fill_kind(cid: &str, strategy: &str, net: i128, tx: Option<usize>) -> PaperFill {
        let mut f = fill(cid, net, 1, tx.unwrap_or(0));
        f.strategy = strategy.to_string();
        f.tx_index = tx;
        f
    }

    #[test]
    fn pass_rate_by_strategy_judges_each_kind_independently() {
        let l = ledger(vec![
            // TwoHopArb: one pass, one fail ⇒ 0.5.
            fill_kind("a1", "TwoHopArb", WEI, Some(0)),
            fill_kind("a2", "TwoHopArb", WEI, Some(1)),
            // Liquidation: both pass ⇒ 1.0.
            fill_kind("s1", "Liquidation", WEI, Some(2)),
            fill_kind("s2", "Liquidation", WEI, Some(3)),
            // Jit: only fill, and it is unverifiable ⇒ no rate at all.
            fill_kind("j1", "Jit", WEI, None),
        ]);
        let mut exec = ExecutedNetMap::new();
        for (cid, net) in [
            ("a1", WEI),
            ("a2", WEI / 2),
            ("s1", WEI),
            ("s2", WEI - WEI / 100),
        ] {
            exec.insert(
                cid.into(),
                ExecutedNet {
                    net_wei: net,
                    gas_used: 21_000,
                    status: true,
                },
            );
        }

        let report = paper_vs_executed(&l, &exec, TOL, ABS);
        let rates = report.pass_rate_by_strategy();
        assert_eq!(rates.get("Liquidation"), Some(&1.0));
        assert_eq!(rates.get("TwoHopArb"), Some(&0.5));
        assert!(
            !rates.contains_key("Jit"),
            "a kind with no verifiable fill has no rate to judge: {rates:?}"
        );
    }

    #[test]
    fn anchored_fills_excludes_mempool_only_fills() {
        // A tx-anchored fill is one the executor was asked to re-execute, so
        // the corpus requires an executed counterpart for exactly these;
        // an un-anchored fill is Unverifiable by design.
        let l = ledger(vec![
            fill_kind("a", "TwoHopArb", WEI, Some(0)),
            fill_kind("m", "Jit", WEI, None),
        ]);
        let r = paper_vs_executed(&l, &ExecutedNetMap::new(), TOL, ABS);
        let anchored: Vec<_> = r
            .anchored_fills()
            .map(|f| f.canonical_id.as_deref().unwrap())
            .collect();
        assert_eq!(anchored, vec!["a"]);
    }

    #[test]
    fn recon_sim_vs_exec_agrees_within_tolerance_and_fails_revert() {
        use crate::paper::{FillSkipReason, PaperSkip};
        let sim = ledger(vec![fill("ok", WEI, 1, 0), fill("bad", WEI, 1, 1)]);
        let mut exec = ledger(vec![fill("ok", WEI - WEI / 10, 1, 0)]);
        exec.fills[0].exec_net_wei = Some(WEI - WEI / 10);
        exec.fills[0].exec_status = Some("ok".into());
        exec.fills[0].exec_gas_used = Some(100_000);
        exec.skips.push(PaperSkip {
            block_number: 1,
            tx_index: Some(1),
            canonical_id: Some("bad".into()),
            strategy: "TwoHopArb".into(),
            reason: FillSkipReason::ExecRevert,
        });
        super::reconcile_sim_vs_exec(&mut exec, &sim);
        assert_eq!(exec.recon_pass, Some(1));
        assert_eq!(exec.recon_fail, Some(1));
        assert_eq!(exec.recon_unverifiable, Some(0));
        assert_eq!(exec.fills[0].sim_net_wei, WEI);
        assert_eq!(exec.fills[0].net_wei, WEI - WEI / 10);
    }
}
