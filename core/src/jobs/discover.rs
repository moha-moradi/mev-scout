use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::time::{sleep, Duration};

use alloy::primitives::Address;
use anyhow::Context;
use futures::StreamExt;

use crate::cache::{
    fetch_token_prices, CapabilityState, ObservationContext, SqliteStore, TokenCache, TokenPrice,
};
use crate::config::validation;
use crate::config::{ChainConfig, Config, RemoteSourceConfig};
use crate::dex_type::DexType;
use crate::exec::VenueRouters;
use crate::pool::discovery::capability::{BackendCapabilities, ReceiptBackend};
use crate::pool::discovery::factory_enumeration::{
    enumerate_factories, enumeration_calls, filter_enumeration_calls, EnumerationBudget,
};
use crate::pool::discovery::remote as remote_src;
use crate::pool::discovery::source::DiscoveryAdapter;
use crate::pool::discovery::{
    fetch_validated_state, onchain_tvl_metric, probe_backed_capabilities, quote_probes_from_state,
    validate_pool, validation_scope, DiscoveredPool, DiscoveryConfig, DiscoveryRuntimeOpts,
    ObservedCapability, ObservedMetric, ResolvedFactories,
};
use crate::pool::identity::PoolKey;
use crate::pool::state::{PoolInfo, PoolState};
use crate::progress::{JobProgress, ProgressEvent};
use crate::resolver::{resolve_time_window, RangeResolver};
use crate::rpc::{recommended_get_logs_batch, RpcClient};
use crate::types::ChainName;

use super::rpc::init_rpc;

const DISCOVERY_SCAN_TYPE: &str = "pool_discovery";
const TIME_RANGE_SCAN_TYPE: &str = "pool_discovery_time_range";
const CURSOR_SCAN_TYPE: &str = "pool_discovery_cursor";
const FACTORY_ENUM_SCAN_TYPE: &str = "factory_enumeration";
const DISCOVERY_SUBJECT: &str = "*";

#[derive(Debug, Clone, Copy)]
struct Stage3WindowContext<'a> {
    source: &'a str,
    run_id: Option<&'a str>,
    attempt_no: Option<i64>,
    head_hash: Option<&'a str>,
    scan_type: &'a str,
    request_kind: &'a str,
    cursor_key: Option<&'a str>,
}

impl Default for Stage3WindowContext<'_> {
    fn default() -> Self {
        Self {
            source: "getlogs",
            run_id: None,
            attempt_no: None,
            head_hash: None,
            scan_type: DISCOVERY_SCAN_TYPE,
            request_kind: "block_range",
            cursor_key: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct DiscoverOpts {
    pub source: String,
    pub enrich: bool,
    pub min_tvl: Option<f64>,
    pub max_pools: usize,
    pub batch_size: u64,
    pub factory_batch_size: Option<u64>,
    pub lookback_days: Option<u64>,
    pub rpc_concurrency: usize,
    pub incremental: bool,
    pub health_check: bool,
    pub validate_onchain: bool,
    pub validate_only: bool,
    pub quote_probe_amount: u64,
    /// Additional probe amounts; empty means only `quote_probe_amount`.
    pub quote_probe_amounts: Vec<u64>,
    pub quote_max_lag_blocks: u64,
    /// Max token-price age (seconds) for on-chain TVL; zero disables the rule.
    pub tvl_price_max_age_secs: u64,
    pub json: bool,
    pub solidly_fee_bps: Option<u64>,
    pub resolve_remote_metadata: bool,
    /// Blocks per `eth_getBlockReceipts` batch for `source = "receipts"`.
    pub receipt_batch_blocks: u64,
    /// Cache fetched receipt bundles in the SQLite store.
    pub receipt_cache_blocks: bool,
    /// Mixed-provider receipts: trailing blocks routed to provider 0.
    pub receipt_recent_blocks: Option<u64>,
    /// Allow the batched `eth_getTransactionReceipt` fallback when
    /// `eth_getBlockReceipts` is unavailable.
    pub receipt_tx_fallback: bool,
    /// Run head-polling continuous discovery instead of a one-shot window.
    /// Only valid with a pure local source (`onchain` or `receipts`).
    pub continuous: bool,
    /// Head polling interval; zero keeps the previous 2000 ms default.
    pub continuous_poll_ms: u64,
    /// Maximum blocks consumed per polling tick.
    pub continuous_max_blocks_per_tick: u64,
    /// Include bounded on-chain factory enumeration as bootstrap evidence.
    pub enumerate_factories: bool,
    /// Hard cap per `allPairsLength()` factory during enumeration.
    pub factory_enumeration_max_pairs: usize,
    /// Restrict enumeration to these protocol families; empty means all.
    pub factory_enumeration_protocols: Vec<String>,
    /// Runtime-only marker: the resolved window came from Unix timestamps.
    /// Keeps `time_range` cursors separate from `block_range` cursors.
    pub is_time_range: bool,
    /// Runtime-only marker: this is an opaque cursor/page resume run.
    pub is_cursor: bool,
    /// Opaque provider page token persisted on the `cursor` scan cursor.
    pub cursor_key: Option<String>,
    /// Market-only DexScreener enrichment for already-discovered pools.
    pub dexscreener_enrich: bool,
    /// Market-only DefiLlama enrichment for already-discovered pools.
    pub defillama_market: bool,
    pub onchain_tvl: bool,
}

impl Default for DiscoverOpts {
    fn default() -> Self {
        DiscoverOpts {
            source: "hybrid".to_string(),
            enrich: false,
            min_tvl: Some(25_000.0),
            max_pools: 1000,
            batch_size: 500,
            factory_batch_size: None,
            lookback_days: None,
            rpc_concurrency: 8,
            incremental: false,
            health_check: true,
            validate_onchain: true,
            validate_only: false,
            quote_probe_amount: 1_000_000,
            quote_probe_amounts: Vec::new(),
            quote_max_lag_blocks: 0,
            tvl_price_max_age_secs: 3600,
            json: false,
            solidly_fee_bps: None,
            resolve_remote_metadata: true,
            receipt_batch_blocks: 4,
            receipt_cache_blocks: false,
            receipt_recent_blocks: None,
            receipt_tx_fallback: true,
            continuous: false,
            continuous_poll_ms: 2000,
            continuous_max_blocks_per_tick: 64,
            enumerate_factories: false,
            factory_enumeration_max_pairs: 10_000,
            factory_enumeration_protocols: Vec::new(),
            is_time_range: false,
            is_cursor: false,
            cursor_key: None,
            dexscreener_enrich: false,
            defillama_market: false,
            onchain_tvl: false,
        }
    }
}

impl DiscoverOpts {
    /// Build opts from `[discover]` config; callers overlay CLI flags afterward.
    pub fn from_config(config: &Config) -> Self {
        let d = &config.discover;
        Self {
            source: d.source.clone(),
            enrich: d.enrich,
            min_tvl: if d.min_tvl > 0.0 {
                Some(d.min_tvl)
            } else {
                None
            },
            max_pools: d.max_pools,
            batch_size: d.batch_size,
            factory_batch_size: d.factory_batch_size,
            lookback_days: d.lookback_days,
            rpc_concurrency: d.rpc_concurrency,
            incremental: false,
            health_check: d.health_check,
            validate_onchain: d.validate_onchain,
            validate_only: d.validate_only,
            quote_probe_amount: d.quote_probe_amount,
            quote_probe_amounts: d.quote_probe_amounts.clone(),
            quote_max_lag_blocks: d.quote_max_lag_blocks,
            tvl_price_max_age_secs: d.tvl_price_max_age_secs,
            json: matches!(config.output.output, crate::types::OutputFormat::Json),
            solidly_fee_bps: d.solidly_fee_bps.map(u64::from),
            resolve_remote_metadata: d.resolve_remote_metadata,
            receipt_batch_blocks: d.receipt_batch_blocks,
            receipt_cache_blocks: d.receipt_cache_blocks,
            receipt_recent_blocks: d.receipt_recent_blocks,
            receipt_tx_fallback: true,
            continuous: d.continuous,
            continuous_poll_ms: d.continuous_poll_ms,
            continuous_max_blocks_per_tick: d.continuous_max_blocks_per_tick,
            enumerate_factories: d.enumerate_factories,
            factory_enumeration_max_pairs: d.factory_enumeration_max_pairs,
            factory_enumeration_protocols: d.factory_enumeration_protocols.clone(),
            is_time_range: false,
            is_cursor: false,
            cursor_key: None,
            dexscreener_enrich: d.dexscreener_enrich,
            defillama_market: d.defillama_market,
            onchain_tvl: d.onchain_tvl,
        }
    }

    /// Effective probe amounts: the base amount plus configured extras,
    /// deduplicated and strictly positive.
    pub fn probe_amounts(&self) -> Vec<u64> {
        let mut amounts = vec![self.quote_probe_amount];
        amounts.extend(self.quote_probe_amounts.iter().copied());
        amounts.retain(|amount| *amount > 0);
        amounts.sort_unstable();
        amounts.dedup();
        amounts
    }
}

pub struct DiscoverOutcome {
    pub pools_found: usize,
    pub active_blocks: usize,
    pub remote_count: usize,
    pub pools: Vec<DiscoveredPool>,
    /// RPC attempts observed while this job ran (used by the benchmark harness).
    pub rpc_metrics: Option<crate::rpc::RpcMetricsSnapshot>,
}

/// Select the external adapter set for a discovery mode. Pure on-chain mode
/// gets `none()`, so continuous discovery cannot block on an indexer even if a
/// provider is slow or down.
fn remote_registry_for_mode(source: &str, enrich: bool) -> remote_src::RemoteAdapterRegistry {
    if enrich || matches!(source, "remote" | "hybrid") {
        remote_src::RemoteAdapterRegistry::default()
    } else {
        remote_src::RemoteAdapterRegistry::none()
    }
}

/// Stage 3 scan-type tag for a remote bootstrap snapshot. Remote sources have
/// no block range, so this window is a single-head annotation and its coverage
/// is never `exhaustive`.
const REMOTE_BOOTSTRAP_SCAN_TYPE: &str = "remote_bootstrap";

/// Record the remote bootstrap as a first-class Stage 3 attempt.
///
/// Remote adapters cannot prove exhaustive block coverage, so this window is
/// always `bounded` (or `provider_limited` on partial failure) and therefore
/// never advances an exhaustion cursor. Provider cost, page cursor and snapshot
/// hash are persisted in `scan_attempt.metrics_json` for later evidence.
fn record_remote_bootstrap_window(
    cache: &SqliteStore,
    chain_id: u64,
    run_id: &str,
    head_block: u64,
    head_hash: Option<&str>,
    result: &crate::pool::discovery::source::SourceResult<DiscoveredPool>,
) -> anyhow::Result<crate::cache::WindowFinalizeOutcome> {
    let claim = cache.claim_window(
        chain_id,
        "remote",
        REMOTE_BOOTSTRAP_SCAN_TYPE,
        DISCOVERY_SUBJECT,
        head_block,
        head_block,
    )?;
    if claim.state == "complete" {
        cache.mark_window(&claim.window_key, "running", "unknown", None, None, None)?;
    }
    let attempt_no = cache.begin_scan_attempt(&claim.window_key, Some(run_id))?;
    let coverage = if result.errors.is_empty() {
        "bounded"
    } else {
        "provider_limited"
    };
    let success = [(head_block, head_block)];
    let failed = [(head_block, head_block)];
    let (successful, failed): (&[(u64, u64)], &[(u64, u64)]) = if result.errors.is_empty() {
        (&success, &[])
    } else {
        (&[], &failed)
    };
    let metrics = serde_json::json!({
        "provider": result.source,
        "declared_coverage": result.coverage.as_str(),
        "cursor_key": result.cursor_key,
        "snapshot_hash": result.snapshot_hash,
        "cost": result.cost,
        "values": result.values.len(),
        "errors": result.errors.len(),
        "block_anchor": head_block,
    })
    .to_string();
    let error = (!result.errors.is_empty())
        .then(|| serde_json::to_string(&result.errors).unwrap_or_default());
    cache.finalize_scan_window(
        &claim.window_key,
        crate::cache::WindowFinalize {
            chain_id,
            source: "remote",
            scan_type: REMOTE_BOOTSTRAP_SCAN_TYPE,
            subject: DISCOVERY_SUBJECT,
            request_kind: "snapshot",
            run_id: Some(run_id),
            attempt_no: Some(attempt_no),
            head_hash,
            coverage,
            cursor_key: result.cursor_key.as_deref(),
            successful,
            failed,
            error: error.as_deref(),
            metrics_json: Some(&metrics),
        },
    )
}

async fn fetch_remote(
    chain_name: ChainName,
    max_pools: Option<usize>,
    min_tvl: Option<f64>,
    adapters: &remote_src::RemoteAdapterRegistry,
    specs: &[RemoteSourceConfig],
) -> crate::pool::discovery::source::SourceResult<DiscoveredPool> {
    let slug = chain_name.to_string();
    let mut result = adapters.fetch(&slug, max_pools, min_tvl).await;
    if !specs.is_empty() {
        let client = crate::utils::http_client(std::time::Duration::from_secs(15));
        result.extend(
            remote_src::configured::discover_via_config(&client, specs, max_pools, min_tvl).await,
        );
        result.coverage = if result.values.is_empty() {
            crate::pool::discovery::source::Coverage::Unknown
        } else {
            crate::pool::discovery::source::Coverage::Bounded
        };
    }
    for error in &result.errors {
        tracing::warn!(
            source = %error.kind.as_str(),
            "remote discovery adapter failed: {}",
            error.message
        );
    }
    result
}

/// Build the shared discovery configuration. One-shot, time-range and streamed
/// scans must use identical batching so their coverage claims are comparable.
fn discovery_config_for<'a>(
    config: &Config,
    chain_name: ChainName,
    factories: &'a ResolvedFactories,
    opts: &DiscoverOpts,
    token_cache: Option<&'a TokenCache>,
    cache: Option<&'a SqliteStore>,
) -> DiscoveryConfig<'a> {
    let activity_batch =
        recommended_get_logs_batch(&config.effective_rpc(chain_name).rpc_urls, opts.batch_size);
    let factory_batch = opts
        .factory_batch_size
        .unwrap_or(opts.batch_size)
        .max(opts.batch_size);
    factories.discovery_config(DiscoveryRuntimeOpts {
        batch_size: activity_batch,
        factory_batch_size: recommended_get_logs_batch(
            &config.effective_rpc(chain_name).rpc_urls,
            factory_batch,
        ),
        solidly_fee_bps: opts.solidly_fee_bps.map(|v| v as u32),
        rpc_concurrency: opts.rpc_concurrency,
        token_cache,
        pool_cache: cache,
    })
}

