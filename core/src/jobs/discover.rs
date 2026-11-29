use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use alloy::primitives::Address;
use anyhow::Context;

use crate::cache::{ObservationContext, SqliteStore, TokenCache};
use crate::config::validation;
use crate::config::{ChainConfig, Config};
use crate::pool::discovery::capability::{BackendCapabilities, ReceiptBackend};
use crate::pool::discovery::remote as remote_src;
use crate::pool::discovery::source::DiscoveryAdapter;
use crate::pool::discovery::{
    DiscoveredPool, DiscoveryConfig, DiscoveryRuntimeOpts, ResolvedFactories,
};
use crate::pool::state::PoolInfo;
use crate::progress::{JobProgress, ProgressEvent};
use crate::resolver::RangeResolver;
use crate::rpc::{recommended_get_logs_batch, RpcClient};
use crate::types::ChainName;

use super::rpc::init_rpc;

const DISCOVERY_SCAN_TYPE: &str = "pool_discovery";
const DISCOVERY_SUBJECT: &str = "*";

#[derive(Debug, Clone, Copy, Default)]
struct Stage3WindowContext<'a> {
    source: &'a str,
    run_id: Option<&'a str>,
    attempt_no: Option<i64>,
    head_hash: Option<&'a str>,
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
            json: false,
            solidly_fee_bps: None,
            resolve_remote_metadata: true,
            receipt_batch_blocks: 4,
            receipt_cache_blocks: false,
            receipt_recent_blocks: None,
            receipt_tx_fallback: true,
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
            json: matches!(config.output.output, crate::types::OutputFormat::Json),
            solidly_fee_bps: d.solidly_fee_bps.map(u64::from),
            resolve_remote_metadata: d.resolve_remote_metadata,
            receipt_batch_blocks: d.receipt_batch_blocks,
            receipt_cache_blocks: d.receipt_cache_blocks,
            receipt_recent_blocks: d.receipt_recent_blocks,
            receipt_tx_fallback: true,
        }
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

async fn fetch_remote(
    chain_name: ChainName,
    max_pools: Option<usize>,
    min_tvl: Option<f64>,
    adapters: &remote_src::RemoteAdapterRegistry,
) -> crate::pool::discovery::source::SourceResult<DiscoveredPool> {
    let slug = chain_name.to_string();
    let result = adapters.fetch(&slug, max_pools, min_tvl).await;
    for error in &result.errors {
        tracing::warn!(
            source = %error.kind.as_str(),
            "remote discovery adapter failed: {}",
            error.message
        );
    }
    result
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
    Ok(())
}

