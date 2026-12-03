#[path = "common/bench_process_metrics.rs"]
mod bench_process_metrics;

use std::collections::BTreeMap;
use std::fs;
use std::time::{Duration, Instant};

use anyhow::{anyhow, Context, Result};
use mev_scout_core::cache::SqliteStore;
use mev_scout_core::config::Config;
use mev_scout_core::jobs::{job_discover, DiscoverOpts};
use mev_scout_core::progress::{JobProgress, ProgressEvent};
use mev_scout_core::rpc::RpcClient;
use mev_scout_core::types::ChainName;
use serde::Serialize;

struct Noop;

impl JobProgress for Noop {
    fn cancelled(&self) -> bool {
        false
    }

    fn log(&self, _message: &str) {}

    fn emit(&self, _event: ProgressEvent) {}
}

#[derive(Debug, Serialize)]
struct Tick {
    from_block: u64,
    to_block: u64,
    blocks: u64,
    pools: usize,
    elapsed_ms: u128,
    cpu_time_ms: Option<u128>,
    peak_heap_delta_bytes: usize,
    /// Cumulative count of non-complete scan windows observed after this tick.
    /// This is a running gauge, not a per-tick delta.
    incomplete_windows_total: usize,
    /// Counts by `scan_window.state` observed after this tick.
    window_states: BTreeMap<String, usize>,
}

#[derive(Debug, Serialize)]
struct HeadGap {
    from_block: u64,
    to_block: u64,
    missed_blocks: u64,
    detected_at_ms: u128,
    recovering_tick: Option<usize>,
    recovery_ms: Option<u128>,
}

#[derive(Debug, Serialize)]
struct Report {
    chain_id: u64,
    duration_ms: u128,
    poll_ms: u64,
    ticks: Vec<Tick>,
    head_gaps: Vec<HeadGap>,
    blocks: u64,
    pools: usize,
    p50_latency_ms: u128,
    p99_latency_ms: u128,
    /// Non-complete scan windows at the end of the run.
    incomplete_windows_final: usize,
    /// Largest cumulative non-complete count observed during the run.
    incomplete_windows_max: usize,
    /// `scan_window.state` counts at the end of the run.
    window_states_final: BTreeMap<String, usize>,
    total_cpu_time_ms: Option<u128>,
    peak_heap_delta_bytes: usize,
    observed_gap_blocks: u64,
    recovered_gap_blocks: u64,
    unrecovered_gap_rate_observed: Option<f64>,
    caveat: String,
}

struct Args {
    rpc: String,
    chain: ChainName,
    seconds: u64,
    poll_ms: u64,
    out: std::path::PathBuf,
}

fn parse_args() -> Result<Args> {
    let mut rpc = None;
    let mut chain = None;
    let mut seconds = 30u64;
    let mut poll_ms = 2000u64;
    let mut out = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--rpc" => rpc = Some(args.next().context("--rpc needs a URL")?),
            "--chain" => chain = Some(args.next().context("--chain needs a name")?.parse()?),
            "--seconds" => seconds = args.next().context("--seconds needs a value")?.parse()?,
            "--poll-ms" => poll_ms = args.next().context("--poll-ms needs a value")?.parse()?,
            "--out" => {
                out = Some(std::path::PathBuf::from(
                    args.next().context("--out needs a path")?,
                ))
            }
            "--help" | "-h" => {
                println!("Usage: continuous_discovery_bench --rpc <url> --chain <name> [--seconds <n>] [--poll-ms <n>] --out <json>");
                std::process::exit(0);
            }
            other => return Err(anyhow!("unknown argument: {other}")),
        }
    }
    anyhow::ensure!(
        seconds > 0 && poll_ms > 0,
        "seconds and poll-ms must be greater than zero"
    );
    Ok(Args {
        rpc: rpc.context("--rpc is required")?,
        chain: chain.context("--chain is required")?,
        seconds,
        poll_ms,
        out: out.context("--out is required")?,
    })
}

fn percentile(values: &[u128], percentile: f64) -> u128 {
    if values.is_empty() {
        return 0;
    }
    let mut values = values.to_vec();
    values.sort_unstable();
    let index = ((values.len() as f64 * percentile).ceil() as usize).min(values.len()) - 1;
    values[index]
}

