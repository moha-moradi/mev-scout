use std::collections::BTreeMap;
use std::fs;

use alloy::primitives::Address;
use anyhow::{anyhow, Context, Result};
use futures::StreamExt;
use mev_scout_core::cache::SqliteStore;
use mev_scout_core::dex_type::DexType;
use mev_scout_core::pool::identity::PoolKey;
use mev_scout_core::pool::state::{PoolManager, PoolState};
use mev_scout_core::rpc::RpcClient;
use serde::Serialize;

#[derive(Debug, Serialize)]
struct Snapshot {
    chain_id: u64,
    block_number: u64,
    ground_truth_tier: String,
    amount_in: u128,
    gas_cost_units: BTreeMap<String, u128>,
    pools: Vec<PoolSnapshot>,
    export_meta: ExportMeta,
}

#[derive(Debug, Serialize)]
struct PoolSnapshot {
    pool_key: String,
    token0: Address,
    token1: Address,
    kind: String,
    fee_bps: u32,
    reserve0: u128,
    reserve1: u128,
    sqrt_price_x96: Option<String>,
    tick: Option<i32>,
    liquidity: Option<u128>,
    tick_spacing: Option<u32>,
    ticks: BTreeMap<i32, i128>,
}

#[derive(Debug, Serialize)]
struct ExportMeta {
    requested_pools: usize,
    exported_pools: usize,
    skipped_pools: usize,
    skipped: Vec<String>,
    zero_token_pools_skipped: usize,
    caveat: String,
}

struct Args {
    db: std::path::PathBuf,
    rpc: String,
    chain_id: u64,
    block: u64,
    max_pools: usize,
    tier: String,
    amount_in: u128,
    concurrency: usize,
    rps: f64,
    pool_timeout_secs: u64,
    out: std::path::PathBuf,
}

fn parse_args() -> Result<Args> {
    let mut db = None;
    let mut rpc = None;
    let mut chain_id = None;
    let mut block = None;
    let mut max_pools = 500usize;
    let mut tier = "D_receipt_scope_snapshot".to_string();
    let mut amount_in = 1_000_000u128;
    let mut concurrency = 8usize;
    let mut rps = 8.0f64;
    let mut pool_timeout_secs = 180u64;
    let mut out = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--db" => {
                db = Some(std::path::PathBuf::from(
                    args.next().context("--db needs a path")?,
                ))
            }
            "--rpc" => rpc = Some(args.next().context("--rpc needs a URL")?),
            "--chain-id" => {
                chain_id = Some(args.next().context("--chain-id needs a value")?.parse()?)
            }
            "--block" => block = Some(args.next().context("--block needs a value")?.parse()?),
            "--max-pools" => {
                max_pools = args.next().context("--max-pools needs a value")?.parse()?
            }
            "--tier" => tier = args.next().context("--tier needs a value")?,
            "--amount-in" => {
                amount_in = args.next().context("--amount-in needs a value")?.parse()?
            }
            "--concurrency" => {
                concurrency = args.next().context("--concurrency needs a value")?.parse()?
            }
            "--rps" => rps = args.next().context("--rps needs a value")?.parse()?,
            "--pool-timeout-secs" => {
                pool_timeout_secs = args
                    .next()
                    .context("--pool-timeout-secs needs a value")?
                    .parse()?
            }
            "--out" => {
                out = Some(std::path::PathBuf::from(
                    args.next().context("--out needs a path")?,
                ))
            }
            "--help" | "-h" => {
                println!("Usage: pool_snapshot_export --db <sqlite> --rpc <url> --chain-id <id> --block <n> [--max-pools <n>] [--tier <label>] [--amount-in <raw>] [--concurrency <n>] [--rps <n>] [--pool-timeout-secs <n>] --out <json>");
                std::process::exit(0);
            }
            other => return Err(anyhow!("unknown argument: {other}")),
        }
    }
    anyhow::ensure!(max_pools > 0, "max-pools must be greater than zero");
    anyhow::ensure!(concurrency > 0, "concurrency must be greater than zero");
    anyhow::ensure!(rps > 0.0, "rps must be greater than zero");
    anyhow::ensure!(
        pool_timeout_secs > 0,
        "pool-timeout-secs must be greater than zero"
    );
    Ok(Args {
        db: db.context("--db is required")?,
        rpc: rpc.context("--rpc is required")?,
        chain_id: chain_id.context("--chain-id is required")?,
        block: block.context("--block is required")?,
        max_pools,
        tier,
        amount_in,
        concurrency,
        rps,
        pool_timeout_secs,
        out: out.context("--out is required")?,
    })
}

