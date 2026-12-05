//! Phase B: exhaustively enumerate a tractable subset of enumerable factories
//! at a fresh per-factory frozen head, and write one Tier A artifact per scope.
//!
//! Subset = all enumerable factories except the three largest
//! (BSC PancakeSwap V2, Ethereum Uniswap V2, Polygon QuickSwap), which are
//! deferred to a separate approval/budget.
//!
//! Temporary harness for `docs/POOL_DISCOVERY_FULL_UNIVERSE_TIER_A_PLAN.md`.
//! It performs on-chain `eth_call`/Multicall3 reads only; no DB writes and no
//! discovery/backfill.

use std::fs;
use std::path::PathBuf;
use std::str::FromStr;

use alloy::primitives::Address;
use anyhow::{Context, Result};
use sha2::{Digest, Sha256};

use mev_scout_core::config::{default_chains, ChainConfig};
use mev_scout_core::pool::discovery::factory_enumeration;
use mev_scout_core::rpc::RpcClient;
use mev_scout_core::types::ChainName;
use serde_json::{json, Value};

const EXCLUDED: &[&str] = &[
    // BSC PancakeSwap V2 (too large; separate approval)
    "0xca143ce32fe78f1f7019d7d551a6402fc5350c73",
    // Ethereum Uniswap V2 (too large; separate approval)
    "0x5c69bee701ef814a2b6a3edd4b1652cb9cc5aa6f",
    // Polygon QuickSwap (too large; separate approval)
    "0x5757371414417b8c6caad45baef941abc7d3ab32",
    // Aerodrome Base solidly: exhaustive Tier A snapshot already exists
    // (bench/reference/aerodrome-base-solidly-enumeration-2026-12-05.json, 30065/30065).
    "0x420dd381b31aef6683db6b902084cb0ffece40da",
    // Velodrome Optimism solidly: already enumerated this run / existing snapshot.
    "0xf1046053aa5682b4f9a81b5481394da16be5ff5a",
];

const MAX_PER_FACTORY: u64 = 60_000;

struct Args {
    out_dir: PathBuf,
    only_chain: Option<String>,
    max_per_factory: u64,
}

fn parse_args() -> Result<Args> {
    let mut out_dir = PathBuf::from("bench/reference");
    let mut only_chain = None;
    let mut max_per_factory = MAX_PER_FACTORY;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--out-dir" => {
                out_dir = PathBuf::from(args.next().context("--out-dir needs a path")?)
            }
            "--only-chain" => only_chain = Some(args.next().context("--only-chain needs a name")?),
            "--max-per-factory" => {
                max_per_factory = args.next().context("--max-per-factory needs a count")?.parse()?
            }
            other => anyhow::bail!("unknown argument: {other}"),
        }
    }
    Ok(Args {
        out_dir,
        only_chain,
        max_per_factory,
    })
}

fn is_excluded(factory: Address) -> bool {
    let lower = format!("{factory:#x}").to_ascii_lowercase();
    EXCLUDED.iter().any(|e| *e == lower)
}

fn list_hash(addresses: &[Address]) -> String {
    let mut hasher = Sha256::new();
    for address in addresses {
        hasher.update(format!("{address:#x}").as_bytes());
        hasher.update(b"\n");
    }
    format!("0x{}", hex::encode(hasher.finalize()))
}

fn artifact_path(out_dir: &std::path::Path, chain: &ChainName, protocol: &str, factory: Address) -> PathBuf {
    out_dir.join(format!(
        "tier-a-{}-{}-{}-2026-12-05.json",
        chain.to_string().to_ascii_lowercase(),
        protocol,
        &format!("{factory:#x}")[2..10]
    ))
}

fn existing_complete(path: &std::path::Path) -> bool {
    let Ok(raw) = fs::read_to_string(path) else { return false; };
    let Ok(v) = serde_json::from_str::<Value>(&raw) else { return false; };
    v.get("match").and_then(|m| m.get("count_matches_onchain_length")).and_then(|b| b.as_bool()) == Some(true)
}

