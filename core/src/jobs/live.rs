use std::collections::{HashMap, HashSet};
use std::str::FromStr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use alloy::primitives::{Address, Bytes, U256};
use anyhow::Context;

use crate::cache::{LiveDeferral, ReadinessScope, RunManifest, SqliteStore};
use crate::chain::head::{HeadObservation, HeadTransition};
use crate::config::validation::{self, ValidationResult};
use crate::config::{Config, ProviderConfig};
use crate::exec::{execute_ledger, searcher_address, AnvilNode, DeploymentIdentity, ExecContext, ExecMode};
use crate::explorer::pricing::{self, GasQuote};
use crate::explorer::store::ExplorerStore;
use crate::explorer::reject::RejectReason;
use crate::explorer::results::{persist_opportunities_to_explorer, persist_rejections_to_explorer};
use crate::fetch::Fetcher;
use crate::paper::sim::{merge_seeds, SimSeeds};
use crate::paper::{
    reconcile_sim_vs_exec, AmountSweep, BacktestMetrics, BidPolicy, CapitalPosture,
    FailureAction, FailureBucket, FailurePolicy, FillSkipReason, LedgerPolicy, LedgerResult, PaperFill,
    PaperLedgerState, PaperMode, PaperReconciler, PaperSessionContext, SimMode, SimPolicy,
    SizingEvidence, HARD_MAX_FILLS_PER_BLOCK,
};
use crate::pipeline::aggregate::StrategyMetrics;
use crate::pipeline::{aggregate_fills, BacktestRunner, BlockMode, BlockReplayStats};
use crate::pool::identity::PoolKey;
use crate::pool::state::PoolManager;
use crate::progress::{JobProgress, ProgressEvent};
use crate::replay::BlockReplayer;
use crate::resolver::ResolvedRange;
use crate::rpc::{BlockRef, RpcClient};
use crate::types::{tags, FlashLoanProvider, GasConfig, MevOpportunity, RangeMode, ResultsFile};
use crate::utils::{epoch_millis, epoch_secs};

use super::rpc::init_rpc;

#[derive(Debug, Clone, Default)]
pub struct LiveOpts {
    pub loop_enabled: bool,
    pub duration: Option<String>,
    pub poll_interval_ms: u64,
    pub record_rejections: bool,
    pub max_blocks: Option<u64>,
    /// Width of the one-shot window, in blocks ending at the tip. `0` is
    /// normalized to `1`, which preserves the historical "scan the tip block
    /// only" behaviour for callers that never set it. The CLI default-subcommand
    /// path sets a wider window so a bare run yields an immediately useful
    /// result. Ignored when [`Self::loop_enabled`] is set.
    pub single_pass_blocks: u64,
    /// Ledger overrides. `None` falls back to the `[paper]` config section.
    pub initial_balance_wei: Option<u128>,
    pub initial_balance_usd: Option<f64>,
    pub reserve_wei: Option<u128>,
    pub max_fills_per_block: Option<usize>,
    pub native_usd: Option<f64>,
    /// Override `[paper].sim` (`assumed` | `state`).
    pub sim: Option<String>,
    /// Override `[paper].sim_max_candidates_per_block`.
    pub sim_max_candidates_per_block: Option<usize>,
    /// Override `[paper].exec` (`none` | `revm` | `anvil`).
    pub exec: Option<String>,
    /// Override `[backtest].flash_loan_provider` for this live session.
    pub funding_provider: Option<String>,
    /// Override `[live].max_quote_age_ms`.
    pub max_quote_age_ms: Option<u64>,
    /// Override `[live].require_risk_clear`.
    pub require_risk_clear: bool,
    /// Override `[live].pending_backrun`.
    pub pending_backrun: bool,
    /// Override `[live].in_process_discovery`. `Some(false)` makes Live a strict
    /// read-only inventory consumer: no discovery job is run in this process.
    pub in_process_discovery: Option<bool>,
    /// A-04: enable the candidate-L amount sweep (paper.sim must be `state`).
    pub optimizer_sweep: bool,
}

/// Resolved capital-free live gate policy (CLI overrides applied).
#[derive(Debug, Clone, Default)]
pub struct LiveGateConfig {
    pub max_quote_age_ms: Option<u64>,
    pub require_risk_clear: bool,
    pub pending_backrun: bool,
    pub pending_swap_min_wei: u128,
    /// TTL stamped onto re-quoted pending opportunities.
    pub pending_quote_ttl_ms: u64,
}

/// Per-session counters for the gate, used only by the ledger summary.
#[derive(Debug, Clone, Default)]
pub struct LiveGateStats {
    /// All candidates that entered the gate (denominator for quote rates).
    pub quote_gate_attempts: u64,
    pub expired: u64,
    pub drift: u64,
    pub risk_blocked: u64,
    /// Estimated same-block bid premium: `gas * winning_bid_premium`.
    pub competition_loss_wei: u128,
    pub funding_source: Option<String>,
}

/// Relative gap between the block-aligned and session native quotes above
/// which the quote is flagged as potentially manipulated/stale (M-03).
pub const MAX_NATIVE_PRICE_DRIFT: f64 = 0.05;

/// Persist Live budget deferrals through the writable session handle. Only
/// the Live-owned `live_refresh_deferral` diagnostics table is written; the
/// authoritative inventory stays read-only for Live. Recording failures are
/// logged, never fatal to a refresh.
fn record_deferrals(cache: &SqliteStore, deferrals: &[LiveDeferral<'_>]) {
    if deferrals.is_empty() {
        return;
    }
    if let Err(error) = cache.record_live_deferrals(deferrals) {
        tracing::warn!("failed to persist Live deferral reasons: {error:#}");
    }
}

/// A refresh may be skipped only when the inventory has not changed since the
/// applied generation and no reorg response is still outstanding.
fn registry_refresh_needed(revision: u64, applied_revision: u64, reorg_pending: bool) -> bool {
    reorg_pending || revision != applied_revision
}

/// One scope deferred before its state initialization makes any RPC call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BudgetDeferral {
    pub pool_key: String,
    pub scope: String,
    pub code: &'static str,
}

/// Result of staging one incremental registry refresh (before budgets and
/// the atomic generation apply).
pub(crate) struct StagedRefresh {
    pub manager: PoolManager,
    pub applied: HashMap<PoolKey, (u64, i64)>,
    pub carried: usize,
    pub reinitialized: usize,
    pub deferred: Vec<BudgetDeferral>,
}

/// Selected scopes whose staged state is missing or reports drained/paused.
///
/// This is the live loop's runtime feedback path: a pool can become unhealthy
/// after admission, and re-quoting it forever would burn RPC budget. The caller
/// suspends its probes (Stage 4 evidence is retained) so readiness recomputes
/// and the next refresh excludes it.
fn unhealthy_scope_keys(manager: &PoolManager, selected: &[ReadinessScope]) -> Vec<PoolKey> {
    selected
        .iter()
        .filter(|scope| match manager.pool_address(&scope.pool_key) {
            Some(address) => manager
                .get(&address)
                .is_none_or(|state| state.is_unhealthy()),
            None => true,
        })
        .map(|scope| scope.pool_key.clone())
        .collect()
}

/// Revision-aware refresh staging: a pool whose `(status_revision, probe_id)`
/// fingerprint is unchanged keeps its current state without any RPC; new or
/// changed pools are initialized from chain in a scratch manager and merged.
/// Pools absent from `selected` are dropped. An empty `applied` map (restart
/// or cursor gap) conservatively reinitializes every selected scope.
#[allow(dead_code)] // retained for unlimited-cap tests and callers
pub(crate) async fn stage_incremental_refresh(
    current: &PoolManager,
    applied: &HashMap<PoolKey, (u64, i64)>,
    selected: &[ReadinessScope],
    rpc: &RpcClient,
    block: u64,
    inventory: &SqliteStore,
) -> StagedRefresh {
    stage_incremental_refresh_with_budgets(current, applied, selected, rpc, block, inventory, 0, 0)
        .await
}

/// Budgeted variant of [`stage_incremental_refresh`]. Both caps are enforced
/// before `init_pools_from_scopes` issues RPC calls; deferred scopes keep their
/// old fingerprint out of `applied` so a later refresh retries them.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn stage_incremental_refresh_with_budgets(
    current: &PoolManager,
    applied: &HashMap<PoolKey, (u64, i64)>,
    selected: &[ReadinessScope],
    rpc: &RpcClient,
    block: u64,
    inventory: &SqliteStore,
    max_pending_inits: usize,
    max_rpc_calls: usize,
) -> StagedRefresh {
    let mut carry: Vec<(Address, PoolKey, (u64, i64))> = Vec::new();
    let mut reinit: Vec<ReadinessScope> = Vec::new();
    for scope in selected {
        let fingerprint = (scope.status_revision, scope.probe_id);
        let unchanged = applied.get(&scope.pool_key) == Some(&fingerprint);
        match (unchanged, current.pool_address(&scope.pool_key)) {
            (true, Some(addr)) if current.get(&addr).is_some() => {
                carry.push((addr, scope.pool_key.clone(), fingerprint))
            }
            _ => reinit.push(scope.clone()),
        }
    }

    // Enforce both pre-RPC caps by treating every pending scope as at least
    // one RPC attempt. The exact post-refresh attempt count is still checked;
    // this bound prevents an oversized batch from starting at all.
    let mut allowed = reinit.len();
    let mut cap_code = "max_pending_inits";
    if max_pending_inits > 0 && allowed > max_pending_inits {
        allowed = max_pending_inits;
    }
    if max_rpc_calls > 0 && allowed > max_rpc_calls {
        allowed = max_rpc_calls;
        cap_code = "max_rpc_calls_per_refresh";
    }
    let deferred_scopes = if allowed < reinit.len() {
        reinit.split_off(allowed)
    } else {
        Vec::new()
    };
    let deferred: Vec<BudgetDeferral> = deferred_scopes
        .iter()
        .map(|scope| BudgetDeferral {
            pool_key: scope.pool_key.to_string(),
            scope: scope.scope.clone(),
            code: cap_code,
        })
        .collect();

    let mut next_applied: HashMap<PoolKey, (u64, i64)> = HashMap::new();
    for (_, key, fingerprint) in &carry {
        next_applied.insert(key.clone(), *fingerprint);
    }
    for scope in &reinit {
        next_applied.insert(
            scope.pool_key.clone(),
            (scope.status_revision, scope.probe_id),
        );
    }

    let mut staged = current.clone();
    staged.retain_pools(|_| false);
    for (addr, _, _) in &carry {
        if let Some(state) = current.get(addr) {
            staged.add_pool(state.clone());
        }
    }

    let carried = carry.len();
    let reinitialized = reinit.len();
    if !reinit.is_empty() {
        let mut scratch = current.clone();
        scratch.retain_pools(|_| false);
        BacktestRunner::init_pools_from_scopes(&mut scratch, rpc, block, inventory, &reinit).await;
        for addr in scratch.pool_addresses() {
            if let Some(state) = scratch.get(&addr) {
                staged.add_pool(state.clone());
            }
        }
    }
    StagedRefresh {
        manager: staged,
        applied: next_applied,
        carried,
        reinitialized,
        deferred,
    }
}

/// M-03: a block-aligned price that disagrees materially with the session's
/// startup quote makes that quote untrustworthy for USD gas reporting.
fn native_quote_is_stale(spot: Option<f64>, block_price: f64) -> bool {
    spot.is_some_and(|spot| {
        spot > 0.0 && (block_price - spot).abs() / spot > MAX_NATIVE_PRICE_DRIFT
    })
}

/// Default re-quote TTL when pending-backrun is enabled (2 Avalanche blocks).
pub const DEFAULT_PENDING_QUOTE_TTL_MS: u64 = 4_000;

/// Default native-value floor for a pending swap re-quote trigger (1 AVAX).
pub const DEFAULT_PENDING_SWAP_MIN_WEI: u128 = 1_000_000_000_000_000_000;

/// Resolve the live gate policy from `[live]` plus CLI overrides.
fn resolve_gate_config(config: &Config, opts: &LiveOpts) -> anyhow::Result<LiveGateConfig> {
    let live = &config.live;
    if opts.max_quote_age_ms == Some(0) || live.max_quote_age_ms == Some(0) {
        anyhow::bail!("--max-quote-age-ms / [live].max_quote_age_ms must be greater than zero");
    }
    let min_wei = match live.pending_backrun_min_wei.as_deref() {
        Some(raw) => raw.parse::<u128>().with_context(|| {
            format!("invalid [live].pending_backrun_min_wei '{raw}': expected wei integer")
        })?,
        None => DEFAULT_PENDING_SWAP_MIN_WEI,
    };
    Ok(LiveGateConfig {
        max_quote_age_ms: opts.max_quote_age_ms.or(live.max_quote_age_ms),
        require_risk_clear: opts.require_risk_clear || live.require_risk_clear,
        pending_backrun: opts.pending_backrun || live.pending_backrun,
        pending_swap_min_wei: min_wei,
        pending_quote_ttl_ms: DEFAULT_PENDING_QUOTE_TTL_MS,
    })
}

/// Split one pass's opportunities at the quote-freshness gate.
///
/// Only the `fresh` slice may reach `persist_results` / `update_ledger`; every
/// gated candidate comes back with the exact reject reason to record (M-07).
/// Deadline expiry takes precedence over age/drift, and risk gating is last so
/// a stale quote is not mislabelled as a generic risk block.
pub fn split_by_quote_freshness(
    opps: Vec<MevOpportunity>,
    now_ms: u64,
    gate: &LiveGateConfig,
) -> (Vec<MevOpportunity>, Vec<(MevOpportunity, RejectReason)>) {
    let mut fresh = Vec::with_capacity(opps.len());
    let mut gated = Vec::new();
    for opp in opps {
        let reason = if opp
            .quote_expires_at
            .is_some_and(|deadline| now_ms >= deadline)
        {
            Some(RejectReason::QuoteExpired)
        } else if opp.risk_flags.iter().any(|f| f == "quote_drift") {
            Some(RejectReason::QuoteDrift)
        } else if let Some(max_age) = gate.max_quote_age_ms {
            // `timestamp` is the block/pending state time in seconds. Pending
            // re-quotes stamp it from wall-clock time, so the same rule covers
            // both replayed and mempool-sourced candidates.
            let created_ms = opp.timestamp.saturating_mul(1000);
            (now_ms.saturating_sub(created_ms) > max_age).then_some(RejectReason::QuoteDrift)
        } else {
            None
        };
        let reason = reason.or_else(|| {
            (gate.require_risk_clear && !opp.risk_flags.is_empty())
                .then_some(RejectReason::RiskFlagBlocked)
        });
        match reason {
            Some(reason) => gated.push((opp, reason)),
            None => fresh.push(opp),
        }
    }
    (fresh, gated)
}

pub struct LiveOneShotOutcome {
    pub opportunities: Vec<MevOpportunity>,
    pub block_stats: Vec<BlockReplayStats>,
}

pub struct LiveLoopOutcome {
    /// Per-block stats accumulated across every pass of the session, so the
    /// CLI can render the same summary table the one-shot path produces.
    pub block_stats: Vec<BlockReplayStats>,
    pub session_id: String,
}

/// Resolve the ledger policy for a live session from `[paper]` plus CLI overrides.
///
/// Precedence: `--initial-balance` (exact wei) over `--initial-balance-usd`
/// (needs a price). Supplying both is an error rather than a silent pick —
/// the two numbers usually disagree and guessing which one the user meant
/// would silently change a financial figure.
fn resolve_ledger_policy(
    config: &Config,
    opts: &LiveOpts,
    native_usd: Option<f64>,
) -> anyhow::Result<LedgerPolicy> {
    let mut policy = config.paper.ledger_policy()?;

    if opts.initial_balance_wei.is_some() && opts.initial_balance_usd.is_some() {
        anyhow::bail!(
            "--initial-balance and --initial-balance-usd are mutually exclusive; \
             pass the wallet in wei (exact, no price lookup) or in USD (needs a price)"
        );
    }

    if let Some(wei) = opts.initial_balance_wei {
        policy.starting_gas_wei = wei;
    } else if let Some(usd) = opts.initial_balance_usd {
        if !usd.is_finite() || usd <= 0.0 {
            anyhow::bail!("--initial-balance-usd must be a positive finite number, got {usd}");
        }
        let price = native_usd.ok_or_else(|| {
            anyhow::anyhow!(
                "cannot resolve --initial-balance-usd {usd}: no native token USD price \
                 available for this chain. Pass --native-usd <price>, or use --initial-balance \
                 <wei> which needs no price."
            )
        })?;
        let wei = pricing::usd_to_wei(usd, price).ok_or_else(|| {
            anyhow::anyhow!(
                "--initial-balance-usd {usd} at {price} USD/native does not convert to a \
                 representable wei amount"
            )
        })?;
        policy.starting_gas_wei = wei;
    }

    if let Some(reserve) = opts.reserve_wei {
        if reserve > policy.starting_gas_wei {
            anyhow::bail!(
                "--reserve {reserve} exceeds the starting wallet {} wei",
                policy.starting_gas_wei
            );
        }
        policy.reserve_wei = reserve;
    }

    if let Some(max_fills) = opts.max_fills_per_block {
        policy.max_fills_per_block = max_fills.clamp(1, HARD_MAX_FILLS_PER_BLOCK);
    }

    Ok(policy)
}

/// A-04: sweep config plus CLI override. Split mode stays inert because the
/// opportunity/exec model cannot yet represent a fractional second route.
fn resolve_amount_sweep(config: &Config, opts: &LiveOpts) -> anyhow::Result<AmountSweep> {
    let mut sweep = config.paper.amount_sweep();
    if opts.optimizer_sweep {
        sweep.enabled = true;
    }
    if sweep.split_route {
        tracing::warn!("optimizer split-route is not executable yet; single-route sweep only");
        sweep.split_route = false;
    }
    Ok(sweep)
}

