use std::alloc::{GlobalAlloc, Layout, System};
use std::fs;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use alloy::primitives::{Address, U256};
use anyhow::{anyhow, Context, Result};
use mev_scout_core::dex_type::DexType;
use mev_scout_core::pool::state::{
    PoolInfo, PoolManager, PoolState, UniswapV2PoolState, UniswapV3PoolState,
};
use serde::Serialize;

static HEAP_ALLOCATED: AtomicUsize = AtomicUsize::new(0);

struct TrackingAllocator;

unsafe impl GlobalAlloc for TrackingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let pointer = System.alloc(layout);
        if !pointer.is_null() {
            HEAP_ALLOCATED.fetch_add(layout.size(), Ordering::Relaxed);
        }
        pointer
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        System.dealloc(pointer, layout);
        HEAP_ALLOCATED.fetch_sub(layout.size(), Ordering::Relaxed);
    }
}

#[global_allocator]
static ALLOCATOR: TrackingAllocator = TrackingAllocator;

#[derive(Debug, Serialize)]
struct Report {
    requested_pools: usize,
    built_pools: usize,
    build_ms: u128,
    manager_estimated_bytes: usize,
    process_heap_allocated_bytes: usize,
    budget_mb: usize,
    deferred_pools: usize,
    remaining_pools: usize,
    remaining_manager_estimated_bytes: usize,
    remaining_process_heap_allocated_bytes: usize,
    caveat: String,
}

struct Args {
    pools: usize,
    budget_mb: usize,
    out: Option<std::path::PathBuf>,
}

fn parse_args() -> Result<Args> {
    let mut pools = 20_000usize;
    let mut budget_mb = 0usize;
    let mut out = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--pools" => pools = args.next().context("--pools needs a count")?.parse()?,
            "--budget-mb" => {
                budget_mb = args.next().context("--budget-mb needs a count")?.parse()?
            }
            "--out" => {
                out = Some(std::path::PathBuf::from(
                    args.next().context("--out needs a path")?,
                ))
            }
            "--help" | "-h" => {
                println!(
                    "Usage: manager_memory_bench --pools <n> [--budget-mb <n>] [--out <json>]"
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

fn run(args: Args) -> Result<()> {
    let start = Instant::now();
    let mut manager = PoolManager::new().with_chain_id(43114);
    for index in 0..args.pools {
        manager.add_pool(build_pool(index));
    }
    let build_ms = start.elapsed().as_millis();
    let built_pools = manager.pool_count();
    let manager_estimated_bytes = manager.estimated_memory_bytes();
    let process_heap_allocated_bytes = HEAP_ALLOCATED.load(Ordering::Relaxed);
    let deferred_pools = if args.budget_mb > 0 {
        manager.enforce_memory_budget(args.budget_mb.saturating_mul(1024 * 1024))
    } else {
        0
    };
    let report = Report {
        requested_pools: args.pools,
        built_pools,
        build_ms,
        manager_estimated_bytes,
        process_heap_allocated_bytes,
        budget_mb: args.budget_mb,
        deferred_pools,
        remaining_pools: manager.pool_count(),
        remaining_manager_estimated_bytes: manager.estimated_memory_bytes(),
        remaining_process_heap_allocated_bytes: HEAP_ALLOCATED.load(Ordering::Relaxed),
        caveat: "Process heap is allocator-tracked, not OS RSS. Manager bytes are a structural estimate used by the Live guard.".to_string(),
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
}
