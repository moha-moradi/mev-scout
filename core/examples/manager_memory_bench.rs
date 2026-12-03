#[path = "common/bench_process_metrics.rs"]
mod bench_process_metrics;

use std::collections::BTreeMap;
use std::fs;
use std::time::Instant;

use alloy::primitives::{Address, U256};
use anyhow::{anyhow, Context, Result};
use mev_scout_core::dex_type::DexType;
use mev_scout_core::pool::state::{
    PoolInfo, PoolManager, PoolState, UniswapV2PoolState, UniswapV3PoolState,
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Serialize)]
struct Report {
    requested_pools: usize,
    built_pools: usize,
    build_ms: u128,
    manager_estimated_bytes: usize,
    process_heap_allocated_bytes: usize,
    process_rss_bytes: Option<usize>,
    process_peak_rss_bytes: Option<usize>,
    budget_mb: usize,
    deferred_pools: usize,
    remaining_pools: usize,
    remaining_manager_estimated_bytes: usize,
    remaining_process_heap_allocated_bytes: usize,
    remaining_process_rss_bytes: Option<usize>,
    remaining_process_peak_rss_bytes: Option<usize>,
    universe_source: String,
    snapshot_pools: Option<usize>,
    snapshot_kind_mix: Option<BTreeMap<String, usize>>,
    replicas: Option<usize>,
    caveat: String,
}

/// Mirrors the `pool_snapshot_export` artifact so real inventories can drive the
/// memory benchmark without re-fetching on-chain state.
#[derive(Debug, Deserialize)]
struct Snapshot {
    #[serde(default = "default_chain_id")]
    chain_id: u64,
    pools: Vec<PoolSnapshot>,
}

#[derive(Debug, Deserialize)]
struct PoolSnapshot {
    token0: Address,
    token1: Address,
    kind: String,
    fee_bps: u32,
    #[serde(default)]
    reserve0: u128,
    #[serde(default)]
    reserve1: u128,
    #[serde(default)]
    sqrt_price_x96: Option<U256>,
    #[serde(default)]
    tick: Option<i32>,
    #[serde(default)]
    liquidity: Option<u128>,
    #[serde(default)]
    tick_spacing: Option<u32>,
    #[serde(default)]
    ticks: BTreeMap<i32, i128>,
}

fn default_chain_id() -> u64 {
    43114
}

struct Args {
    pools: usize,
    budget_mb: usize,
    snapshot: Option<std::path::PathBuf>,
    out: Option<std::path::PathBuf>,
}

fn parse_args() -> Result<Args> {
    let mut pools = 20_000usize;
    let mut budget_mb = 0usize;
    let mut snapshot = None;
    let mut out = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--pools" => pools = args.next().context("--pools needs a count")?.parse()?,
            "--budget-mb" => {
                budget_mb = args.next().context("--budget-mb needs a count")?.parse()?
            }
            "--from-snapshot" => {
                snapshot = Some(std::path::PathBuf::from(
                    args.next().context("--from-snapshot needs a path")?,
                ))
            }
            "--out" => {
                out = Some(std::path::PathBuf::from(
                    args.next().context("--out needs a path")?,
                ))
            }
            "--help" | "-h" => {
                println!(
                    "Usage: manager_memory_bench --pools <n> [--budget-mb <n>] [--from-snapshot <json>] [--out <json>]"
                );
                std::process::exit(0);
            }
            other => return Err(anyhow!("unknown argument: {other}")),
        }
    }
    anyhow::ensure!(pools > 0, "pools must be greater than zero");
    Ok(Args {
        pools,
        budget_mb,
        snapshot,
        out,
    })
}

fn address(index: usize, domain: u8) -> Address {
    let mut bytes = [0u8; 20];
    bytes[0] = domain;
    bytes[12..].copy_from_slice(&(index as u64).to_be_bytes());
    Address::from(bytes)
}