/// Resolve sim policy from `[paper]` plus CLI `--sim` override.
fn resolve_sim_policy(
    config: &Config,
    opts: &LiveOpts,
    provider: FlashLoanProvider,
    runtime_fee_bps: Option<u128>,
) -> anyhow::Result<SimPolicy> {
    let mut policy = config.paper.sim_policy()?;
    if let Some(raw) = opts.sim.as_deref() {
        policy.mode = SimMode::parse(raw).ok_or_else(|| {
            anyhow::anyhow!("invalid --sim '{raw}': expected 'assumed' or 'state'")
        })?;
    }
    if let Some(n) = opts.sim_max_candidates_per_block {
        policy.max_candidates_per_block = n.max(1);
    }
    // A-03: on-chain quote when available, documented provider table otherwise.
    policy.fee_bps = runtime_fee_bps.unwrap_or_else(|| provider.fee_rate_bps());
    Ok(policy)
}

/// Configured priority fee in wei, saturating instead of wrapping on absurd input.
fn priority_fee_wei(config: &Config) -> u128 {
    let gwei = config.gas.priority_fee_gwei;
    if !gwei.is_finite() || gwei <= 0.0 {
        return 0;
    }
    let wei = gwei * 1_000_000_000.0;
    if !wei.is_finite() || wei >= u128::MAX as f64 {
        u128::MAX
    } else {
        wei.round() as u128
    }
}

fn resolve_exec_context(
    config: &Config,
    opts: &LiveOpts,
    validation: &ValidationResult,
) -> anyhow::Result<ExecContext> {
    let mut mode = config.paper.exec_mode()?;
    if let Some(raw) = opts.exec.as_deref() {
        mode = ExecMode::parse(raw).ok_or_else(|| {
            anyhow::anyhow!("invalid --exec '{raw}': expected 'none', 'revm', or 'anvil'")
        })?;
    }
    let chain_id = validation.chain_config.chain_id;
    let key = if !config.paper.exec_key.trim().is_empty() {
        Some(config.paper.exec_key.trim().to_string())
    } else {
        std::env::var("MEV_SCOUT_EXEC_KEY")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    };
    let searcher = searcher_address(key.as_deref())?;
    let urls = config.effective_rpc_urls(validation.chain_name)?;
    let fork_url = urls.first().cloned().unwrap_or_default();
    let anvil = if mode == ExecMode::Anvil && !config.paper.anvil_url.trim().is_empty() {
        Some(AnvilNode::attach(
            config.paper.anvil_url.trim().to_string(),
        )?)
    } else {
        None
    };
    Ok(ExecContext {
        mode,
        identity: DeploymentIdentity {
            chain_id,
            vault: validation
                .chain_config
                .balancer_vault
                .unwrap_or(Address::ZERO),
            weth: validation
                .chain_config
                .wrapped_native_token
                .unwrap_or(Address::ZERO),
            searcher,
            provider: validation.flash_loan_provider,
            routers: crate::exec::VenueRouters {
                lb_router_v21: validation.chain_config.lb_router_v21,
                lb_router_v22: validation.chain_config.lb_router_v22,
                lb_factory_versions: validation
                    .chain_config
                    .lb_factory_versions
                    .clone()
                    .unwrap_or_default(),
                pendle_router: validation.chain_config.pendle_router,
            },
        },
        fork_url,
        exec_key: key,
        anvil_bin: if config.paper.anvil_bin.trim().is_empty() {
            "anvil".to_string()
        } else {
            config.paper.anvil_bin.clone()
        },
        anvil,
        anvil_executor: None,
        anvil_block: None,
        cache: Default::default(),
    })
}

/// Resolve the native USD price once per session.
///
/// Order: cached ZERO-keyed price, then the wrapped-native cache, then
/// DefiLlama, then CoinGecko.
/// Failure is not an error unless the caller needs the price, because a
/// wei-only session is fully valid without it.
async fn resolve_native_price(
    _config: &Config,
    validation: &ValidationResult,
    override_price: Option<f64>,
) -> anyhow::Result<Option<f64>> {
    if let Some(price) = override_price {
        if price <= 0.0 || !price.is_finite() {
            anyhow::bail!("--native-usd must be a positive finite number, got {price}");
        }
        return Ok(Some(price));
    }
    let chain = validation.chain_name;
    // Price cache lookup removed with explorer pricing store APIs.
    let wrapped = validation
        .chain_config
        .wrapped_native_token
        .unwrap_or(Address::ZERO);
    if !wrapped.is_zero() {
        if let Ok(price) = pricing::fetch_native_price_llama(chain, wrapped).await {
            return Ok(Some(price));
        }
    }
    match pricing::fetch_native_price_coingecko(chain).await {
        Ok(price) => Ok(Some(price)),
        Err(e) => {
            tracing::debug!("native USD price unavailable for {chain}: {e}");
            Ok(None)
        }
    }
}

/// Inclusive span of blocks that were actually scanned. An empty `span`
/// means nothing has been scanned yet, so the first range becomes the span
/// instead of being unioned with a tip that was only observed at startup.
fn widen_span(span: Option<(u64, u64)>, start: u64, end: u64) -> (u64, u64) {
    match span {
        None => (start, end),
        Some((lo, hi)) => (start.min(lo), end.max(hi)),
    }
}

/// Ledger inputs resolved once at session start.
struct ResolvedLedger {
    policy: LedgerPolicy,
    sim: SimPolicy,
    /// Same-block auction model for live admission (off = legacy).
    bid: BidPolicy,
    /// Capital posture resolved at boot (`production` never reaches here).
    capital: CapitalPosture,
    /// Failure-class policy for the loop.
    failure: FailurePolicy,
    /// Runtime-resolved flash premium (A-03); `None` means provider fallback.
    flash_fee_bps: Option<u128>,
    /// A-04: candidate-L sweep policy for this session.
    sweep: AmountSweep,
    native_usd: Option<f64>,
    /// Gas inputs captured once per session. Basefee/block are filled from the
    /// first scanned block in `LiveContext::new`; the native price is the same
    /// AVAX quote used for the ledger's USD display.
    gas_quote: GasQuote,
}

pub enum LiveOutcome {
    OneShot(LiveOneShotOutcome),
    Loop(LiveLoopOutcome),
}

struct LiveContext<'a> {
    config: &'a Config,
    validation: ValidationResult,
    rpc: RpcClient,
    provider_configs: Vec<ProviderConfig>,
    cache: SqliteStore,
    inventory_cache: SqliteStore,
    registry_revision: u64,
    /// A reorg response whose registry refresh has not been applied yet. Kept
    /// across iterations so a timed-out/failed reorg refresh is retried instead
    /// of leaving the manager on orphaned state.
    reorg_pending: bool,
    /// Whether this process may run the inventory-writing discovery job.
    in_process_discovery: bool,
    /// Per-pool (status_revision, probe_id) applied by the current manager
    /// generation. Unchanged entries are carried over without RPC on refresh.
    applied_scopes: HashMap<PoolKey, (u64, i64)>,
    pool_addresses: Vec<Address>,
    progress: &'a dyn JobProgress,
    runner: BacktestRunner,
    tip: u64,
    last_discovery_block: u64,
    last_discovery_at: Instant,
    /// Stable for the whole session. One-shot is a single pass and generates
    /// one id; the loop reuses this for every pass.
    session_run_id: String,
    /// Inclusive span of blocks actually fetched and scanned, widened by
    /// [`Self::extend_session`]. Unset until the first successful pass, so the
    /// tip observed during setup is not recorded as scanned. The manifest is
    /// rewritten on each pass with these bounds so `report` sees the whole
    /// session as one run.
    scanned_span: Option<(u64, u64)>,
    /// Ledger applied over every opportunity seen so far this session.
    /// `ledger_state` carries the virtual wallet incrementally (each order is
    /// applied once); `session_opps` is retained only for the exec backend,
    /// which re-runs the whole session against the fork each pass.
    policy: LedgerPolicy,
    sim: SimPolicy,
    /// A-04: candidate-L sweep policy; disabled by default.
    sweep: AmountSweep,
    /// Carried incremental paper ledger (assumed / state-sim paths).
    ledger_state: PaperLedgerState,
    /// Last accepted canonical head + reorg accounting. Shared with the paper
    /// ops layer so duplicate polls are idempotent.
    reconciler: PaperReconciler,
    /// Capital posture resolved at boot (persisted on the session row).
    capital: CapitalPosture,
    /// Per-failure-class loop policy (`[paper.failure_policy]`).
    failure: FailurePolicy,
    session_opps: Vec<MevOpportunity>,
    /// Pool snapshots accumulated across passes (keyed by canonical_id).
    session_seeds: SimSeeds,
    /// Native price resolved once at startup; `None` when unavailable and the
    /// session does not need it (P&L stays in wei).
    native_usd: Option<f64>,
    /// Basefee/priority/native price tied to the session's simulation block.
    gas_quote: GasQuote,
    /// M-07: account state at `gas_quote.sim_block`, cached per pass.
    account_ctx: Option<(u64, u64, U256)>,
    /// M-07: ERC-20 allowance lookups keyed by (block, token, spender).
    allowance_ctx: HashMap<(u64, Address, Address), U256>,
    /// Persisted once at session end — `paper_sessions` keys on a plain
    /// `session_id`, so re-inserting the same id would violate the constraint.
    session_id: String,
    /// Blocks scanned via full revm vs log-only (session counters for report).
    replay_blocks: u64,
    log_only_blocks: u64,
    /// Seed-budget diagnostics for report (`seed_budget` vs `fills capped`).
    seeds_capped: usize,
    /// Virtual execution. `mode == none` leaves the paper ledger on sim/assumed.
    exec: ExecContext,
    /// Hourly Benqi sAVAX exchange-rate cache (shared with the explorer).
    savax_cache: crate::chain::savax::SavaxRateCache,
    /// Resolved quote/risk/pending gate policy for this session.
    gate: LiveGateConfig,
    /// Gate counters accumulated across passes for the ledger summary.
    gate_stats: LiveGateStats,
}

impl<'a> LiveContext<'a> {
    /// Eight distinct collaborators; grouping them into a struct would only
    /// move the same fields one level down and hide the call-site contract.
    #[allow(clippy::too_many_arguments)]
    async fn new(
        config: &'a Config,
        validation: ValidationResult,
        rpc: RpcClient,
        provider_configs: Vec<ProviderConfig>,
        record_rejections: bool,
        progress: &'a dyn JobProgress,
        ledger: ResolvedLedger,
        exec: ExecContext,
        gate: LiveGateConfig,
        in_process_discovery: bool,
    ) -> anyhow::Result<LiveContext<'a>> {
        let chain_name = validation.chain_name;
        let cache = SqliteStore::open_with_chain_id(
            config.effective_db_path(&chain_name),
            chain_name.chain_id(),
        )?;
        let inventory_cache = SqliteStore::open_read_only_with_chain_id(
            config.effective_db_path(&chain_name),
            chain_name.chain_id(),
        )?;
        let tip = rpc
            .get_block_number()
            .await
            .context("failed to get chain tip")?;

        // Gas quote is tied to the block the simulators actually read. Pool
        // initialization uses tip-1, so use the same block here; falling back
        // to zero basefee is explicit and never silently swaps in a stablecoin
        // price. Price lookup failure is non-fatal (P&L stays in wei).
        let mut gas_quote = ledger.gas_quote;
        let quote_block = tip.saturating_sub(1);
        let cached = cache.get_block(quote_block).ok().flatten();
        let mut basefee = cached.as_ref().and_then(|b| b.base_fee_per_gas);
        let mut block_ts = cached.as_ref().map(|b| b.timestamp);
        if basefee.is_none() || block_ts.is_none() {
            if let Ok((block, _)) = rpc.get_block(quote_block).await {
                if basefee.is_none() {
                    basefee = block.base_fee_per_gas;
                }
                if block_ts.is_none() {
                    block_ts = Some(block.timestamp);
                }
            }
        }
        gas_quote.basefee_wei = basefee.unwrap_or(0);
        gas_quote.sim_block = Some(quote_block);

        // M-03: the gas quote must carry the AVAX price at the simulated block,
        // not the startup/spot value used to convert the ledger wallet. When a
        // block-aligned quote is unavailable we keep the fallback but mark the
        // quote as stale — silently substituting spot was the original gap.
        let wrapped = validation
            .chain_config
            .wrapped_native_token
            .unwrap_or(Address::ZERO);
        if !wrapped.is_zero() {
            let block_price = match block_ts {
                Some(ts) => pricing::fetch_prices_llama(validation.chain_name, ts, &[wrapped])
                    .await
                    .ok()
                    .and_then(|prices| prices.get(&wrapped).copied())
                    .map(|(price, _)| price)
                    .filter(|price| price.is_finite() && *price > 0.0),
                None => None,
            };
            match block_price {
                Some(price) => {
                    gas_quote.manipulation_risk =
                        native_quote_is_stale(gas_quote.native_usd, price);
                    gas_quote.native_usd = Some(price);
                }
                None => {
                    gas_quote.manipulation_risk = gas_quote.native_usd.is_some();
                    if gas_quote.manipulation_risk {
                        tracing::debug!(
                            "no native quote at sim block {quote_block}; reporting spot price {:?} as stale",
                            gas_quote.native_usd
                        );
                    }
                }
            }
        }

        let pool_addresses: Vec<Address> = cache
            .list_discovered_pools()
            .unwrap_or_default()
            .iter()
            .map(|p| p.address)
            .collect();

        let gas_config = GasConfig {
            gas_limit: config.gas.gas_limit,
            gas_model: validation.gas_model,
            priority_fee_gwei: config.gas.priority_fee_gwei,
            flash_loan_provider: validation.flash_loan_provider,
            flash_loan_fee_bps_override: ledger.flash_fee_bps,
            winning_bid_premium: config.gas.winning_bid_premium,
            percentile_gas_price: None,
            calibration: Default::default(),
        };

        let wrapped_native = validation
            .chain_config
            .wrapped_native_token
            .unwrap_or(Address::ZERO);
        let mut blue_chips = validation
            .chain_config
            .profit_stable_tokens
            .clone()
            .unwrap_or_default();
        if !wrapped_native.is_zero() {
            blue_chips.push(wrapped_native);
        }
        blue_chips.retain(|a| !a.is_zero());
        let tag_policy = crate::mev::detectors::ArbTagPolicy {
            blue_chips,
            wrapped_native,
            savax: validation.chain_config.savax,
            gmx_market_tokens: validation
                .chain_config
                .gmx_market_tokens
                .clone()
                .unwrap_or_default(),
            gmx_event_emitters: validation
                .chain_config
                .gmx_event_emitters
                .clone()
                .unwrap_or_default(),
            flash_financed: ledger.sim.flash_loan,
            funding_source: Some(validation.flash_loan_provider.funding_source().to_string()),
            funding_vault: validation.chain_config.balancer_vault,
            savax_rate_wad: None,
        };

        let mut pool_manager = PoolManager::new().with_chain_id(chain_name.chain_id());
        pool_manager.set_max_pairs_per_token(config.backtest.max_pairs_per_token);
        pool_manager.set_max_graph_edges(config.live.max_graph_edges);
        pool_manager.set_tax_quoting(config.live.fot_quote);
        pool_manager.set_concurrency_limit(provider_configs.len() as u32);
        pool_manager.use_latest();
        if let Some(vault_addr) = validation.chain_config.balancer_vault {
            pool_manager = pool_manager.with_balancer_vault(vault_addr);
        }
        if let Some(native_addr) = validation.chain_config.wrapped_native_token {
            pool_manager = pool_manager.with_wrapped_native(native_addr);
        }
        let session_run_id = format!("live_{}", epoch_secs());
        let mut applied_scopes: HashMap<PoolKey, (u64, i64)> = HashMap::new();
        if !validation.strategies.is_empty() {
            let mut execution_scopes = inventory_cache.execution_ready_scopes()?;
            if config.live.max_live_pools > 0 && execution_scopes.len() > config.live.max_live_pools
            {
                let deferred_scopes = execution_scopes.split_off(config.live.max_live_pools);
                let keys: Vec<String> = deferred_scopes
                    .iter()
                    .map(|scope| scope.pool_key.to_string())
                    .collect();
                let deferrals: Vec<LiveDeferral> = deferred_scopes
                    .iter()
                    .zip(&keys)
                    .map(|(scope, key)| LiveDeferral {
                        session_run_id: &session_run_id,
                        pool_key: key,
                        scope: &scope.scope,
                        code: "max_live_pools",
                        detail: Some("live pool budget"),
                        registry_revision: inventory_cache.registry_revision(),
                    })
                    .collect();
                record_deferrals(&cache, &deferrals);
                progress.log(&format!(
                    "Live pool budget deferred {} scope(s)",
                    deferred_scopes.len()
                ));
            }
            let (pending_cap, pending_code) = [
                (config.live.max_pending_inits, "max_pending_inits"),
                (
                    config.live.max_rpc_calls_per_refresh,
                    "max_rpc_calls_per_refresh",
                ),
            ]
            .into_iter()
            .filter(|(cap, _)| *cap > 0)
            .min_by_key(|(cap, _)| *cap)
            .unwrap_or((0, "max_pending_inits"));
            if pending_cap > 0 && execution_scopes.len() > pending_cap {
                let deferred_scopes = execution_scopes.split_off(pending_cap);
                let keys: Vec<String> = deferred_scopes
                    .iter()
                    .map(|scope| scope.pool_key.to_string())
                    .collect();
                let deferrals: Vec<LiveDeferral> = deferred_scopes
                    .iter()
                    .zip(&keys)
                    .map(|(scope, key)| LiveDeferral {
                        session_run_id: &session_run_id,
                        pool_key: key,
                        scope: &scope.scope,
                        code: pending_code,
                        detail: Some("startup pending-init budget"),
                        registry_revision: inventory_cache.registry_revision(),
                    })
                    .collect();
                record_deferrals(&cache, &deferrals);
                progress.log(&format!(
                    "Startup pending-init budget deferred {} scope(s) before RPC",
                    deferred_scopes.len()
                ));
            }
            progress.emit(ProgressEvent::stage("pool_init"));
            BacktestRunner::init_pools_from_scopes(
                &mut pool_manager,
                &rpc,
                tip.saturating_sub(1),
                &inventory_cache,
                &execution_scopes,
            )
            .await;
            for scope in &execution_scopes {
                applied_scopes
                    .entry(scope.pool_key.clone())
                    .or_insert((scope.status_revision, scope.probe_id));
            }
            let keys_before: HashMap<Address, String> = pool_manager
                .pool_addresses()
                .into_iter()
                .filter_map(|addr| {
                    pool_manager
                        .pool_key(&addr)
                        .map(|key| (addr, key.to_string()))
                })
                .collect();
            let memory_deferred = if config.live.max_manager_memory_mb > 0 {
                pool_manager.enforce_memory_budget(
                    config
                        .live
                        .max_manager_memory_mb
                        .saturating_mul(1024 * 1024),
                )
            } else {
                0
            };
            if memory_deferred > 0 {
                let removed: Vec<String> = keys_before
                    .iter()
                    .filter(|(addr, _)| pool_manager.get(addr).is_none())
                    .map(|(_, key)| key.clone())
                    .collect();
                for key in &removed {
                    applied_scopes.retain(|k, _| k.to_string() != *key);
                }
                let deferrals: Vec<LiveDeferral> = removed
                    .iter()
                    .map(|key| LiveDeferral {
                        session_run_id: &session_run_id,
                        pool_key: key,
                        scope: "*",
                        code: "memory_budget",
                        detail: Some("max_manager_memory_mb"),
                        registry_revision: inventory_cache.registry_revision(),
                    })
                    .collect();
                record_deferrals(&cache, &deferrals);
                progress.log(&format!(
                    "Live memory budget deferred {memory_deferred} pool(s)"
                ));
            }
            // The bootstrap hydration is manager generation 1.
            pool_manager.set_generation(1);
        }