fn artifact(
    chain: &ChainName,
    protocol: &str,
    factory: Address,
    head: u64,
    head_hash: &str,
    method: &str,
    expected: u64,
    addresses: &[Address],
    truncated: bool,
) -> Value {
    let count = addresses.len() as u64;
    let mid = addresses.len() / 2;
    let complete = !truncated && count == expected;
    let mut addresses_out = Vec::with_capacity(addresses.len());
    for address in addresses {
        addresses_out.push(format!("{address:#x}"));
    }
    json!({
        "tier": if complete { "A" } else { "A_partial" },
        "completeness": if complete { "canonical_factory_enumeration_snapshot" } else { "canonical_factory_enumeration_partial" },
        "scope": {
            "chain": chain.to_string().to_ascii_lowercase(),
            "chain_id": chain.chain_id(),
            "protocol": protocol,
            "factory": format!("{factory:#x}"),
            "snapshot_block": head,
            "snapshot_head_hash": head_hash,
            "method": method,
            "pool_count": count,
            "onchain_all_pools_length_at_head": expected,
        },
        "match": {
            "count_matches_onchain_length": complete,
            "truncated": truncated,
            "first_address": addresses.first().map(|a| format!("{a:#x}")),
            "mid_address_index": mid,
            "mid_address": addresses.get(mid).map(|a| format!("{a:#x}")),
            "last_address_index": addresses.len().checked_sub(1),
            "last_address": addresses.last().map(|a| format!("{a:#x}")),
            "address_list_sha256": list_hash(addresses),
            "hash_input": "newline-joined lowercase 0x-prefixed addresses in enumeration-index order",
        },
        "config_notes": {
            "source": "phase_b_enumerate",
            "excludes": EXCLUDED,
            "note": "Fresh head per factory; expected count read at the same head immediately before enumeration.",
        },
        "caveat": "Exhaustive for this single factory/protocol scope at the recorded head only. Not chain-wide, not all-family, and no token metadata or created_block was fetched.",
        "addresses": addresses_out,
    })
}

fn make_rpc(chain: &ChainName) -> Result<RpcClient> {
    let endpoints = chain.public_rpc_endpoints();
    let urls: Vec<&str> = endpoints.iter().map(|e| e.url).collect();
    let rpc = RpcClient::from_urls(&urls, chain.chain_id())?;
    Ok(rpc)
}

async fn configure_rpc(rpc: &RpcClient, chain: &ChainName) {
    let endpoints = chain.public_rpc_endpoints();
    let rps: Vec<f64> = endpoints.iter().map(|e| e.default_rps).collect();
    let archive: Vec<bool> = endpoints.iter().map(|e| e.archive).collect();
    rpc.with_provider_rps(&rps).await;
    rpc.with_provider_archive(&archive).await;
}