/// Enrich missing TVL/volume/symbols on on-chain pools from remote entries.
fn enrich_from_remote(pools: &mut [DiscoveredPool], remote: &[DiscoveredPool]) {
    let by_addr: HashMap<Address, &DiscoveredPool> =
        remote.iter().map(|p| (p.address, p)).collect();
    for p in pools.iter_mut() {
        if p.tvl_usd.is_none() {
            if let Some(r) = by_addr.get(&p.address) {
                p.merge_from(r);
            }
        }
    }
}

fn dedup_by_address(pools: Vec<DiscoveredPool>) -> Vec<DiscoveredPool> {
    let mut index: HashMap<Address, usize> = HashMap::with_capacity(pools.len());
    let mut out: Vec<DiscoveredPool> = Vec::with_capacity(pools.len());
    for p in pools {
        match index.get(&p.address) {
            Some(&i) => out[i].merge_from(&p),
            None => {
                index.insert(p.address, out.len());
                out.push(p);
            }
        }
    }
    out
}

/// Ranking for display only. Master Inventory persistence never drops rows:
/// `min_tvl` / `max_pools` are explorer presentation settings, not retention
/// policy. Unknown TVL sorts last but remains in the inventory.
fn apply_explorer_ranking(
    mut pools: Vec<DiscoveredPool>,
    _min_tvl: Option<f64>,
    _max_pools: usize,
) -> Vec<DiscoveredPool> {
    pools.sort_by(|a, b| match (a.tvl_usd, b.tvl_usd) {
        (Some(a), Some(b)) => b.partial_cmp(&a).unwrap_or(std::cmp::Ordering::Equal),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => std::cmp::Ordering::Equal,
    });
    pools
}

#[allow(clippy::field_reassign_with_default)]
fn cached_to_discovered(existing: PoolInfo) -> DiscoveredPool {
    DiscoveredPool::new(
        existing.address,
        existing.token0,
        existing.token1,
        existing.fee,
        existing.dex_type,
        existing.creation_block,
    )
    .with_tick_spacing(existing.tick_spacing.map(|ts| ts as i32))
    .with_pool_id(existing.pool_id)
    .with_factory(existing.factory)
    .with_is_stable(existing.is_stable)
    .with_balancer_pool_type(existing.balancer_pool_type)
    .with_hook_address(existing.hook_address)
    .with_bin_step(existing.bin_step)
    .with_maturity_timestamp(existing.maturity_timestamp)
    .with_underlying_tokens(existing.underlying_tokens)
    .with_dex_name(existing.dex_name.as_deref().map(String::from))
    .with_token0_symbol(existing.token0_symbol.as_deref().map(String::from))
    .with_token1_symbol(existing.token1_symbol.as_deref().map(String::from))
    .with_tvl_usd(existing.tvl_usd)
    .with_volume_usd_24h(existing.volume_usd_24h)
    .with_volume_usd_30d(existing.volume_usd_30d)
}

#[cfg(test)]
fn persist_universe(cache: &SqliteStore, pools: &[DiscoveredPool]) -> usize {
    persist_universe_with_source(cache, pools, "discovery", "factory_scan", "onchain")
}

#[cfg(test)]
fn persist_universe_with_source(
    cache: &SqliteStore,
    pools: &[DiscoveredPool],
    source: &str,
    method: &str,
    authority: &str,
) -> usize {
    persist_universe_with_source_context(
        cache,
        pools,
        source,
        method,
        authority,
        ObservationContext::default(),
    )
}

fn persist_universe_with_source_context(
    cache: &SqliteStore,
    pools: &[DiscoveredPool],
    source: &str,
    method: &str,
    authority: &str,
    context: ObservationContext<'_>,
) -> usize {
    let mut persisted = 0usize;
    for p in pools {
        // Zero-token rows stay in the Master Inventory as provisional; they
        // are only excluded from quoting, never from discovery persistence.
        let mut merged = p.clone();
        if let Ok(Some(existing)) = cache.get_discovered_pool(&p.address) {
            merged.merge_from(&cached_to_discovered(existing));
        }
        match cache.record_discovered_pool_with_context(
            &merged,
            source,
            method,
            authority,
            Some(merged.creation_block),
            context,
        ) {
            Ok(()) => persisted += 1,
            Err(e) => tracing::warn!("Failed to cache pool {}: {e:#}", p.address),
        }
    }
    persisted
}

/// Best-effort run finalizer. If the job returns early or errors, the source
/// run is still closed with its real outcome instead of being left `running`.
struct SourceRunGuard<'a> {
    cache: &'a SqliteStore,
    run_id: &'a str,
    source: &'a str,
    metadata: String,
    status: &'static str,
}

impl Drop for SourceRunGuard<'_> {
    fn drop(&mut self) {
        if let Err(error) =
            self.cache
                .finish_source_run(self.run_id, self.status, Some(&self.metadata))
        {
            tracing::warn!(
                run_id = self.run_id,
                source = self.source,
                "failed to close source run: {error:#}"
            );
        }
    }
}

fn register_discovery_sources(
    cache: &SqliteStore,
    scan_source: &str,
    include_remote: bool,
    include_factory_enumeration: bool,
) -> anyhow::Result<()> {
    let onchain_kind = if scan_source == "receipts" {
        "onchain"
    } else {
        "onchain"
    };
    cache.register_source(
        scan_source,
        onchain_kind,
        Some("local block/receipt log acquisition"),
    )?;
    if include_remote {
        cache.register_source("remote", "external", Some("bootstrap TVL listing sources"))?;
        cache.register_source(
            "enrichment",
            "enrichment",
            Some("third-party metadata enrichment"),
        )?;
    }
    if include_factory_enumeration {
        cache.register_source(
            "factory_enumeration",
            "onchain",
            Some("bounded direct factory enumeration"),
        )?;
    }
    Ok(())
}

fn new_run_id(chain_id: u64, source: &str) -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    format!("discover-{chain_id}-{source}-{nanos}")
}

/// Bounded bootstrap enumeration. Provisional zero-token rows are persisted
/// separately from event-derived pools so a health check cannot discard them
/// and they cannot overwrite richer cached inventory.
async fn run_factory_enumeration(
    rpc: &RpcClient,
    cache: &SqliteStore,
    factories: &ResolvedFactories,
    opts: &DiscoverOpts,
    head_block: u64,
    head_hash: Option<&str>,
    progress: &dyn JobProgress,
) -> anyhow::Result<usize> {
    let chain_id = cache.chain_id();
    let calls = filter_enumeration_calls(
        enumeration_calls(factories),
        &opts.factory_enumeration_protocols,
    );
    let run_id = new_run_id(chain_id, "factory_enumeration");
    cache.start_source_run(
        &run_id,
        chain_id,
        "factory_enumeration",
        "snapshot",
        None,
        None,
        None,
        head_hash,
    )?;
    let mut guard = SourceRunGuard {
        cache,
        run_id: &run_id,
        source: "factory_enumeration",
        metadata: serde_json::json!({
            "head_block": head_block,
            "head_hash": head_hash,
            "configured_factories": calls.len(),
        })
        .to_string(),
        status: "failed",
    };

    let result = enumerate_factories(
        rpc,
        &calls,
        head_block,
        EnumerationBudget {
            max_pairs_per_factory: opts.factory_enumeration_max_pairs,
        },
    )
    .await;
    guard.metadata = serde_json::json!({
        "head_block": head_block,
        "head_hash": head_hash,
        "configured_factories": calls.len(),
        "coverage": result.coverage.as_str(),
        "errors": result.errors,
        "cost": result.cost,
    })
    .to_string();

    let claim = cache.claim_window(
        chain_id,
        "factory_enumeration",
        FACTORY_ENUM_SCAN_TYPE,
        DISCOVERY_SUBJECT,
        head_block,
        head_block,
    )?;
    if claim.state == "complete" {
        cache.mark_window(&claim.window_key, "running", "unknown", None, None, None)?;
    }
    let attempt_no = cache.begin_scan_attempt(&claim.window_key, Some(&run_id))?;
    let error = (!result.errors.is_empty())
        .then(|| serde_json::to_string(&result.errors).unwrap_or_default());
    let success_window = [(head_block, head_block)];
    let failed_window = [(head_block, head_block)];
    // A factory-level failure cannot be mapped to a block sub-range. Record the
    // whole snapshot as failed even when sibling factories returned rows;
    // those rows are still persisted as provisional inventory evidence.
    let (successful, failed): (&[(u64, u64)], &[(u64, u64)]) = if result.errors.is_empty() {
        (&success_window, &[])
    } else {
        (&[], &failed_window)
    };
    let factory_metrics = serde_json::json!({
        "cost": result.cost,
        "values": result.values.len(),
        "errors": result.errors.len(),
        "head_hash": head_hash,
    })
    .to_string();
    let outcome = cache.finalize_scan_window(
        &claim.window_key,
        crate::cache::WindowFinalize {
            chain_id,
            source: "factory_enumeration",
            scan_type: FACTORY_ENUM_SCAN_TYPE,
            subject: DISCOVERY_SUBJECT,
            request_kind: "snapshot",
            run_id: Some(&run_id),
            attempt_no: Some(attempt_no),
            head_hash,
            coverage: result.coverage.as_str(),
            cursor_key: None,
            successful,
            failed,
            error: error.as_deref(),
            metrics_json: Some(&factory_metrics),
        },
    )?;
    progress.log(&format!(
        "Factory enumeration: {} provisional pool(s), coverage {}, window {}",
        result.values.len(),
        outcome.coverage,
        outcome.state
    ));

    let observation = ObservationContext {
        run_id: Some(&run_id),
        block_hash: head_hash,
        ..Default::default()
    };
    let persisted = persist_universe_with_source_context(
        cache,
        &result.values,
        "factory_enumeration",
        "factory_enumeration",
        "onchain",
        observation,
    );
    guard.status = if result.errors.is_empty() {
        "complete"
    } else {
        "partial"
    };
    Ok(persisted)
}

