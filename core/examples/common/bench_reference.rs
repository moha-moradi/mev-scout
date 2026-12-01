use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;

use anyhow::{Context, Result};
use mev_scout_core::pool::identity::PoolKey;
use serde::Deserialize;

#[derive(Debug, Deserialize)]
pub struct ReferenceFile {
    pub tier: String,
    pub completeness: String,
    pub pools: Vec<ReferencePool>,
}

#[derive(Debug, Deserialize)]
pub struct ReferencePool {
    pub chain_id: u64,
    pub identity_namespace: String,
    pub canonical_identifier: String,
    #[serde(default)]
    #[allow(dead_code)]
    pub tvl_usd: Option<f64>,
    #[serde(default)]
    pub family: Option<String>,
    #[serde(default)]
    pub protocol: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ReferenceSet {
    pub paths: Vec<String>,
    pub tiers: BTreeSet<String>,
    pub completeness: BTreeSet<String>,
    pub keys: BTreeSet<String>,
}

impl ReferenceSet {
    pub fn empty() -> Self {
        Self {
            paths: Vec::new(),
            tiers: BTreeSet::new(),
            completeness: BTreeSet::new(),
            keys: BTreeSet::new(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.paths.is_empty()
    }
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

/// Canonicalize a reference row exactly as `pool_reference_bench` does,
/// including the verified Pancake Infinity singleton alias.
pub fn canonical_key(pool: &ReferencePool) -> Result<String> {
    let raw = format!(
        "{}:{}:{}",
        pool.chain_id, pool.identity_namespace, pool.canonical_identifier
    );
    let parsed = raw.parse::<PoolKey>()?;
    if parsed.chain_id() != pool.chain_id {
        anyhow::bail!("canonical key chain mismatch for {raw}");
    }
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

pub fn load(paths: &[PathBuf], chain_id: u64) -> Result<ReferenceSet> {
    let mut set = ReferenceSet::empty();
    for path in paths {
        set.paths.push(path.display().to_string());
        let text = fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
        let reference: ReferenceFile =
            serde_json::from_str(&text).with_context(|| format!("parse {}", path.display()))?;
        set.tiers.insert(reference.tier);
        set.completeness.insert(reference.completeness);
        for pool in reference.pools {
            let key = canonical_key(&pool)?;
            if key.parse::<PoolKey>()?.chain_id() != chain_id {
                anyhow::bail!("reference {} contains a different chain", path.display());
            }
            set.keys.insert(key);
        }
    }
    Ok(set)
}

#[derive(Debug, Clone, Copy, Default)]
pub struct ReferenceCoverage {
    pub reference_events: usize,
    pub matched_events: usize,
    pub missed_events: usize,
    pub additional_events: usize,
    pub missed_event_rate: Option<f64>,
}

pub fn coverage(reference: &ReferenceSet, discovered: &BTreeSet<String>) -> ReferenceCoverage {
    if reference.is_empty() {
        return ReferenceCoverage::default();
    }
    let matched_events = reference.keys.intersection(discovered).count();
    let missed_events = reference.keys.len() - matched_events;
    ReferenceCoverage {
        reference_events: reference.keys.len(),
        matched_events,
        missed_events,
        additional_events: discovered.difference(&reference.keys).count(),
        missed_event_rate: Some(missed_events as f64 / reference.keys.len() as f64),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reference_pool(identifier: &str) -> ReferencePool {
        ReferencePool {
            chain_id: 1,
            identity_namespace: "evm_pool_address".to_string(),
            canonical_identifier: identifier.to_string(),
            tvl_usd: None,
            family: None,
            protocol: None,
        }
    }

    #[test]
    fn coverage_uses_canonical_identity() {
        let set = ReferenceSet {
            paths: vec!["ref.json".to_string()],
            tiers: BTreeSet::from(["B".to_string()]),
            completeness: BTreeSet::from(["bounded".to_string()]),
            keys: BTreeSet::from([
                "1:evm_pool_address:0x1111111111111111111111111111111111111111".to_string(),
                "1:evm_pool_address:0x2222222222222222222222222222222222222222".to_string(),
            ]),
        };
        let discovered = BTreeSet::from([
            "1:evm_pool_address:0x1111111111111111111111111111111111111111".to_string(),
            "1:evm_pool_address:0x3333333333333333333333333333333333333333".to_string(),
        ]);
        let result = coverage(&set, &discovered);
        assert_eq!(result.reference_events, 2);
        assert_eq!(result.matched_events, 1);
        assert_eq!(result.missed_events, 1);
        assert_eq!(result.additional_events, 1);
        assert_eq!(result.missed_event_rate, Some(0.5));
    }

    #[test]
    fn canonical_key_lowercases_addresses() {
        let pool = reference_pool("0xAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA");
        assert_eq!(
            canonical_key(&pool).unwrap(),
            "1:evm_pool_address:0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
        );
    }
}