        let registry_revision = inventory_cache.registry_revision();
        let replayer = BlockReplayer::new(
            tokio::runtime::Handle::current(),
            cache.clone(),
            rpc.clone(),
            validation.chain_config.chain_id,
        );
        let runner = BacktestRunner::new(replayer, pool_manager, gas_config)
            .with_multihop_limits(
                config.live.max_multihop_depth,
                config.live.max_negative_cycles,
                config.live.max_cycle_attempts,
                config.live.max_multihop_edges_per_token,
            )
            .with_capture_pending(config.backtest.capture_pending || gate.pending_backrun)
            .with_pending_backrun(
                gate.pending_backrun,
                gate.pending_quote_ttl_ms,
                gate.pending_swap_min_wei,
            )
            .with_min_profit_wei(config.backtest.min_profit_wei)
            .with_max_candidates_per_tx(config.backtest.max_candidates_per_tx)
            .with_record_rejections(record_rejections)
            .with_sim_seeds(
                ledger.sim.is_state_sim(),
                ledger.sim.max_candidates_per_block,
            )
            .with_tag_policy(tag_policy);

        let funding_source = validation.flash_loan_provider.funding_source().to_string();
        Ok(LiveContext {
            config,
            validation,
            rpc,
            provider_configs,
            cache,
            inventory_cache,
            registry_revision,
            reorg_pending: false,
            in_process_discovery,
            applied_scopes,
            pool_addresses,
            progress,
            runner,
            tip,
            last_discovery_block: tip,
            last_discovery_at: Instant::now(),
            session_run_id,
            scanned_span: None,
            policy: ledger.policy,
            sim: ledger.sim,
            sweep: ledger.sweep,
            ledger_state: PaperLedgerState::new(ledger.policy).with_bid(ledger.bid),
            reconciler: PaperReconciler::new(),
            capital: ledger.capital,
            failure: ledger.failure,
            session_opps: Vec::new(),
            session_seeds: SimSeeds::new(),
            native_usd: ledger.native_usd,
            gas_quote,
            account_ctx: None,
            allowance_ctx: HashMap::new(),
            session_id: format!("paper_live_{}", epoch_secs()),
            replay_blocks: 0,
            log_only_blocks: 0,
            seeds_capped: 0,
            exec,
            savax_cache: Default::default(),
            gate,
            gate_stats: LiveGateStats {
                funding_source: Some(funding_source),
                ..Default::default()
            },
        })
    }

    /// `true` when `paper.kill_switch_file` exists. The loop still detects and
    /// reports, but stops writing to the virtual ledger.
    fn kill_switch_active(&self) -> bool {
        let path = self.config.paper.kill_switch_file.trim();
        !path.is_empty() && std::path::Path::new(path).exists()
    }

    /// Reorg response: force the next discovery tick to rescan from `rewind_to`
    /// even if the normal cadence has not elapsed. The discovery job performs
    /// the ancestor/cursor invalidation using the durable block hashes.
    ///
    /// The paper ledger is rolled back to the same trusted block (dynamic, capped
    /// at `REORG_MAX_ROLLBACK_DEPTH`) so orphaned fills do not keep their profit.
    /// Roll the ledger and replay state back to a trusted ancestor.
    ///
    /// Returns `true` when the reorg was deeper than the safety window *and*
    /// `paper.failure_policy.reorg_too_deep` says `exit`. The ledger is made
    /// consistent either way; the flag only decides whether the loop stops.
    fn note_reorg(&mut self, head_block: u64, rewind_to: u64) -> bool {
        self.last_discovery_block = self.last_discovery_block.min(rewind_to);
        let cadence = self.config.live.discovery_cadence_ms.saturating_add(1);
        self.last_discovery_at = Instant::now()
            .checked_sub(Duration::from_millis(cadence))
            .unwrap_or_else(Instant::now);

        let report = self.ledger_state.rollback_after(head_block, rewind_to);
        let mut stop = false;
        if report.too_deep {
            self.progress.log(&format!(
                "Reorg deeper than safety window (head={head_block} trusted={} depth={}); ledger rolled back to safe floor only",
                report.last_trusted_block,
                head_block.saturating_sub(rewind_to),
            ));
            stop = self.failure.action(FailureBucket::ReorgTooDeep) == FailureAction::Exit;
        }
        if report.touched() {
            self.progress.log(&format!(
                "Paper ledger rolled back to block {}: -{} fill(s), -{} skip(s), net reverted {} wei",
                report.last_trusted_block,
                report.fills_removed,
                report.skips_removed,
                report.net_reverted_wei
            ));
        }

        // Exec backend keeps its own full-session list; drop orphaned opps so a
        // replacement block cannot rebook them alongside the rewound replay.
        self.session_opps
            .retain(|o| o.block_number <= report.last_trusted_block);
        self.session_seeds
            .retain(|_, snap| snap.block_number <= report.last_trusted_block);
        stop
    }

    async fn refresh_discovery(&mut self, head: u64) -> anyhow::Result<()> {
        if !self.in_process_discovery {
            return Ok(());
        }
        if head <= self.last_discovery_block
            || self.last_discovery_at.elapsed()
                < Duration::from_millis(self.config.live.discovery_cadence_ms)
        {
            return Ok(());
        }
        let max_blocks = self.config.discover.continuous_max_blocks_per_tick.max(1);
        let from = self.last_discovery_block.saturating_add(1);
        let to = head.min(from.saturating_add(max_blocks.saturating_sub(1)));
        let mut config = self.config.clone();
        config.from_block = Some(from);
        config.to_block = Some(to);
        let mut opts = crate::jobs::discover::DiscoverOpts::from_config(&config);
        opts.source = if self.config.discover.source == "receipts" {
            "receipts".to_string()
        } else {
            "onchain".to_string()
        };
        opts.continuous = false;
        opts.incremental = false;
        opts.min_tvl = None;
        opts.max_pools = 0;
        opts.health_check = false;
        opts.validate_onchain = true;
        let outcome = crate::jobs::discover::job_discover(&config, &opts, self.progress).await?;
        self.last_discovery_block = to;
        self.last_discovery_at = Instant::now();
        self.progress.log(&format!(
            "Continuous discovery: committed window {from}-{to} ({} pool(s))",
            outcome.pools_found
        ));
        Ok(())
    }

    /// Apply the inventory's execution-ready scopes as a new manager generation.
    ///
    /// `after_reorg` bypasses the revision check and drops every applied
    /// fingerprint: after a reorg the scopes must be re-read from the
    /// replacement chain even when discovery wrote nothing new. The obligation
    /// survives a failed/timed-out refresh, so the next iteration retries it
    /// instead of keeping the orphaned generation.
    async fn refresh_registry(&mut self, block: u64, after_reorg: bool) -> anyhow::Result<()> {
        if after_reorg {
            self.reorg_pending = true;
        }
        let revision = self.inventory_cache.registry_revision();
        if !registry_refresh_needed(revision, self.registry_revision, self.reorg_pending) {
            return Ok(());
        }
        let mut scopes = self.inventory_cache.execution_ready_scopes()?;
        let max_live_pools = self.config.live.max_live_pools;
        if max_live_pools > 0 && scopes.len() > max_live_pools {
            let deferred_scopes = scopes.split_off(max_live_pools);
            let keys: Vec<String> = deferred_scopes
                .iter()
                .map(|scope| scope.pool_key.to_string())
                .collect();
            let deferrals: Vec<LiveDeferral> = deferred_scopes
                .iter()
                .zip(&keys)
                .map(|(scope, key)| LiveDeferral {
                    session_run_id: &self.session_run_id,
                    pool_key: key,
                    scope: &scope.scope,
                    code: "max_live_pools",
                    detail: Some("live pool budget"),
                    registry_revision: revision,
                })
                .collect();
            record_deferrals(&self.cache, &deferrals);
            self.progress.log(&format!(
                "Live pool budget deferred {} scope(s)",
                deferred_scopes.len()
            ));
        }

        // Dedup per pool: the first scope wins, matching initialization.
        let mut selected: Vec<ReadinessScope> = Vec::new();
        let mut seen = HashSet::new();
        for scope in scopes {
            if seen.insert(scope.pool_key.clone()) {
                selected.push(scope);
            }
        }

        let rpc_before = self.rpc.metrics_snapshot();
        let applied = if self.reorg_pending {
            HashMap::new()
        } else {
            self.applied_scopes.clone()
        };
        let staged = match tokio::time::timeout(
            Duration::from_millis(self.config.live.registry_refresh_timeout_ms),
            stage_incremental_refresh_with_budgets(
                self.runner.pool_manager(),
                &applied,
                &selected,
                &self.rpc,
                block,
                &self.inventory_cache,
                self.config.live.max_pending_inits,
                self.config.live.max_rpc_calls_per_refresh,
            ),
        )
        .await
        {
            Err(_) => {
                self.record_refresh_deferral(
                    revision,
                    "refresh_timeout",
                    "registry refresh timed out",
                );
                anyhow::bail!("registry refresh timed out");
            }
            Ok(staged) => staged,
        };
        for deferral in &staged.deferred {
            let entry = LiveDeferral {
                session_run_id: &self.session_run_id,
                pool_key: &deferral.pool_key,
                scope: &deferral.scope,
                code: deferral.code,
                detail: Some("pre-RPC pending-init budget"),
                registry_revision: revision,
            };
            record_deferrals(&self.cache, std::slice::from_ref(&entry));
        }
        if !staged.deferred.is_empty() {
            self.progress.log(&format!(
                "Registry refresh deferred {} pending init(s) before RPC ({} / {})",
                staged.deferred.len(),
                self.config.live.max_pending_inits,
                self.config.live.max_rpc_calls_per_refresh,
            ));
        }
        let rpc_after = self.rpc.metrics_snapshot();
        let rpc_calls = rpc_after.requests.saturating_sub(rpc_before.requests);
        if self.config.live.max_rpc_calls_per_refresh > 0
            && rpc_calls > self.config.live.max_rpc_calls_per_refresh as u64
        {
            self.record_refresh_deferral(
                revision,
                "rpc_budget",
                &format!(
                    "registry refresh used {rpc_calls} RPC attempts, budget is {}",
                    self.config.live.max_rpc_calls_per_refresh
                ),
            );
            anyhow::bail!(
                "registry refresh used {rpc_calls} RPC attempts, budget is {}",
                self.config.live.max_rpc_calls_per_refresh
            );
        }
        let StagedRefresh {
            mut manager,
            mut applied,
            carried,
            reinitialized,
            deferred: _,
        } = staged;
        // Drain/permanent-failure feedback. Marking probes stale is the same
        // writer-owned suspension discover uses; admission itself stays owned
        // by the Stage 4 store, never by the in-memory manager.
        let unhealthy = unhealthy_scope_keys(&manager, &selected);
        if !unhealthy.is_empty() {
            let mut suspended = 0usize;
            let mut removed_keys = Vec::with_capacity(unhealthy.len());
            for key in &unhealthy {
                match self.inventory_cache.mark_pool_probes_stale(key) {
                    Ok(staled) => suspended += staled,
                    Err(error) => tracing::warn!(
                        pool = %key,
                        "failed to suspend unhealthy live pool: {error:#}"
                    ),
                }
                applied.remove(key);
                removed_keys.push(key.to_string());
            }
            let unhealthy_addresses: HashSet<Address> = unhealthy
                .iter()
                .filter_map(|key| manager.pool_address(key))
                .collect();
            manager.retain_pools(|state| !unhealthy_addresses.contains(&state.info().address));
            let deferrals: Vec<LiveDeferral> = removed_keys
                .iter()
                .map(|key| LiveDeferral {
                    session_run_id: &self.session_run_id,
                    pool_key: key,
                    scope: "*",
                    code: "drained_at_init",
                    detail: Some("quote-scoped state is missing, drained, or paused"),
                    registry_revision: revision,
                })
                .collect();
            record_deferrals(&self.cache, &deferrals);
            self.progress.log(&format!(
                "Suspended {} unhealthy pool(s) during refresh ({} probe(s) marked stale)",
                unhealthy.len(),
                suspended
            ));
        }
        let keys_before: HashMap<Address, String> = manager
            .pool_addresses()
            .into_iter()
            .filter_map(|addr| manager.pool_key(&addr).map(|key| (addr, key.to_string())))
            .collect();
        let memory_deferred = if self.config.live.max_manager_memory_mb > 0 {
            manager.enforce_memory_budget(
                self.config
                    .live
                    .max_manager_memory_mb
                    .saturating_mul(1024 * 1024),
            )
        } else {
            0
        };
        if memory_deferred > 0 {
            let removed: Vec<String> = keys_before
                .iter()
                .filter(|(addr, _)| manager.get(addr).is_none())
                .map(|(_, key)| key.clone())
                .collect();
            for key in &removed {
                applied.retain(|k, _| k.to_string() != *key);
            }
            let deferrals: Vec<LiveDeferral> = removed
                .iter()
                .map(|key| LiveDeferral {
                    session_run_id: &self.session_run_id,
                    pool_key: key,
                    scope: "*",
                    code: "memory_budget",
                    detail: Some("max_manager_memory_mb"),
                    registry_revision: revision,
                })
                .collect();
            record_deferrals(&self.cache, &deferrals);
        }
        let initialized = manager.initialized_count();
        let total = manager.pool_count();
        // One atomic generation per apply; replace invalidates every cache
        // derived from the previous generation.
        self.runner.replace_pool_manager(manager);
        self.pool_addresses = self.runner.pool_manager().pool_addresses();
        self.applied_scopes = applied;
        self.registry_revision = self.inventory_cache.registry_revision();
        self.reorg_pending = false;
        self.progress.log(&format!(
            "Registry revision {revision} (generation {}): {initialized}/{total} execution-ready pool(s) initialized; {carried} carried over unchanged; {reinitialized} reinitialized; {memory_deferred} deferred by memory budget; {rpc_calls} RPC attempts",
            self.runner.pool_manager().generation(),
        ));
        // Graph pruning used to be silent: report every per-token bucket and
        // the global edge budget that dropped pairs for this generation.
        let truncations = self.runner.pool_manager().pair_truncations();
        if !truncations.is_empty() {
            let buckets = truncations.iter().filter(|t| t.token.is_some()).count();
            let token_dropped: usize = truncations
                .iter()
                .filter(|t| t.token.is_some())
                .map(|t| t.dropped_pairs)
                .sum();
            let global_dropped: usize = truncations
                .iter()
                .filter(|t| t.token.is_none())
                .map(|t| t.dropped_pairs)
                .sum();
            self.progress.log(&format!(
                "Pair graph pruned: {buckets} per-token bucket(s) dropped {token_dropped} pair(s); global edge budget dropped {global_dropped} pair(s)"
            ));
        }
        Ok(())
    }

    /// Record a refresh-level deferral (no single pool) with a durable reason.
    fn record_refresh_deferral(&self, revision: u64, code: &str, detail: &str) {
        let deferral = LiveDeferral {
            session_run_id: &self.session_run_id,
            pool_key: "*",
            scope: "*",
            code,
            detail: Some(detail),
            registry_revision: revision,
        };
        record_deferrals(&self.cache, std::slice::from_ref(&deferral));
    }

    /// Refresh the sAVAX exchange rate at most once per hour and hand it to
    /// the detector/tag policy. A missing rate disables sAVAX emissions.
    async fn refresh_savax_rate(&mut self, block: u64) {
        let rate = crate::chain::savax::fetch_savax_exchange_rate(
            &self.rpc,
            self.validation.chain_config.savax,
            block,
            epoch_secs(),
            &mut self.savax_cache,
        )
        .await;
        match rate {
            Some(rate) => self.runner.set_savax_rate(Some(rate)),
            None => {
                self.runner.set_savax_rate(None);
                tracing::debug!("sAVAX exchangeRate unavailable for this hour");
            }
        }
    }

    async fn fetch_blocks<F: Fn() -> bool + Sync>(
        &self,
        resolved: &ResolvedRange,
        tick: Option<&F>,
    ) -> anyhow::Result<()> {
        let mut fetcher = Fetcher::new(self.rpc.clone(), self.cache.clone());
        fetcher = fetcher.with_parallelism(self.provider_configs.len());
        let summary = if !self.pool_addresses.is_empty() {
            fetcher
                .fetch_relevant(resolved, &self.pool_addresses, tick)
                .await?
        } else {
            fetcher.fetch_range(resolved, tick).await?
        };

        // A block at the tip can come back incomplete — the node may not have
        // indexed its receipts yet (`eth_getBlockReceipts` null). Without a
        // retry the gap is permanent here: the loop advances `last_block` past
        // it and never revisits, leaving a hole in the opportunity record and
        // desynced pool state. One retry only runs when a gap is real.
        if !summary.missing_after_fetch.is_empty() {
            let refetched = fetcher
                .auto_refetch_gaps(&summary.missing_after_fetch)
                .await?;
            self.progress.log(&format!(
                "Refetched {refetched} of {} missing block(s)",
                summary.missing_after_fetch.len()
            ));
        }

        Ok(())
    }

    async fn run_blocks(
        &mut self,
        resolved: &ResolvedRange,
        progress: Option<&dyn Fn(u64, u64) -> bool>,
    ) -> anyhow::Result<(Vec<MevOpportunity>, Vec<BlockReplayStats>)> {
        let state_horizon = self.rpc.detect_state_horizon(resolved.end_block).await;
        let (opps, stats, modes) =
            self.runner
                .run_range_hybrid(resolved, state_horizon, progress)?;
        for mode in &modes {
            match mode {
                BlockMode::FullReplay => self.replay_blocks += 1,
                BlockMode::LogOnly => self.log_only_blocks += 1,
            }
        }
        if self.sim.is_state_sim() {
            let incoming = self.runner.take_sim_seeds();
            merge_seeds(&mut self.session_seeds, incoming);
            self.seeds_capped = self
                .seeds_capped
                .saturating_add(self.runner.take_seeds_capped());
        }
        Ok((opps, stats))
    }

    /// Apply the capital-free live gate before anything is persisted or
    /// booked. Gated candidates are recorded as rejects with the full quote
    /// context; only fresh ones are allowed to reach the ledger (M-07).
    fn apply_gate(&mut self, opps: Vec<MevOpportunity>, block_number: u64) -> Vec<MevOpportunity> {
        self.gate_stats.quote_gate_attempts = self
            .gate_stats
            .quote_gate_attempts
            .saturating_add(opps.len() as u64);
        let gate = self.gate.clone();
        let (fresh, gated) = split_by_quote_freshness(opps, epoch_millis(), &gate);
        for (opp, reason) in gated {
            match reason {
                RejectReason::QuoteExpired => self.gate_stats.expired += 1,
                RejectReason::QuoteDrift => self.gate_stats.drift += 1,
                RejectReason::RiskFlagBlocked => self.gate_stats.risk_blocked += 1,
                _ => {}
            }
            self.runner.note_rejection(
                &opp,
                block_number,
                reason,
                Some("live quote gate: not admitted to ledger".into()),
            );
        }
        // Estimated same-block competition cost: the configured PGA premium
        // paid on top of each admitted candidate's simulated gas. This is an
        // estimate, never a realized fill P&L adjustment.
        let premium = self.config.gas.winning_bid_premium;
        if premium.is_finite() && premium > 0.0 {
            let extra: u128 = fresh
                .iter()
                .map(|o| (o.gas_cost_wei as f64 * premium) as u128)
                .sum();
            self.gate_stats.competition_loss_wei =
                self.gate_stats.competition_loss_wei.saturating_add(extra);
        }
        fresh
    }

    /// Widen the scanned span to cover `resolved`. The first call sets the
    /// span; later calls only grow it. Callers must pass blocks that were
    /// actually fetched — a tip observed but not scanned must not be included.
    fn extend_session(&mut self, resolved: &ResolvedRange) {
        self.scanned_span = Some(widen_span(
            self.scanned_span,
            resolved.start_block,
            resolved.end_block,
        ));
    }

    fn scanned_bounds(&self) -> (u64, u64) {
        // Invariant: persist_results / persist_ledger_session only run after at
        // least one successful pass has set `scanned_span`.
        #[allow(clippy::expect_used)]
        {
            self.scanned_span
                .expect("persist called before any block was scanned")
        }
    }

    /// A-04: apply the candidate-L sweep to gated opportunities before they
    /// reach persistence and the ledger. `input_amount` is the operative value
    /// for sim/exec; `optimal_amount` records what the sweep selected. Split
    /// results are skipped until split allocation is representable end-to-end.
    fn optimize_opportunities(&self, opps: &mut [MevOpportunity]) {
        if !self.sweep.enabled || !self.sim.is_state_sim() {
            return;
        }
        let pm = self.runner.pool_manager();
        for opp in opps.iter_mut() {
            let Some(result) = crate::paper::optimizer::optimize(
                opp,
                &self.session_seeds,
                &self.sim,
                &self.sweep,
                Some(pm),
            ) else {
                continue;
            };
            if result.split_route || result.alt_route.is_some() {
                tracing::debug!("skipping non-representable split-route optimization");
                continue;
            }
            if result.amount.is_zero() {
                continue;
            }
            opp.optimal_amount = Some(result.amount);
            opp.add_tag(tags::OPTIMIZER_AMOUNT_OPTIMAL_L);
            // Record how the size was chosen. `steps` is bounded by the sweep
            // grid, so the `u16` conversion only fails for an absurd sweep.
            let steps = u16::try_from(result.candidates_tried).unwrap_or(u16::MAX);
            opp.sizing_evidence = Some(SizingEvidence::GridBounded { steps }.db_label());
            if result.amount != opp.input_amount {
                opp.input_amount = result.amount;
                opp.add_tag(tags::OPTIMIZER_CANDIDATE_L_SWEEP);
            }
        }
    }

    /// M-07: attach the account/allowance half of the quote context.
    ///
    /// Best-effort by design: an archive-less RPC or a token without a public
    /// `allowance` must not abort a live pass. Missing values stay `NULL`, which
    /// the explorer already treats as "not observed". Both lookups use the same
    /// `sim_block` as the gas quote so the row is internally consistent.
    async fn stamp_account_context(&mut self, opps: &mut [MevOpportunity]) {
        let Some(block) = self.gas_quote.sim_block else {
            return;
        };
        let searcher = self.exec.identity.searcher;
        if searcher.is_zero() {
            return;
        }

        if self
            .account_ctx
            .as_ref()
            .is_none_or(|(cached_block, _, _)| *cached_block != block)
        {
            match self.rpc.get_account(searcher, block).await {
                Ok((nonce, balance, _code)) => {
                    self.account_ctx = Some((block, nonce, balance));
                }
                Err(e) => tracing::debug!("quote account state unavailable at {block}: {e}"),
            }
        }
        let account = self.account_ctx.filter(|(b, _, _)| *b == block);

        let spender = self.exec.identity.vault;
        let tokens: Vec<Address> = if spender.is_zero() {
            Vec::new()
        } else {
            let mut seen = Vec::new();
            for token in opps.iter().map(|o| o.token_in).filter(|t| !t.is_zero()) {
                if !seen.contains(&token) {
                    seen.push(token);
                }
            }
            seen
        };
        for token in tokens {
            let key = (block, token, spender);
            if self.allowance_ctx.contains_key(&key) {
                continue;
            }
            let mut data = Vec::with_capacity(68);
            data.extend_from_slice(&[0xdd, 0x62, 0xed, 0x3e]); // allowance(address,address)
            data.extend_from_slice(&[0u8; 12]);
            data.extend_from_slice(searcher.as_slice());
            data.extend_from_slice(&[0u8; 12]);
            data.extend_from_slice(spender.as_slice());
            match self.rpc.call(token, Bytes::from(data), block).await {
                Ok(ret) if ret.len() >= 32 => {
                    self.allowance_ctx
                        .insert(key, U256::from_be_slice(&ret[..32]));
                }
                Ok(_) => tracing::debug!("short allowance response for {token} at {block}"),
                Err(e) => tracing::debug!("allowance({token}) unavailable at {block}: {e}"),
            }
        }

        for opp in opps.iter_mut() {
            if let Some((_, nonce, balance)) = account {
                if opp.nonce.is_none() {
                    opp.nonce = Some(nonce);
                }
                if opp.balance_wei.is_none() {
                    opp.balance_wei = Some(balance);
                }
            }
            if !spender.is_zero() && !opp.token_in.is_zero() {
                if let Some(allowance) = self
                    .allowance_ctx
                    .get(&(block, opp.token_in, spender))
                    .copied()
                {
                    if opp.allowance_wei.is_none() {
                        opp.allowance_wei = Some(allowance);
                    }
                }
            }
        }
    }

    /// Persist one pass's opportunities plus the session manifest.
    ///
    /// `opps` holds only the current pass's findings — it is inserted verbatim,
    /// so per-pass rows stay distinct. The manifest, by contrast, is keyed on
    /// `run_id` and rewritten with `INSERT OR REPLACE`
    /// (`cache/store/manifests.rs:7`), so it always carries the full session
    /// range rather than just this pass.
    fn persist_results(&mut self, opps: &[MevOpportunity]) {
        let chain_name = self.validation.chain_name;
        let run_id = self.session_run_id.clone();
        let strategies: Vec<String> = self
            .validation
            .strategies
            .iter()
            .map(|s| s.to_string())
            .collect();
        let flash_loan_provider = self.validation.flash_loan_provider.to_string();
        // Canonical funding-layer value (config spellings like `auto`/`lfj`
        // are normalized); `ResultsFile` keeps the original config string.
        let funding_source = self
            .validation
            .flash_loan_provider
            .funding_source()
            .to_string();

        // Stamp the session gas/funding context onto each opportunity before
        // persistence. Detectors leave these fields unset; the quote is the
        // same one the simulator used, so explorer rows can reconstruct the
        // AVAX-denominated cost later without a different price feed.
        let quote = self.gas_quote;
        let mut stamped: Vec<MevOpportunity> = opps.to_vec();
        for opp in &mut stamped {
            if opp.sim_block.is_none() {
                opp.sim_block = quote.sim_block;
            }
            if opp.basefee_wei.is_none() {
                opp.basefee_wei = Some(quote.basefee_wei);
            }
            if opp.priority_fee_wei.is_none() {
                opp.priority_fee_wei = Some(quote.priority_fee_wei);
            }
            if opp.funding_source.is_none() {
                opp.funding_source = Some(funding_source.clone());
            }
        }

        let (start_block, end_block) = self.scanned_bounds();
        let results_file = ResultsFile {
            run_id: run_id.clone(),
            chain: chain_name.to_string(),
            start_block,
            end_block,
            range_mode: "live".to_string(),
            strategies: strategies.clone(),
            flash_loan_provider: flash_loan_provider.clone(),
            resolved_at: epoch_secs(),
            created_at: epoch_secs(),
            opportunities: stamped,
        };
        let manifest = RunManifest {
            run_id: run_id.clone(),
            chain: chain_name.to_string(),
            start_block,
            end_block,
            resolved_at: epoch_secs(),
            range_mode: "live".to_string(),
            strategies,
            flash_loan_provider,
        };
        if let Err(e) = self.cache.put_manifest(&manifest) {
            tracing::warn!("run-manifest persist failed: {e}");
        }
        persist_opportunities_to_explorer(self.config, chain_name, &run_id, &results_file);
        let rejections = self.runner.take_rejections();
        persist_rejections_to_explorer(self.config, chain_name, &run_id, &rejections);
    }

    /// Fold this pass's opportunities into the session ledger and return it.
    ///
    /// The assumed and state-sim paths are incremental: `ledger_state` carries
    /// the wallet and per-block gates, and applies each order exactly once, so a
    /// second call never re-credits profit. The exec path still re-runs the whole
    /// session against the fork each pass (the backend is the state), so it keeps
    /// its own accumulated `session_opps`.
    async fn update_ledger(&mut self, opps: &[MevOpportunity]) -> anyhow::Result<LedgerResult> {
        let mut ledger = if self.exec.mode.is_off() {
            if self.sim.is_state_sim() {
                self.ledger_state.ingest_simulated(
                    opps,
                    &self.session_seeds,
                    &self.sim,
                    Some(self.runner.pool_manager()),
                )
            } else {
                self.ledger_state.ingest_assumed(opps)
            }
        } else {
            self.session_opps.extend_from_slice(opps);
            self.ensure_exec_ready().await?;
            let replayer = self.runner.replayer();
            let pools = self.runner.pool_manager();
            execute_ledger(
                &self.policy,
                &self.session_opps,
                self.sim.mode,
                replayer,
                pools,
                &mut self.exec,
            )?
        };
        if !self.exec.mode.is_off() && self.sim.is_state_sim() {
            let sim_ledger = self.policy.apply_simulated(
                &self.session_opps,
                &self.session_seeds,
                &self.sim,
                Some(self.runner.pool_manager()),
            );
            reconcile_sim_vs_exec(&mut ledger, &sim_ledger);
        }
        ledger.sim_mode = self.sim.mode;
        ledger.replay_blocks = self.replay_blocks;
        ledger.log_only_blocks = self.log_only_blocks;
        ledger.seed_budget = self.sim.max_candidates_per_block;
        ledger.seeds_recorded = self.session_seeds.len();
        ledger.seeds_capped = self.seeds_capped;

        // Same quote that priced the simulation: no spot/stablecoin substitution.
        let quote = self.gas_quote;
        ledger.basefee_wei = Some(quote.basefee_wei);
        ledger.priority_fee_wei = Some(quote.priority_fee_wei);
        ledger.sim_block = quote.sim_block;
        ledger.native_usd = quote.native_usd;
        ledger.manipulation_risk = quote.manipulation_risk;
        tracing::debug!(
            "gas quote: block={:?} basefee={} priority={} effective={} one_gas_wei={} one_gas_usd={:?} native_usd={:?} risk={}",
            quote.sim_block,
            quote.basefee_wei,
            quote.priority_fee_wei,
            quote.gas_price_wei(),
            quote.gas_cost_wei(1),
            quote.gas_cost_usd(1),
            quote.native_usd,
            quote.manipulation_risk,
        );
        Ok(ledger)
    }

    async fn ensure_exec_ready(&mut self) -> anyhow::Result<()> {
        match self.exec.mode {
            ExecMode::None | ExecMode::Revm => Ok(()),
            ExecMode::Anvil => {
                if self.exec.anvil.is_some() {
                    return Ok(());
                }
                let bin = self.exec.anvil_bin.clone();
                let fork = self.exec.fork_url.clone();
                if fork.is_empty() {
                    anyhow::bail!("--exec anvil needs an RPC url to fork");
                }
                let mut node = AnvilNode::spawn(&bin, &fork, self.tip)?;
                node.wait_ready().await.map_err(|e| {
                    anyhow::anyhow!(
                        "{e}\n--exec anvil forks `{fork}` at block {}. \
                         Public/free RPCs often 408 here; use a local tip node \
                         or set [paper].anvil_url to a ready loopback fork.",
                        self.tip
                    )
                })?;
                self.progress
                    .log(&format!("exec: anvil fork at {}", node.url));
                self.exec.anvil = Some(node);
                Ok(())
            }
        }
    }

    /// Persist the finished session ledger. Called once — `insert_paper_session`
    /// is a plain `INSERT` on a `session_id` primary key
    /// (`paper/store.rs:57,69`), so a second call would violate the constraint.
    fn persist_ledger_session(&self, ledger: &LedgerResult) -> anyhow::Result<String> {
        let chain = self.validation.chain_name;
        let store = ExplorerStore::open(self.config.effective_explorer_db_path(&chain))?;
        // `insert_paper_session` derives the block range from the ledger
        // (`paper/store.rs:66`), but those fields come from the *fills* and are
        // `None` when a session finds nothing — which would record the session
        // as blocks 0-0 despite having scanned a real range. The context
        // tracks the true session span via `extend_session`, so prefer it and
        // keep the ledger's value only as a fallback.
        let mut ledger = ledger.clone();
        if let Some((start, end)) = self.scanned_span {
            ledger.start_block = Some(start);
            ledger.end_block = Some(end);
        }
        let metrics = session_metrics(&ledger, &self.gate_stats);
        store.insert_paper_session_ctx(
            &self.session_id,
            &chain.to_string(),
            PaperMode::Live,
            Some(&self.session_run_id),
            &ledger,
            &metrics,
            &PaperSessionContext {
                phase: Some("live".to_string()),
                capital: Some(self.capital.as_str().to_string()),
            },
        )?;
        Ok(self.session_id.clone())
    }
}

