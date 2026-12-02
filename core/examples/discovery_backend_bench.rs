#[path = "common/bench_process_metrics.rs"]
mod bench_process_metrics;
#[path = "common/bench_reference.rs"]
mod bench_reference;

use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;
use std::time::Instant;

use alloy::primitives::{Address, B256};
use alloy::rpc::types::Filter;
use anyhow::{anyhow, Context, Result};
use mev_scout_core::cache::SqliteStore;
use mev_scout_core::config::{validation, Config};
use mev_scout_core::pool::discovery::capability::BackendCapabilities;
use mev_scout_core::pool::discovery::{
    decode_factory_creation_log, receipt_log_to_rpc_log, DiscoveryRuntimeOpts, ResolvedFactories,
};
use mev_scout_core::pool::identity::PoolKey;
use mev_scout_core::pool::state::PoolInfo;
use mev_scout_core::rpc::RpcClient;
use mev_scout_core::types::ChainName;
use serde::Serialize;

use bench_reference::ReferenceSet;

#[derive(Debug, Serialize)]
struct Capabilities {
    block_receipts: bool,
    transaction_receipts: bool,
    get_logs: bool,
}

#[derive(Debug, Serialize)]
struct BackendResult {
    backend: String,
    status: String,
    elapsed_ms: u128,
    cpu_time_ms: Option<u128>,
    peak_heap_delta_bytes: usize,
    blocks: usize,
    blocks_per_second: f64,
    matched_creation_logs: usize,
    canonical_pools: usize,
    pools_per_second: f64,
    rpc_attempts: u64,
    response_bytes: u64,
    retries: u64,
    failed_windows: usize,
    p50_latency_ms: u64,
    p99_latency_ms: u64,
    reference_tiers: Vec<String>,
    reference_events: usize,
    matched_reference_events: usize,
    missed_reference_events: usize,
    additional_reference_events: usize,
    missed_event_rate: Option<f64>,
    caveat: String,
}

#[derive(Debug, Serialize)]
struct Report {
    chain_id: u64,
    from_block: u64,
    to_block: u64,
    capabilities: Capabilities,
    reference_paths: Vec<String>,
    reference_tiers: Vec<String>,
    reference_completeness: Vec<String>,
    backends: Vec<BackendResult>,
    caveat: String,
}

struct Args {
    rpc: String,
    chain: ChainName,
    from: u64,
    to: u64,
    batch: usize,
    rps: f64,
    config: Option<PathBuf>,
    references: Vec<PathBuf>,
    out: Option<PathBuf>,
}

fn parse_args() -> Result<Args> {
    let mut rpc = None;
    let mut chain = None;
    let mut from = None;
    let mut to = None;
    let mut batch = 64usize;
    let mut rps = 0.0f64;
    let mut config = None;
    let mut references = Vec::new();
    let mut out = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--rpc" => rpc = Some(args.next().context("--rpc needs a URL")?),
            "--chain" => chain = Some(args.next().context("--chain needs a name")?.parse()?),
            "--from" => from = Some(args.next().context("--from needs a block")?.parse()?),
            "--to" => to = Some(args.next().context("--to needs a block")?.parse()?),
            "--batch" => batch = args.next().context("--batch needs a count")?.parse()?,
            "--rps" => rps = args.next().context("--rps needs a value")?.parse()?,
            "--config" => {
                config = Some(PathBuf::from(args.next().context("--config needs a path")?))
            }
            "--reference" => references.push(PathBuf::from(
                args.next().context("--reference needs a path")?,
            )),
            "--out" => out = Some(PathBuf::from(args.next().context("--out needs a path")?)),
            "--help" | "-h" => {
                println!("Usage: discovery_backend_bench --rpc <url> --chain <name> --from <n> --to <n> [--batch <n>] [--rps <n>] [--config <toml>] [--reference <file>...] [--out <json>]");
                std::process::exit(0);
            }
            other => return Err(anyhow!("unknown argument: {other}")),
        }
    }
    let from = from.context("--from is required")?;
    let to = to.context("--to is required")?;
    anyhow::ensure!(from <= to, "from block must be <= to block");
    anyhow::ensure!(batch > 0, "batch must be greater than zero");
    Ok(Args {
        rpc: rpc.context("--rpc is required")?,
        chain: chain.context("--chain is required")?,
        from,
        to,
        batch,
        rps,
        config,
        references,
        out,
    })
}