fn new_run_id(chain_id: u64, source: &str) -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    format!("discover-{chain_id}-{source}-{nanos}")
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
            scan_type: DISCOVERY_SCAN_TYPE,
            subject: DISCOVERY_SUBJECT,
            request_kind: "block_range",
            run_id: input.run_id,
            attempt_no: input.attempt_no,
            head_hash: input.head_hash,
            coverage,
            successful: &successful,
            failed: failed_windows,
            error: error.as_deref(),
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
    let enrich = opts.enrich;
    let remote_adapters = remote_registry_for_mode(&source, enrich);
    let should_fetch_remote = remote_adapters.any_enabled();

    let min_tvl_opt = opts.min_tvl.filter(|v| *v > 0.0);
    let max_pools_opt = opts.max_pools;
    let batch_size = opts.batch_size;
    let rpc_concurrency = opts.rpc_concurrency;
    let incremental = opts.incremental;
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
    let (from, to) =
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
            DISCOVERY_SCAN_TYPE,
            DISCOVERY_SUBJECT,
            "block_range",
            to,
            current_hash,
        )
        .await
        .context("failed to check for a reorg before discovery")?;
    }

    register_discovery_sources(&cache, scan_source, should_fetch_remote)?;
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
        "block_range"
    };
    cache.start_source_run(
        &run_id,
        chain_id,
        primary_source,
        request_kind,
        (!is_remote_only).then_some(from),
        (!is_remote_only).then_some(to),
        None,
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
        let completed = cache.exhaustive_scan_ranges(
            chain_id,
            scan_source,
            DISCOVERY_SCAN_TYPE,
            DISCOVERY_SUBJECT,
        )?;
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

    // factory/event scan.
    let (all_pools, all_active_blocks) = if is_remote_only || skip_onchain_scan {
        (Vec::new(), std::collections::HashSet::new())
    } else {
        let factories = ResolvedFactories::from_chain_config(&chain_config, chain_name);
        let activity_batch =
            recommended_get_logs_batch(&config.effective_rpc(chain_name).rpc_urls, batch_size);
        let factory_batch = opts
            .factory_batch_size
            .unwrap_or(batch_size)
            .max(batch_size);
        let disc_config = factories.discovery_config(DiscoveryRuntimeOpts {
            batch_size: activity_batch,
            factory_batch_size: recommended_get_logs_batch(
                &config.effective_rpc(chain_name).rpc_urls,
                factory_batch,
            ),
            solidly_fee_bps: opts.solidly_fee_bps.map(|v| v as u32),
            rpc_concurrency,
            token_cache: Some(&token_cache),
            pool_cache: Some(&cache),
        });
        let mut pools = Vec::new();
        let mut active = std::collections::HashSet::new();
        for (range_from, range_to) in &scan_ranges {
            let claim = cache.claim_window(
                chain_id,
                scan_source,
                DISCOVERY_SCAN_TYPE,
                DISCOVERY_SUBJECT,
                *range_from,
                *range_to,
            )?;
            if claim.state == "complete" {
                if incremental {
                    continue;
                }
                cache.mark_window(&claim.window_key, "running", "unknown", None, None, None)?;
            }
            let attempt_no = cache.begin_scan_attempt(&claim.window_key, Some(&run_id))?;
            let context = Stage3WindowContext {
                source: scan_source,
                run_id: Some(&run_id),
                attempt_no: Some(attempt_no),
                head_hash: head_hash_text.as_deref(),
            };

            if is_receipts {
                let result = match scan_receipts(
                    &rpc,
                    &cache,
                    *range_from,
                    *range_to,
                    &disc_config,
                    progress,
                    &opts,
                )
                .await
                {
                    Ok(result) => result,
                    Err(error) => {
                        let failed = [(*range_from, *range_to)];
                        if let Err(mark_error) = finalize_receipt_scan_window(
                            &cache,
                            chain_id,
                            &claim.window_key,
                            *range_from,
                            *range_to,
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
                    &cache,
                    chain_id,
                    &claim.window_key,
                    *range_from,
                    *range_to,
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
                pools.extend(result.pools);
                active.extend(result.active_blocks);
            } else {
                let (found, blocks) = match scan_onchain(
                    &rpc,
                    &cache,
                    *range_from,
                    *range_to,
                    &disc_config,
                    progress,
                )
                .await
                {
                    Ok(result) => result,
                    Err(error) => {
                        let failed = [(*range_from, *range_to)];
                        let outcome = cache.finalize_scan_window(
                            &claim.window_key,
                            crate::cache::WindowFinalize {
                                chain_id,
                                source: scan_source,
                                scan_type: DISCOVERY_SCAN_TYPE,
                                subject: DISCOVERY_SUBJECT,
                                request_kind: "block_range",
                                run_id: Some(&run_id),
                                attempt_no: Some(attempt_no),
                                head_hash: head_hash_text.as_deref(),
                                coverage: "unknown",
                                successful: &[],
                                failed: &failed,
                                error: Some("scan failed; see job log"),
                            },
                        );
                        if let Err(mark_error) = outcome {
                            tracing::error!("failed to record failed scan window: {mark_error:#}");
                        }
                        return Err(error);
                    }
                };
                let successful = [(*range_from, *range_to)];
                let outcome = cache.finalize_scan_window(
                    &claim.window_key,
                    crate::cache::WindowFinalize {
                        chain_id,
                        source: scan_source,
                        scan_type: DISCOVERY_SCAN_TYPE,
                        subject: DISCOVERY_SUBJECT,
                        request_kind: "block_range",
                        run_id: Some(&run_id),
                        attempt_no: Some(attempt_no),
                        head_hash: head_hash_text.as_deref(),
                        coverage: "exhaustive",
                        successful: &successful,
                        failed: &[],
                        error: None,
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
                pools.extend(found);
                active.extend(blocks);
            }
        }
        (pools, active)
    };

    // Phases 2+3: remote sourcing + dedup/merge.
    let mut remote_pools: Vec<DiscoveredPool> = Vec::new();
    if should_fetch_remote {
        let remote_result = fetch_remote(
            chain_name,
            Some(max_pools_opt),
            min_tvl_opt,
            &remote_adapters,
        )
        .await;
        if let Some(guard) = remote_run_guard.as_mut() {
            guard.metadata = serde_json::json!({
                "source_mode": source,
                "coverage": remote_result.coverage.as_str(),
                "errors": remote_result.errors,
            })
            .to_string();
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

    // health check.
    if health_check && !pools.is_empty() {
        let before = pools.len();
        let (checked, removed) = crate::pool::discovery::health_check_pools(
            &rpc,
            pools,
            rpc_concurrency,
            chain_config.balancer_vault,
        )
        .await;
        if removed > 0 {
            progress.log(&format!(
                "Health check: removed {removed} drained/paused pools ({} remaining)",
                before - removed
            ));
        }
        pools = checked;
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

    progress.log(&format!(
        "Found {} pool(s) in {} active blocks (remote={})",
        pools.len(),
        all_active_blocks.len(),
        remote_count,
    ));

    Ok(DiscoverOutcome {
        pools_found: pools.len(),
        active_blocks: all_active_blocks.len(),
        remote_count,
        pools,
        rpc_metrics: Some(rpc.metrics_snapshot()),
    })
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
}