/// WP6 metrics for one finished session. Quote failures are a share of all
/// gate candidates; gas shares use accepted-fill gas as their basis.
fn session_metrics(ledger: &LedgerResult, gate: &LiveGateStats) -> BacktestMetrics {
    BacktestMetrics::from_parts(
        gate.quote_gate_attempts,
        gate.drift,
        gate.expired,
        ledger.gas_wei,
        ledger.funding_fee_wei,
        ledger.revert_gas_wei,
        gate.competition_loss_wei,
    )
}

/// Render one ledger line set for progress output.
///
/// `not_native_unit` is counted and labelled rather than lumped in with real
/// skips. `is_native_eligible` only admits native-normalized strategies, so a
/// row in another profit unit must still read as a labeled skip, not as a
/// silent failure.
pub fn render_ledger_summary(ledger: &LedgerResult, native_usd: Option<f64>) -> String {
    render_ledger_summary_with_gate(ledger, native_usd, None)
}

/// Same summary plus the three capital-free live lines (M-09). Existing
/// `exec:`/`recon:`/`caps:`/`blocks:` lines are deliberately not duplicated.
pub fn render_ledger_summary_with_gate(
    ledger: &LedgerResult,
    native_usd: Option<f64>,
    gate: Option<&LiveGateStats>,
) -> String {
    let mut out = String::new();
    // Net P&L is signed (a losing session must read as negative), so it cannot
    // go through `wei_to_usd`, which only accepts `U256`.
    let usd_of = |w: u128| match native_usd {
        Some(price) => format!(" (${:.4})", pricing::wei_to_usd(U256::from(w), price)),
        None => String::new(),
    };
    let usd_net = match native_usd {
        Some(price) => format!(
            " (${:.4})",
            pricing::signed_wei_to_usd(ledger.net_profit_wei, price)
        ),
        None => String::new(),
    };
    out.push_str(&format!(
        "  ledger: {} fill(s), {} skipped | net {} wei{usd_net}\n",
        ledger.fills_count(),
        ledger.skips_count(),
        ledger.net_profit_wei,
    ));
    // Closed decision vocabulary. Informational only: `bid` mirrors fills and
    // the rest split by whether the frame can be retried on a later head
    // (`observe`) or not (`drop`). No accounting field depends on this.
    let decisions = ledger.decision_tally();
    if !decisions.is_empty() {
        out.push_str(&format!(
            "  decisions: {} bid | {} observe | {} drop\n",
            decisions.bid, decisions.observe, decisions.drop,
        ));
    }
    // How the accepted sizes were chosen. Only shown when a fill used more than
    // the detector's own quote, so the default session stays text-identical.
    if ledger
        .fills
        .iter()
        .any(|f| f.sizing != SizingEvidence::DetectorQuote)
    {
        out.push_str(&format!(
            "  sizing: {} fill(s) by method\n",
            crate::paper::store::sizing_summary(&ledger.fills),
        ));
    }
    // Same-block auction accounting. Empty under the default `competition=off`,
    // where every gated candidate wins with a zero bid.
    let outbid = ledger
        .skips
        .iter()
        .filter(|s| s.reason == FillSkipReason::Outbid)
        .count();
    let bid_unprofitable = ledger
        .skips
        .iter()
        .filter(|s| s.reason == FillSkipReason::BidUnprofitable)
        .count();
    let bid_paid: u128 = ledger.fills.iter().map(|f| f.bid_wei).sum();
    let bid_won = ledger.fills.iter().filter(|f| f.bid_wei > 0).count();
    if bid_paid > 0 || bid_won > 0 || outbid > 0 || bid_unprofitable > 0 {
        out.push_str(&format!(
            "  auction: {bid_won} won | {outbid} outbid | {bid_unprofitable} unprofitable | {bid_paid} wei bid paid\n"
        ));
    }
    let state_fills = ledger
        .fills
        .iter()
        .filter(|f| f.sim_mode == SimMode::StateSim)
        .count();
    let assumed_fills = ledger.fills.len().saturating_sub(state_fills);
    let sim_skips = ledger
        .skips
        .iter()
        .filter(|s| {
            matches!(
                s.reason,
                FillSkipReason::SimNotQuotable
                    | FillSkipReason::SimPriceConsumed
                    | FillSkipReason::SimRepayShortfall
                    | FillSkipReason::SimPathUnavailable
                    | FillSkipReason::SimStrategyUnsupported
            )
        })
        .count();
    out.push_str(&format!(
        "  sim: {} | state-sim {state_fills} fill / {sim_skips} skipped | assumed {assumed_fills}\n",
        ledger.sim_mode.as_str(),
    ));
    if ledger.exec_mode != "none" {
        let mut exec_line = format!(
            "  exec: {} {} ok / {} revert",
            ledger.exec_mode, ledger.exec_ok, ledger.exec_revert,
        );
        if ledger.revert_gas_wei > 0 {
            exec_line.push_str(&format!(" | revert gas {}", ledger.revert_gas_wei));
        }
        if ledger.exec_loss_wei > 0 {
            exec_line.push_str(&format!(" | loss {}", ledger.exec_loss_wei));
        }
        if ledger.setup_gas_wei > 0 {
            exec_line.push_str(&format!(" | setup {}", ledger.setup_gas_wei));
        }
        exec_line.push('\n');
        out.push_str(&exec_line);
    }
    if let (Some(pass), Some(fail), Some(unverifiable)) = (
        ledger.recon_pass,
        ledger.recon_fail,
        ledger.recon_unverifiable,
    ) {
        out.push_str(&format!(
            "  recon: state vs exec {pass} pass / {fail} fail / {unverifiable} unverifiable\n",
        ));
    }
    if ledger.sim_mode == SimMode::StateSim
        || ledger.seed_budget > 0
        || ledger.seeds_recorded > 0
        || ledger.seeds_capped > 0
    {
        out.push_str(&format!(
            "  caps: fill_slots≤{HARD_MAX_FILLS_PER_BLOCK} | seed_budget={} (recorded {}, capped {})\n",
            ledger.seed_budget, ledger.seeds_recorded, ledger.seeds_capped,
        ));
    }
    if ledger.replay_blocks > 0 || ledger.log_only_blocks > 0 {
        out.push_str(&format!(
            "  blocks: {} replay / {} log-only\n",
            ledger.replay_blocks, ledger.log_only_blocks
        ));
    }
    out.push_str(&format!(
        "  wallet: {}{usd_start} → {}{usd_end} | reserve {} | max drawdown {} wei",
        ledger.starting_gas_wei,
        ledger.ending_gas_wei,
        ledger.reserve_wei,
        ledger.max_drawdown_wei,
        usd_start = usd_of(ledger.starting_gas_wei),
        usd_end = usd_of(ledger.ending_gas_wei),
    ));
    if let Some(gate) = gate {
        let source = gate.funding_source.as_deref().unwrap_or("unspecified");
        out.push_str(&format!(
            "\n  funding: {source} | fee {} wei{}\n",
            ledger.funding_fee_wei,
            usd_of(ledger.funding_fee_wei),
        ));
        out.push_str(&format!(
            "  quotes: {} expired / {} drift | {} risk-blocked (not in ledger)\n",
            gate.expired, gate.drift, gate.risk_blocked,
        ));
        out.push_str(&format!(
            "  competition: est. {} wei{} same-block bid premium\n",
            gate.competition_loss_wei,
            usd_of(gate.competition_loss_wei),
        ));
        let m = session_metrics(ledger, gate);
        out.push_str(&format!(
            "  metrics: drift {:.2}% | expiry {:.2}% | competition {:.2}% | funding/gas {:.2}% | revert/gas {:.2}%\n",
            m.quote_drift_failure_rate * 100.0,
            m.quote_expiry_failure_rate * 100.0,
            m.same_block_competition_loss_rate * 100.0,
            m.funding_fee_share_of_gas * 100.0,
            m.revert_gas_share * 100.0,
        ));
    }
    out.push_str(&render_by_strategy(&ledger.fills, native_usd));
    out.push_str(&render_by_tag(&ledger.fills, native_usd));
    let not_native = ledger
        .skips
        .iter()
        .filter(|s| s.reason == FillSkipReason::NotNativeUnit)
        .count();
    if not_native > 0 {
        out.push_str(&format!(
            "\n  note: {not_native} candidate(s) skipped as not_native_unit \
             (profit not native-denominated)"
        ));
    }
    out
}