async fn run_chain(args: &Args, chain: &ChainName, cfg: &ChainConfig) -> Result<Vec<Value>> {
    let mut rpc = make_rpc(chain)?;
    configure_rpc(&rpc, chain).await;

    let mut results = Vec::new();
    let mut tasks: Vec<(&'static str, Vec<Address>, &'static str)> = Vec::new();
    for factory in cfg.uniswap_v2_factories.iter().flatten() {
        tasks.push(("uniswap_v2", vec![*factory], "allPairsLength/allPairs"));
    }
    for factory in cfg.solidly_factories.iter().flatten() {
        tasks.push(("solidly", vec![*factory], "allPoolsLength/allPools"));
    }
    for factory in cfg.camelot_factories.iter().flatten() {
        tasks.push(("camelot_v2", vec![*factory], "allPairsLength/allPairs"));
    }
    for factory in cfg.curve_factories.iter().flatten() {
        tasks.push(("curve_ng", vec![*factory], "pool_count/pool_list"));
    }

    for (protocol, factories, method) in tasks {
        for factory in factories {
            if is_excluded(factory) {
                println!("[{}] skip excluded {} {}", chain, protocol, factory);
                continue;
            }

            let file = artifact_path(&args.out_dir, chain, protocol, factory);
            if existing_complete(&file) {
                println!("[{}] skip existing complete {} {} -> {}", chain, protocol, factory, file.display());
                continue;
            }

            let head = match rpc.get_block_number().await {
                Ok(h) => h,
                Err(_) => {
                    rpc = make_rpc(chain)?;
                    configure_rpc(&rpc, chain).await;
                    rpc.get_block_number()
                        .await
                        .with_context(|| format!("head {chain} (after rpc reset)"))?
                }
            };
            let head_hash = rpc
                .get_block_hash(head)
                .await
                .with_context(|| format!("hash {chain}"))?;
            let head_hash_str = head_hash.to_string();

            let expected = if protocol == "solidly" {
                factory_enumeration::pool_count(&rpc, factory, head).await
            } else if protocol == "curve_ng" {
                factory_enumeration::registry_count(&rpc, factory, head).await
            } else {
                factory_enumeration::pair_count(&rpc, factory, head).await
            };

            let expected = match expected {
                Ok(n) => n,
                Err(error) => {
                    println!(
                        "[{}] ERROR count {} {} at {}: {error:#}",
                        chain, protocol, factory, head
                    );
                    results.push(json!({
                        "chain": chain.to_string().to_ascii_lowercase(),
                        "protocol": protocol,
                        "factory": format!("{factory:#x}"),
                        "status": "count_error",
                        "error": error.to_string(),
                    }));
                    continue;
                }
            };

            if expected > args.max_per_factory {
                println!(
                    "[{}] defer {} {} expected={} > cap={}",
                    chain, protocol, factory, expected, args.max_per_factory
                );
                results.push(json!({
                    "chain": chain.to_string().to_ascii_lowercase(),
                    "protocol": protocol,
                    "factory": format!("{factory:#x}"),
                    "status": "deferred_over_cap",
                    "expected_count": expected,
                }));
                continue;
            }

            println!(
                "[{}] start {} {} expected={} head={}",
                chain, protocol, factory, expected, head
            );
            let started = std::time::Instant::now();
            let enumerated = if protocol == "solidly" {
                factory_enumeration::enumerate_pool_array(
                    &rpc,
                    factory,
                    head,
                    args.max_per_factory as usize,
                )
                .await
            } else if protocol == "curve_ng" {
                factory_enumeration::enumerate_registry_list(
                    &rpc,
                    factory,
                    head,
                    args.max_per_factory as usize,
                )
                .await
            } else {
                factory_enumeration::enumerate_pair_array(
                    &rpc,
                    factory,
                    head,
                    args.max_per_factory as usize,
                )
                .await
            };

            match enumerated {
                Ok((addresses, truncated)) => {
                    let value = artifact(
                        chain,
                        protocol,
                        factory,
                        head,
                        &head_hash_str,
                        method,
                        expected,
                        &addresses,
                        truncated,
                    );
                    let file = args.out_dir.join(format!(
                        "tier-a-{}-{}-{}-2026-12-05.json",
                        chain.to_string().to_ascii_lowercase(),
                        protocol,
                        &format!("{factory:#x}")[2..10]
                    ));
                    fs::write(&file, serde_json::to_vec(&value)?)?;
                    let complete = !truncated && addresses.len() as u64 == expected;
                    println!(
                        "[{}] done {} {} len={} expected={} complete={} elapsed={}s -> {}",
                        chain,
                        protocol,
                        factory,
                        addresses.len(),
                        expected,
                        complete,
                        started.elapsed().as_secs(),
                        file.display()
                    );
                    results.push(json!({
                        "chain": chain.to_string().to_ascii_lowercase(),
                        "protocol": protocol,
                        "factory": format!("{factory:#x}"),
                        "status": if complete { "ok" } else { "partial" },
                        "expected_count": expected,
                        "enumerated_count": addresses.len(),
                        "truncated": truncated,
                        "snapshot_block": head,
                        "snapshot_head_hash": head_hash_str,
                        "artifact": file.to_string_lossy(),
                    }));
                }
                Err(error) => {
                    println!(
                        "[{}] ERROR enum {} {}: {error:#}",
                        chain, protocol, factory
                    );
                    results.push(json!({
                        "chain": chain.to_string().to_ascii_lowercase(),
                        "protocol": protocol,
                        "factory": format!("{factory:#x}"),
                        "status": "enumeration_error",
                        "expected_count": expected,
                        "error": error.to_string(),
                    }));
                }
            }
        }
    }
    Ok(results)
}

#[tokio::main]
async fn main() -> Result<()> {
    let args = parse_args()?;
    fs::create_dir_all(&args.out_dir)?;
    let chains = default_chains();
    let names = [
        "polygon",
        "avalanche",
        "bsc",
        "arbitrum",
        "base",
        "ethereum",
        "optimism",
    ];

    let mut all = Vec::new();
    for name in names {
        if let Some(only) = &args.only_chain {
            if only != name {
                continue;
            }
        }
        let chain = ChainName::from_str(name).with_context(|| format!("chain name {name}"))?;
        let cfg = chains.get(name).with_context(|| format!("config {name}"))?;
        println!("=== chain {name} ({}) ===", cfg.chain_id);
        let results = run_chain(&args, &chain, cfg).await?;
        all.extend(results);
    }

    let summary = json!({
        "date": "2026-12-05",
        "phase": "B_enumerated_subset",
        "excluded_large_factories": EXCLUDED,
        "max_per_factory": args.max_per_factory,
        "note": "All enumerable configured factories except the three largest; each artifact has its own fresh frozen head.",
        "scopes": all,
    });
    let summary_path = args.out_dir.join("full-universe-phase-b-2026-12-05.json");
    fs::write(&summary_path, serde_json::to_vec_pretty(&summary)?)?;
    println!("wrote {}", summary_path.display());
    Ok(())
}
