use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::PathBuf;

use anyhow::{anyhow, Context, Result};
use mev_scout_core::cache::SqliteStore;
use mev_scout_core::pool::identity::PoolKey;
use serde::{Deserialize, Serialize};

#[derive(Debug, Deserialize)]
struct ReferenceFile {
    tier: String,
    completeness: String,
    pools: Vec<ReferencePool>,
}

#[derive(Debug, Deserialize)]
struct ReferencePool {
    chain_id: u64,
    identity_namespace: String,
    canonical_identifier: String,
    #[serde(default)]
    tvl_usd: Option<f64>,
    #[serde(default)]
    family: Option<String>,
    #[serde(default)]
    protocol: Option<String>,
}

#[derive(Debug, Serialize)]
struct Coverage {
    reference_pools: usize,
    matched: usize,
    missing: usize,
    additional: usize,
    pool_recall: f64,
    tvl_weighted_coverage: Option<f64>,
    quoteable_coverage: f64,
    simulation_ready_coverage: f64,
    execution_ready_coverage: f64,
}

#[derive(Debug, Serialize)]
struct ReferenceReport {
    path: String,
    tier: String,
    completeness: String,
    families: BTreeMap<String, usize>,
    incremental_yield: usize,
    coverage: Coverage,
}

#[derive(Debug, Serialize)]
struct Overlap {
    left: String,
    right: String,
    jaccard: f64,
}

#[derive(Debug, Serialize)]
struct Report {
    chain_id: u64,
    inventory_pools: usize,
    quoteable_pools: usize,
    simulation_ready_pools: usize,
    execution_ready_pools: usize,
    references: Vec<ReferenceReport>,
    overlap: Vec<Overlap>,
}

struct Args {
    references: Vec<PathBuf>,
    db: PathBuf,
    chain_id: u64,
    out: Option<PathBuf>,
}

fn parse_args() -> Result<Args> {
    let mut references = Vec::new();
    let mut db = None;
    let mut chain_id = None;
    let mut out = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--reference" => references.push(PathBuf::from(
                args.next().context("--reference needs a path")?,
            )),
            "--db" => db = Some(PathBuf::from(args.next().context("--db needs a path")?)),
            "--chain-id" => {
                chain_id = Some(args.next().context("--chain-id needs a value")?.parse()?)
            }
            "--out" => out = Some(PathBuf::from(args.next().context("--out needs a path")?)),
            "--help" | "-h" => {
                println!("Usage: pool_reference_bench --reference <file>... --db <sqlite> --chain-id <id> [--out <json>]");
                std::process::exit(0);
            }
            other => return Err(anyhow!("unknown argument: {other}")),
        }
    }
    Ok(Args {
        references,
        db: db.context("--db is required")?,
        chain_id: chain_id.context("--chain-id is required")?,
        out,
    })
}

fn indicates_pancake_infinity(pool: &ReferencePool) -> bool {
    let family = pool
        .family
        .as_deref()
        .unwrap_or_default()
        .to_ascii_lowercase();
    let protocol = pool
        .protocol
        .as_deref()
        .unwrap_or_default()
        .to_ascii_lowercase();
    family.contains("pancake") && (family.contains("infinity") || protocol.contains("infinity"))
}

fn canonical_key(pool: &ReferencePool) -> Result<String> {
    let raw = format!(
        "{}:{}:{}",
        pool.chain_id, pool.identity_namespace, pool.canonical_identifier
    );
    let parsed = raw.parse::<PoolKey>()?;
    if parsed.chain_id() != pool.chain_id {
        anyhow::bail!("canonical key chain mismatch for {raw}");
    }
    // The PancakeSwap fetch writes 32-byte Infinity PoolIds under the generic
    // singleton namespace, while production emits a typed singleton key with
    // `unknown` until on-chain verification resolves the pool type. Alias only
    // that exact shape; ordinary singleton and address-keyed pools are untouched.
    let parsed = match parsed {
        PoolKey::EvmSingletonPool {
            chain_id,
            singleton,
            pool_id,
        } if pool.identity_namespace == "evm_singleton_pool"
            && indicates_pancake_infinity(pool) =>
        {
            PoolKey::EvmSingletonTypedPool {
                chain_id,
                singleton,
                pool_type: "unknown".to_string(),
                pool_id,
            }
        }
        other => other,
    };
    Ok(parsed.to_string())
}

fn coverage(
    reference: &BTreeMap<String, ReferencePool>,
    inventory: &BTreeSet<String>,
    quoteable: &BTreeSet<String>,
    simulation: &BTreeSet<String>,
    execution: &BTreeSet<String>,
) -> Coverage {
    let matched: BTreeSet<&String> = reference
        .keys()
        .filter(|key| inventory.contains(*key))
        .collect();
    let reference_tvl: f64 = reference
        .values()
        .filter_map(|pool| pool.tvl_usd)
        .filter(|value| value.is_finite() && *value >= 0.0)
        .sum();
    let matched_tvl: f64 = reference
        .iter()
        .filter(|(key, _)| matched.contains(key))
        .filter_map(|(_, pool)| pool.tvl_usd)
        .filter(|value| value.is_finite() && *value >= 0.0)
        .sum();
    let denominator = reference.len().max(1) as f64;
    Coverage {
        reference_pools: reference.len(),
        matched: matched.len(),
        missing: reference.len() - matched.len(),
        additional: inventory
            .iter()
            .filter(|key| !reference.contains_key(*key))
            .count(),
        pool_recall: matched.len() as f64 / denominator,
        tvl_weighted_coverage: (reference_tvl > 0.0).then_some(matched_tvl / reference_tvl),
        quoteable_coverage: reference
            .keys()
            .filter(|key| quoteable.contains(*key))
            .count() as f64
            / denominator,
        simulation_ready_coverage: reference
            .keys()
            .filter(|key| simulation.contains(*key))
            .count() as f64
            / denominator,
        execution_ready_coverage: reference
            .keys()
            .filter(|key| execution.contains(*key))
            .count() as f64
            / denominator,
    }
}