async fn run(args: Args) -> Result<()> {
    let rpc = RpcClient::from_urls(&[args.rpc.as_str()], args.chain.chain_id())?;
    rpc.with_provider_rps(&[2.0]).await;
    let db = std::env::temp_dir().join(format!(
        "mev-scout-continuous-bench-{}.sqlite",
        std::process::id()
    ));
    let _ = fs::remove_file(&db);
    let mut config = Config::default();
    config.chain = args.chain;
    config.rpc.rpc_urls = vec![args.rpc.clone()];
    config.rpc.rpc_rps = vec![2.0];
    config.rpc.rps_limit = 2.0;
    config.output.db_path = db.to_string_lossy().into_owned();
    config.discover.source = "receipts".to_string();
    config.discover.health_check = false;
    config.discover.validate_onchain = false;
    config.discover.min_tvl = 0.0;
    config.discover.max_pools = 100_000;
    config.discover.rpc_concurrency = 2;
    config.discover.receipt_batch_blocks = 4;

    let start = Instant::now();
    let mut last_block = rpc.get_block_number().await?;
    let mut ticks = Vec::new();
    let mut head_gaps = Vec::new();
    while start.elapsed() < Duration::from_secs(args.seconds) {
        tokio::time::sleep(Duration::from_millis(args.poll_ms)).await;
        let head = rpc.get_block_number().await?;
        if head <= last_block {
            continue;
        }
        let from = last_block + 1;
        if from < head {
            head_gaps.push(HeadGap {
                from_block: from,
                to_block: head - 1,
                missed_blocks: head - from,
                detected_at_ms: start.elapsed().as_millis(),
                recovering_tick: None,
                recovery_ms: None,
            });
        }
        let mut tick_config = config.clone();
        if from == head {
            // A single-block tick is a valid range; use the Single mode so the
            // config validator does not reject `to == from`.
            tick_config.block = Some(head);
        } else {
            tick_config.from_block = Some(from);
            tick_config.to_block = Some(head);
        }
        let mut opts = DiscoverOpts::from_config(&tick_config);
        opts.incremental = true;
        opts.continuous = false;
        let tick_start = Instant::now();
        bench_process_metrics::begin_window();
        let cpu_before = bench_process_metrics::cpu_time_ms();
        let outcome = job_discover(&tick_config, &opts, &Noop).await?;
        let elapsed_ms = tick_start.elapsed().as_millis();
        let cpu_time_ms = cpu_before
            .zip(bench_process_metrics::cpu_time_ms())
            .map(|(before, after)| after.saturating_sub(before));
        let peak_heap_delta_bytes = bench_process_metrics::peak_delta_bytes();
        let store = SqliteStore::open_read_only_with_chain_id(&db, args.chain.chain_id())?;
        let (incomplete_windows_total, window_states) = {
            let conn = store.raw_connection_for_test();
            let mut stmt = conn
                .prepare("SELECT state, COUNT(*) FROM scan_window GROUP BY state ORDER BY state")?;
            let rows = stmt.query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)? as usize,
                ))
            })?;
            let mut states = BTreeMap::new();
            let mut incomplete = 0usize;
            for row in rows {
                let (state, count) = row?;
                if state != "complete" {
                    incomplete += count;
                }
                states.insert(state, count);
            }
            (incomplete, states)
        };
        let tick_index = ticks.len();
        ticks.push(Tick {
            from_block: from,
            to_block: head,
            blocks: head - from + 1,
            pools: outcome.pools_found,
            elapsed_ms,
            cpu_time_ms,
            peak_heap_delta_bytes,
            incomplete_windows_total,
            window_states,
        });
        // A successful tick scans `from..=head` from the previous head, so it
        // covers every still-pending head gap in one pass.
        for gap in head_gaps
            .iter_mut()
            .filter(|gap| gap.recovering_tick.is_none())
        {
            gap.recovering_tick = Some(tick_index);
            gap.recovery_ms = Some(start.elapsed().as_millis() - gap.detected_at_ms);
        }
        last_block = head;
    }
    let latencies: Vec<u128> = ticks.iter().map(|tick| tick.elapsed_ms).collect();
    let observed_gap_blocks = head_gaps.iter().map(|gap| gap.missed_blocks).sum();
    let recovered_gap_blocks = head_gaps
        .iter()
        .filter(|gap| gap.recovering_tick.is_some())
        .map(|gap| gap.missed_blocks)
        .sum();
    let unrecovered_gap_rate_observed = (observed_gap_blocks > 0)
        .then(|| (observed_gap_blocks - recovered_gap_blocks) as f64 / observed_gap_blocks as f64);
    let total_cpu_time_ms = ticks
        .iter()
        .filter_map(|tick| tick.cpu_time_ms)
        .reduce(|total, value| total.saturating_add(value));
    let peak_heap_delta_bytes = ticks
        .iter()
        .map(|tick| tick.peak_heap_delta_bytes)
        .max()
        .unwrap_or(0);
    let incomplete_windows_final = ticks
        .last()
        .map(|tick| tick.incomplete_windows_total)
        .unwrap_or(0);
    let incomplete_windows_max = ticks
        .iter()
        .map(|tick| tick.incomplete_windows_total)
        .max()
        .unwrap_or(0);
    let window_states_final = ticks
        .last()
        .map(|tick| tick.window_states.clone())
        .unwrap_or_default();
    let report = Report {
        chain_id: args.chain.chain_id(),
        duration_ms: start.elapsed().as_millis(),
        poll_ms: args.poll_ms,
        head_gaps,
        blocks: ticks.iter().map(|tick| tick.blocks).sum(),
        pools: ticks.iter().map(|tick| tick.pools).sum(),
        p50_latency_ms: percentile(&latencies, 0.50),
        p99_latency_ms: percentile(&latencies, 0.99),
        incomplete_windows_final,
        incomplete_windows_max,
        window_states_final,
        total_cpu_time_ms,
        peak_heap_delta_bytes,
        observed_gap_blocks,
        recovered_gap_blocks,
        unrecovered_gap_rate_observed,
        ticks,
        caveat: "Latency is observed-head to committed discovery outcome; no external indexer is involved. Head gaps are detected polling intervals, not a replayed reorg, and gap recovery counts ranges re-scanned from the next head.".to_string(),
    };
    fs::write(args.out, serde_json::to_vec_pretty(&report)?)?;
    let _ = fs::remove_file(&db);
    println!(
        "continuous benchmark: {} block(s), {} pool(s), p50={}ms p99={}ms",
        report.blocks, report.pools, report.p50_latency_ms, report.p99_latency_ms
    );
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
    fn percentile_uses_nearest_rank() {
        assert_eq!(percentile(&[], 0.5), 0);
        assert_eq!(percentile(&[30, 10, 20], 0.5), 20);
        assert_eq!(percentile(&[30, 10, 20], 0.99), 30);
    }
}