/// Per-strategy attribution of the session's realized fills.
///
/// `aggregate_fills` reuses the same rollup as `report`, so the numbers here
/// cannot drift from `core::pipeline::aggregate`'s strategy table. Ordered by
/// absolute net so the dominant winner/loser reads first rather than in
/// hash-map order.
fn render_by_strategy(fills: &[PaperFill], native_usd: Option<f64>) -> String {
    if fills.is_empty() {
        return String::new();
    }
    // `aggregate_fills` needs a price only to populate USD fields. Passing 0.0
    // when unknown keeps them at zero; the wei columns stay exact regardless.
    let agg = aggregate_fills(fills, native_usd.unwrap_or(0.0));
    render_metric_table(
        "by strategy (fills accepted):",
        agg.by_strategy.into_values().collect(),
        native_usd,
    )
}

/// Per-tag attribution. Tag buckets overlap: one fill may appear under several
/// tags, so these rows do not add up to the strategy table above.
fn render_by_tag(fills: &[PaperFill], native_usd: Option<f64>) -> String {
    if fills.is_empty() {
        return String::new();
    }
    let agg = aggregate_fills(fills, native_usd.unwrap_or(0.0));
    if agg.by_tag.is_empty() {
        return String::new();
    }
    render_metric_table(
        "by tag (fills accepted, overlapping):",
        agg.by_tag.into_values().collect(),
        native_usd,
    )
}

fn render_metric_table(
    title: &str,
    mut rows: Vec<StrategyMetrics>,
    native_usd: Option<f64>,
) -> String {
    rows.sort_by(|a, b| {
        b.net_profit_wei
            .unsigned_abs()
            .cmp(&a.net_profit_wei.unsigned_abs())
            .then_with(|| a.strategy.cmp(&b.strategy))
    });

    let widest = rows
        .iter()
        .map(|r| r.strategy.chars().count())
        .max()
        .unwrap_or(0)
        .max(4);
    let fills_col = rows
        .iter()
        .map(|r| r.count)
        .max()
        .unwrap_or(0)
        .to_string()
        .len();

    let mut out = format!("\n  {title}\n");
    for r in &rows {
        let usd = match native_usd {
            Some(_) => format!("  ${:>9.4}", r.net_profit_usd),
            None => String::new(),
        };
        // Signed so the column reads uniformly. In practice every accepted fill
        // has net > 0 — `LedgerPolicy::apply` skips `net <= 0` as
        // `NonPositiveNet` — so this is a guard, not a currently-exercised path.
        let net = r.net_profit_wei as f64 / 1e18;
        out.push_str(&format!(
            "    {:<widest$}  {:>fills_col$} fill{}  gas {:>9.6}  net {net:>+14.6} wei{usd}\n",
            r.strategy,
            r.count,
            if r.count == 1 { "" } else { "s" },
            r.total_gas_cost_wei as f64 / 1e18,
        ));
    }
    out
}

pub async fn job_live(
    config: &Config,
    opts: &LiveOpts,
    progress: &dyn JobProgress,
) -> anyhow::Result<LiveOutcome> {
    if opts.max_blocks.is_some() && !opts.loop_enabled {
        anyhow::bail!("--max-blocks requires --loop");
    }
    // Fail fast on unknown --exec before any RPC / price work.
    if let Some(raw) = opts.exec.as_deref() {
        ExecMode::parse(raw).ok_or_else(|| {
            anyhow::anyhow!("invalid --exec '{raw}': expected 'none', 'revm', or 'anvil'")
        })?;
    }
    // Before any price lookup or RPC: both flags describe the same wallet,
    // and resolving a price first would hit the network for a request that
    // cannot succeed.
    if opts.initial_balance_wei.is_some() && opts.initial_balance_usd.is_some() {
        anyhow::bail!(
            "--initial-balance and --initial-balance-usd are mutually exclusive; \
             pass the wallet in wei (exact, no price lookup) or in USD (needs a price)"
        );
    }
    let deadline = match opts.duration.as_deref() {
        Some(d) => {
            if !opts.loop_enabled {
                anyhow::bail!("--duration requires --loop");
            }
            let dur = humantime::parse_duration(d).with_context(|| {
                format!("invalid --duration '{d}' (expected e.g. 90s, 15m, 1h)")
            })?;
            Some(Instant::now() + dur)
        }
        None => None,
    };

    let mut validation = validation::validate_live(config).context("invalid configuration")?;
    // A CLI funding override must be parsed before any RPC work so a typo fails
    // locally. `Auto` keeps the resolver's cheapest-provider behaviour.
    if let Some(raw) = opts.funding_provider.as_deref() {
        validation.flash_loan_provider = FlashLoanProvider::from_str(raw).map_err(|_| {
            anyhow::anyhow!(
                "invalid --funding-provider '{raw}': expected auto, balancer, aave, uniswap, lfj, or v2_flash_swap"
            )
        })?;
    }
    let gate = resolve_gate_config(config, opts)?;
    progress.log(&format!(
        "Live mode ({}) — polling every {}ms",
        if opts.loop_enabled {
            "continuous"
        } else {
            "one-shot"
        },
        opts.poll_interval_ms
    ));

    // RPC is needed for the runtime flash premium, so set it up before the
    // policy resolution it feeds. No chain reads have happened yet.
    let setup = init_rpc(config, validation.chain_name, true).await?;
    let flash_fee_bps = crate::rpc::funding::resolve_flash_loan_fee_bps(
        &setup.rpc,
        validation.flash_loan_provider,
        &validation.chain_config,
        BlockRef::Latest,
    )
    .await;
    if flash_fee_bps.is_none()
        && !matches!(
            validation.flash_loan_provider,
            FlashLoanProvider::Uniswap | FlashLoanProvider::Lfj | FlashLoanProvider::V2FlashSwap
        )
    {
        tracing::warn!(
            "flash premium unavailable for {}; using fallback {} bps",
            validation.flash_loan_provider,
            validation.flash_loan_provider.fee_rate_bps()
        );
    }

    // Resolved once per session: a live loop can run for hours, and re-pricing
    // every pass would both cost RPC calls and make the wallet drift mid-session.
    let native_usd = resolve_native_price(config, &validation, opts.native_usd).await?;
    config.paper.validate()?;
    let capital = config.paper.capital_posture()?;
    let mut policy = resolve_ledger_policy(config, opts, native_usd)?;
    let mut sim = resolve_sim_policy(config, opts, validation.flash_loan_provider, flash_fee_bps)?;
    if capital.requires_flash() {
        // Zero balance cannot pay gas or a premium up front.
        policy.starting_gas_wei = 0;
        policy.reserve_wei = 0;
        sim.flash_loan = true;
    }
    let sweep = resolve_amount_sweep(config, opts)?;
    if sweep.enabled && !sim.is_state_sim() {
        tracing::warn!("optimizer sweep requires --sim state; staying on detector amounts");
    }
    let ledger = ResolvedLedger {
        policy,
        sim,
        bid: config.paper.bid_policy()?,
        capital,
        failure: config.paper.failure_policy()?,
        flash_fee_bps,
        sweep,
        native_usd,
        gas_quote: GasQuote {
            basefee_wei: 0,
            priority_fee_wei: priority_fee_wei(config),
            native_usd,
            sim_block: None,
            manipulation_risk: false,
        },
    };
    let exec = resolve_exec_context(config, opts, &validation)?;
    if !exec.mode.is_off() {
        progress.log(&format!("exec: {}", exec.mode));
    }
    let in_process_discovery = opts
        .in_process_discovery
        .unwrap_or(config.live.in_process_discovery);

    let mut ctx = LiveContext::new(
        config,
        validation,
        setup.rpc,
        setup.provider_configs,
        opts.record_rejections,
        progress,
        ledger,
        exec,
        gate,
        in_process_discovery,
    )
    .await?;

    progress.emit(ProgressEvent::stage("resolve"));

    if opts.loop_enabled {
        let summary = run_loop(&mut ctx, deadline, opts.poll_interval_ms, opts.max_blocks).await?;
        Ok(LiveOutcome::Loop(summary))
    } else {
        let pass = run_once(&mut ctx, opts.single_pass_blocks).await?;
        Ok(LiveOutcome::OneShot(pass))
    }
}