fn jaccard(left: &BTreeSet<String>, right: &BTreeSet<String>) -> f64 {
    let intersection = left.intersection(right).count();
    let union = left.union(right).count();
    if union == 0 {
        1.0
    } else {
        intersection as f64 / union as f64
    }
}

fn run(args: Args) -> Result<()> {
    let store = SqliteStore::open_read_only_with_chain_id(&args.db, args.chain_id)?;
    let inventory: BTreeSet<String> = store.list_master_inventory_keys()?.into_iter().collect();
    let quoteable: BTreeSet<String> = store.quoteable_pool_keys()?.into_iter().collect();
    let simulation: BTreeSet<String> = store.simulation_ready_pool_keys()?.into_iter().collect();
    let execution: BTreeSet<String> = store.execution_ready_pool_keys()?.into_iter().collect();

    let mut reports = Vec::new();
    let mut sets = Vec::new();
    let mut union = BTreeSet::new();
    for path in &args.references {
        let text = fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
        let reference: ReferenceFile =
            serde_json::from_str(&text).with_context(|| format!("parse {}", path.display()))?;
        let mut pools = BTreeMap::new();
        let mut families = BTreeMap::new();
        for pool in reference.pools {
            let key = canonical_key(&pool)?;
            if key.parse::<PoolKey>()?.chain_id() != args.chain_id {
                anyhow::bail!("reference {} contains a different chain", path.display());
            }
            *families
                .entry(pool.family.clone().unwrap_or_else(|| "unknown".to_string()))
                .or_default() += 1;
            pools.insert(key, pool);
        }
        let keys: BTreeSet<String> = pools.keys().cloned().collect();
        let incremental_yield = keys.difference(&union).count();
        union.extend(keys.iter().cloned());
        reports.push(ReferenceReport {
            path: path.display().to_string(),
            tier: reference.tier,
            completeness: reference.completeness,
            families,
            incremental_yield,
            coverage: coverage(&pools, &inventory, &quoteable, &simulation, &execution),
        });
        sets.push((path.display().to_string(), keys));
    }

    let mut overlap = Vec::new();
    for (i, (left_name, left)) in sets.iter().enumerate() {
        for (right_name, right) in sets.iter().skip(i + 1) {
            overlap.push(Overlap {
                left: left_name.clone(),
                right: right_name.clone(),
                jaccard: jaccard(left, right),
            });
        }
    }

    let report = Report {
        chain_id: args.chain_id,
        inventory_pools: inventory.len(),
        quoteable_pools: quoteable.len(),
        simulation_ready_pools: simulation.len(),
        execution_ready_pools: execution.len(),
        references: reports,
        overlap,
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

    fn pool(
        chain_id: u64,
        namespace: &str,
        identifier: &str,
        tvl_usd: Option<f64>,
    ) -> ReferencePool {
        ReferencePool {
            chain_id,
            identity_namespace: namespace.to_string(),
            canonical_identifier: identifier.to_string(),
            tvl_usd,
            family: None,
        }
    }

    #[test]
    fn canonical_identity_not_symbol_is_the_join_key() {
        let a = pool(
            1,
            "evm_pool_address",
            "0x1111111111111111111111111111111111111111",
            Some(100.0),
        );
        let b = pool(
            1,
            "evm_pool_address",
            "0x2222222222222222222222222222222222222222",
            Some(300.0),
        );
        let mut reference = BTreeMap::new();
        let a_key = canonical_key(&a).unwrap();
        reference.insert(a_key.clone(), a);
        reference.insert(canonical_key(&b).unwrap(), b);
        let inventory = BTreeSet::from([a_key]);
        let result = coverage(
            &reference,
            &inventory,
            &BTreeSet::new(),
            &BTreeSet::new(),
            &BTreeSet::new(),
        );
        assert_eq!(result.matched, 1);
        assert_eq!(result.missing, 1);
        assert_eq!(result.pool_recall, 0.5);
        assert_eq!(result.tvl_weighted_coverage, Some(0.25));
    }

    #[test]
    fn jaccard_uses_canonical_sets() {
        let left = BTreeSet::from(["a".to_string(), "b".to_string()]);
        let right = BTreeSet::from(["b".to_string(), "c".to_string()]);
        assert_eq!(jaccard(&left, &right), 1.0 / 3.0);
        assert_eq!(jaccard(&BTreeSet::new(), &BTreeSet::new()), 1.0);
    }
}