/// Head-polling continuous discovery. This path deliberately has no remote
/// adapter call site: external indexers are bootstrap/enrichment only and can
/// never delay a local scan.
async fn run_continuous_discovery(
    config: &Config,
    chain_config: &ChainConfig,
    chain_name: ChainName,
    rpc: &RpcClient,
    cache: &SqliteStore,
    opts: &DiscoverOpts,
    progress: &dyn JobProgress,
) -> anyhow::Result<DiscoverOutcome> {
    let chain_id = cache.chain_id();
    let poll_ms = if opts.continuous_poll_ms == 0 {
        2000
    } else {
        opts.continuous_poll_ms
    };
    let max_blocks = opts.continuous_max_blocks_per_tick.max(1);
    let mut is_receipts = opts.source == "receipts";
    if is_receipts {
        let head = rpc.get_block_number().await?;
        match BackendCapabilities::detect(rpc, head)
            .await
            .receipt_backend()
        {
            ReceiptBackend::BlockReceipts => {
                tracing::info!("receipt backend: eth_getBlockReceipts")
            }
            ReceiptBackend::TransactionReceiptFallback => {
                tracing::warn!(
                    "continuous receipts using batched eth_getTransactionReceipt fallback"
                );
            }
            ReceiptBackend::GetLogs => {
                is_receipts = false;
                tracing::warn!("continuous receipts falling back to getLogs");
            }
            ReceiptBackend::Unavailable => {
                anyhow::bail!("continuous discovery has no local log acquisition backend");
            }
        }
    }
    let mut local_opts = opts.clone();
    local_opts.receipt_tx_fallback = is_receipts && opts.receipt_tx_fallback;
    let scan_source = if is_receipts { "receipts" } else { "getlogs" };

    register_discovery_sources(cache, scan_source, false, false)?;
    let run_id = new_run_id(chain_id, scan_source);
    cache.start_source_run(
        &run_id,
        chain_id,
        scan_source,
        "block_range",
        None,
        None,
        None,
        None,
    )?;
    let mut guard = SourceRunGuard {
        cache,
        run_id: &run_id,
        source: scan_source,
        metadata: serde_json::json!({
            "source_mode": opts.source,
            "head_source": "polling",
            "poll_ms": poll_ms,
            "max_blocks_per_tick": max_blocks,
        })
        .to_string(),
        status: "failed",
    };

    let mut token_cache = TokenCache::warm(chain_id);
    if let Ok(persisted) = TokenCache::load(cache) {
        token_cache.merge(persisted);
    }
    let factories = ResolvedFactories::from_chain_config(chain_config, chain_name);
    let disc_config = discovery_config_for(
        config,
        chain_name,
        &factories,
        &local_opts,
        Some(&token_cache),
        Some(cache),
    );

    let mut pools = Vec::new();
    let mut active = HashSet::new();
    loop {
        if progress.cancelled() {
            guard.status = "cancelled";
            break;
        }
        let head = rpc.get_block_number().await?;
        let cursor = cache.scan_cursor(
            chain_id,
            scan_source,
            DISCOVERY_SCAN_TYPE,
            DISCOVERY_SUBJECT,
            "block_range",
        )?;
        let from = cursor
            .and_then(|state| state.cursor_block)
            .map(|block| block.saturating_add(1))
            .unwrap_or(head);
        if from > head {
            sleep(Duration::from_millis(poll_ms)).await;
            continue;
        }
        let to = head.min(from.saturating_add(max_blocks.saturating_sub(1)));

        let head_hash = match rpc.get_block_hash(to).await {
            Ok(hash) => Some(hash),
            Err(error) => {
                tracing::warn!(
                    block = to,
                    "continuous head hash unavailable; continuing without reorg provenance: {error:#}"
                );
                None
            }
        };
        let head_hash_text = head_hash.map(|hash| format!("{hash:?}"));
        if let Some(hash_text) = head_hash_text.as_deref() {
            let current_hash: alloy::primitives::B256 = hash_text
                .parse()
                .context("continuous head hash is not hex-encoded")?;
            crate::pool::discovery::reorg::detect_and_invalidate(
                rpc,
                cache,
                chain_id,
                scan_source,
                DISCOVERY_SCAN_TYPE,
                DISCOVERY_SUBJECT,
                "block_range",
                to,
                current_hash,
            )
            .await
            .context("failed to check for a reorg during continuous discovery")?;
        }

        let outcome = scan_discovery_window(
            rpc,
            cache,
            scan_source,
            from,
            to,
            &disc_config,
            progress,
            &local_opts,
            is_receipts,
            &run_id,
            head_hash_text.as_deref(),
            DISCOVERY_SCAN_TYPE,
            "block_range",
            false,
        )
        .await?;
        let observation = ObservationContext {
            run_id: Some(&run_id),
            block_hash: head_hash_text.as_deref(),
            ..Default::default()
        };
        let _ = persist_universe_with_source_context(
            cache,
            &outcome.pools,
            "discovery",
            if is_receipts {
                "receipt_scan"
            } else {
                "factory_scan"
            },
            "onchain",
            observation,
        );
        if opts.validate_onchain {
            let token_prices =
                token_prices_for_pools(chain_name, &outcome.pools, opts.onchain_tvl).await;
            if let Err(error) = validate_discovered_universe(
                rpc,
                cache,
                &outcome.pools,
                from,
                to,
                head_hash_text.as_deref(),
                chain_config.balancer_vault,
                &venue_routers(chain_config),
                &opts.probe_amounts(),
                opts.quote_max_lag_blocks,
                opts.tvl_price_max_age_secs,
                opts.rpc_concurrency,
                &token_prices,
                &token_cache,
                &HashSet::new(),
                progress,
            )
            .await
            {
                tracing::warn!("continuous Stage 4 validation incomplete: {error:#}");
            }
        }
        pools.extend(outcome.pools);
        active.extend(outcome.active_blocks);
        progress.log(&format!(
            "Continuous discovery: window {from}-{to} complete (cursor_advanced={})",
            outcome.cursor_advanced
        ));
        sleep(Duration::from_millis(poll_ms)).await;
    }

    guard.metadata = serde_json::json!({
        "source_mode": opts.source,
        "head_source": "polling",
        "poll_ms": poll_ms,
        "max_blocks_per_tick": max_blocks,
        "pools_found": pools.len(),
    })
    .to_string();
    Ok(DiscoverOutcome {
        pools_found: pools.len(),
        active_blocks: active.len(),
        remote_count: 0,
        pools,
        rpc_metrics: Some(rpc.metrics_snapshot()),
    })
}

async fn scan_onchain(
    rpc: &RpcClient,
    cache: &SqliteStore,
    from: u64,
    to: u64,
    disc_config: &DiscoveryConfig<'_>,
    progress: &dyn JobProgress,
) -> anyhow::Result<(Vec<DiscoveredPool>, std::collections::HashSet<u64>)> {
    let total = to.saturating_sub(from) + 1;
    let done = Arc::new(AtomicU64::new(0));
    let tick = move || {
        if progress.cancelled() {
            return false;
        }
        let d = done.fetch_add(1, Ordering::Relaxed) + 1;
        progress.emit(ProgressEvent {
            stage: "fetch".to_string(),
            done: Some(d),
            total: Some(total),
            run_id: None,
            ops: None,
            elapsed_ms: None,
        });
        true
    };
    let result =
        crate::pool::discovery::discover_and_cache(rpc, cache, from, to, disc_config, Some(&tick))
            .await;
    match result {
        Ok((pools, active_blocks)) => {
            progress.log(&format!(
                "On-chain: found {} pools in {} active blocks",
                pools.len(),
                active_blocks.len()
            ));
            Ok((pools, active_blocks))
        }
        Err(e) => {
            progress.log(&format!("  On-chain pool discovery failed: {e:#}"));
            Err(e)
        }
    }
}

/// Receipt-based counterpart of [`scan_onchain`]. Uses the same progress
/// stage so ETA works, and persists pools exactly like the `getLogs` path.
async fn scan_receipts(
    rpc: &RpcClient,
    cache: &SqliteStore,
    from: u64,
    to: u64,
    disc_config: &crate::pool::discovery::DiscoveryConfig<'_>,
    progress: &dyn JobProgress,
    opts: &DiscoverOpts,
) -> anyhow::Result<crate::pool::discovery::ReceiptScanResult> {
    let total = to.saturating_sub(from) + 1;
    let done = Arc::new(AtomicU64::new(0));
    let tick = move || {
        if progress.cancelled() {
            return false;
        }
        let d = done.fetch_add(1, Ordering::Relaxed) + 1;
        progress.emit(ProgressEvent {
            stage: "fetch".to_string(),
            done: Some(d),
            total: Some(total),
            run_id: None,
            ops: None,
            elapsed_ms: None,
        });
        true
    };
    let result = crate::pool::discovery::discover_pools_from_receipts(
        rpc,
        cache,
        from,
        to,
        disc_config,
        crate::pool::discovery::ReceiptScanOptions {
            batch_blocks: opts.receipt_batch_blocks,
            cache_blocks: opts.receipt_cache_blocks,
            provider_idx: None,
            mixed_recent: opts.receipt_recent_blocks.map(|n| (n, 0, 1)),
            concurrency: opts.rpc_concurrency,
            receipt_tx_fallback: opts.receipt_tx_fallback,
            on_window: Some(&tick),
        },
    )
    .await?;
    crate::pool::discovery::persist_discovered_pools(cache, &result.pools, disc_config.token_cache);
    Ok(result)
}

#[derive(Debug, Default)]
struct WindowScanOutcome {
    pools: Vec<DiscoveredPool>,
    active_blocks: HashSet<u64>,
    #[allow(dead_code)]
    cursor_advanced: bool,
}

/// Claim, attempt, scan and finalize one window. All runtime request kinds
/// (`block_range`, `time_range`, `cursor`) share this path so no caller can skip
/// coverage checks or advance another source's cursor.
#[allow(clippy::too_many_arguments)]
async fn scan_discovery_window(
    rpc: &RpcClient,
    cache: &SqliteStore,
    scan_source: &str,
    from: u64,
    to: u64,
    disc_config: &DiscoveryConfig<'_>,
    progress: &dyn JobProgress,
    opts: &DiscoverOpts,
    is_receipts: bool,
    run_id: &str,
    head_hash: Option<&str>,
    scan_type: &str,
    request_kind: &str,
    incremental: bool,
) -> anyhow::Result<WindowScanOutcome> {
    let claim = cache.claim_window(
        cache.chain_id(),
        scan_source,
        scan_type,
        DISCOVERY_SUBJECT,
        from,
        to,
    )?;
    if claim.state == "complete" {
        if incremental {
            return Ok(WindowScanOutcome {
                cursor_advanced: true,
                ..Default::default()
            });
        }
        cache.mark_window(&claim.window_key, "running", "unknown", None, None, None)?;
    }
    let attempt_no = cache.begin_scan_attempt(&claim.window_key, Some(run_id))?;
    let context = Stage3WindowContext {
        source: scan_source,
        run_id: Some(run_id),
        attempt_no: Some(attempt_no),
        head_hash,
        scan_type,
        request_kind,
        cursor_key: if request_kind == "cursor" {
            opts.cursor_key.as_deref()
        } else {
            None
        },
    };

    if is_receipts {
        let result = match scan_receipts(rpc, cache, from, to, disc_config, progress, opts).await {
            Ok(result) => result,
            Err(error) => {
                let failed = [(from, to)];
                if let Err(mark_error) = finalize_receipt_scan_window(
                    cache,
                    cache.chain_id(),
                    &claim.window_key,
                    from,
                    to,
                    &failed,
                    &context,
                ) {
                    tracing::error!("failed to record failed scan window: {mark_error:#}");
                }
                return Err(error);
            }
        };
        progress.log(&format!(
            "On-chain (receipts): found {} pools in {} active blocks ({} failed windows)",
            result.pools.len(),
            result.active_blocks.len(),
            result.failed_windows.len()
        ));
        let outcome = finalize_receipt_scan_window(
            cache,
            cache.chain_id(),
            &claim.window_key,
            from,
            to,
            &result.failed_windows,
            &context,
        )?;
        if !result.failed_windows.is_empty() || !outcome.cursor_advanced {
            tracing::warn!(
                "Scan window {} remains {}: failed receipt ranges {:?}; cursor_advanced={}",
                claim.window_key,
                outcome.state,
                result.failed_windows,
                outcome.cursor_advanced
            );
        }
        return Ok(WindowScanOutcome {
            pools: result.pools,
            active_blocks: result.active_blocks,
            cursor_advanced: outcome.cursor_advanced,
        });
    }

    let (found, blocks) = match scan_onchain(rpc, cache, from, to, disc_config, progress).await {
        Ok(result) => result,
        Err(error) => {
            let failed = [(from, to)];
            let outcome = cache.finalize_scan_window(
                &claim.window_key,
                crate::cache::WindowFinalize {
                    chain_id: cache.chain_id(),
                    source: scan_source,
                    scan_type,
                    subject: DISCOVERY_SUBJECT,
                    request_kind,
                    run_id: Some(run_id),
                    attempt_no: Some(attempt_no),
                    head_hash,
                    coverage: "unknown",
                    cursor_key: context.cursor_key,
                    successful: &[],
                    failed: &failed,
                    error: Some("scan failed; see job log"),
                    metrics_json: None,
                },
            );
            if let Err(mark_error) = outcome {
                tracing::error!("failed to record failed scan window: {mark_error:#}");
            }
            return Err(error);
        }
    };
    let successful = [(from, to)];
    let outcome = cache.finalize_scan_window(
        &claim.window_key,
        crate::cache::WindowFinalize {
            chain_id: cache.chain_id(),
            source: scan_source,
            scan_type,
            subject: DISCOVERY_SUBJECT,
            request_kind,
            run_id: Some(run_id),
            attempt_no: Some(attempt_no),
            head_hash,
            coverage: "exhaustive",
            cursor_key: context.cursor_key,
            successful: &successful,
            failed: &[],
            error: None,
            metrics_json: None,
        },
    )?;
    anyhow::ensure!(
        outcome.state == "complete",
        "getLogs window {} was not verified complete ({})",
        claim.window_key,
        outcome.state
    );
    if !outcome.cursor_advanced {
        tracing::warn!(
            "Scan window {} is complete but per-source cursor did not advance; \
             a preceding exhaustive window is missing",
            claim.window_key
        );
    }
    Ok(WindowScanOutcome {
        pools: found,
        active_blocks: blocks,
        cursor_advanced: outcome.cursor_advanced,
    })
}

/// Gaps inside one scan window that were not reported as failed. Used as the
/// successful-segment input for [`SqliteStore::finalize_scan_window`].
fn successful_segments(from: u64, to: u64, failed: &[(u64, u64)]) -> Vec<(u64, u64)> {
    let mut failed_sorted: Vec<(u64, u64)> = failed
        .iter()
        .copied()
        .filter(|(f, t)| f <= t && *t >= from && *f <= to)
        .map(|(f, t)| (f.max(from), t.min(to)))
        .collect();
    failed_sorted.sort_unstable();
    let mut merged: Vec<(u64, u64)> = Vec::new();
    for range in failed_sorted {
        if let Some(last) = merged.last_mut() {
            if range.0 <= last.1.saturating_add(1) {
                last.1 = last.1.max(range.1);
                continue;
            }
        }
        merged.push(range);
    }
    let mut out = Vec::new();
    let mut next = from;
    for (failed_from, failed_to) in merged {
        if failed_from > next {
            out.push((next, failed_from.saturating_sub(1).min(to)));
        }
        next = next.max(failed_to.saturating_add(1));
        if next > to {
            return out;
        }
    }
    if next <= to {
        out.push((next, to));
    }
    out
}