async fn run_once(
    ctx: &mut LiveContext<'_>,
    single_pass_blocks: u64,
) -> anyhow::Result<LiveOneShotOutcome> {
    let progress = ctx.progress;
    let run_id = ctx.session_run_id.clone();
    // Re-read the tip: `ctx.tip` was captured during setup, and pool
    // initialization + validation can take long enough that a newer block has
    // already landed. One-shot should scan the freshest block, not a stale one.
    let tip = match ctx.rpc.get_block_number().await {
        Ok(n) => n,
        Err(e) => {
            // Fall back to the setup tip rather than failing the job — the
            // block may still be fetchable even if the tip probe fails.
            tracing::warn!("Failed to refresh tip ({}), using {}", e, ctx.tip);
            ctx.tip
        }
    };

    // `0` means "unspecified" for `LiveOpts::default`, so clamp to the tip
    // block rather than emitting a zero-width range.
    let width = single_pass_blocks.max(1);
    let start_block = tip.saturating_sub(width.saturating_sub(1));
    let span_label = if width == 1 {
        format!("Latest block: {tip}")
    } else {
        format!("Latest {width} blocks: {start_block}-{tip}")
    };
    progress.log(&format!("Run ID: {run_id}"));
    progress.log(&span_label);

    let resolved = ResolvedRange {
        start_block,
        end_block: tip,
        block_count: tip - start_block + 1,
        mode: if width == 1 {
            RangeMode::Single(tip)
        } else {
            RangeMode::Range(start_block, tip)
        },
    };

    let start = Instant::now();
    ctx.refresh_savax_rate(tip).await;
    let fetch_done = Arc::new(AtomicU64::new(0));
    let total_blocks = resolved.block_count;
    let tick = move || {
        if progress.cancelled() {
            return false;
        }
        let d = fetch_done.fetch_add(1, Ordering::Relaxed) + 1;
        progress.emit(ProgressEvent {
            stage: "fetch".to_string(),
            done: Some(d),
            total: Some(total_blocks),
            run_id: None,
            ops: None,
            elapsed_ms: None,
        });
        true
    };
    ctx.fetch_blocks(&resolved, Some(&tick)).await?;

    let detect = move |done: u64, total: u64| -> bool {
        if progress.cancelled() {
            return false;
        }
        progress.emit(ProgressEvent {
            stage: "detect".to_string(),
            done: Some(done),
            total: Some(total),
            run_id: None,
            ops: None,
            elapsed_ms: None,
        });
        true
    };
    let (raw_opps, block_stats) = ctx.run_blocks(&resolved, Some(&detect)).await?;
    let mut opps = ctx.apply_gate(raw_opps, tip);
    ctx.optimize_opportunities(&mut opps);
    let elapsed = start.elapsed();
    ctx.extend_session(&resolved);
    ctx.stamp_account_context(&mut opps).await;
    ctx.persist_results(&opps);
    let ledger = if ctx.kill_switch_active() {
        progress.log("kill switch active: observe-only pass; ledger not updated");
        ctx.ledger_state.result()
    } else {
        ctx.update_ledger(&opps).await?
    };
    if let Err(e) = ctx.persist_ledger_session(&ledger) {
        // Not fatal: the run results and manifest are already written, so
        // the session is still usable via `report`. Losing only the P&L row
        // should not discard a completed scan.
        tracing::warn!("paper-session persist failed: {e}");
    }
    progress.log(&render_ledger_summary_with_gate(
        &ledger,
        ctx.native_usd,
        Some(&ctx.gate_stats),
    ));

    progress.emit(ProgressEvent {
        stage: "complete".to_string(),
        done: None,
        total: None,
        run_id: Some(run_id.clone()),
        ops: Some(opps.len() as u64),
        elapsed_ms: Some(elapsed.as_millis() as u64),
    });

    progress.log(&format!(
        "Block {start_block}-{tip} — {} opportunity(ies) detected",
        opps.len()
    ));

    Ok(LiveOneShotOutcome {
        opportunities: opps,
        block_stats,
    })
}

struct LoopStats {
    blocks_processed: u64,
    total_txs_scanned: usize,
    total_dex_txs: usize,
    total_pending_txs: usize,
    total_opportunities: usize,
    block_stats: Vec<BlockReplayStats>,
    consecutive_failures: u32,
}

fn should_stop(
    progress: &dyn JobProgress,
    deadline: Option<Instant>,
    max_blocks: Option<u64>,
    stats: &LoopStats,
) -> bool {
    if progress.cancelled() {
        return true;
    }
    if let Some(dl) = deadline {
        if Instant::now() >= dl {
            return true;
        }
    }
    if let Some(mb) = max_blocks {
        if stats.blocks_processed >= mb {
            return true;
        }
    }
    false
}

async fn poll_tip_with_retry(
    ctx: &LiveContext<'_>,
    consecutive_failures: &mut u32,
    max_consecutive_failures: u32,
) -> anyhow::Result<Option<u64>> {
    match ctx.rpc.get_block_number().await {
        Ok(n) => Ok(Some(n)),
        Err(e) => {
            *consecutive_failures += 1;
            tracing::warn!(
                "Failed to get block number ({}/{}): {}",
                *consecutive_failures,
                max_consecutive_failures,
                e
            );
            if ctx
                .failure
                .should_stop(FailureBucket::RpcGap, *consecutive_failures)
            {
                anyhow::bail!(
                    "giving up after {max_consecutive_failures} consecutive RPC failures \
                     (paper.failure_policy.rpc_gap)"
                );
            }
            Ok(None)
        }
    }
}

/// Fetch and backtest one tip range. Returns `Ok(true)` when the pass completed;
/// `Ok(false)` when fetch/backtest failed under the failure limit (caller should retry).
async fn process_pass(
    ctx: &mut LiveContext<'_>,
    last_block: &mut u64,
    stats: &mut LoopStats,
    current_tip: u64,
    run_id: &str,
    max_consecutive_failures: u32,
) -> anyhow::Result<bool> {
    let progress = ctx.progress;
    let from_block = *last_block + 1;
    let block_count = current_tip - from_block + 1;
    let resolved = ResolvedRange {
        start_block: from_block,
        end_block: current_tip,
        block_count,
        mode: RangeMode::Range(from_block, current_tip),
    };

    let pass_start = Instant::now();

    ctx.refresh_savax_rate(current_tip).await;

    let fetch_done = Arc::new(AtomicU64::new(0));
    let tick = move || {
        if progress.cancelled() {
            return false;
        }
        let d = fetch_done.fetch_add(1, Ordering::Relaxed) + 1;
        progress.emit(ProgressEvent {
            stage: "fetch".to_string(),
            done: Some(d),
            total: Some(block_count),
            run_id: None,
            ops: None,
            elapsed_ms: None,
        });
        true
    };
    if let Err(e) = ctx.fetch_blocks(&resolved, Some(&tick)).await {
        stats.consecutive_failures += 1;
        tracing::warn!(
            "Fetch failed for blocks {}–{} ({}/{}): {} — will retry same range",
            from_block,
            current_tip,
            stats.consecutive_failures,
            max_consecutive_failures,
            e
        );
        if ctx.failure.should_stop(
            FailureBucket::FetchFailed,
            stats.consecutive_failures,
        ) {
            anyhow::bail!(
                "giving up after {max_consecutive_failures} consecutive fetch/backtest failures \
                 (paper.failure_policy.fetch_failed)"
            );
        }
        return Ok(false);
    }

    let detect_progress = move |done: u64, total: u64| {
        if progress.cancelled() {
            return false;
        }
        progress.emit(ProgressEvent {
            stage: "detect".to_string(),
            done: Some(done),
            total: Some(total),
            run_id: None,
            ops: None,
            elapsed_ms: None,
        });
        true
    };
    let (raw_opps, pass_stats) = match ctx.run_blocks(&resolved, Some(&detect_progress)).await {
        Ok(o) => o,
        Err(e) => {
            stats.consecutive_failures += 1;
            tracing::warn!(
                "Backtest failed for blocks {}–{} ({}/{}): {} — will retry same range",
                from_block,
                current_tip,
                stats.consecutive_failures,
                max_consecutive_failures,
                e
            );
            if ctx.failure.should_stop(
                FailureBucket::BacktestFailed,
                stats.consecutive_failures,
            ) {
                anyhow::bail!(
                    "giving up after {max_consecutive_failures} consecutive fetch/backtest failures \
                     (paper.failure_policy.backtest_failed)"
                );
            }
            return Ok(false);
        }
    };
    let pass_elapsed = pass_start.elapsed();
    let mut opps = ctx.apply_gate(raw_opps, current_tip);
    ctx.optimize_opportunities(&mut opps);

    for s in &pass_stats {
        stats.block_stats.push(s.clone());
        stats.total_txs_scanned += s.total_tx_count;
        stats.total_dex_txs += s.dex_tx_count;
        stats.total_pending_txs += s.pending_tx_count;
    }

    if opps.is_empty() {
        progress.log(&format!(
            "Block {}–{}: no opportunities",
            from_block, current_tip
        ));
    } else {
        progress.log(&format!(
            "Block {}–{}: {} opportunity(ies)",
            from_block,
            current_tip,
            opps.len(),
        ));
    }

    ctx.extend_session(&resolved);
    ctx.stamp_account_context(&mut opps).await;
    ctx.persist_results(&opps);
    let ledger = if ctx.kill_switch_active() {
        progress.log("kill switch active: observe-only pass; ledger not updated");
        ctx.ledger_state.result()
    } else {
        ctx.update_ledger(&opps).await?
    };
    progress.log(&render_ledger_summary_with_gate(
        &ledger,
        ctx.native_usd,
        Some(&ctx.gate_stats),
    ));
    progress.emit(ProgressEvent {
        stage: "complete".to_string(),
        done: None,
        total: None,
        run_id: Some(run_id.to_string()),
        ops: Some(opps.len() as u64),
        elapsed_ms: Some(pass_elapsed.as_millis() as u64),
    });
    ctx.runner.advance_to(current_tip);
    *last_block = current_tip;
    stats.blocks_processed += resolved.block_count;
    stats.total_opportunities += opps.len();
    stats.consecutive_failures = 0;
    Ok(true)
}

