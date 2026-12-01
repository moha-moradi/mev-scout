use anyhow::Context;
use std::time::{Duration, Instant};

use crate::cli::LiveArgs;
use crate::display::{render_block_summary_table, render_results_table};
use crate::job_progress::JobProgress;
use mev_scout_core::cache::{SqliteStore, TokenCache};
use mev_scout_core::config::Config;
use mev_scout_core::jobs::{job_discover, job_live, DiscoverOpts, LiveOpts, LiveOutcome};

pub fn parse_duration_str(s: &str) -> anyhow::Result<Duration> {
    humantime::parse_duration(s)
        .with_context(|| format!("invalid --duration '{s}' (expected e.g. 90s, 15m, 1h)"))
}

pub fn deadline_from(
    loop_enabled: bool,
    duration: Option<&str>,
    now: Instant,
) -> anyhow::Result<Option<Instant>> {
    match duration {
        Some(d) => {
            if !loop_enabled {
                anyhow::bail!("--duration requires --loop");
            }
            Ok(Some(now + parse_duration_str(d)?))
        }
        None => Ok(None),
    }
}

/// Open the SQLite cache for the configured chain, or `None` when it cannot be
/// opened — a bootstrap is an optimization, so an unreadable cache must not
/// abort the run that was asked for.
fn open_cache(config: &Config) -> Option<SqliteStore> {
    let (chain, _) = mev_scout_core::config::validation::resolve_chain(config).ok()?;
    let path = config.effective_db_path(&chain);
    match SqliteStore::open_with_chain_id(&path, chain.chain_id()) {
        Ok(store) => Some(store),
        Err(e) => {
            tracing::warn!("bootstrap: cannot open cache {}: {e:#}", path);
            None
        }
    }
}

/// Populate the token cache from the bundled known-token list when it is empty.
/// Fully offline: `known_tokens.json` ships with the binary.
async fn bootstrap_tokens(config: &Config, cache: &SqliteStore, progress: &dyn JobProgress) {
    let persisted = match TokenCache::load(cache) {
        Ok(c) => c,
        Err(e) => {
            tracing::debug!("bootstrap: token cache load failed: {e:#}");
            return;
        }
    };
    if !persisted.is_empty() {
        return;
    }

    let chain = match mev_scout_core::config::validation::resolve_chain(config) {
        Ok((chain, _)) => chain,
        Err(e) => {
            tracing::debug!("bootstrap: chain resolution failed: {e:#}");
            return;
        }
    };

    let warmed = TokenCache::warm(chain.chain_id());
    match warmed.persist_all(cache) {
        Ok(saved) => progress.log(&format!(
            "Bootstrap: seeded {saved} token(s) from known list"
        )),
        Err(e) => tracing::warn!("bootstrap: token cache persist failed: {e:#}"),
    }
}

/// Run pool discovery before Live starts. A populated cache uses incremental
/// coverage; it never suppresses discovery or registry refresh.
async fn bootstrap_pools(config: &Config, cache: &SqliteStore, progress: &dyn JobProgress) {
    let populated = cache.pool_count().unwrap_or(0) > 0;
    let mut opts = DiscoverOpts::from_config(config);
    opts.incremental = populated;
    if populated {
        progress.log("Bootstrap: refreshing pool discovery from existing coverage...");
    } else {
        progress.log("Bootstrap: no pools cached, running pool discovery...");
    }
    // A fresh cache has nothing to resume from. The window is
    // `[discover].lookback_days` when set, otherwise the chain lookback.

    match job_discover(config, &opts, progress).await {
        Ok(outcome) => progress.log(&format!(
            "Bootstrap: cached {} pool(s)",
            cache.pool_count().unwrap_or(outcome.pools_found)
        )),
        // Discovery needs RPC and factory logs; if that fails, `live` will
        // report the same failure with more context.
        Err(e) => tracing::warn!("bootstrap: pool discovery failed: {e:#}"),
    }
}

/// Ensure the caches `live` depends on are populated. Failures are logged, not
/// fatal — the scan itself is still worth attempting and produces the actionable
/// error if the chain is unreachable.
async fn bootstrap(config: &Config, progress: &dyn JobProgress) {
    let Some(cache) = open_cache(config) else {
        return;
    };
    bootstrap_tokens(config, &cache, progress).await;
    bootstrap_pools(config, &cache, progress).await;
}

