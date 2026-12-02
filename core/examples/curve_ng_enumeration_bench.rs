//! Compare production Curve NG registry enumeration against a frozen Tier A
//! reference.
//!
//! The reference is built by `bench/reference/fetch_curve_ng_2026_12_02.py`
//! from `pool_count()` + `pool_list(uint256)` and independently verified with
//! `PlainPoolDeployed` / `MetaPoolDeployed` creation logs. This harness calls
//! the same production adapter used by `discover --enumerate-factories` and
//! reports address-level differences at the reference's frozen head.

use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;

use alloy::primitives::Address;
use anyhow::{anyhow, Context, Result};
use mev_scout_core::pool::discovery::factory_enumeration::{
    enumerate_factories, enumeration_calls, EnumerationBudget,
};
use mev_scout_core::pool::discovery::ResolvedFactories;
use mev_scout_core::rpc::RpcClient;
use serde::{Deserialize, Serialize};

#[derive(Debug, Deserialize)]
struct ReferenceFile {
    tier: String,
    completeness: String,
    scope: ReferenceScope,
    pools: Vec<ReferencePool>,
}

#[derive(Debug, Deserialize)]
struct ReferenceScope {
    chain_id: u64,
    factory: String,
    frozen_head: u64,
    pool_count: usize,
}

#[derive(Debug, Deserialize)]
struct ReferencePool {
    chain_id: u64,
    canonical_identifier: String,
}

#[derive(Debug, Serialize)]
struct Report {
    benchmark: &'static str,
    generated_at_unix: u64,
    reference_path: String,
    reference_tier: String,
    reference_completeness: String,
    chain_id: u64,
    factory: String,
    frozen_head: u64,
    scanner_coverage: String,
    scanner_pools: usize,
    reference_pools: usize,
    matched: usize,
    missing: Vec<String>,
    additional: Vec<String>,
    recall: f64,
    scanner_error_count: usize,
    caveat: &'static str,
}

struct Args {
    reference: PathBuf,
    rpc: String,
    out: Option<PathBuf>,
}

fn parse_args() -> Result<Args> {
    let mut reference = None;
    let mut rpc = "https://api.avax.network/ext/bc/C/rpc".to_string();
    let mut out = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--reference" => {
                reference = Some(PathBuf::from(
                    args.next().context("--reference needs a path")?,
                ))
            }
            "--rpc" => rpc = args.next().context("--rpc needs a URL")?,
            "--out" => out = Some(PathBuf::from(args.next().context("--out needs a path")?)),
            "--help" | "-h" => {
                println!(
                    "Usage: curve_ng_enumeration_bench --reference <json> [--rpc <url>] [--out <json>]"
                );
                std::process::exit(0);
            }
            other => return Err(anyhow!("unknown argument: {other}")),
        }
    }
    Ok(Args {
        reference: reference.context("--reference is required")?,
        rpc,
        out,
    })
}

#[tokio::main]
async fn main() -> Result<()> {
    let args = parse_args()?;
    let raw = fs::read_to_string(&args.reference)
        .with_context(|| format!("read reference {}", args.reference.display()))?;
    let reference: ReferenceFile = serde_json::from_str(&raw)
        .with_context(|| format!("parse reference {}", args.reference.display()))?;
    if reference.pools.len() != reference.scope.pool_count {
        return Err(anyhow!(
            "reference pool count {} != scope.pool_count {}",
            reference.pools.len(),
            reference.scope.pool_count
        ));
    }

    let factory: Address = reference
        .scope
        .factory
        .parse()
        .with_context(|| format!("parse factory {}", reference.scope.factory))?;
    let mut expected = BTreeSet::new();
    for pool in &reference.pools {
        if pool.chain_id != reference.scope.chain_id {
            return Err(anyhow!(
                "reference pool chain {} != scope chain {}",
                pool.chain_id,
                reference.scope.chain_id
            ));
        }
        let address: Address = pool
            .canonical_identifier
            .parse()
            .with_context(|| format!("parse pool {}", pool.canonical_identifier))?;
        expected.insert(address);
    }

    let rpc = RpcClient::from_urls(&[args.rpc.as_str()], reference.scope.chain_id)?;
    rpc.with_provider_archive(&[true]).await;

    let factories = ResolvedFactories {
        curve_factories: vec![factory],
        ..ResolvedFactories::default()
    };
    let calls = enumeration_calls(&factories);
    if calls.len() != 1 {
        return Err(anyhow!(
            "expected one Curve NG enumeration call, got {}",
            calls.len()
        ));
    }

    let result = enumerate_factories(
        &rpc,
        &calls,
        reference.scope.frozen_head,
        EnumerationBudget {
            max_pairs_per_factory: reference.pools.len().saturating_add(16),
        },
    )
    .await;

    let observed: BTreeSet<Address> = result.values.iter().map(|pool| pool.address).collect();
    let missing: Vec<String> = expected
        .difference(&observed)
        .map(|address| address.to_string())
        .collect();
    let additional: Vec<String> = observed
        .difference(&expected)
        .map(|address| address.to_string())
        .collect();
    let matched = expected.intersection(&observed).count();
    let recall = if expected.is_empty() {
        1.0
    } else {
        matched as f64 / expected.len() as f64
    };

    let report = Report {
        benchmark: "curve_ng_registry_enumeration",
        generated_at_unix: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_secs(),
        reference_path: args.reference.display().to_string(),
        reference_tier: reference.tier,
        reference_completeness: reference.completeness,
        chain_id: reference.scope.chain_id,
        factory: factory.to_string(),
        frozen_head: reference.scope.frozen_head,
        scanner_coverage: result.coverage.as_str().to_string(),
        scanner_pools: observed.len(),
        reference_pools: expected.len(),
        matched,
        missing: missing.clone(),
        additional: additional.clone(),
        recall,
        scanner_error_count: result.errors.len(),
        caveat: "Reference and scanner both read the factory registry (`pool_count` + `pool_list`). The reference's creation logs independently confirm registry order and count transitions, but the Curve NG deployment events do not carry the new pool address, so this is a snapshot-completeness check rather than an event-recall measurement.",
    };

    let json = serde_json::to_string_pretty(&report)?;
    println!("{json}");
    if let Some(path) = args.out {
        fs::write(&path, format!("{json}\n"))
            .with_context(|| format!("write {}", path.display()))?;
    }

    if result.coverage.as_str() != "exhaustive"
        || !result.errors.is_empty()
        || !missing.is_empty()
        || !additional.is_empty()
    {
        return Err(anyhow!(
            "Curve NG enumeration mismatch: coverage={} errors={} missing={} additional={}",
            result.coverage.as_str(),
            result.errors.len(),
            missing.len(),
            additional.len()
        ));
    }
    Ok(())
}