fn snapshot(key: &str, state: &PoolState) -> Option<PoolSnapshot> {
    let info = state.info();
    let (kind, reserve0, reserve1, sqrt_price_x96, tick, liquidity, ticks) = match state {
        PoolState::UniswapV2(v2) => (
            "v2",
            v2.reserve0,
            v2.reserve1,
            None,
            None,
            None,
            BTreeMap::new(),
        ),
        PoolState::UniswapV3(v3) => (
            "v3",
            0,
            0,
            Some(v3.sqrt_price_x96.to_string()),
            Some(v3.tick),
            Some(v3.liquidity),
            v3.ticks.clone(),
        ),
        _ => return None,
    };
    Some(PoolSnapshot {
        pool_key: key.to_string(),
        token0: info.token0,
        token1: info.token1,
        kind: kind.to_string(),
        fee_bps: info.fee,
        reserve0,
        reserve1,
        sqrt_price_x96,
        tick,
        liquidity,
        tick_spacing: info.tick_spacing,
        ticks,
    })
}

async fn run(args: Args) -> Result<()> {
    let store = SqliteStore::open_read_only_with_chain_id(&args.db, args.chain_id)?;
    let rpc = RpcClient::from_urls(&[args.rpc.as_str()], args.chain_id)?;
    rpc.with_provider_rps(&[args.rps]).await;
    let keys = store.list_master_inventory_keys()?;
    let mut selected = Vec::new();
    let mut zero_token_pools_skipped = 0usize;
    for key in keys {
        let key = key.parse::<PoolKey>()?;
        let Some(info) = store.get_discovered_pool_by_key(&key)? else {
            continue;
        };
        if !matches!(info.dex_type, DexType::UniswapV2 | DexType::UniswapV3) {
            continue;
        }
        if info.token0 == Address::ZERO || info.token1 == Address::ZERO {
            // Provisional inventory rows have no token identity; their fetched
            // state cannot participate in route enumeration.
            zero_token_pools_skipped += 1;
            continue;
        }
        selected.push((key, info));
        if selected.len() >= args.max_pools {
            break;
        }
    }
    let requested_pools = selected.len();
    let mut manager = PoolManager::new().with_chain_id(args.chain_id);
    for (_, info) in &selected {
        if let Some(state) = PoolState::from_info(info.clone()) {
            manager.add_pool(state);
        }
    }
    let mut stream = futures::stream::iter(selected.into_iter())
        .map(|(key, info)| {
            let manager = &manager;
            let rpc = &rpc;
            async move {
                let state = match tokio::time::timeout(
                    std::time::Duration::from_secs(args.pool_timeout_secs),
                    manager.refetch_pool_state(rpc, &info.address, args.block),
                )
                .await
                {
                    Ok(state) => state,
                    Err(_) => {
                        eprintln!("  timeout refetching {key}");
                        None
                    }
                };
                (key.to_string(), state)
            }
        })
        .buffer_unordered(args.concurrency);
    let mut results: Vec<(String, Option<PoolState>)> = Vec::new();
    let mut done = 0usize;
    while let Some(item) = stream.next().await {
        done += 1;
        eprintln!(
            "  [{done}/{requested_pools}] {} ({})",
            item.0,
            if item.1.is_some() { "ok" } else { "skipped" }
        );
        results.push(item);
    }
    results.sort_by(|left, right| left.0.cmp(&right.0));
    let mut pools = Vec::new();
    let mut skipped = Vec::new();
    for (key, state) in results {
        match state {
            Some(state) => match snapshot(&key, &state) {
                Some(snapshot) => pools.push(snapshot),
                None => skipped.push(key),
            },
            None => skipped.push(key),
        }
    }
    let report = Snapshot {
        chain_id: args.chain_id,
        block_number: args.block,
        ground_truth_tier: args.tier,
        amount_in: args.amount_in,
        gas_cost_units: BTreeMap::new(),
        export_meta: ExportMeta {
            requested_pools,
            exported_pools: pools.len(),
            skipped_pools: skipped.len(),
            skipped,
            zero_token_pools_skipped,
            caveat: "Inventory covers configured factories/managers only; no independent chain-wide recall claim.".to_string(),
        },
        pools,
    };
    fs::write(args.out, serde_json::to_vec_pretty(&report)?)?;
    println!(
        "exported {} pool(s), skipped {} (zero-token inventory rows skipped: {})",
        report.export_meta.exported_pools,
        report.export_meta.skipped_pools,
        report.export_meta.zero_token_pools_skipped
    );
    Ok(())
}

fn main() -> Result<()> {
    let runtime = tokio::runtime::Runtime::new()?;
    runtime.block_on(run(parse_args()?))
}