pub async fn cmd_live(
    config: &Config,
    args: &LiveArgs,
    progress: &dyn JobProgress,
) -> anyhow::Result<()> {
    if args.max_blocks.is_some() && !args.r#loop {
        anyhow::bail!("--max-blocks requires --loop");
    }
    let _ = deadline_from(args.r#loop, args.duration.as_deref(), Instant::now())?;

    // Validate the config *before* bootstrapping. Bootstrap issues a full
    // on-chain discovery against the chain's public RPCs, so running it ahead
    // of validation turns a typo'd chain or an unusable gas config into minutes
    // of network work followed by a confusing downstream error. `validate_live`
    // is a pure config invariant check (offline), so this is the cheap way to
    // fail loudly and locally.
    mev_scout_core::config::validation::validate_live(config).context("invalid configuration")?;
    // Reject unknown --exec before bootstrap hits the network.
    if let Some(raw) = args.exec.as_deref() {
        mev_scout_core::exec::ExecMode::parse(raw).ok_or_else(|| {
            anyhow::anyhow!("invalid --exec '{raw}': expected 'none', 'revm', or 'anvil'")
        })?;
    }

    let in_process_discovery = config.live.in_process_discovery && !args.read_only_inventory;
    if in_process_discovery {
        bootstrap(config, progress).await;
    } else {
        progress.log("Bootstrap: read-only inventory mode; skipping discovery writes");
    }

    // Ledger flags are validated in `resolve_ledger_policy` /
    // `resolve_native_price` so the rules live in one place and apply to any
    // caller, not just this CLI.
    // Library-only overrides (`initial_balance_usd`, `native_usd`,
    // `max_fills_per_block`, `sim_max_candidates_per_block`) stay at
    // `Default` — no clap surface; callers/tests set them explicitly.
    let opts = LiveOpts {
        loop_enabled: args.r#loop,
        duration: args.duration.clone(),
        poll_interval_ms: config.live.poll_interval_ms,
        record_rejections: config.backtest.record_rejections,
        max_blocks: args.max_blocks,
        single_pass_blocks: args.blocks,
        initial_balance_wei: args.initial_balance,
        reserve_wei: args.reserve,
        sim: args.sim.clone(),
        exec: args.exec.clone(),
        funding_provider: args.funding_provider.clone(),
        max_quote_age_ms: args.max_quote_age_ms,
        require_risk_clear: args.require_risk_clear,
        pending_backrun: args.pending_backrun,
        in_process_discovery: Some(in_process_discovery),
        optimizer_sweep: args.optimizer_sweep,
        ..Default::default()
    };

    match job_live(config, &opts, progress).await? {
        LiveOutcome::OneShot(pass) => {
            // The "Block N — … detected" headline is already emitted by
            // `job_live` (core), together with the ledger summary. Only the
            // rendering and the scan counters are left to the CLI here.
            if pass.opportunities.is_empty() {
                progress.log("No MEV opportunities in this block.");
            } else {
                render_results_table(&pass.opportunities, None);
            }
            // Every block in the pass reports its own counters; a single-block
            // window still shows one line, a wider one sums them.
            let txs: usize = pass.block_stats.iter().map(|s| s.total_tx_count).sum();
            let dex: usize = pass.block_stats.iter().map(|s| s.dex_tx_count).sum();
            let pending: usize = pass.block_stats.iter().map(|s| s.pending_tx_count).sum();
            if !pass.block_stats.is_empty() {
                progress.log(&format!(
                    "  {} block(s) scanned, {txs} txs, {dex} DEX, {pending} pending",
                    pass.block_stats.len()
                ));
            }
        }
        LiveOutcome::Loop(session) => {
            if session.block_stats.len() > 1 {
                render_block_summary_table(&session.block_stats);
            }
            // Ledger totals were already logged per pass plus once at session
            // end; only the session id is echoed here for copy-paste into
            // `report` / `explorer`.
            progress.log(&format!("\nPaper session: {}", session.session_id));
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_humantime_suffixes() {
        assert_eq!(parse_duration_str("90s").unwrap(), Duration::from_secs(90));
        assert_eq!(
            parse_duration_str("15m").unwrap(),
            Duration::from_secs(15 * 60)
        );
    }
}