fn status_supported(name: &str, supported: bool, reference: &ReferenceSet) -> BackendResult {
    BackendResult {
        backend: name.to_string(),
        status: if supported { "measured" } else { "unsupported" }.to_string(),
        elapsed_ms: 0,
        cpu_time_ms: None,
        peak_heap_delta_bytes: 0,
        blocks: 0,
        blocks_per_second: 0.0,
        matched_creation_logs: 0,
        canonical_pools: 0,
        pools_per_second: 0.0,
        rpc_attempts: 0,
        response_bytes: 0,
        retries: 0,
        failed_windows: 0,
        p50_latency_ms: 0,
        p99_latency_ms: 0,
        reference_tiers: reference.tiers.iter().cloned().collect(),
        reference_events: 0,
        matched_reference_events: 0,
        missed_reference_events: 0,
        additional_reference_events: 0,
        missed_event_rate: None,
        caveat: if supported {
            if reference.is_empty() {
                "frozen range; no independent Ground Truth".to_string()
            } else {
                "frozen range; reference-scoped missed events only".to_string()
            }
        } else {
            "runtime capability probe reported this backend unavailable".to_string()
        },
    }
}

fn finish(
    mut result: BackendResult,
    start: Instant,
    cpu_before: Option<u128>,
    before: mev_scout_core::rpc::RpcMetricsSnapshot,
    after: mev_scout_core::rpc::RpcMetricsSnapshot,
) -> BackendResult {
    result.elapsed_ms = start.elapsed().as_millis();
    result.cpu_time_ms = cpu_before
        .zip(bench_process_metrics::cpu_time_ms())
        .map(|(before, after)| after.saturating_sub(before));
    result.peak_heap_delta_bytes = bench_process_metrics::peak_delta_bytes();
    let seconds = (result.elapsed_ms as f64 / 1000.0).max(0.001);
    result.blocks_per_second = result.blocks as f64 / seconds;
    result.pools_per_second = result.canonical_pools as f64 / seconds;
    result.rpc_attempts = after.requests.saturating_sub(before.requests);
    result.response_bytes = after.bytes.saturating_sub(before.bytes);
    result.retries = after
        .retryable_errors
        .saturating_sub(before.retryable_errors);
    result.p50_latency_ms = after.p50_ms;
    result.p99_latency_ms = after.p99_ms;
    result
}

fn apply_reference(result: &mut BackendResult, pools: &BTreeSet<String>, reference: &ReferenceSet) {
    let coverage = bench_reference::coverage(reference, pools);
    result.reference_events = coverage.reference_events;
    result.matched_reference_events = coverage.matched_events;
    result.missed_reference_events = coverage.missed_events;
    result.additional_reference_events = coverage.additional_events;
    result.missed_event_rate = coverage.missed_event_rate;
}

fn absorb(
    log: &alloy::rpc::types::Log,
    config: &mev_scout_core::pool::discovery::DiscoveryConfig<'_>,
    chain_id: u64,
    pools: &mut BTreeSet<String>,
    matched: &mut usize,
) {
    if let Some((_, pool)) = decode_factory_creation_log(log, config) {
        *matched += 1;
        let info: PoolInfo = pool.into();
        pools.insert(PoolKey::from_pool_info(chain_id, &info).to_string());
    }
}