fn build_pool(index: usize) -> PoolState {
    let info = PoolInfo {
        address: address(index, 0x40),
        token0: address(index % 256, 0x10),
        token1: address((index * 31 + 7) % 256, 0x20),
        fee: 3000,
        dex_type: if index % 2 == 0 {
            DexType::UniswapV2
        } else {
            DexType::UniswapV3
        },
        tick_spacing: Some(60),
        creation_block: index as u64,
        ..Default::default()
    };
    if index % 2 == 0 {
        PoolState::UniswapV2(UniswapV2PoolState {
            info,
            reserve0: 1_000_000 + index as u128,
            reserve1: 2_000_000 + index as u128,
        })
    } else {
        let mut state = UniswapV3PoolState::new(info);
        state.sqrt_price_x96 = U256::from(1u128 << 96);
        state.liquidity = 1_000_000 + index as u128;
        for tick in -8..=8 {
            state.ticks.insert(tick, 1_000);
        }
        PoolState::UniswapV3(state)
    }
}

/// Rebuild a real pool from an exported snapshot. Only the pool address is
/// rewritten (per replica) so the real venue mix, fee spread, tick layout and
/// token graph are preserved while the manager still sees unique pools.
fn build_from_snapshot(pool: &PoolSnapshot, index: usize) -> Result<PoolState> {
    let info = PoolInfo {
        address: address(index, 0x40),
        token0: pool.token0,
        token1: pool.token1,
        fee: pool.fee_bps,
        dex_type: match pool.kind.as_str() {
            "v2" => DexType::UniswapV2,
            "v3" => DexType::UniswapV3,
            other => return Err(anyhow!("unsupported snapshot pool kind: {other}")),
        },
        tick_spacing: pool.tick_spacing,
        creation_block: index as u64,
        ..Default::default()
    };
    match pool.kind.as_str() {
        "v2" => Ok(PoolState::UniswapV2(UniswapV2PoolState {
            info,
            reserve0: pool.reserve0,
            reserve1: pool.reserve1,
        })),
        "v3" => Ok(PoolState::UniswapV3(UniswapV3PoolState {
            info,
            sqrt_price_x96: pool
                .sqrt_price_x96
                .context("v3 snapshot pool requires sqrt_price_x96")?,
            tick: pool.tick.context("v3 snapshot pool requires tick")?,
            liquidity: pool
                .liquidity
                .context("v3 snapshot pool requires liquidity")?,
            ticks: pool.ticks.clone(),
            fee_growth_global_0_x128: U256::ZERO,
            fee_growth_global_1_x128: U256::ZERO,
        })),
        other => unreachable!("validated kind {other}"),
    }
}

fn load_snapshot(path: &std::path::Path) -> Result<Snapshot> {
    let raw =
        fs::read_to_string(path).with_context(|| format!("reading snapshot {}", path.display()))?;
    let snapshot: Snapshot = serde_json::from_str(&raw)
        .with_context(|| format!("parsing snapshot {}", path.display()))?;
    anyhow::ensure!(
        !snapshot.pools.is_empty(),
        "snapshot {} has no pools",
        path.display()
    );
    Ok(snapshot)
}