fn finalize_receipt_scan_window(
    cache: &SqliteStore,
    chain_id: u64,
    window_key: &str,
    from_block: u64,
    to_block: u64,
    failed_windows: &[(u64, u64)],
    input: &Stage3WindowContext<'_>,
) -> anyhow::Result<crate::cache::WindowFinalizeOutcome> {
    let error = if failed_windows.is_empty() {
        None
    } else {
        Some(serde_json::to_string(failed_windows)?)
    };
    let coverage = if failed_windows.is_empty() {
        "exhaustive"
    } else {
        "provider_limited"
    };
    let successful = successful_segments(from_block, to_block, failed_windows);
    cache.finalize_scan_window(
        window_key,
        crate::cache::WindowFinalize {
            chain_id,
            source: input.source,
            scan_type: input.scan_type,
            subject: DISCOVERY_SUBJECT,
            request_kind: input.request_kind,
            run_id: input.run_id,
            attempt_no: input.attempt_no,
            head_hash: input.head_hash,
            coverage,
            cursor_key: input.cursor_key,
            successful: &successful,
            failed: failed_windows,
            error: error.as_deref(),
            metrics_json: None,
        },
    )
}

/// Compatibility wrapper used by the in-module window tests. Production
/// callers supply the Stage 3 context so attempts and cursors are attributed.
#[cfg(test)]
fn mark_receipt_scan_window(
    cache: &SqliteStore,
    window_key: &str,
    to_block: u64,
    failed_windows: &[(u64, u64)],
) -> anyhow::Result<()> {
    let from_block = window_key
        .rsplit(':')
        .nth(1)
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(to_block);
    let context = Stage3WindowContext {
        source: "receipts",
        ..Default::default()
    };
    finalize_receipt_scan_window(
        cache,
        43114,
        window_key,
        from_block,
        to_block,
        failed_windows,
        &context,
    )?;
    Ok(())
}

fn venue_routers(chain_config: &ChainConfig) -> VenueRouters {
    VenueRouters {
        lb_router_v21: chain_config.lb_router_v21,
        lb_router_v22: chain_config.lb_router_v22,
        lb_factory_versions: chain_config.lb_factory_versions.clone().unwrap_or_default(),
        pendle_router: chain_config.pendle_router,
    }
}

async fn token_prices_for_pools(
    chain: ChainName,
    pools: &[DiscoveredPool],
    enabled: bool,
) -> HashMap<Address, TokenPrice> {
    if !enabled {
        return HashMap::new();
    }
    let mut addresses = HashSet::new();
    for pool in pools {
        addresses.insert(pool.token0);
        addresses.insert(pool.token1);
        if let Some(tokens) = &pool.underlying_tokens {
            addresses.extend(tokens.iter().copied());
        }
    }
    addresses.remove(&Address::ZERO);
    let addresses: Vec<Address> = addresses.into_iter().collect();
    fetch_token_prices(chain, &addresses).await
}

fn execution_capability(
    family: DexType,
    state: Option<&PoolState>,
    balancer_vault: Option<Address>,
    routers: &VenueRouters,
) -> (CapabilityState, &'static str) {
    match (family, state) {
        (DexType::UniswapV2, Some(PoolState::UniswapV2(_)))
        | (DexType::UniswapV3, Some(PoolState::UniswapV3(_)))
        | (DexType::Curve | DexType::Solidly | DexType::Camelot, Some(PoolState::Curve(_))) => {
            (CapabilityState::Verified, "executor leg verified")
        }
        (DexType::Balancer, Some(PoolState::Balancer(state)))
            if balancer_vault.is_some() && state.pool_id.is_some() =>
        {
            (
                CapabilityState::Verified,
                "Balancer vault executor verified",
            )
        }
        (DexType::TraderJoeLB, Some(PoolState::TraderJoeLB(state))) => {
            let version = state
                .info
                .factory
                .and_then(|factory| routers.lb_factory_versions.get(&factory).copied())
                .unwrap_or(2);
            let router = match version {
                2 => routers.lb_router_v21,
                3 => routers.lb_router_v22,
                _ => None,
            };
            if router.is_some() {
                (CapabilityState::Verified, "versioned LB router verified")
            } else {
                (CapabilityState::Unsupported, "LB router is not configured")
            }
        }
        (DexType::Pendle, Some(PoolState::Pendle(state)))
            if routers.pendle_router.is_some()
                && !state.pt_address.is_zero()
                && !state.sy_address.is_zero() =>
        {
            (CapabilityState::Verified, "Pendle PT/SY router verified")
        }
        _ => (CapabilityState::Unsupported, "no verified executor route"),
    }
}

/// Attach protocol-correct Stage 4 validation evidence to every pool that was
/// just persisted. A failed probe records `rejected`; it never deletes the
/// Master row and never promotes an external candidate to verified.
async fn validate_discovered_universe(
    rpc: &RpcClient,
    cache: &SqliteStore,
    pools: &[DiscoveredPool],
    window_from: u64,
    block: u64,
    block_hash: Option<&str>,
    balancer_vault: Option<Address>,
    routers: &VenueRouters,
    quote_probe_amounts: &[u64],
    quote_max_lag_blocks: u64,
    tvl_price_max_age_secs: u64,
    rpc_concurrency: usize,
    token_prices: &HashMap<Address, TokenPrice>,
    token_cache: &TokenCache,
    drained: &HashSet<Address>,
    progress: &dyn JobProgress,
) -> anyhow::Result<()> {
    if pools.is_empty() {
        return Ok(());
    }
    let chain_id = cache.chain_id();
    let hash = block_hash.map(str::to_string);
    let now_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let mut verified = 0usize;
    let mut probes = Vec::new();
    let mut drained_keys = Vec::new();
    let sample_amount = quote_probe_amounts
        .iter()
        .copied()
        .find(|amount| *amount > 0)
        .unwrap_or(1_000_000) as u128;
    let mut stream = futures::stream::iter(pools.iter())
        .map(|pool| {
            let rpc = rpc.clone();
            let hash = hash.clone();
            async move {
                let legacy: PoolInfo = pool.clone().into();
                let key = PoolKey::from_pool_info(chain_id, &legacy);
                let Some(observation_id) = cache.latest_observation_id(&key)? else {
                    return Ok(None);
                };
                let mut outcome = validate_pool(&rpc, pool, block, hash.clone()).await;
                let verified_this = outcome.state == crate::cache::ValidationState::Verified;
                let is_drained = drained.contains(&pool.address);
                if is_drained {
                    outcome.metrics.push(ObservedMetric {
                        metric: "health_verdict",
                        value: Some(0.0),
                        value_text: Some("drained".to_string()),
                        block_number: Some(block),
                        source: "onchain",
                        provenance: Some(
                            "health probe reported zero reserves/liquidity".to_string(),
                        ),
                    });
                }
                let recent_creation = pool.creation_block >= window_from;
                outcome.metrics.push(ObservedMetric {
                    metric: "recent_creation",
                    value: Some(recent_creation as u8 as f64),
                    value_text: Some(recent_creation.to_string()),
                    block_number: Some(block),
                    source: "onchain",
                    provenance: Some("creation_block within discovery window".to_string()),
                });
                // Recent-activity evidence: the newest swap/activity log seen
                // for this pool during discovery scans. Absence means "no
                // activity observed in the scanned window", not "inactive".
                let recent_activity = pool
                    .last_activity_block
                    .map(|activity| activity >= window_from)
                    .unwrap_or(false);
                if let Some(activity_block) = pool.last_activity_block {
                    outcome.metrics.push(ObservedMetric {
                        metric: "last_activity_block",
                        value: Some(activity_block as f64),
                        value_text: Some(activity_block.to_string()),
                        block_number: Some(activity_block),
                        source: "onchain",
                        provenance: Some(
                            "swap/activity log observed in discovery scan".to_string(),
                        ),
                    });
                }
                outcome.metrics.push(ObservedMetric {
                    metric: "recent_activity",
                    value: Some(recent_activity as u8 as f64),
                    value_text: Some(recent_activity.to_string()),
                    block_number: Some(block),
                    source: "onchain",
                    provenance: Some(
                        if pool.last_activity_block.is_some() {
                            "activity log within discovery window"
                        } else {
                            "no activity log observed in scanned window"
                        }
                        .to_string(),
                    ),
                });
                if let Some(tvl) = pool.tvl_usd {
                    outcome.metrics.push(ObservedMetric {
                        metric: "tvl_usd_reported",
                        value: Some(tvl),
                        value_text: Some(tvl.to_string()),
                        block_number: None,
                        source: "remote",
                        provenance: Some("discovered_pool.market_fields".to_string()),
                    });
                }
                let state = if verified_this {
                    fetch_validated_state(&rpc, pool, block, balancer_vault).await
                } else {
                    None
                };
                let scope = validation_scope(pool.dex_type);
                // Quote/replay capabilities are per-pool: only a state whose
                // actual math produces a quote and a replayable post-swap state
                // may claim them. A family whitelist alone is not evidence.
                if let Some(state) = state.as_ref() {
                    for capability in probe_backed_capabilities(state, sample_amount, block) {
                        if let Some(existing) = outcome
                            .capabilities
                            .iter_mut()
                            .find(|existing| existing.capability == capability.capability)
                        {
                            *existing = capability;
                        } else {
                            outcome.capabilities.push(capability);
                        }
                    }
                }
                let (execution_state, execution_reason) =
                    execution_capability(pool.dex_type, state.as_ref(), balancer_vault, routers);
                outcome.capabilities.push(ObservedCapability {
                    capability: "execution",
                    scope,
                    state: execution_state,
                    block_number: Some(block),
                    reason: Some(execution_reason.to_string()),
                });
                if let Some(state) = state.as_ref() {
                    if let Some(metric) = onchain_tvl_metric(
                        state,
                        token_prices,
                        token_cache,
                        block,
                        now_secs,
                        tvl_price_max_age_secs,
                    ) {
                        outcome.metrics.push(metric);
                    }
                }
                anyhow::Ok(Some((
                    key,
                    observation_id,
                    outcome,
                    state,
                    verified_this,
                    scope,
                    is_drained,
                )))
            }
        })
        .buffer_unordered(rpc_concurrency);
    while let Some(result) = stream.next().await {
        if let Some((key, observation_id, outcome, state, verified_this, scope, is_drained)) =
            result?
        {
            if let Some(state) = state.as_ref() {
                if !is_drained {
                    for amount in quote_probe_amounts {
                        probes.extend(quote_probes_from_state(
                            chain_id,
                            state,
                            *amount as u128,
                            block,
                            hash.clone(),
                            scope,
                        ));
                    }
                }
            }
            let evidence = outcome.into_evidence(key.clone(), observation_id);
            cache.record_validation_evidence(&evidence)?;
            if is_drained {
                drained_keys.push(key);
            }
            verified += usize::from(verified_this);
        }
    }
    cache.record_quote_probes(&probes)?;
    cache.refresh_quote_probe_freshness(block, quote_max_lag_blocks)?;
    // Drained verdicts suspend tradability after the freshness pass (which
    // would otherwise revive the staled probes). Master rows and evidence are
    // retained; a later fresh verification revives the pool.
    for key in &drained_keys {
        cache.mark_pool_probes_stale(key)?;
    }
    cache.admit_execution_scopes(0)?;
    let quoteable = cache.quoteable_pool_keys()?.len();
    let simulation_ready = cache.simulation_ready_pool_keys()?.len();
    let execution_ready = cache.execution_ready_pool_keys()?.len();
    progress.log(&format!(
        "Stage 4 validation: verified {verified} of {} pool(s), {} quote probe(s); inventory quoteable={quoteable}, simulation-ready={simulation_ready}, execution-ready={execution_ready}",
        pools.len(),
        probes.len()
    ));
    Ok(())
}