async fn run(args: Args) -> Result<()> {
    let mut config = match args.config {
        Some(path) => Config::load(path.to_string_lossy().as_ref())?,
        None => Config::default(),
    };
    config.chain = args.chain;
    let (chain, chain_config) = validation::resolve_chain(&config)?;
    let factories = ResolvedFactories::from_chain_config(&chain_config, chain);
    let token_cache = mev_scout_core::cache::TokenCache::warm(chain.chain_id());
    let cache = SqliteStore::open(":memory:")?;
    let discovery = factories.discovery_config(DiscoveryRuntimeOpts {
        batch_size: args.batch as u64,
        factory_batch_size: args.batch as u64,
        solidly_fee_bps: config.discover.solidly_fee_bps,
        rpc_concurrency: config.discover.rpc_concurrency,
        token_cache: Some(&token_cache),
        pool_cache: Some(&cache),
    });
    let probe_rpc = RpcClient::from_urls(&[args.rpc.as_str()], chain.chain_id())?;
    probe_rpc.with_provider_rps(&[args.rps]).await;
    let capabilities = BackendCapabilities::detect(&probe_rpc, args.to).await;
    let reference = bench_reference::load(&args.references, chain.chain_id())?;
    let numbers: Vec<u64> = (args.from..=args.to).collect();
    let mut results = Vec::new();

    if capabilities.block_receipts {
        let rpc = RpcClient::from_urls(&[args.rpc.as_str()], chain.chain_id())?;
        rpc.with_provider_rps(&[args.rps]).await;
        let start = Instant::now();
        bench_process_metrics::begin_window();
        let cpu_before = bench_process_metrics::cpu_time_ms();
        let before = rpc.metrics_snapshot();
        let mut result = status_supported("eth_getBlockReceipts", true, &reference);
        let mut pools = BTreeSet::new();
        for chunk in numbers.chunks(args.batch) {
            match rpc.get_blocks_and_receipts_batch(chunk).await {
                Ok(bundles) => {
                    result.blocks += bundles.len();
                    for (block, _, receipts) in &bundles {
                        for receipt in receipts {
                            for (index, log) in receipt.logs.iter().enumerate() {
                                let rpc_log = receipt_log_to_rpc_log(
                                    log,
                                    block.number,
                                    receipt.tx_index,
                                    log.log_index.unwrap_or(index as u64),
                                );
                                absorb(
                                    &rpc_log,
                                    &discovery,
                                    chain.chain_id(),
                                    &mut pools,
                                    &mut result.matched_creation_logs,
                                );
                            }
                        }
                    }
                }
                Err(error) => {
                    result.failed_windows += 1;
                    result.caveat = format!("failed window: {error:#}");
                }
            }
        }
        result.canonical_pools = pools.len();
        apply_reference(&mut result, &pools, &reference);
        results.push(finish(
            result,
            start,
            cpu_before,
            before,
            rpc.metrics_snapshot(),
        ));
    } else {
        results.push(status_supported("eth_getBlockReceipts", false, &reference));
    }

    if capabilities.transaction_receipts {
        let rpc = RpcClient::from_urls(&[args.rpc.as_str()], chain.chain_id())?;
        rpc.with_provider_rps(&[args.rps]).await;
        let start = Instant::now();
        bench_process_metrics::begin_window();
        let cpu_before = bench_process_metrics::cpu_time_ms();
        let before = rpc.metrics_snapshot();
        let mut result = status_supported("eth_getTransactionReceipts", true, &reference);
        let mut pools = BTreeSet::new();
        for block in &numbers {
            match rpc.get_block_with_bloom(*block).await {
                Ok((block_data, txs, _)) => {
                    result.blocks += 1;
                    let hashes: Vec<B256> = txs.iter().map(|tx| tx.hash).collect();
                    match rpc.get_transaction_receipts_batch(&hashes).await {
                        Ok(receipts) => {
                            for receipt in receipts {
                                for (index, log) in receipt.logs.iter().enumerate() {
                                    let rpc_log = receipt_log_to_rpc_log(
                                        log,
                                        block_data.number,
                                        receipt.tx_index,
                                        log.log_index.unwrap_or(index as u64),
                                    );
                                    absorb(
                                        &rpc_log,
                                        &discovery,
                                        chain.chain_id(),
                                        &mut pools,
                                        &mut result.matched_creation_logs,
                                    );
                                }
                            }
                        }
                        Err(error) => {
                            result.failed_windows += 1;
                            result.caveat = format!("failed block {block}: {error:#}");
                        }
                    }
                }
                Err(error) => {
                    result.failed_windows += 1;
                    result.caveat = format!("failed block {block}: {error:#}");
                }
            }
        }
        result.canonical_pools = pools.len();
        apply_reference(&mut result, &pools, &reference);
        results.push(finish(
            result,
            start,
            cpu_before,
            before,
            rpc.metrics_snapshot(),
        ));
    } else {
        results.push(status_supported(
            "eth_getTransactionReceipts",
            false,
            &reference,
        ));
    }

    let factory_addresses: Vec<Address> = factories
        .v2_factories
        .iter()
        .chain(factories.v3_factories.iter())
        .chain(factories.curve_factories.iter())
        .chain(factories.solidly_factories.iter())
        .chain(factories.camelot_factories.iter())
        .chain(factories.trader_joe_factories.iter())
        .copied()
        .collect();
    if capabilities.get_logs && !factory_addresses.is_empty() {
        let rpc = RpcClient::from_urls(&[args.rpc.as_str()], chain.chain_id())?;
        rpc.with_provider_rps(&[args.rps]).await;
        let start = Instant::now();
        bench_process_metrics::begin_window();
        let cpu_before = bench_process_metrics::cpu_time_ms();
        let before = rpc.metrics_snapshot();
        let mut result = status_supported("eth_getLogs", true, &reference);
        let mut pools = BTreeSet::new();
        for chunk in numbers.chunks(args.batch) {
            let from = chunk[0];
            let to = *chunk.last().unwrap();
            // PublicNode rejects `eth_getLogs` filters with more than 10
            // addresses (`-32602`). Chunk the factory set so a provider cap
            // does not masquerade as a failed window or provider cooldown.
            let mut window_failed = false;
            for addresses in factory_addresses.chunks(10) {
                let filter = Filter::new()
                    .address(addresses.to_vec())
                    .from_block(from)
                    .to_block(to);
                match rpc.get_logs(&filter).await {
                    Ok(logs) => {
                        for log in logs {
                            absorb(
                                &log,
                                &discovery,
                                chain.chain_id(),
                                &mut pools,
                                &mut result.matched_creation_logs,
                            );
                        }
                    }
                    Err(error) => {
                        window_failed = true;
                        result.caveat = format!("failed window {from}-{to}: {error:#}");
                    }
                }
            }
            if window_failed {
                result.failed_windows += 1;
            } else {
                result.blocks += chunk.len();
            }
        }
        result.canonical_pools = pools.len();
        apply_reference(&mut result, &pools, &reference);
        results.push(finish(
            result,
            start,
            cpu_before,
            before,
            rpc.metrics_snapshot(),
        ));
    } else {
        let mut result = status_supported("eth_getLogs", false, &reference);
        if factory_addresses.is_empty() {
            result.caveat = "no configured factory addresses for getLogs filtering".to_string();
        }
        results.push(result);
    }

    let reference_tiers_empty = reference.tiers.is_empty();
    let report = Report {
        chain_id: chain.chain_id(),
        from_block: args.from,
        to_block: args.to,
        capabilities: Capabilities {
            block_receipts: capabilities.block_receipts,
            transaction_receipts: capabilities.transaction_receipts,
            get_logs: capabilities.get_logs,
        },
        reference_paths: reference.paths,
        reference_tiers: reference.tiers.into_iter().collect(),
        reference_completeness: reference.completeness.into_iter().collect(),
        backends: results,
        caveat: if reference_tiers_empty {
            "Counts are canonical decoded pools for configured factories. No independent Tier A/B reference set was supplied, so missed-event recall is not claimed.".to_string()
        } else {
            "Counts are canonical decoded pools for configured factories. Missed events are reference-scoped; do not infer chain-wide completeness from provider-limited references.".to_string()
        },
    };
    let json = serde_json::to_string_pretty(&report)?;
    if let Some(out) = args.out {
        fs::write(out, format!("{json}\n"))?;
    } else {
        println!("{json}");
    }
    Ok(())
}

fn main() -> Result<()> {
    let args = parse_args()?;
    let runtime = tokio::runtime::Runtime::new()?;
    runtime.block_on(run(args))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unsupported_is_not_zero_throughput() {
        let result = status_supported("eth_getBlockReceipts", false, &ReferenceSet::empty());
        assert_eq!(result.status, "unsupported");
        assert_eq!(result.blocks, 0);
        assert!(result.caveat.contains("unavailable"));
    }

    #[test]
    fn finish_computes_rates_from_elapsed_time() {
        let mut result = status_supported("eth_getLogs", true, &ReferenceSet::empty());
        result.blocks = 100;
        result.canonical_pools = 10;
        let zero = mev_scout_core::rpc::RpcMetricsSnapshot {
            requests: 0,
            errors: 0,
            retryable_errors: 0,
            bytes: 0,
            p50_ms: 0,
            p95_ms: 0,
            p99_ms: 0,
        };
        let result = finish(result, Instant::now(), None, zero.clone(), zero);
        assert!(result.blocks_per_second > 0.0);
        assert!(result.pools_per_second > 0.0);
        assert_eq!(result.cpu_time_ms, None);
    }
}