fn run(args: Args) -> Result<()> {
    let snapshot = args.snapshot.as_deref().map(load_snapshot).transpose()?;
    let chain_id = snapshot.as_ref().map(|s| s.chain_id).unwrap_or(43114);

    let start = Instant::now();
    let mut manager = PoolManager::new().with_chain_id(chain_id);
    let mut kind_mix = BTreeMap::new();
    let mut replicas = None;
    if let Some(snapshot) = &snapshot {
        let base = snapshot.pools.len();
        *replicas.get_or_insert(0) = args.pools.div_ceil(base);
        for index in 0..args.pools {
            let pool = &snapshot.pools[index % base];
            *kind_mix.entry(pool.kind.clone()).or_insert(0) += 1;
            manager.add_pool(build_from_snapshot(pool, index)?);
        }
    } else {
        for index in 0..args.pools {
            manager.add_pool(build_pool(index));
        }
    }
    let build_ms = start.elapsed().as_millis();
    let built_pools = manager.pool_count();
    let manager_estimated_bytes = manager.estimated_memory_bytes();
    let process_heap_allocated_bytes = bench_process_metrics::current_heap_bytes();
    let process_rss_bytes = bench_process_metrics::rss_bytes();
    let process_peak_rss_bytes = bench_process_metrics::peak_rss_bytes();
    let deferred_pools = if args.budget_mb > 0 {
        manager.enforce_memory_budget(args.budget_mb.saturating_mul(1024 * 1024))
    } else {
        0
    };
    let universe_source = if snapshot.is_some() {
        "real_snapshot_replicated".to_string()
    } else {
        "synthetic".to_string()
    };
    let report = Report {
        requested_pools: args.pools,
        built_pools,
        build_ms,
        manager_estimated_bytes,
        process_heap_allocated_bytes,
        process_rss_bytes,
        process_peak_rss_bytes,
        budget_mb: args.budget_mb,
        deferred_pools,
        remaining_pools: manager.pool_count(),
        remaining_manager_estimated_bytes: manager.estimated_memory_bytes(),
        remaining_process_heap_allocated_bytes: bench_process_metrics::current_heap_bytes(),
        remaining_process_rss_bytes: bench_process_metrics::rss_bytes(),
        remaining_process_peak_rss_bytes: bench_process_metrics::peak_rss_bytes(),
        universe_source,
        snapshot_pools: snapshot.as_ref().map(|s| s.pools.len()),
        snapshot_kind_mix: snapshot.as_ref().map(|_| kind_mix),
        replicas,
        caveat: "Process heap is allocator-tracked. RSS fields are native OS working-set/RSS counters where available. Manager bytes are a structural estimate used by the Live guard. A real-snapshot universe replicates a small committed inventory to the requested size, preserving its venue/fee/tick mix but not representing a full-universe inventory.".to_string(),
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
    run(parse_args()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn synthetic_pool_addresses_are_unique() {
        assert_ne!(address(1, 0x40), address(2, 0x40));
    }

    #[test]
    fn memory_guard_defers_pools() {
        let mut manager = PoolManager::new().with_chain_id(43114);
        for index in 0..1_000 {
            manager.add_pool(build_pool(index));
        }
        let before = manager.estimated_memory_bytes();
        let removed = manager.enforce_memory_budget(before / 2);
        assert!(removed > 0);
        assert!(manager.estimated_memory_bytes() <= before / 2);
    }

    #[test]
    fn snapshot_pool_round_trips_mix() {
        let snapshot = Snapshot {
            chain_id: 43114,
            pools: vec![
                PoolSnapshot {
                    token0: address(1, 0x10),
                    token1: address(2, 0x20),
                    kind: "v2".to_string(),
                    fee_bps: 30,
                    reserve0: 1_000,
                    reserve1: 2_000,
                    sqrt_price_x96: None,
                    tick: None,
                    liquidity: None,
                    tick_spacing: None,
                    ticks: BTreeMap::new(),
                },
                PoolSnapshot {
                    token0: address(3, 0x10),
                    token1: address(4, 0x20),
                    kind: "v3".to_string(),
                    fee_bps: 500,
                    reserve0: 0,
                    reserve1: 0,
                    sqrt_price_x96: Some(U256::from(1u128 << 96)),
                    tick: Some(0),
                    liquidity: Some(5_000),
                    tick_spacing: Some(10),
                    ticks: BTreeMap::from([(-1, 10), (0, 20), (1, 30)]),
                },
            ],
        };

        let mut manager = PoolManager::new().with_chain_id(snapshot.chain_id);
        for index in 0..4 {
            manager.add_pool(build_from_snapshot(&snapshot.pools[index % 2], index).unwrap());
        }
        assert_eq!(manager.pool_count(), 4);
        assert!(manager.estimated_memory_bytes() > 0);
    }
}