pub async fn job_discover(
    config: &Config,
    opts: &DiscoverOpts,
    progress: &dyn JobProgress,
) -> anyhow::Result<DiscoverOutcome> {
    let mut opts = opts.clone();
    let (chain_name, chain_config) =
        validation::resolve_chain(config).context("failed to resolve chain configuration")?;
    validation::validate_chain_config_addresses(&chain_config)
        .context("chain configuration has invalid addresses")?;
    let chain_id = chain_name.chain_id();

    let source = opts.source.clone();
    anyhow::ensure!(
        matches!(
            source.as_str(),
            "onchain" | "remote" | "hybrid" | "receipts"
        ),
        "unknown discover source '{source}' (expected onchain|remote|hybrid|receipts)"
    );
    let is_remote_only = source == "remote";
    let is_hybrid = source == "hybrid";
    let mut is_receipts = source == "receipts";
    anyhow::ensure!(
        opts.receipt_batch_blocks > 0,
        "receipt_batch_blocks must be at least 1"
    );
    anyhow::ensure!(
        opts.rpc_concurrency > 0,
        "rpc_concurrency must be at least 1"
    );
    anyhow::ensure!(
        opts.quote_probe_amount > 0,
        "quote_probe_amount must be greater than zero"
    );
    anyhow::ensure!(
        opts.quote_probe_amounts.iter().all(|amount| *amount > 0),
        "quote_probe_amounts entries must be greater than zero"
    );
    anyhow::ensure!(
        !(opts.is_time_range && opts.is_cursor),
        "a run cannot be both a time-range and a cursor/page run"
    );
    anyhow::ensure!(
        !(opts.is_cursor && opts.incremental),
        "cursor/page runs cannot use incremental coverage reuse"
    );
    let enrich = opts.enrich;
    let mut remote_adapters = remote_registry_for_mode(&source, enrich);
    remote_adapters.dexscreener_enrich = opts.dexscreener_enrich;
    remote_adapters.defillama_market = opts.defillama_market;
    let should_fetch_enrichment = remote_adapters.any_enrichment_enabled();
    let configured_sources = config.discover.remote_sources.clone();
    let allow_external = enrich || matches!(source.as_str(), "remote" | "hybrid");
    let should_fetch_remote =
        remote_adapters.any_enabled() || (allow_external && !configured_sources.is_empty());

    let min_tvl_opt = opts.min_tvl.filter(|v| *v > 0.0);
    let max_pools_opt = opts.max_pools;
    let rpc_concurrency = opts.rpc_concurrency;
    let incremental = opts.incremental;
    let scan_type = if opts.is_time_range {
        TIME_RANGE_SCAN_TYPE
    } else if opts.is_cursor {
        CURSOR_SCAN_TYPE
    } else {
        DISCOVERY_SCAN_TYPE
    };
    let block_request_kind = if opts.is_time_range {
        "time_range"
    } else if opts.is_cursor {
        "cursor"
    } else {
        "block_range"
    };
    let health_check = opts.health_check;
    let json = opts.json;

    let setup = init_rpc(config, chain_name, true).await?;
    let rpc = setup.rpc;
    if is_receipts {
        if let Some(recent) = opts.receipt_recent_blocks {
            anyhow::ensure!(recent > 0, "receipt_recent_blocks must be at least 1");
            anyhow::ensure!(
                rpc.provider_count().await >= 2,
                "receipt_recent_blocks requires at least two configured RPC providers"
            );
        }
    }

    // Block range — not needed for pure remote mode.
    let (mut from, to) =
        resolve_scan_window(&rpc, config, &chain_config, chain_name, is_remote_only).await?;

    if is_receipts {
        let capabilities = BackendCapabilities::detect(&rpc, to).await;
        match capabilities.receipt_backend() {
            ReceiptBackend::BlockReceipts => {
                opts.receipt_tx_fallback = false;
                tracing::info!("receipt backend: eth_getBlockReceipts");
            }
            ReceiptBackend::TransactionReceiptFallback => {
                opts.receipt_tx_fallback = true;
                tracing::warn!(
                    "eth_getBlockReceipts unsupported; using batched eth_getTransactionReceipt"
                );
            }
            ReceiptBackend::GetLogs => {
                is_receipts = false;
                tracing::warn!(
                    "receipt backends unsupported; falling back to the measured getLogs path"
                );
            }
            ReceiptBackend::Unavailable => {
                anyhow::bail!(
                    "no local log acquisition backend is available \
                     (eth_getBlockReceipts, eth_getTransactionReceipt and eth_getLogs all failed)"
                );
            }
        }
    }

    let cache_path = config.effective_db_path(&chain_name);
    let cache = SqliteStore::open_with_chain_id(&cache_path, chain_id)?;

    if opts.is_cursor && !is_remote_only {
        let scan_source = if is_receipts { "receipts" } else { "getlogs" };
        if let Some(state) = cache.scan_cursor(
            chain_id,
            scan_source,
            CURSOR_SCAN_TYPE,
            DISCOVERY_SUBJECT,
            "cursor",
        )? {
            if let Some(cursor_block) = state.cursor_block {
                from = from.max(cursor_block.saturating_add(1));
            }
        }
    }

    // Continuous discovery is strictly local: return before any remote run or
    // adapter registry is created, so no indexer can be contacted.
    if opts.continuous {
        anyhow::ensure!(
            matches!(source.as_str(), "onchain" | "receipts"),
            "continuous discovery requires source onchain|receipts"
        );
        anyhow::ensure!(
            !enrich && !opts.dexscreener_enrich && !opts.defillama_market,
            "continuous discovery cannot enable remote enrichment"
        );
        return run_continuous_discovery(
            config,
            &chain_config,
            chain_name,
            &rpc,
            &cache,
            &opts,
            progress,
        )
        .await;
    }

    let scan_source = if is_receipts { "receipts" } else { "getlogs" };
    let head_hash = if is_remote_only {
        None
    } else {
        match rpc.get_block_hash(to).await {
            Ok(hash) => Some(hash),
            Err(error) => {
                tracing::warn!(
                    block = to,
                    "canonical head hash unavailable; continuing without reorg provenance: {error:#}"
                );
                None
            }
        }
    };
    let head_hash_text = head_hash.map(|hash| format!("{hash:?}"));
    if let Some(hash_text) = head_hash_text.as_deref() {
        let current_hash: alloy::primitives::B256 = hash_text
            .parse()
            .context("canonical head hash is not hex-encoded")?;
        crate::pool::discovery::reorg::detect_and_invalidate(
            &rpc,
            &cache,
            chain_id,
            scan_source,
            scan_type,
            DISCOVERY_SUBJECT,
            block_request_kind,
            to,
            current_hash,
        )
        .await
        .context("failed to check for a reorg before discovery")?;
    }

    register_discovery_sources(
        &cache,
        scan_source,
        should_fetch_remote,
        opts.enumerate_factories && !is_remote_only,
    )?;
    let run_id = new_run_id(
        chain_id,
        if is_remote_only {
            "remote"
        } else {
            scan_source
        },
    );
    let primary_source = if is_remote_only {
        "remote"
    } else {
        scan_source
    };
    let request_kind = if is_remote_only {
        "snapshot"
    } else {
        block_request_kind
    };
    cache.start_source_run(
        &run_id,
        chain_id,
        primary_source,
        request_kind,
        (!is_remote_only).then_some(from),
        (!is_remote_only).then_some(to),
        (opts.is_cursor && !is_remote_only)
            .then(|| opts.cursor_key.as_deref())
            .flatten(),
        head_hash_text.as_deref(),
    )?;
    let run_metadata = serde_json::json!({
        "source_mode": source,
        "from_block": from,
        "to_block": to,
        "head_hash": head_hash_text,
    })
    .to_string();
    let mut run_guard = SourceRunGuard {
        cache: &cache,
        run_id: &run_id,
        source: primary_source,
        metadata: run_metadata.clone(),
        status: "failed",
    };

    let mut remote_run_id: Option<String> = None;
    let mut remote_run_guard: Option<SourceRunGuard<'_>> = None;
    if should_fetch_remote && !is_remote_only {
        remote_run_id = Some(new_run_id(chain_id, "remote"));
        let id = remote_run_id.as_deref().context("remote run id missing")?;
        cache.start_source_run(
            id,
            chain_id,
            "remote",
            "snapshot",
            None,
            None,
            None,
            head_hash_text.as_deref(),
        )?;
        remote_run_guard = Some(SourceRunGuard {
            cache: &cache,
            run_id: id,
            source: "remote",
            metadata: run_metadata.clone(),
            status: "failed",
        });
    }

    let mut token_cache = TokenCache::warm(chain_id);
    match TokenCache::load(&cache) {
        Ok(persisted) => token_cache.merge(persisted),
        Err(e) => tracing::warn!("Failed to load token cache from SQLite: {e:#}"),
    }

    if opts.validate_only {
        anyhow::ensure!(
            opts.validate_onchain,
            "validate_only requires validate_onchain=true"
        );
        let pools: Vec<DiscoveredPool> = cache
            .list_discovered_pools()?
            .into_iter()
            .map(DiscoveredPool::from)
            .collect();
        let token_prices = token_prices_for_pools(chain_name, &pools, opts.onchain_tvl).await;
        validate_discovered_universe(
            &rpc,
            &cache,
            &pools,
            0,
            to,
            head_hash_text.as_deref(),
            chain_config.balancer_vault,
            &venue_routers(&chain_config),
            &opts.probe_amounts(),
            opts.quote_max_lag_blocks,
            opts.tvl_price_max_age_secs,
            opts.rpc_concurrency,
            &token_prices,
            &token_cache,
            &HashSet::new(),
            progress,
        )
        .await?;
        run_guard.status = "complete";
        progress.log(&format!(
            "Validation-only pass complete for {} pool(s)",
            pools.len()
        ));
        return Ok(DiscoverOutcome {
            pools_found: pools.len(),
            active_blocks: 0,
            remote_count: 0,
            pools,
            rpc_metrics: Some(rpc.metrics_snapshot()),
        });
    }

    // start-block guard.
    if !is_remote_only {
        if let Ok(by_factory) = cache.earliest_creation_block_by_factory() {
            for (factory, first_block) in by_factory {
                if let Some(cfg_start) = chain_config.pool_discovery_start_block {
                    if cfg_start > first_block {
                        tracing::warn!(
                            "pool_discovery_start_block ({cfg_start}) is later than the first \
                             observed pool-creation block ({first_block}) for factory {factory}"
                        );
                    }
                }
            }
        }
    }

    // incremental mode.
    // When the on-chain window is already covered, pure onchain exits early.
    // Hybrid/remote still continue so aggregator TVL ranking can refresh.
    let mut skip_onchain_scan = false;
    let scan_ranges: Vec<(u64, u64)> = if is_remote_only {
        Vec::new()
    } else if incremental {
        let completed =
            cache.exhaustive_scan_ranges(chain_id, scan_source, scan_type, DISCOVERY_SUBJECT)?;
        let ranges = uncovered_scan_ranges(from, to, &completed);
        if ranges.is_empty() {
            if should_fetch_remote {
                progress.log(
                    "Incremental mode: on-chain range already covered; refreshing remote ranking.",
                );
                skip_onchain_scan = true;
            } else {
                progress.log("Incremental mode: on-chain range already covered. No scan needed.");
                run_guard.status = "complete";
                if let Some(guard) = remote_run_guard.as_mut() {
                    guard.status = "complete";
                }
                return Ok(DiscoverOutcome {
                    pools_found: 0,
                    active_blocks: 0,
                    remote_count: 0,
                    pools: Vec::new(),
                    rpc_metrics: Some(rpc.metrics_snapshot()),
                });
            }
        } else {
            progress.log(&format!(
                "Incremental mode: coverage gaps {ranges:?} (completed {completed:?})"
            ));
        }
        ranges
    } else {
        vec![(from, to)]
    };

    let range_label = if scan_ranges.is_empty() {
        format!("{from}-{to}")
    } else {
        scan_ranges
            .iter()
            .map(|(a, b)| format!("{a}-{b}"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    progress.log(&format!(
        "Pool discovery — chain {chain_name}, sources: {source}, blocks {range_label} (json={json})"
    ));

    if is_receipts && !scan_ranges.is_empty() {
        let scan_blocks: u64 = scan_ranges
            .iter()
            .map(|(a, b)| b.saturating_sub(*a) + 1)
            .sum();
        let batches = scan_blocks / opts.receipt_batch_blocks
            + u64::from(scan_blocks % opts.receipt_batch_blocks != 0);
        // Public peers measured ~0.37 s per 4-block receipt batch in Phase 0.
        let approx_hours = (batches as f64 * 0.37) / (opts.rpc_concurrency.max(1) as f64) / 3600.0;
        progress.log(&format!(
            "Receipt discovery cost estimate: {scan_blocks} blocks ≈ {batches} batch POSTs \
             (≈ {approx_hours:.1} h on public peers at concurrency {}); use a short --blocks range first",
            opts.rpc_concurrency.max(1)
        ));
    }

    let factories = ResolvedFactories::from_chain_config(&chain_config, chain_name);

    // factory/event scan.
    let (all_pools, all_active_blocks) = if is_remote_only || skip_onchain_scan {
        (Vec::new(), HashSet::new())
    } else {
        let disc_config = discovery_config_for(
            &config,
            chain_name,
            &factories,
            &opts,
            Some(&token_cache),
            Some(&cache),
        );
        let mut pools = Vec::new();
        let mut active = HashSet::new();
        for (range_from, range_to) in &scan_ranges {
            let outcome = scan_discovery_window(
                &rpc,
                &cache,
                scan_source,
                *range_from,
                *range_to,
                &disc_config,
                progress,
                &opts,
                is_receipts,
                &run_id,
                head_hash_text.as_deref(),
                scan_type,
                block_request_kind,
                incremental,
            )
            .await?;
            pools.extend(outcome.pools);
            active.extend(outcome.active_blocks);
        }
        (pools, active)
    };

    let enumerated_count = if opts.enumerate_factories && !is_remote_only && !skip_onchain_scan {
        match run_factory_enumeration(
            &rpc,
            &cache,
            &factories,
            &opts,
            to,
            head_hash_text.as_deref(),
            progress,
        )
        .await
        {
            Ok(count) => count,
            Err(error) => {
                tracing::warn!("factory enumeration failed: {error:#}");
                progress.log(&format!("Factory enumeration failed: {error:#}"));
                0
            }
        }
    } else {
        0
    };

    // Phases 2+3: remote sourcing + dedup/merge.
    let mut remote_pools: Vec<DiscoveredPool> = Vec::new();
    if should_fetch_remote {
        let remote_result = fetch_remote(
            chain_name,
            Some(max_pools_opt),
            min_tvl_opt,
            &remote_adapters,
            &configured_sources,
        )
        .await;
        if let Some(guard) = remote_run_guard.as_mut() {
            guard.metadata = serde_json::json!({
                "source_mode": source,
                "coverage": remote_result.coverage.as_str(),
                "cursor_key": remote_result.cursor_key,
                "snapshot_hash": remote_result.snapshot_hash,
                "cost": remote_result.cost,
                "errors": &remote_result.errors,
            })
            .to_string();
        }
        let bookkeeping_run = remote_run_id.as_deref().unwrap_or(&run_id);
        match record_remote_bootstrap_window(
            &cache,
            chain_id,
            bookkeeping_run,
            to,
            head_hash_text.as_deref(),
            &remote_result,
        ) {
            Ok(outcome) => progress.log(&format!(
                "Remote bootstrap window: {} ({}, cursor_advanced={})",
                outcome.state, outcome.coverage, outcome.cursor_advanced
            )),
            Err(error) => {
                tracing::warn!("failed to record remote bootstrap scan window: {error:#}")
            }
        }
        remote_pools = remote_result.values;
        progress.log(&format!(
            "Remote pool sources: {} pool(s)",
            remote_pools.len()
        ));
        // Append source-attributed evidence before the vector is merged into
        // the on-chain universe (remote-only mode records it once as primary).
        if !is_remote_only {
            let context = ObservationContext {
                run_id: remote_run_id.as_deref(),
                block_hash: head_hash_text.as_deref(),
                ..Default::default()
            };
            let _ = persist_universe_with_source_context(
                &cache,
                &remote_pools,
                "remote",
                "remote_enrich",
                "external",
                context,
            );
        }
    }

    let mut pools: Vec<DiscoveredPool> = dedup_by_address(all_pools);
    let remote_count = remote_pools.len();
    if is_remote_only {
        pools = dedup_by_address(remote_pools);
    } else if is_hybrid {
        pools = remote_src::merge_pools(pools, remote_pools);
    } else if enrich && !remote_pools.is_empty() {
        enrich_from_remote(&mut pools, &remote_pools);
    }

    // Market-only enrichment never changes pool identity or adds rows.
    if should_fetch_enrichment {
        let slug = chain_name.to_string();
        let enrichment = remote_adapters.enrich_market_data(&slug, &mut pools).await;
        for error in &enrichment.errors {
            tracing::warn!(
                source = %error.kind.as_str(),
                "market enrichment adapter failed: {}",
                error.message
            );
        }
        progress.log(&format!(
            "Market enrichment coverage {}: {} error(s)",
            enrichment.coverage.as_str(),
            enrichment.errors.len()
        ));
    }

    // Explorer-like ordering for display. Inventory rows are never dropped.
    if should_fetch_remote {
        pools = apply_explorer_ranking(pools, min_tvl_opt, max_pools_opt);
        progress.log(&format!(
            "Explorer display order: {} pool(s) (min_tvl={:?}, max_pools={}); inventory unchanged",
            pools.len(),
            min_tvl_opt,
            max_pools_opt
        ));
    }

    // resolve missing CL metadata (opt-in).
    if opts.resolve_remote_metadata && !pools.is_empty() {
        let targets: Vec<Address> = pools
            .iter()
            .filter(|p| p.address != Address::ZERO && (p.fee == 0 || p.tick_spacing.is_none()))
            .map(|p| p.address)
            .collect();
        if !targets.is_empty() {
            match crate::rpc::multicall::resolve_pool_metadata(&rpc, &targets, rpc_concurrency)
                .await
            {
                Ok(resolved) => {
                    let mut filled = 0usize;
                    for p in pools.iter_mut() {
                        let Some(m) = resolved.get(&p.address) else {
                            continue;
                        };
                        if p.token0.is_zero() {
                            if let Some(t) = m.token0 {
                                p.token0 = t;
                            }
                        }
                        if p.token1.is_zero() {
                            if let Some(t) = m.token1 {
                                p.token1 = t;
                            }
                        }
                        if p.fee == 0 {
                            if let Some(fee) = m.fee {
                                p.fee = fee;
                            }
                        }
                        if p.tick_spacing.is_none() {
                            p.tick_spacing = m.tick_spacing;
                        }
                        filled += 1;
                    }
                    progress.log(&format!(
                        "Metadata resolution: updated {filled} of {} CL pool(s) via Multicall3",
                        targets.len()
                    ));
                }
                Err(e) => tracing::warn!("Remote metadata resolution failed: {e:#}"),
            }
        }
    }

    // Stage 4: health probes inform validation evidence but never remove a
    // pool from Master Inventory. Zero-liquidity, paused, and stale pools stay
    // persisted with suspended readiness so they can be revived by later scans.
    let mut drained_addresses: HashSet<Address> = HashSet::new();
    if health_check && !pools.is_empty() {
        let before = pools.len();
        let (checked, removed) = crate::pool::discovery::health_check_pools(
            &rpc,
            pools.clone(),
            rpc_concurrency,
            chain_config.balancer_vault,
        )
        .await;
        let alive: HashSet<Address> = checked.iter().map(|pool| pool.address).collect();
        drained_addresses = pools
            .iter()
            .filter(|pool| !alive.contains(&pool.address))
            .map(|pool| pool.address)
            .collect();
        progress.log(&format!(
            "Health check: {removed} of {before} pool(s) report drained/paused; all retained in Master Inventory ({} probed)",
            checked.len()
        ));
    }

    // Persist the authoritative universe, then append external evidence with
    // its own (lower) authority. Both paths go through the inventory writer.
    let observation_context = ObservationContext {
        run_id: Some(&run_id),
        block_hash: head_hash_text.as_deref(),
        ..Default::default()
    };
    let persisted = if is_remote_only {
        persist_universe_with_source_context(
            &cache,
            &pools,
            "remote",
            "remote_scan",
            "external",
            observation_context,
        )
    } else {
        persist_universe_with_source_context(
            &cache,
            &pools,
            "discovery",
            "factory_scan",
            "onchain",
            observation_context,
        )
    };
    run_guard.status = "complete";
    if let Some(guard) = remote_run_guard.as_mut() {
        guard.status = "complete";
    }
    if persisted > 0 {
        progress.log(&format!("Cached {persisted} pool(s) to {cache_path}"));
    }

    // Stage 4: attach protocol-correct on-chain evidence, scoped quote probes,
    // and readiness flags while retaining every Master row. Remote-only
    // bootstrap candidates are validated against the current canonical head
    // too, so external rows become authoritative only through on-chain proof.
    if opts.validate_onchain {
        let (validation_hash, window_from) = if is_remote_only {
            let hash = match rpc.get_block_hash(to).await {
                Ok(hash) => Some(format!("{hash:?}")),
                Err(error) => {
                    tracing::warn!(
                        block = to,
                        "remote-only validation head hash unavailable; continuing without reorg provenance: {error:#}"
                    );
                    None
                }
            };
            // Remote rows carry unknown creation blocks; no scanned window
            // exists, so nothing counts as a recent creation.
            (hash, to)
        } else {
            (head_hash_text.clone(), from)
        };
        let token_prices = token_prices_for_pools(chain_name, &pools, opts.onchain_tvl).await;
        if let Err(error) = validate_discovered_universe(
            &rpc,
            &cache,
            &pools,
            window_from,
            to,
            validation_hash.as_deref(),
            chain_config.balancer_vault,
            &venue_routers(&chain_config),
            &opts.probe_amounts(),
            opts.quote_max_lag_blocks,
            opts.tvl_price_max_age_secs,
            opts.rpc_concurrency,
            &token_prices,
            &token_cache,
            &drained_addresses,
            progress,
        )
        .await
        {
            tracing::warn!("Stage 4 validation incomplete: {error:#}");
            progress.log(&format!("Stage 4 validation incomplete: {error:#}"));
        }
    } else {
        progress.log("Stage 4 validation disabled by configuration");
    }

    progress.log(&format!(
        "Found {} pool(s) in {} active blocks (remote={}, factory_enumeration={})",
        pools.len(),
        all_active_blocks.len(),
        remote_count,
        enumerated_count,
    ));

    Ok(DiscoverOutcome {
        pools_found: pools.len(),
        active_blocks: all_active_blocks.len(),
        remote_count,
        pools,
        rpc_metrics: Some(rpc.metrics_snapshot()),
    })
}

/// Run one discovery window described by Unix timestamps instead of block
/// numbers. The resolved blocks are stamped as `time_range` so incremental
/// `block_range` coverage cannot satisfy or be satisfied by this run.
pub async fn job_discover_time_range(
    config: &Config,
    opts: &DiscoverOpts,
    from_ts: u64,
    to_ts: u64,
    progress: &dyn JobProgress,
) -> anyhow::Result<DiscoverOutcome> {
    let (chain_name, _) =
        validation::resolve_chain(config).context("failed to resolve chain configuration")?;
    let setup = init_rpc(config, chain_name, true).await?;
    let (from, to) = resolve_time_window(&setup.rpc, from_ts, to_ts)
        .await
        .context("failed to resolve time range to blocks")?;
    drop(setup);

    let mut time_config = config.clone();
    time_config.days = None;
    time_config.blocks = None;
    time_config.block = None;
    time_config.from_block = Some(from);
    time_config.to_block = Some(to);
    let mut time_opts = opts.clone();
    time_opts.is_time_range = true;
    job_discover(&time_config, &time_opts, progress).await
}

/// Resume one opaque cursor/page run. The numeric block range is the local
/// anchor required by Stage 3 coverage checks; `cursor_key` is persisted as an
/// opaque token on a separate `cursor` scan cursor.
pub async fn job_discover_cursor_page(
    config: &Config,
    opts: &DiscoverOpts,
    cursor_key: Option<&str>,
    from_block: u64,
    to_block: u64,
    progress: &dyn JobProgress,
) -> anyhow::Result<DiscoverOutcome> {
    anyhow::ensure!(from_block <= to_block, "cursor page range is inverted");
    let mut page_config = config.clone();
    page_config.days = None;
    page_config.blocks = None;
    page_config.block = None;
    page_config.from_block = Some(from_block);
    page_config.to_block = Some(to_block);
    let mut page_opts = opts.clone();
    page_opts.is_cursor = true;
    page_opts.cursor_key = cursor_key.map(str::to_string);
    job_discover(&page_config, &page_opts, progress).await
}

async fn resolve_scan_window(
    rpc: &RpcClient,
    config: &Config,
    chain_config: &ChainConfig,
    chain_name: ChainName,
    is_remote_only: bool,
) -> anyhow::Result<(u64, u64)> {
    match config.range_spec() {
        Ok(mode) => {
            let resolver = RangeResolver::new(rpc.clone());
            let resolved = resolver.resolve(&mode.resolve()).await?;
            Ok((resolved.start_block, resolved.end_block))
        }
        Err(e) => {
            let err_msg = e.to_string();
            if !err_msg.contains("no block range specified") {
                anyhow::bail!("{err_msg}");
            }
            if is_remote_only {
                Ok((0u64, rpc.get_block_number().await.unwrap_or(0)))
            } else {
                let to = rpc.get_block_number().await?;
                if let Some(days) = config.discover.lookback_days {
                    if days == 0 {
                        anyhow::bail!(
                            "discover.lookback_days must be >= 1 for chain '{chain_name}'"
                        );
                    }
                    let span =
                        days.saturating_mul(crate::chain::timing::blocks_per_day(chain_name));
                    let from = to.saturating_sub(span);
                    tracing::info!(
                        "No block range specified. Using last {days} day(s) ({from}-{to}) for chain '{chain_name}'."
                    );
                    return Ok((from, to));
                }
                // Prefer a lookback window (last N blocks) over an absolute
                // historical start — keeps default hybrid/on-chain discovery fast.
                if let Some(lookback) = chain_config.pool_discovery_lookback_blocks {
                    if lookback == 0 {
                        anyhow::bail!(
                            "pool_discovery_lookback_blocks must be >= 1 for chain '{chain_name}'"
                        );
                    }
                    let from = to.saturating_sub(lookback.saturating_sub(1));
                    tracing::info!(
                        "No block range specified. Using last {lookback} blocks ({from}-{to}) for chain '{chain_name}'."
                    );
                    Ok((from, to))
                } else if let Some(from) = chain_config.pool_discovery_start_block {
                    tracing::info!(
                        "No block range specified. Using pool_discovery_start_block ({from}) from config."
                    );
                    Ok((from, to))
                } else {
                    anyhow::bail!(
                        "no block range specified and neither pool_discovery_lookback_blocks nor \
                         pool_discovery_start_block configured for chain '{chain_name}'"
                    )
                }
            }
        }
    }
}

/// Block ranges still missing inside `[desired_from, desired_to]` after applying
/// contiguous, completed scan windows for one source and scan type.
pub(crate) fn uncovered_scan_ranges(
    desired_from: u64,
    desired_to: u64,
    completed: &[(u64, u64)],
) -> Vec<(u64, u64)> {
    if desired_from > desired_to {
        return Vec::new();
    }
    let mut next = desired_from;
    let mut out = Vec::new();
    for &(from, to) in completed {
        if to < next {
            continue;
        }
        if from > desired_to {
            break;
        }
        if from > next {
            out.push((next, from.saturating_sub(1).min(desired_to)));
        }
        next = next.max(to.saturating_add(1));
        if next > desired_to {
            return out;
        }
    }
    if next <= desired_to {
        out.push((next, desired_to));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dex_type::DexType;
    use alloy::primitives::address;

    #[test]
    fn onchain_discovery_selects_no_external_adapters() {
        let continuous = remote_registry_for_mode("onchain", false);
        assert_eq!(continuous, remote_src::RemoteAdapterRegistry::none());
        assert!(!continuous.any_enabled());

        assert!(remote_registry_for_mode("hybrid", false).any_enabled());
        assert!(remote_registry_for_mode("remote", false).any_enabled());
        assert!(remote_registry_for_mode("onchain", true).any_enabled());
    }

    #[test]
    fn uncovered_ranges_use_only_contiguous_completed_windows() {
        assert_eq!(
            uncovered_scan_ranges(1_000, 5_000, &[]),
            vec![(1_000, 5_000)]
        );
        assert!(uncovered_scan_ranges(1_000, 5_000, &[(1_000, 5_000)]).is_empty());
        assert_eq!(
            uncovered_scan_ranges(1_000, 5_000, &[(2_000, 4_000)]),
            vec![(1_000, 1_999), (4_001, 5_000)]
        );
        assert_eq!(
            uncovered_scan_ranges(1_000, 5_000, &[(100, 200)]),
            vec![(1_000, 5_000)]
        );
        assert_eq!(
            uncovered_scan_ranges(
                1_000,
                5_000,
                &[(1_000, 1_500), (1_501, 3_000), (4_000, 5_000)]
            ),
            vec![(3_001, 3_999)]
        );
    }

    #[test]
    fn receipt_window_is_partial_until_every_range_succeeds() {
        let store = SqliteStore::open_with_chain_id(":memory:", 43114).unwrap();
        let claim = store
            .claim_window(
                43114,
                "receipts",
                DISCOVERY_SCAN_TYPE,
                DISCOVERY_SUBJECT,
                100,
                200,
            )
            .unwrap();

        mark_receipt_scan_window(&store, &claim.window_key, 200, &[(101, 102)]).unwrap();
        assert!(store
            .completed_scan_ranges(43114, "receipts", DISCOVERY_SCAN_TYPE, DISCOVERY_SUBJECT,)
            .unwrap()
            .is_empty());

        mark_receipt_scan_window(&store, &claim.window_key, 200, &[]).unwrap();
        assert_eq!(
            store
                .completed_scan_ranges(43114, "receipts", DISCOVERY_SCAN_TYPE, DISCOVERY_SUBJECT,)
                .unwrap(),
            vec![(100, 200)]
        );
    }

    fn temp_store(tag: &str) -> (SqliteStore, std::path::PathBuf) {
        let dir =
            std::env::temp_dir().join(format!("mev_scout_persist_{}_{}", tag, std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("cache.db");
        (SqliteStore::open(&path).unwrap(), path)
    }

    #[test]
    fn persist_universe_roundtrips_remote_pools_with_dex_type() {
        let (store, path) = temp_store("roundtrip");

        let t0 = address!("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
        let t1 = address!("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb");
        let pools = vec![
            DiscoveredPool::new(
                address!("1111111111111111111111111111111111111111"),
                t0,
                t1,
                0,
                DexType::UniswapV3,
                0,
            )
            .with_tvl_usd(Some(50_000.0)),
            DiscoveredPool::new(
                address!("2222222222222222222222222222222222222222"),
                t0,
                t1,
                0,
                DexType::TraderJoeLB,
                0,
            ),
            DiscoveredPool::new(
                address!("3333333333333333333333333333333333333333"),
                t0,
                t1,
                0,
                DexType::Pendle,
                0,
            ),
            DiscoveredPool::new(
                address!("4444444444444444444444444444444444444444"),
                Address::ZERO,
                t1,
                3000,
                DexType::UniswapV3,
                0,
            ),
        ];

        let persisted = persist_universe(&store, &pools);
        assert_eq!(persisted, 4, "zero-token rows stay in the Master Inventory");
        drop(store);

        let store = SqliteStore::open(&path).unwrap();
        for p in pools.iter().take(3) {
            let got = store
                .get_discovered_pool(&p.address)
                .unwrap()
                .unwrap_or_else(|| panic!("pool {} missing after round-trip", p.address));
            assert_eq!(got.address, p.address);
            assert_eq!(got.dex_type, p.dex_type);
            assert_eq!(got.token0, p.token0);
            assert_eq!(got.token1, p.token1);
            assert_eq!(got.tvl_usd, p.tvl_usd);
        }
        let provisional = store
            .get_discovered_pool(&address!("4444444444444444444444444444444444444444"))
            .unwrap()
            .expect("zero-token pool is retained as provisional");
        assert_eq!(provisional.token0, Address::ZERO);
    }

    #[test]
    fn persist_universe_second_sparser_run_never_clobbers_cached_row() {
        let (store, _path) = temp_store("merge");

        let addr = address!("5555555555555555555555555555555555555555");
        let t0 = address!("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
        let t1 = address!("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb");

        let rich = vec![DiscoveredPool::new(
            addr,
            t0,
            t1,
            500,
            DexType::UniswapV3,
            100,
        )];
        assert_eq!(persist_universe(&store, &rich), 1);

        let sparse = vec![DiscoveredPool::new(addr, t0, t1, 0, DexType::UniswapV2, 0)];
        assert_eq!(persist_universe(&store, &sparse), 1);

        let got = store.get_discovered_pool(&addr).unwrap().unwrap();
        assert_eq!(got.dex_type, DexType::UniswapV3);
        assert_eq!(got.fee, 500);
        assert_eq!(got.creation_block, 100);
    }

    #[tokio::test]
    async fn failed_getlogs_scan_records_failed_window_without_completing_coverage() {
        use crate::progress::NoopProgress;
        use rusqlite::params;
        use serde_json::{json, Value};
        use wiremock::matchers::method;
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(move |request: &wiremock::Request| {
                let call: Value = serde_json::from_slice(&request.body).unwrap();
                let id = call["id"].clone();
                if call["method"] == "eth_blockNumber" {
                    ResponseTemplate::new(200).set_body_json(json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": "0x100",
                    }))
                } else {
                    ResponseTemplate::new(200).set_body_json(json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "error": { "code": -32000, "message": "forced getLogs failure" },
                    }))
                }
            })
            .mount(&server)
            .await;

        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "mev_scout_getlogs_failure_{}_{nonce}.sqlite",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        let cache = SqliteStore::open_with_chain_id(&path, 43114).unwrap();
        cache.note_discovery_scan(40, 50).unwrap();
        drop(cache);

        let mut config = Config::default();
        config.chain = ChainName::Avalanche;
        config.rpc.rpc_url = Some(server.uri());
        config.rpc.rpc_urls.clear();
        config.rpc.rps_limit = 0.0;
        config.output.db_path = path.to_string_lossy().into_owned();
        config.from_block = Some(51);
        config.to_block = Some(60);
        let mut opts = DiscoverOpts {
            source: "onchain".to_string(),
            batch_size: 10,
            factory_batch_size: Some(10),
            rpc_concurrency: 1,
            health_check: false,
            resolve_remote_metadata: false,
            ..Default::default()
        };

        let result = job_discover(&config, &opts, &NoopProgress).await;
        assert!(
            result.is_err(),
            "failed getLogs must fail the discovery job"
        );

        let cache = SqliteStore::open_with_chain_id(&path, 43114).unwrap();
        assert_eq!(
            cache.discovery_watermark().unwrap(),
            Some((40, 50)),
            "failed ranges must remain retryable"
        );
        {
            let conn = cache.raw_connection_for_test();
            let (state, coverage, cursor, last_error): (
                String,
                String,
                Option<i64>,
                Option<String>,
            ) = conn
                .query_row(
                    "SELECT state, coverage, cursor_block, last_error FROM scan_window
                     WHERE chain_id = 43114 AND source = 'getlogs'
                       AND scan_type = ?1 AND subject = ?2",
                    params![DISCOVERY_SCAN_TYPE, DISCOVERY_SUBJECT],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .unwrap();
            assert_eq!(state, "failed");
            assert_eq!(coverage, "unknown");
            assert_eq!(cursor, None);
            assert_eq!(last_error.as_deref(), Some("scan failed; see job log"));
            assert!(!last_error.unwrap().contains(&server.uri()));
        }
        assert!(cache
            .completed_scan_ranges(43114, "getlogs", DISCOVERY_SCAN_TYPE, DISCOVERY_SUBJECT,)
            .unwrap()
            .is_empty());

        let success_server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(move |request: &wiremock::Request| {
                let call: Value = serde_json::from_slice(&request.body).unwrap();
                let id = call["id"].clone();
                let result = if call["method"] == "eth_blockNumber" {
                    json!("0x100")
                } else {
                    json!([])
                };
                ResponseTemplate::new(200).set_body_json(json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": result,
                }))
            })
            .mount(&success_server)
            .await;
        config.rpc.rpc_url = Some(success_server.uri());
        opts.incremental = true;
        let retry = job_discover(&config, &opts, &NoopProgress)
            .await
            .expect("failed range must be retryable");
        assert_eq!(retry.pools_found, 0);
        assert_eq!(
            cache
                .completed_scan_ranges(43114, "getlogs", DISCOVERY_SCAN_TYPE, DISCOVERY_SUBJECT,)
                .unwrap(),
            vec![(51, 60)]
        );
        assert_eq!(cache.discovery_watermark().unwrap(), Some((40, 50)));
    }

    #[tokio::test]
    async fn cursor_page_advances_only_on_a_contiguous_exhaustive_window() {
        use crate::progress::NoopProgress;
        use serde_json::{json, Value};
        use wiremock::matchers::method;
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(move |request: &wiremock::Request| {
                let call: Value = serde_json::from_slice(&request.body).unwrap();
                let id = call["id"].clone();
                let result = match call["method"].as_str().unwrap_or_default() {
                    "eth_chainId" => json!("0xa86a"),
                    "eth_blockNumber" => json!("0x100"),
                    "eth_getLogs" => json!([]),
                    // Provenance is optional; an unavailable hash cannot make
                    // coverage exhaustive by itself.
                    _ => {
                        return ResponseTemplate::new(200).set_body_json(json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "error": {"code": -32000, "message": "unsupported"},
                        }));
                    }
                };
                ResponseTemplate::new(200).set_body_json(json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": result,
                }))
            })
            .mount(&server)
            .await;

        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "mev_scout_cursor_page_{}_{nonce}.sqlite",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);

        let mut config = Config::default();
        config.chain = ChainName::Avalanche;
        config.rpc.rpc_url = Some(server.uri());
        config.rpc.rpc_urls.clear();
        config.rpc.rps_limit = 0.0;
        config.output.db_path = path.to_string_lossy().into_owned();
        config.from_block = Some(100);
        config.to_block = Some(101);
        let opts = DiscoverOpts {
            source: "onchain".to_string(),
            batch_size: 1,
            factory_batch_size: Some(1),
            rpc_concurrency: 1,
            health_check: false,
            resolve_remote_metadata: false,
            ..Default::default()
        };

        job_discover_cursor_page(&config, &opts, Some("page-2"), 100, 101, &NoopProgress)
            .await
            .expect("first page must complete");
        let cache = SqliteStore::open_with_chain_id(&path, 43114).unwrap();
        let cursor = cache
            .scan_cursor(
                43114,
                "getlogs",
                CURSOR_SCAN_TYPE,
                DISCOVERY_SUBJECT,
                "cursor",
            )
            .unwrap()
            .unwrap();
        assert_eq!(cursor.cursor_block, Some(101));
        assert_eq!(cursor.cursor_key.as_deref(), Some("page-2"));

        config.from_block = Some(201);
        config.to_block = Some(300);
        job_discover_cursor_page(&config, &opts, Some("page-3"), 201, 300, &NoopProgress)
            .await
            .expect("a non-contiguous page must still scan without advancing the cursor");
        let cursor = cache
            .scan_cursor(
                43114,
                "getlogs",
                CURSOR_SCAN_TYPE,
                DISCOVERY_SUBJECT,
                "cursor",
            )
            .unwrap()
            .unwrap();
        assert_eq!(
            cursor.cursor_block,
            Some(101),
            "a complete but non-adjacent page must not move the cursor"
        );
        assert_eq!(cursor.cursor_key.as_deref(), Some("page-2"));
    }

    #[tokio::test]
    async fn continuous_onchain_discovery_completes_with_all_external_sources_disabled() {
        use crate::progress::ProgressEvent;
        use serde_json::{json, Value};
        use std::sync::atomic::AtomicBool;
        use wiremock::matchers::method;
        use wiremock::{Mock, MockServer, ResponseTemplate};

        struct CancelAfterFirstWindow(AtomicBool);

        impl JobProgress for CancelAfterFirstWindow {
            fn emit(&self, _evt: ProgressEvent) {}
            fn log(&self, line: &str) {
                if line.contains("Continuous discovery: window") {
                    self.0.store(true, Ordering::SeqCst);
                }
            }
            fn cancelled(&self) -> bool {
                self.0.load(Ordering::SeqCst)
            }
        }

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(move |request: &wiremock::Request| {
                let call: Value = serde_json::from_slice(&request.body).unwrap();
                let id = call["id"].clone();
                let method = call["method"].as_str().unwrap_or_default();
                let result = match method {
                    "eth_blockNumber" => json!("0x100"),
                    "eth_getLogs" => json!([]),
                    "eth_chainId" => json!("0xa86a"),
                    // Hash lookup failure is tolerated: continuity must not
                    // depend on reorg provenance being available.
                    _ => {
                        return ResponseTemplate::new(200).set_body_json(json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "error": {"code": -32000, "message": "unsupported"},
                        }));
                    }
                };
                ResponseTemplate::new(200).set_body_json(json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": result,
                }))
            })
            .mount(&server)
            .await;

        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "mev_scout_continuous_{}_{nonce}.sqlite",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);

        let mut config = Config::default();
        config.chain = ChainName::Avalanche;
        config.rpc.rpc_url = Some(server.uri());
        config.rpc.rpc_urls.clear();
        config.rpc.rps_limit = 0.0;
        config.output.db_path = path.to_string_lossy().into_owned();
        config.from_block = Some(99);
        config.to_block = Some(100);
        // These endpoints must never be contacted by a local-only stream.
        config.discover.remote_sources.push(RemoteSourceConfig {
            name: "must-not-be-called".to_string(),
            url: "http://127.0.0.1:1/should-not-be-called".to_string(),
            pools_path: "data.pools".to_string(),
            address_field: "address".to_string(),
            token0_field: "token0".to_string(),
            token1_field: "token1".to_string(),
            query: None,
            dex_hint: None,
            tvl_field: None,
            volume_24h_field: None,
            auth_env: None,
        });

        let opts = DiscoverOpts {
            source: "onchain".to_string(),
            batch_size: 1,
            factory_batch_size: Some(1),
            rpc_concurrency: 1,
            health_check: false,
            resolve_remote_metadata: false,
            continuous: true,
            continuous_poll_ms: 1,
            continuous_max_blocks_per_tick: 1,
            ..Default::default()
        };

        let outcome = job_discover(
            &config,
            &opts,
            &CancelAfterFirstWindow(AtomicBool::new(false)),
        )
        .await
        .expect("local continuous discovery must complete without external sources");
        assert_eq!(outcome.remote_count, 0);
        assert_eq!(outcome.pools_found, 0);

        let cache = SqliteStore::open_with_chain_id(&path, 43114).unwrap();
        let cursor = cache
            .scan_cursor(
                43114,
                "getlogs",
                DISCOVERY_SCAN_TYPE,
                DISCOVERY_SUBJECT,
                "block_range",
            )
            .unwrap()
            .unwrap();
        assert_eq!(cursor.cursor_block, Some(256));
    }

    #[test]
    fn explorer_ranking_sorts_without_dropping_rows() {
        let t0 = address!("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
        let t1 = address!("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb");
        let pools = vec![
            DiscoveredPool::new(
                address!("1111111111111111111111111111111111111111"),
                t0,
                t1,
                0,
                DexType::UniswapV2,
                0,
            )
            .with_tvl_usd(Some(10_000.0)),
            DiscoveredPool::new(
                address!("2222222222222222222222222222222222222222"),
                t0,
                t1,
                0,
                DexType::UniswapV2,
                0,
            )
            .with_tvl_usd(Some(100_000.0)),
            DiscoveredPool::new(
                address!("3333333333333333333333333333333333333333"),
                t0,
                t1,
                0,
                DexType::UniswapV2,
                0,
            )
            .with_tvl_usd(Some(50_000.0)),
            DiscoveredPool::new(
                address!("4444444444444444444444444444444444444444"),
                t0,
                t1,
                0,
                DexType::UniswapV2,
                0,
            ),
        ];
        let ranked = apply_explorer_ranking(pools, Some(25_000.0), 2);
        assert_eq!(ranked.len(), 4, "ranking is display-only, never a cap");
        assert_eq!(
            ranked[0].address,
            address!("2222222222222222222222222222222222222222")
        );
        assert_eq!(
            ranked[1].address,
            address!("3333333333333333333333333333333333333333")
        );
        assert_eq!(
            ranked[2].address,
            address!("1111111111111111111111111111111111111111")
        );
        assert_eq!(
            ranked[3].address,
            address!("4444444444444444444444444444444444444444")
        );
    }

    #[test]
    fn probe_amounts_merge_base_and_extras_without_duplicates() {
        let opts = DiscoverOpts {
            quote_probe_amount: 1_000_000,
            quote_probe_amounts: vec![500, 1_000_000, 2_000_000, 0],
            ..Default::default()
        };
        assert_eq!(opts.probe_amounts(), vec![500, 1_000_000, 2_000_000]);
        let default = DiscoverOpts::default();
        assert_eq!(default.probe_amounts(), vec![1_000_000]);
    }

    /// Remote/bootstrap candidates must pass the same on-chain validation as
    /// locally scanned pools: verified only with contract evidence, otherwise
    /// retained as provisional Master rows.
    #[tokio::test]
    async fn external_candidates_gain_authority_only_through_onchain_validation() {
        use crate::progress::NoopProgress;
        use serde_json::{json, Value};
        use wiremock::matchers::method;
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let t0 = address!("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
        let t1 = address!("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb");
        let word = |addr: Address| {
            let mut w = [0u8; 32];
            w[12..].copy_from_slice(addr.as_slice());
            format!("0x{}", alloy::primitives::hex::encode(w))
        };
        let reserves = {
            let mut data = Vec::new();
            for value in [1_000_000_000_000u128, 2_000_000_000_000u128, 1u128] {
                data.extend_from_slice(&alloy::primitives::U256::from(value).to_be_bytes::<32>());
            }
            format!("0x{}", alloy::primitives::hex::encode(data))
        };

        let server = MockServer::start().await;
        let (reserves_ok, word_t0, word_t1) = (reserves, word(t0), word(t1));
        Mock::given(method("POST"))
            .respond_with(move |request: &wiremock::Request| {
                let call: Value = serde_json::from_slice(&request.body).unwrap();
                let id = call["id"].clone();
                let result = match call["method"].as_str().unwrap_or("") {
                    "eth_getCode" => json!("0x6080604052"),
                    "eth_call" => {
                        let data = call["params"][0]["input"].as_str().unwrap_or("");
                        if data.starts_with("0x0dfe1681") {
                            json!(word_t0)
                        } else if data.starts_with("0xd21220a7") {
                            json!(word_t1)
                        } else if data.starts_with("0x0902f1ac") {
                            json!(reserves_ok)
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

        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "mev_scout_external_validation_{}_{nonce}.sqlite",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        let cache = SqliteStore::open_with_chain_id(&path, 43114).unwrap();

        let pool = DiscoveredPool::new(
            address!("1111111111111111111111111111111111111111"),
            t0,
            t1,
            30,
            DexType::UniswapV2,
            0,
        );
        cache
            .record_discovered_pool(&pool, "remote", "remote_scan", "external", None)
            .unwrap();
        let key = PoolKey::from_pool_info(43114, &pool.clone().into());

        validate_discovered_universe(
            &rpc,
            &cache,
            &[pool.clone()],
            500,
            500,
            Some("0xabc"),
            None,
            &VenueRouters::default(),
            &[1_000, 1_000_000],
            0,
            3600,
            2,
            &HashMap::new(),
            &TokenCache::default(),
            &HashSet::new(),
            &NoopProgress,
        )
        .await
        .unwrap();

        let status = cache.pool_stage4_status(&key).unwrap().unwrap();
        assert_eq!(status.validation_state, "verified");
        assert!(status.quoteable);
        // Both configured amounts produced scoped probes in both directions.
        let scopes = cache.quoteable_scopes().unwrap();
        assert_eq!(scopes.len(), 4);
        // Recent-activity evidence is recorded even without activity logs.
        let conn = cache.raw_connection_for_test();
        let (value, provenance): (f64, String) = conn
            .query_row(
                "SELECT m.value, m.provenance FROM observation_metric m
                 JOIN pool_observation o ON o.id = m.observation_id
                 WHERE o.pool_key = ?1 AND m.metric = 'recent_activity'
                 ORDER BY m.observed_at DESC LIMIT 1",
                rusqlite::params![key.to_string()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(value, 0.0);
        assert!(provenance.contains("no activity log"));
        drop(conn);

        // A candidate with no contract code stays rejected, never verified,
        // and its Master row is retained.
        let dead_server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(|request: &wiremock::Request| {
                let call: Value = serde_json::from_slice(&request.body).unwrap();
                let id = call["id"].clone();
                ResponseTemplate::new(200).set_body_json(json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": "0x",
                }))
            })
            .mount(&dead_server)
            .await;
        let dead_rpc = RpcClient::from_urls(&[&dead_server.uri()], 43114).unwrap();
        let dead_pool = DiscoveredPool::new(
            address!("2222222222222222222222222222222222222222"),
            t0,
            t1,
            30,
            DexType::UniswapV2,
            0,
        );
        cache
            .record_discovered_pool(&dead_pool, "remote", "remote_scan", "external", None)
            .unwrap();
        let dead_key = PoolKey::from_pool_info(43114, &dead_pool.clone().into());
        validate_discovered_universe(
            &dead_rpc,
            &cache,
            &[dead_pool],
            500,
            500,
            None,
            None,
            &VenueRouters::default(),
            &[1_000_000],
            0,
            3600,
            2,
            &HashMap::new(),
            &TokenCache::default(),
            &HashSet::new(),
            &NoopProgress,
        )
        .await
        .unwrap();
        let dead_status = cache.pool_stage4_status(&dead_key).unwrap().unwrap();
        assert_eq!(dead_status.validation_state, "rejected");
        assert!(!dead_status.quoteable);
        assert_eq!(cache.list_discovered_pools().unwrap().len(), 2);
    }

    /// A drained health verdict must suspend readiness (stale probes, no
    /// execution admission) while retaining the Master row and all evidence.
    #[tokio::test]
    async fn drained_health_verdict_suspends_readiness_but_retains_master() {
        use crate::cache::{CapabilityEvidence, MetricEvidence, QuoteProbe, ValidationEvidence};
        use crate::progress::NoopProgress;
        use serde_json::{json, Value};
        use wiremock::matchers::method;
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let t0 = address!("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
        let t1 = address!("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb");
        let word = |addr: Address| {
            let mut w = [0u8; 32];
            w[12..].copy_from_slice(addr.as_slice());
            format!("0x{}", alloy::primitives::hex::encode(w))
        };
        // Zero reserves: identity reads succeed, liquidity is drained.
        let zero_reserves = {
            let mut data = Vec::new();
            for value in [0u128, 0u128, 1u128] {
                data.extend_from_slice(&alloy::primitives::U256::from(value).to_be_bytes::<32>());
            }
            format!("0x{}", alloy::primitives::hex::encode(data))
        };
        let server = MockServer::start().await;
        let (reserves, word_t0, word_t1) = (zero_reserves, word(t0), word(t1));
        Mock::given(method("POST"))
            .respond_with(move |request: &wiremock::Request| {
                let call: Value = serde_json::from_slice(&request.body).unwrap();
                let id = call["id"].clone();
                let result = match call["method"].as_str().unwrap_or("") {
                    "eth_getCode" => json!("0x6080604052"),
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

        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "mev_scout_drained_verdict_{}_{nonce}.sqlite",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        let cache = SqliteStore::open_with_chain_id(&path, 43114).unwrap();
        let pool = DiscoveredPool::new(
            address!("1111111111111111111111111111111111111111"),
            t0,
            t1,
            30,
            DexType::UniswapV2,
            100,
        );
        cache
            .record_discovered_pool(&pool, "discovery", "factory_scan", "onchain", Some(500))
            .unwrap();
        let key = PoolKey::from_pool_info(43114, &pool.clone().into());
        let obs = cache.latest_observation_id(&key).unwrap().unwrap();

        // Seed a fully execution-ready pool with a fresh probe and admission.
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
        cache
            .record_validation_evidence(&ValidationEvidence {
                pool_key: key.clone(),
                state: crate::cache::ValidationState::Verified,
                reason: Some("seed".to_string()),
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
        cache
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
        cache.refresh_quote_probe_freshness(500, 0).unwrap();
        cache.admit_execution_scopes(0).unwrap();
        assert_eq!(
            cache.execution_ready_pool_keys().unwrap(),
            vec![key.to_string()]
        );

        let mut drained = HashSet::new();
        drained.insert(pool.address);
        validate_discovered_universe(
            &rpc,
            &cache,
            &[pool],
            500,
            500,
            Some("0xabc"),
            None,
            &VenueRouters::default(),
            &[1_000_000],
            0,
            3600,
            2,
            &HashMap::new(),
            &TokenCache::default(),
            &drained,
            &NoopProgress,
        )
        .await
        .unwrap();

        // Readiness suspended, Master row and evidence retained.
        let status = cache.pool_stage4_status(&key).unwrap().unwrap();
        assert!(!status.quoteable);
        assert!(!status.execution_ready);
        assert!(cache.execution_ready_pool_keys().unwrap().is_empty());
        assert_eq!(cache.list_discovered_pools().unwrap().len(), 1);
        let conn = cache.raw_connection_for_test();
        let (verdict, probe_state): (String, String) = conn
            .query_row(
                "SELECT m.value_text,
                        (SELECT state FROM pool_quote_probe WHERE pool_key = ?1 LIMIT 1)
                 FROM observation_metric m
                 JOIN pool_observation o ON o.id = m.observation_id
                 WHERE o.pool_key = ?1 AND m.metric = 'health_verdict'
                 ORDER BY m.observed_at DESC LIMIT 1",
                rusqlite::params![key.to_string()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(verdict, "drained");
        assert_eq!(probe_state, "stale");
    }
}