async fn run_loop(
    ctx: &mut LiveContext<'_>,
    deadline: Option<Instant>,
    poll_interval_ms: u64,
    max_blocks: Option<u64>,
) -> anyhow::Result<LiveLoopOutcome> {
    let progress = ctx.progress;
    let mut last_block = ctx.tip;
    let run_id = ctx.session_run_id.clone();
    progress.log(&format!("Run ID: {run_id}"));
    progress.log(&format!(
        "Starting from block {last_block} — stop from the UI to halt\n"
    ));

    let max_consecutive_failures = ctx.failure.max_consecutive_failures;
    let mut stats = LoopStats {
        blocks_processed: 0,
        total_txs_scanned: 0,
        total_dex_txs: 0,
        total_pending_txs: 0,
        total_opportunities: 0,
        block_stats: Vec::new(),
        consecutive_failures: 0,
    };

    loop {
        tokio::time::sleep(Duration::from_millis(poll_interval_ms)).await;

        if should_stop(progress, deadline, max_blocks, &stats) {
            break;
        }

        let Some(current_tip) = poll_tip_with_retry(
            ctx,
            &mut stats.consecutive_failures,
            max_consecutive_failures,
        )
        .await?
        else {
            continue;
        };

        // Link each new tip to the block it claims to extend: a same-height hash
        // change, a parent that is not the head already processed, or a tip that
        // moved backwards all mean the chain we followed was replaced.
        let previous_head = ctx.reconciler.head();
        let mut ancestor_hash = None;
        if let Some(previous) = previous_head {
            if current_tip > previous.number.saturating_add(1) {
                match ctx.rpc.get_block_hash(previous.number).await {
                    Ok(hash) => ancestor_hash = Some(hash),
                    Err(error) => tracing::warn!(
                        block = previous.number,
                        "previous head hash unavailable while checking a skipped-block reorg: {error:#}"
                    ),
                }
            }
        }
        let head_transition = match ctx.rpc.get_block_hashes(current_tip).await {
            Ok((hash, parent_hash)) => {
                let current = HeadObservation {
                    number: current_tip,
                    hash,
                    parent_hash,
                };
                ctx.reconciler.observe(current, ancestor_hash)
            }
            Err(error) => {
                tracing::warn!(
                    head = current_tip,
                    "canonical head hash unavailable; keeping previous head provenance: {error:#}"
                );
                HeadTransition::Unknown
            }
        };
        let reorg_rewind = match head_transition {
            HeadTransition::Reorg { rewind_to } => Some(rewind_to),
            _ => None,
        };
        if let Some(rewind_to) = reorg_rewind {
            if ctx.note_reorg(current_tip, rewind_to) {
                ctx.progress.log(&format!(
                    "Stopping: reorg deeper than the safety window and \
                     paper.failure_policy.reorg_too_deep = exit"
                ));
                break;
            }
            // Roll the replay cursor back so the replacement blocks are processed
            // instead of being skipped because their heights were already seen.
            last_block = last_block.min(rewind_to);
            ctx.progress.log(&format!(
                "Canonical reorg detected at block {current_tip}; rewinding replay to {rewind_to}, invalidating staged state and rediscovering the head"
            ));
        }

        if let Err(error) = ctx.refresh_discovery(current_tip).await {
            tracing::warn!("continuous discovery tick failed; cursor remains retryable: {error:#}");
            ctx.progress
                .log(&format!("Continuous discovery deferred: {error:#}"));
        }
        if let Err(error) = ctx
            .refresh_registry(current_tip.saturating_sub(1), reorg_rewind.is_some())
            .await
        {
            tracing::warn!(
                "registry refresh failed; keeping last good manager generation: {error:#}"
            );
            ctx.progress.log(&format!(
                "Registry refresh deferred; keeping last good pool generation: {error:#}"
            ));
        }

        if current_tip <= last_block {
            continue;
        }

        process_pass(
            ctx,
            &mut last_block,
            &mut stats,
            current_tip,
            &run_id,
            max_consecutive_failures,
        )
        .await?;
    }

    progress.log("");
    progress.log("Session summary:");
    progress.log(&format!("  Blocks processed: {}", stats.blocks_processed));
    progress.log(&format!("  Txs scanned:      {}", stats.total_txs_scanned));
    progress.log(&format!("    DEX txs:        {}", stats.total_dex_txs));
    if stats.total_pending_txs > 0 {
        progress.log(&format!("    Pending txs:    {}", stats.total_pending_txs));
    }
    progress.log(&format!(
        "  Opportunities:    {}",
        stats.total_opportunities
    ));

    // Snapshot the carried ledger. `update_ledger` already folded every pass
    // (including passes that found nothing) into `ledger_state`; this last call
    // just returns the accumulated snapshot written at session end.
    let ledger = ctx.update_ledger(&[]).await?;
    progress.log(&render_ledger_summary_with_gate(
        &ledger,
        ctx.native_usd,
        Some(&ctx.gate_stats),
    ));
    let session_id = match ctx.persist_ledger_session(&ledger) {
        Ok(id) => id,
        Err(e) => {
            tracing::warn!("paper-session persist failed: {e}");
            ctx.session_id.clone()
        }
    };
    progress.log(&format!("  Ledger session:   {session_id}"));
    progress.log("");

    Ok(LiveLoopOutcome {
        block_stats: stats.block_stats,
        session_id,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// M-03: the risk flag must follow the price source, not the gas numbers.
    #[test]
    fn block_native_quote_detects_material_drift() {
        assert!(!native_quote_is_stale(None, 42.0));
        assert!(!native_quote_is_stale(Some(40.0), 40.5));
        assert!(native_quote_is_stale(Some(40.0), 42.1));
        assert!(native_quote_is_stale(Some(40.0), 37.9));
    }

    #[test]
    fn scanned_span_does_not_include_a_tip_that_was_only_observed() {
        // Setup saw an earlier tip. One-shot then scanned only the block that
        // was current when fetch started. The gap in between was not scanned,
        // so it must not show up as the session range.
        let span = widen_span(None, 96_596_041, 96_596_041);
        assert_eq!(span, (96_596_041, 96_596_041));
        let span = widen_span(Some(span), 96_596_042, 96_596_045);
        assert_eq!(span, (96_596_041, 96_596_045));
    }

    fn opts() -> LiveOpts {
        LiveOpts::default()
    }

    #[test]
    fn registry_refresh_retries_an_outstanding_reorg() {
        assert!(!registry_refresh_needed(7, 7, false));
        assert!(registry_refresh_needed(8, 7, false));
        // A reorg refresh that failed or timed out must run again even though
        // discovery wrote nothing new.
        assert!(registry_refresh_needed(7, 7, true));
    }

    #[test]
    fn config_defaults_apply_when_no_overrides() {
        let config = Config::default();
        let policy = resolve_ledger_policy(&config, &opts(), None).unwrap();
        assert_eq!(
            policy.starting_gas_wei,
            config.paper.starting_gas_wei_u128().unwrap()
        );
        assert_eq!(policy.reserve_wei, 0);
        assert_eq!(policy.max_fills_per_block, HARD_MAX_FILLS_PER_BLOCK);
    }

    #[test]
    fn wei_balance_overrides_config_exactly() {
        let config = Config::default();
        let o = LiveOpts {
            initial_balance_wei: Some(42),
            ..Default::default()
        };
        // No price needed — wei is the exact primitive.
        let policy = resolve_ledger_policy(&config, &o, None).unwrap();
        assert_eq!(policy.starting_gas_wei, 42);
    }

    #[test]
    fn usd_balance_converts_via_price() {
        let config = Config::default();
        let o = LiveOpts {
            initial_balance_usd: Some(10.0),
            ..Default::default()
        };
        let policy = resolve_ledger_policy(&config, &o, Some(2.0)).unwrap();
        assert_eq!(policy.starting_gas_wei, 5 * 10u128.pow(18));
    }

    #[test]
    fn both_balance_forms_is_an_error() {
        let config = Config::default();
        let o = LiveOpts {
            initial_balance_wei: Some(1),
            initial_balance_usd: Some(10.0),
            ..Default::default()
        };
        let err = resolve_ledger_policy(&config, &o, Some(1.0)).unwrap_err();
        assert!(err.to_string().contains("mutually exclusive"));
    }

    #[test]
    fn usd_balance_without_price_is_a_hard_error() {
        let config = Config::default();
        let o = LiveOpts {
            initial_balance_usd: Some(10.0),
            ..Default::default()
        };
        let err = resolve_ledger_policy(&config, &o, None).unwrap_err();
        let msg = err.to_string();
        // Must point at both escapes, not silently substitute a wallet.
        assert!(msg.contains("--native-usd"), "msg was: {msg}");
        assert!(msg.contains("--initial-balance"), "msg was: {msg}");
    }

    #[test]
    fn non_positive_usd_balance_rejected() {
        let config = Config::default();
        for bad in [0.0, -1.0, f64::NAN] {
            let o = LiveOpts {
                initial_balance_usd: Some(bad),
                ..Default::default()
            };
            assert!(resolve_ledger_policy(&config, &o, Some(1.0)).is_err());
        }
    }

    #[test]
    fn reserve_above_wallet_rejected() {
        let config = Config::default();
        let o = LiveOpts {
            initial_balance_wei: Some(100),
            reserve_wei: Some(101),
            ..Default::default()
        };
        let err = resolve_ledger_policy(&config, &o, None).unwrap_err();
        assert!(err.to_string().contains("exceeds the starting wallet"));
    }

    #[test]
    fn max_fills_clamped_to_hard_cap() {
        let config = Config::default();
        let o = LiveOpts {
            max_fills_per_block: Some(9999),
            ..Default::default()
        };
        let policy = resolve_ledger_policy(&config, &o, None).unwrap();
        assert_eq!(policy.max_fills_per_block, HARD_MAX_FILLS_PER_BLOCK);

        // 0 would otherwise mean "unlimited"; clamp keeps it at least 1.
        let o = LiveOpts {
            max_fills_per_block: Some(0),
            ..Default::default()
        };
        let policy = resolve_ledger_policy(&config, &o, None).unwrap();
        assert_eq!(policy.max_fills_per_block, 1);
    }

    #[test]
    fn zero_wei_balance_is_allowed() {
        let config = Config::default();
        let o = LiveOpts {
            initial_balance_wei: Some(0),
            ..Default::default()
        };
        let policy = resolve_ledger_policy(&config, &o, None).unwrap();
        assert_eq!(policy.starting_gas_wei, 0);
    }

    fn opp(block: u64, tx: usize, profit: u128, gas: u128) -> MevOpportunity {
        use alloy::primitives::U256;
        let mut o = MevOpportunity::new(
            block,
            tx,
            crate::types::Strategy::TwoHopArb,
            Address::repeat_byte((tx + 1) as u8),
            0,
        );
        o.pool_b = Address::repeat_byte((tx + 50) as u8);
        o.expected_profit = U256::from(profit);
        o.gas_cost_wei = gas;
        o.canonical_id = Some(format!("c|{block}|{tx}"));
        o
    }

    /// The loop appends each pass's opportunities and recomputes from scratch.
    /// Guards that the session list actually accumulates — a non-accumulating
    /// list would silently report only the final pass's P&L.
    #[test]
    fn session_ledger_accumulates_across_passes() {
        let policy = LedgerPolicy {
            starting_gas_wei: 1_000_000,
            reserve_wei: 0,
            max_fills_per_block: HARD_MAX_FILLS_PER_BLOCK,
        };
        let mut session: Vec<MevOpportunity> = Vec::new();

        session.extend([opp(10, 0, 500, 100)]);
        let after_first = policy.apply(&session);
        assert_eq!(after_first.fills_count(), 1);
        assert_eq!(after_first.net_profit_wei, 400);

        session.extend([opp(11, 0, 700, 100)]);
        let after_second = policy.apply(&session);
        assert_eq!(after_second.fills_count(), 2);
        assert_eq!(after_second.net_profit_wei, 1000);
        assert_eq!(after_second.ending_gas_wei, 1_001_000);
    }

    /// `apply` groups by `block_number` itself, so passing a pass's opps again
    /// after they are already in the session list must not double-count.
    #[test]
    fn recompute_over_full_list_is_stable() {
        let policy = LedgerPolicy {
            starting_gas_wei: 1_000_000,
            reserve_wei: 0,
            max_fills_per_block: HARD_MAX_FILLS_PER_BLOCK,
        };
        let opps = vec![opp(10, 0, 500, 100), opp(11, 0, 700, 100)];
        let once = policy.apply(&opps);
        let twice = policy.apply(&opps);
        assert_eq!(once.net_profit_wei, twice.net_profit_wei);
        assert_eq!(once.fills_count(), twice.fills_count());
    }

    #[test]
    fn ledger_summary_reports_net_and_drawdown() {
        let policy = LedgerPolicy {
            starting_gas_wei: 1_000_000,
            reserve_wei: 0,
            max_fills_per_block: HARD_MAX_FILLS_PER_BLOCK,
        };
        let ledger = policy.apply(&[opp(10, 0, 500, 100)]);
        let text = render_ledger_summary(&ledger, None);
        assert!(text.contains("400 wei"), "text was: {text}");
        assert!(text.contains("1 fill(s)"));
        assert!(
            text.contains("  decisions: 1 bid | 0 observe | 0 drop"),
            "text was: {text}"
        );
    }

    #[test]
    fn ledger_summary_reports_non_default_sizing_method() {
        let policy = LedgerPolicy {
            starting_gas_wei: 1_000_000,
            reserve_wei: 0,
            max_fills_per_block: HARD_MAX_FILLS_PER_BLOCK,
        };
        let mut o = opp(10, 0, 500, 100);
        o.sizing_evidence = Some(SizingEvidence::GridBounded { steps: 9 }.db_label());
        let ledger = policy.apply(&[o]);
        let text = render_ledger_summary(&ledger, None);
        assert!(
            text.contains("  sizing: grid_bounded:9=1 fill(s) by method"),
            "text was: {text}"
        );
        // Default detector-quote sessions never add the line.
        let plain = policy.apply(&[opp(11, 0, 500, 100)]);
        assert!(!render_ledger_summary(&plain, None).contains("  sizing:"));
    }

    #[test]
    fn ledger_summary_adds_usd_when_price_known() {
        let policy = LedgerPolicy {
            starting_gas_wei: 10 * 10u128.pow(18),
            reserve_wei: 0,
            max_fills_per_block: HARD_MAX_FILLS_PER_BLOCK,
        };
        let ledger = policy.apply(&[opp(10, 0, 2 * 10u128.pow(18), 0)]);
        let text = render_ledger_summary(&ledger, Some(2.0));
        assert!(text.contains('$'), "text was: {text}");
        assert!(text.contains("4.0000"), "text was: {text}");
    }

    /// Every runnable strategy is native-eligible today, so `apply` cannot
    /// produce `NotNativeUnit` on its own. Build the skip directly to keep the
    /// rendering pinned for when a non-native strategy returns.
    #[test]
    fn summary_labels_not_native_unit_skips() {
        use crate::paper::PaperSkip;
        let ledger = LedgerResult {
            starting_gas_wei: 1_000_000,
            ending_gas_wei: 1_000_000,
            reserve_wei: 0,
            max_drawdown_wei: 0,
            fills: Vec::new(),
            skips: vec![PaperSkip {
                block_number: 10,
                tx_index: Some(0),
                canonical_id: None,
                strategy: "legacy".into(),
                reason: FillSkipReason::NotNativeUnit,
            }],
            gross_wei: 0,
            gas_wei: 0,
            net_profit_wei: 0,
            best_net_wei: 0,
            start_block: Some(10),
            end_block: Some(10),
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
        };
        let text = render_ledger_summary(&ledger, None);
        assert!(
            text.contains("not_native_unit"),
            "expected an explicit note, got: {text}"
        );
    }

    #[test]
    fn summary_prints_state_vs_exec_recon() {
        let policy = LedgerPolicy {
            starting_gas_wei: 1_000_000,
            reserve_wei: 0,
            max_fills_per_block: HARD_MAX_FILLS_PER_BLOCK,
        };
        let mut ledger = policy.apply(&[]);
        ledger.exec_mode = "revm".into();
        ledger.recon_pass = Some(2);
        ledger.recon_fail = Some(1);
        ledger.recon_unverifiable = Some(3);
        let text = render_ledger_summary(&ledger, None);
        assert!(
            text.contains("recon: state vs exec 2 pass / 1 fail / 3 unverifiable"),
            "text was: {text}"
        );
    }

    // ── per-strategy attribution ────────────────────────────────────────────

    fn strat_opp(
        block: u64,
        tx: usize,
        strategy: crate::types::Strategy,
        profit: u128,
        gas: u128,
    ) -> MevOpportunity {
        use alloy::primitives::U256;
        let mut o =
            MevOpportunity::new(block, tx, strategy, Address::repeat_byte((tx + 1) as u8), 0);
        o.pool_b = Address::repeat_byte((tx + 50) as u8);
        o.expected_profit = U256::from(profit);
        o.gas_cost_wei = gas;
        o.canonical_id = Some(format!("c|{block}|{tx}|{strategy}"));
        o
    }

    #[test]
    fn by_strategy_breaks_down_by_strategy() {
        use crate::types::Strategy;
        let policy = LedgerPolicy {
            starting_gas_wei: 100 * 10u128.pow(18),
            reserve_wei: 0,
            max_fills_per_block: HARD_MAX_FILLS_PER_BLOCK,
        };
        let ledger = policy.apply(&[
            strat_opp(
                10,
                0,
                Strategy::TwoHopArb,
                3 * 10u128.pow(18),
                10u128.pow(17),
            ),
            strat_opp(10, 1, Strategy::TwoHopArb, 10u128.pow(18), 10u128.pow(17)),
            strat_opp(11, 0, Strategy::Jit, 5 * 10u128.pow(18), 10u128.pow(17)),
        ]);
        let text = render_ledger_summary(&ledger, None);
        assert!(text.contains("by strategy"), "text was: {text}");
        // `aggregate_fills` reports short display names via `ui_strategy_name`.
        assert!(text.contains("arb"), "text was: {text}");
        assert!(text.contains("jit"), "text was: {text}");
        // TwoHopArb filed twice; Jit once. Singular/plural follows the count.
        assert!(text.contains("2 fills"), "text was: {text}");
        assert!(text.contains("1 fill "), "text was: {text}");
    }

    /// The per-strategy rows must add up to the headline net. Without this a
    /// change to either renderer could silently disagree with the other.
    #[test]
    fn by_strategy_rows_sum_to_headline_net() {
        use crate::types::Strategy;
        let policy = LedgerPolicy {
            starting_gas_wei: 100 * 10u128.pow(18),
            reserve_wei: 0,
            max_fills_per_block: HARD_MAX_FILLS_PER_BLOCK,
        };
        let ledger = policy.apply(&[
            strat_opp(
                10,
                0,
                Strategy::TwoHopArb,
                3 * 10u128.pow(18),
                10u128.pow(17),
            ),
            strat_opp(11, 0, Strategy::Jit, 5 * 10u128.pow(18), 10u128.pow(17)),
            strat_opp(12, 0, Strategy::MultiHopArb, 10u128.pow(17), 10u128.pow(17)),
        ]);
        let agg = aggregate_fills(&ledger.fills, 0.0);
        let summed: i128 = agg.by_strategy.values().map(|m| m.net_profit_wei).sum();
        assert_eq!(
            summed, ledger.net_profit_wei,
            "per-strategy net must equal the ledger headline"
        );
        // Every fill must be attributed to exactly one strategy bucket.
        let counted: usize = agg.by_strategy.values().map(|m| m.count).sum();
        assert_eq!(counted, ledger.fills_count());
    }

    /// Gas exceeding profit means the candidate is never filled — it is skipped as
    /// `NonPositiveNet`. So every row in the breakdown is positive by
    /// construction, and a gas-heavy opportunity must not appear as a losing row.
    #[test]
    fn gas_heavy_candidates_are_skipped_not_filled() {
        use crate::types::Strategy;
        let policy = LedgerPolicy {
            starting_gas_wei: 100 * 10u128.pow(18),
            reserve_wei: 0,
            max_fills_per_block: HARD_MAX_FILLS_PER_BLOCK,
        };
        let ledger = policy.apply(&[strat_opp(
            10,
            0,
            Strategy::MultiHopArb,
            10u128.pow(17),
            5 * 10u128.pow(17),
        )]);
        assert_eq!(ledger.fills.len(), 0, "net <= 0 must not be filled");
        assert_eq!(ledger.skips[0].reason, FillSkipReason::NonPositiveNet);
        assert_eq!(
            render_by_strategy(&ledger.fills, None),
            "",
            "no fills ⇒ no breakdown rows"
        );
    }

    /// USD columns must appear only when a price is known, never guessed.
    #[test]
    fn by_strategy_usd_requires_price() {
        use crate::types::Strategy;
        let policy = LedgerPolicy {
            starting_gas_wei: 100 * 10u128.pow(18),
            reserve_wei: 0,
            max_fills_per_block: HARD_MAX_FILLS_PER_BLOCK,
        };
        let ledger = policy.apply(&[strat_opp(
            10,
            0,
            Strategy::TwoHopArb,
            3 * 10u128.pow(18),
            10u128.pow(17),
        )]);
        assert!(
            !render_by_strategy(&ledger.fills, None).contains('$'),
            "no price ⇒ no USD column"
        );
        assert!(
            render_by_strategy(&ledger.fills, Some(2.0)).contains('$'),
            "known price ⇒ USD column"
        );
    }

    /// Rows are ordered by absolute net so the dominant strategy leads, not
    /// hash-map iteration order.
    #[test]
    fn by_strategy_orders_by_absolute_net() {
        use crate::types::Strategy;
        let policy = LedgerPolicy {
            starting_gas_wei: 100 * 10u128.pow(18),
            reserve_wei: 0,
            max_fills_per_block: HARD_MAX_FILLS_PER_BLOCK,
        };
        let ledger = policy.apply(&[
            strat_opp(10, 0, Strategy::Jit, 10u128.pow(18), 0),
            strat_opp(11, 0, Strategy::TwoHopArb, 90 * 10u128.pow(17), 0),
        ]);
        let text = render_by_strategy(&ledger.fills, None);
        let arb = text.find("arb").expect("arb row");
        let jit = text.find("jit").expect("jit row");
        assert!(arb < jit, "largest |net| must come first:\n{text}");
    }

    #[test]
    fn by_strategy_is_empty_without_fills() {
        assert_eq!(render_by_strategy(&[], None), "");
    }

    // ── WP4 live gate ────────────────────────────────────────────────────────

    fn gate_opp(tx: usize, timestamp: u64) -> MevOpportunity {
        let mut o = MevOpportunity::new(
            10,
            tx,
            crate::types::Strategy::TwoHopArb,
            Address::repeat_byte((tx + 1) as u8),
            timestamp,
        );
        o.expected_profit = U256::from(100u64);
        o.gas_cost_wei = 10;
        o
    }

    /// An expired quote must never reach `persist_results` / `update_ledger`:
    /// only the fresh candidate survives, with an explicit reject reason.
    #[test]
    fn live_gate_rejects_expired_drift_and_risky_before_ledger() {
        let gate = LiveGateConfig {
            max_quote_age_ms: Some(1_000),
            require_risk_clear: true,
            ..Default::default()
        };
        let now_ms = 5_000;
        let mut expired = gate_opp(0, 5);
        expired.quote_expires_at = Some(now_ms - 1);
        let mut drift = gate_opp(1, 5);
        drift.risk_flags.push("quote_drift".into());
        let mut risky = gate_opp(2, 5);
        risky.risk_flags.push("funding_reentrancy".into());
        let old = gate_opp(3, 1); // 4000 ms old
        let mut fresh = gate_opp(4, 5);
        fresh.quote_expires_at = Some(now_ms + 1_000);

        let (kept, gated) =
            split_by_quote_freshness(vec![expired, drift, risky, old, fresh], now_ms, &gate);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].tx_index, 4);
        let reasons: Vec<_> = gated.iter().map(|(_, reason)| (*reason).as_str()).collect();
        assert_eq!(
            reasons,
            vec![
                "quote_expired",
                "quote_drift",
                "risk_flag_blocked",
                "quote_drift"
            ]
        );
        // The reject carries the same quote context for `rejected_candidates`.
        let reject = crate::explorer::RejectedCandidate::from_opportunity(
            &gated[0].0,
            10,
            gated[0].1,
            None,
            now_ms / 1000,
        );
        assert_eq!(reject.reject_reason, "quote_expired");
        assert_eq!(reject.tx_index, Some(0));
    }

    #[test]
    fn resolve_gate_config_applies_cli_overrides() {
        let mut config = Config::default();
        config.live.max_quote_age_ms = Some(100);
        config.live.pending_backrun_min_wei = Some("500".into());
        let o = LiveOpts {
            max_quote_age_ms: Some(200),
            require_risk_clear: true,
            pending_backrun: true,
            ..Default::default()
        };
        let gate = resolve_gate_config(&config, &o).unwrap();
        assert_eq!(gate.max_quote_age_ms, Some(200));
        assert!(gate.require_risk_clear);
        assert!(gate.pending_backrun);
        assert_eq!(gate.pending_swap_min_wei, 500);
        assert!(gate.pending_quote_ttl_ms > 0);
    }

    #[test]
    fn session_metrics_use_quote_and_gas_bases() {
        let policy = LedgerPolicy {
            starting_gas_wei: 10_000,
            reserve_wei: 0,
            max_fills_per_block: HARD_MAX_FILLS_PER_BLOCK,
        };
        let mut ledger = policy.apply(&[]);
        ledger.gas_wei = 1_000;
        ledger.funding_fee_wei = 100;
        ledger.revert_gas_wei = 50;
        let gate = LiveGateStats {
            quote_gate_attempts: 10,
            expired: 2,
            drift: 1,
            risk_blocked: 1,
            competition_loss_wei: 75,
            funding_source: None,
        };
        let m = session_metrics(&ledger, &gate);
        assert_eq!(m.quote_gate_attempts, 10);
        assert_eq!(m.quote_drift_fails, 1);
        assert_eq!(m.quote_expiry_fails, 2);
        assert!((m.quote_drift_failure_rate - 0.1).abs() < 1e-9);
        assert!((m.quote_expiry_failure_rate - 0.2).abs() < 1e-9);
        assert!((m.same_block_competition_loss_rate - 0.075).abs() < 1e-9);
        assert!((m.funding_fee_share_of_gas - 0.1).abs() < 1e-9);
        assert!((m.revert_gas_share - 50.0 / 1_050.0).abs() < 1e-9);
    }

    /// M-09: exactly three new lines, without rebuilding the existing
    /// `exec:` / `recon:` / `caps:` / `blocks:` lines.
    #[test]
    fn ledger_summary_has_three_new_live_lines() {
        let policy = LedgerPolicy {
            starting_gas_wei: 1_000_000,
            reserve_wei: 0,
            max_fills_per_block: HARD_MAX_FILLS_PER_BLOCK,
        };
        let ledger = policy.apply(&[]);
        let gate = LiveGateStats {
            quote_gate_attempts: 10,
            expired: 2,
            drift: 1,
            risk_blocked: 3,
            competition_loss_wei: 77,
            funding_source: Some("aave_v3".into()),
        };
        let text = render_ledger_summary_with_gate(&ledger, Some(2.0), Some(&gate));
        assert!(text.contains("  funding: aave_v3 | fee 0 wei"), "{text}");
        assert!(
            text.contains("  quotes: 2 expired / 1 drift | 3 risk-blocked (not in ledger)"),
            "{text}"
        );
        assert!(text.contains("  competition: est. 77 wei"), "{text}");
        assert!(
            text.contains("  metrics: drift 10.00% | expiry 20.00%"),
            "{text}"
        );
        assert_eq!(text.matches("  exec:").count(), 0);
        assert_eq!(text.matches("  recon:").count(), 0);
        assert_eq!(text.matches("  caps:").count(), 0);
        assert_eq!(text.matches("  blocks:").count(), 0);
        // The legacy public entry point must stay unchanged for existing callers.
        assert!(!render_ledger_summary(&ledger, None).contains("  quotes:"));
    }

    #[test]
    fn ledger_summary_reports_auction_line_when_bid_active() {
        let policy = LedgerPolicy {
            starting_gas_wei: 1_000_000,
            reserve_wei: 0,
            max_fills_per_block: HARD_MAX_FILLS_PER_BLOCK,
        };
        let bid = BidPolicy {
            model: crate::paper::inclusion::CompetitionModel::AlwaysWin,
            bid_share: 0.5,
            min_profit_wei: 0,
            seed: 0,
        };
        let mut state = PaperLedgerState::new(policy).with_bid(bid);
        // gross 1_000, gas 100, net 900; bid = 50% of gross = 500.
        let ledger = state.ingest_assumed(&[opp(10, 0, 1_000, 100)]);
        let text = render_ledger_summary_with_gate(&ledger, None, None);
        assert!(
            text.contains("  auction: 1 won | 0 outbid | 0 unprofitable | 500 wei bid paid"),
            "{text}"
        );
        // Default (off) sessions never print the auction line.
        let legacy = PaperLedgerState::new(policy).ingest_assumed(&[opp(10, 0, 1_000, 100)]);
        assert!(!render_ledger_summary_with_gate(&legacy, None, None).contains("  auction:"));
    }

    // ── Incremental registry refresh acceptance tests ─────────────────────

    use crate::cache::{
        CapabilityEvidence, CapabilityState, MetricEvidence, QuoteProbe, ValidationEvidence,
        ValidationState,
    };
    use crate::dex_type::DexType;
    use crate::pool::discovery::DiscoveredPool;
    use alloy::primitives::address;

    const RT0: Address = address!("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
    const RT1: Address = address!("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb");

    fn refresh_pool(addr: Address) -> DiscoveredPool {
        DiscoveredPool::new(addr, RT0, RT1, 30, DexType::UniswapV2, 100)
    }

    /// Mock RPC answering the V2 identity/state reads used by pool init.
    async fn refresh_mock_rpc() -> (wiremock::MockServer, RpcClient) {
        use serde_json::{json, Value};
        use wiremock::matchers::method;
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let word = |addr: Address| {
            let mut w = [0u8; 32];
            w[12..].copy_from_slice(addr.as_slice());
            format!("0x{}", alloy::primitives::hex::encode(w))
        };
        let reserves = {
            let mut data = Vec::new();
            for value in [1_000_000_000_000u128, 2_000_000_000_000u128, 1u128] {
                data.extend_from_slice(&U256::from(value).to_be_bytes::<32>());
            }
            format!("0x{}", alloy::primitives::hex::encode(data))
        };
        let (word_t0, word_t1) = (word(RT0), word(RT1));
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(move |request: &wiremock::Request| {
                let call: Value = serde_json::from_slice(&request.body).unwrap();
                let id = call["id"].clone();
                let result = match call["method"].as_str().unwrap_or("") {
                    "eth_getCode" => json!("0x6080604052"),
                    "eth_blockNumber" => json!("0x1f4"),
                    "eth_call" => {
                        let data = call["params"][0]["input"].as_str().unwrap_or("");
                        if data.starts_with("0x0dfe1681") {
                            json!(word_t0)
                        } else if data.starts_with("0xd21220a7") {
                            json!(word_t1)
                        } else if data.starts_with("0x0902f1ac") {
                            json!(reserves)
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

    fn temp_refresh_db(tag: &str) -> std::path::PathBuf {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "mev_scout_live_refresh_{tag}_{}_{nonce}.sqlite",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        path
    }

    /// Seed one execution-ready V2 pool with a fresh probe and admission.
    fn seed_ready_pool(store: &SqliteStore, addr: Address) -> PoolKey {
        let pool = refresh_pool(addr);
        store
            .record_discovered_pool(&pool, "test", "unit", "onchain", Some(500))
            .unwrap();
        let key = PoolKey::from_pool_info(store.chain_id(), &pool.clone().into());
        let obs = store.latest_observation_id(&key).unwrap().unwrap();
        let caps: Vec<CapabilityEvidence> =
            ["state_init", "quote_math", "swap_replay", "execution"]
                .into_iter()
                .map(|capability| CapabilityEvidence {
                    pool_key: key.clone(),
                    capability,
                    scope: "amm_v2",
                    state: CapabilityState::Verified,
                    evidence_observation_id: Some(obs),
                    block_number: Some(500),
                    reason: None,
                })
                .collect();
        store
            .record_validation_evidence(&ValidationEvidence {
                pool_key: key.clone(),
                state: ValidationState::Verified,
                reason: Some("refresh test".to_string()),
                observation_id: Some(obs),
                block_number: Some(500),
                block_hash: Some("0xabc".to_string()),
                capabilities: caps,
                metrics: vec![MetricEvidence {
                    observation_id: obs,
                    metric: "reserve0",
                    value: Some(1.0),
                    value_text: Some("1".to_string()),
                    block_number: Some(500),
                    source: "onchain",
                    provenance: Some("getReserves()".to_string()),
                }],
            })
            .unwrap();
        store
            .record_quote_probe(&QuoteProbe {
                pool_key: key.clone(),
                scope: "amm_v2".to_string(),
                direction: "token0->token1".to_string(),
                amount_in: "1000".to_string(),
                amount_out: "990".to_string(),
                slippage_bps: 0,
                block_number: 500,
                block_hash: Some("0xdef".to_string()),
                capability: "quote_math".to_string(),
            })
            .unwrap();
        store.refresh_quote_probe_freshness(500, 0).unwrap();
        store.admit_execution_scopes(0).unwrap();
        key
    }

    fn fingerprints(scopes: &[ReadinessScope]) -> HashMap<PoolKey, (u64, i64)> {
        let mut applied = HashMap::new();
        for scope in scopes {
            applied
                .entry(scope.pool_key.clone())
                .or_insert((scope.status_revision, scope.probe_id));
        }
        applied
    }

    async fn initialized_manager(
        store: &SqliteStore,
        rpc: &RpcClient,
        scopes: &[ReadinessScope],
    ) -> PoolManager {
        let mut manager = PoolManager::new().with_chain_id(43114);
        BacktestRunner::init_pools_from_scopes(&mut manager, rpc, 500, store, scopes).await;
        manager
    }

    #[tokio::test]
    async fn unchanged_scopes_refresh_without_any_rpc() {
        let path = temp_refresh_db("unchanged");
        let store = SqliteStore::open_with_chain_id(&path, 43114).unwrap();
        seed_ready_pool(&store, address!("1111111111111111111111111111111111111111"));
        seed_ready_pool(&store, address!("2222222222222222222222222222222222222222"));
        let scopes = store.execution_ready_scopes().unwrap();
        assert_eq!(scopes.len(), 2);

        let (_server, rpc) = refresh_mock_rpc().await;
        let current = initialized_manager(&store, &rpc, &scopes).await;
        assert_eq!(current.pool_count(), 2);
        let applied = fingerprints(&scopes);

        let before = rpc.metrics_snapshot().requests;
        let staged =
            stage_incremental_refresh(&current, &applied, &scopes, &rpc, 500, &store).await;
        let rpc_used = rpc.metrics_snapshot().requests.saturating_sub(before);
        assert_eq!(rpc_used, 0, "unchanged pools must not be re-fetched");
        assert_eq!(staged.carried, 2);
        assert_eq!(staged.reinitialized, 0);
        assert_eq!(staged.manager.pool_count(), 2);
        assert_eq!(staged.manager.initialized_count(), 2);
        assert_eq!(staged.applied, applied);
    }

    #[tokio::test]
    async fn refresh_applies_add_update_remove_incrementally() {
        let path = temp_refresh_db("incremental");
        let store = SqliteStore::open_with_chain_id(&path, 43114).unwrap();
        let addr_a = address!("1111111111111111111111111111111111111111");
        let addr_b = address!("2222222222222222222222222222222222222222");
        let addr_c = address!("3333333333333333333333333333333333333333");
        let key_a = seed_ready_pool(&store, addr_a);
        let key_b = seed_ready_pool(&store, addr_b);
        let scopes = store.execution_ready_scopes().unwrap();

        let (_server, rpc) = refresh_mock_rpc().await;
        let current = initialized_manager(&store, &rpc, &scopes).await;
        let applied = fingerprints(&scopes);

        // Update A: new evidence advances its status revision and a new probe
        // replaces the old fingerprint.
        let obs = store.latest_observation_id(&key_a).unwrap().unwrap();
        store
            .record_validation_evidence(&ValidationEvidence {
                pool_key: key_a.clone(),
                state: ValidationState::Verified,
                reason: Some("updated reserves".to_string()),
                observation_id: Some(obs),
                block_number: Some(500),
                block_hash: Some("0xabc".to_string()),
                capabilities: Vec::new(),
                metrics: vec![MetricEvidence {
                    observation_id: obs,
                    metric: "reserve0",
                    value: Some(2.0),
                    value_text: Some("2".to_string()),
                    block_number: Some(500),
                    source: "onchain",
                    provenance: Some("getReserves()".to_string()),
                }],
            })
            .unwrap();
        store
            .record_quote_probe(&QuoteProbe {
                pool_key: key_a.clone(),
                scope: "amm_v2".to_string(),
                direction: "token0->token1".to_string(),
                amount_in: "2000".to_string(),
                amount_out: "1980".to_string(),
                slippage_bps: 0,
                block_number: 500,
                block_hash: Some("0xdef".to_string()),
                capability: "quote_math".to_string(),
            })
            .unwrap();
        // Remove B: a rejected validation suspends its readiness/admission.
        let obs_b = store.latest_observation_id(&key_b).unwrap().unwrap();
        store
            .record_validation_evidence(&ValidationEvidence {
                pool_key: key_b.clone(),
                state: ValidationState::Rejected,
                reason: Some("drained".to_string()),
                observation_id: Some(obs_b),
                block_number: Some(500),
                block_hash: None,
                capabilities: Vec::new(),
                metrics: Vec::new(),
            })
            .unwrap();
        // Add C.
        let key_c = seed_ready_pool(&store, addr_c);
        store.refresh_quote_probe_freshness(500, 0).unwrap();
        store.admit_execution_scopes(0).unwrap();

        let scopes2 = store.execution_ready_scopes().unwrap();
        let keys: Vec<PoolKey> = scopes2.iter().map(|s| s.pool_key.clone()).collect();
        assert!(keys.contains(&key_a));
        assert!(keys.contains(&key_c));
        assert!(
            !keys.contains(&key_b),
            "rejected pool leaves execution-ready"
        );

        let staged =
            stage_incremental_refresh(&current, &applied, &scopes2, &rpc, 500, &store).await;
        assert_eq!(staged.carried, 0, "A changed and C is new");
        assert_eq!(staged.reinitialized, 2);
        assert_eq!(staged.manager.pool_count(), 2);
        assert!(staged.manager.pool_address(&key_a).is_some());
        assert!(staged.manager.pool_address(&key_c).is_some());
        assert!(staged.manager.pool_address(&key_b).is_none(), "B removed");

        // A second refresh with the updated fingerprints is again RPC-free.
        let before = rpc.metrics_snapshot().requests;
        let again = stage_incremental_refresh(
            &staged.manager,
            &staged.applied,
            &scopes2,
            &rpc,
            500,
            &store,
        )
        .await;
        assert_eq!(rpc.metrics_snapshot().requests.saturating_sub(before), 0);
        assert_eq!(again.carried, 2);
        assert_eq!(again.reinitialized, 0);
    }

    #[tokio::test]
    async fn restart_with_empty_applied_state_reinitializes_every_scope() {
        let path = temp_refresh_db("restart");
        let store = SqliteStore::open_with_chain_id(&path, 43114).unwrap();
        seed_ready_pool(&store, address!("1111111111111111111111111111111111111111"));
        seed_ready_pool(&store, address!("2222222222222222222222222222222222222222"));
        let scopes = store.execution_ready_scopes().unwrap();

        let (_server, rpc) = refresh_mock_rpc().await;
        let current = initialized_manager(&store, &rpc, &scopes).await;

        // Restart/cursor gap: no applied fingerprints survive, so every
        // selected scope is conservatively reinitialized from chain.
        let staged =
            stage_incremental_refresh(&current, &HashMap::new(), &scopes, &rpc, 500, &store).await;
        assert_eq!(staged.carried, 0);
        assert_eq!(staged.reinitialized, 2);
        assert_eq!(staged.manager.pool_count(), 2);
        assert_eq!(staged.applied, fingerprints(&scopes));
    }

    #[tokio::test]
    async fn pending_init_budget_defers_before_rpc_and_retries_next_refresh() {
        let path = temp_refresh_db("pending-budget");
        let store = SqliteStore::open_with_chain_id(&path, 43114).unwrap();
        let key_a = seed_ready_pool(&store, address!("1111111111111111111111111111111111111111"));
        let key_b = seed_ready_pool(&store, address!("2222222222222222222222222222222222222222"));
        let scopes = store.execution_ready_scopes().unwrap();
        assert_eq!(scopes.len(), 2);

        let (_server, rpc) = refresh_mock_rpc().await;
        let empty = PoolManager::new().with_chain_id(43114);
        let before = rpc.metrics_snapshot().requests;
        let staged = stage_incremental_refresh_with_budgets(
            &empty,
            &HashMap::new(),
            &scopes,
            &rpc,
            500,
            &store,
            1,
            0,
        )
        .await;
        let rpc_used = rpc.metrics_snapshot().requests.saturating_sub(before);

        assert_eq!(staged.reinitialized, 1);
        assert_eq!(staged.deferred.len(), 1);
        assert_eq!(staged.deferred[0].code, "max_pending_inits");
        assert!(rpc_used > 0, "the admitted scope still initializes");
        assert_eq!(staged.manager.pool_count(), 1);
        // The deferred scope must not be recorded as applied.
        assert_eq!(staged.applied.len(), 1);
        let deferred_key = &staged.deferred[0].pool_key;
        assert!(deferred_key == &key_a.to_string() || deferred_key == &key_b.to_string());
        assert!(
            !staged
                .applied
                .keys()
                .any(|key| key.to_string() == *deferred_key),
            "deferred scope must not be marked applied"
        );

        // Next refresh retries the deferred scope while carrying the admitted
        // pool without new RPC for that pool.
        let before = rpc.metrics_snapshot().requests;
        let retried = stage_incremental_refresh_with_budgets(
            &staged.manager,
            &staged.applied,
            &scopes,
            &rpc,
            500,
            &store,
            1,
            0,
        )
        .await;
        assert_eq!(retried.carried, 1);
        assert_eq!(retried.reinitialized, 1);
        assert!(retried.deferred.is_empty());
        assert_eq!(retried.manager.pool_count(), 2);
        let rpc_used = rpc.metrics_snapshot().requests.saturating_sub(before);
        assert!(rpc_used > 0, "the deferred scope is retried");
    }

    /// A changed scope that the pending-init budget defers leaves the current
    /// generation instead of trading on its previous state, and the durable
    /// deferral plus the missing fingerprint are what bring it back next time.
    #[tokio::test]
    async fn budgeted_refresh_drops_a_deferred_changed_scope_for_one_generation() {
        let path = temp_refresh_db("budget-eviction");
        let store = SqliteStore::open_with_chain_id(&path, 43114).unwrap();
        seed_ready_pool(&store, address!("1111111111111111111111111111111111111111"));
        seed_ready_pool(&store, address!("2222222222222222222222222222222222222222"));
        let scopes = store.execution_ready_scopes().unwrap();
        assert_eq!(scopes.len(), 2);

        let (_server, rpc) = refresh_mock_rpc().await;
        let current = initialized_manager(&store, &rpc, &scopes).await;
        assert_eq!(current.pool_count(), 2);

        // Both scopes changed; the budget admits one initialization.
        let staged = stage_incremental_refresh_with_budgets(
            &current,
            &HashMap::new(),
            &scopes,
            &rpc,
            500,
            &store,
            1,
            0,
        )
        .await;
        assert_eq!(staged.reinitialized, 1);
        assert_eq!(staged.deferred.len(), 1);
        assert_eq!(
            staged.manager.pool_count(),
            1,
            "the deferred changed scope must not stay initialized on its old state"
        );
        assert_eq!(staged.applied.len(), 1);

        // The next refresh carries the admitted pool and retries the deferred one.
        let retried = stage_incremental_refresh_with_budgets(
            &staged.manager,
            &staged.applied,
            &scopes,
            &rpc,
            500,
            &store,
            1,
            0,
        )
        .await;
        assert_eq!(retried.carried, 1);
        assert_eq!(retried.reinitialized, 1);
        assert!(retried.deferred.is_empty());
        assert_eq!(retried.manager.pool_count(), 2);
    }
}
