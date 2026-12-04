//! Export the cached pool inventory as JSON for evidence artifacts.
//!
//! Temporary benchmark helper: reads `pool_info` from an existing SQLite cache
//! and writes addresses grouped by DEX type plus a flat row list. It never
//! touches the network and opens the database read-only.
//!
//! Usage:
//!   cargo run -p mev-scout-core --example inventory_export -- \
//!     --db <sqlite> --chain-id <id> --out <json>

use std::collections::BTreeMap;
use std::fs;

use anyhow::{Context, Result};
use serde::Serialize;

use mev_scout_core::cache::SqliteStore;

#[derive(Debug, Serialize)]
struct Row {
    address: String,
    dex_type: String,
    creation_block: u64,
    token0: String,
    token1: String,
    identity_like: bool,
}

#[derive(Debug, Serialize)]
struct Export {
    chain_id: u64,
    total_pools: usize,
    by_dex_type: BTreeMap<String, usize>,
    zero_token_rows: usize,
    rows: Vec<Row>,
}

fn main() -> Result<()> {
    let mut db = None;
    let mut chain_id = None;
    let mut out = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--db" => db = Some(args.next().context("--db needs a path")?),
            "--chain-id" => {
                chain_id = Some(args.next().context("--chain-id needs a value")?.parse()?)
            }
            "--out" => out = Some(args.next().context("--out needs a path")?),
            other => anyhow::bail!("unknown argument: {other}"),
        }
    }
    let db = db.context("--db is required")?;
    let chain_id = chain_id.context("--chain-id is required")?;
    let out = out.context("--out is required")?;

    let store = SqliteStore::open_read_only_with_chain_id(&db, chain_id)?;
    let pools = store.list_discovered_pools()?;
    let mut by_dex_type = BTreeMap::new();
    let mut zero_token_rows = 0usize;
    let mut rows = Vec::with_capacity(pools.len());
    for pool in pools {
        let dex_type = serde_json::to_value(pool.dex_type)
            .ok()
            .and_then(|value| value.as_str().map(str::to_string))
            .unwrap_or_else(|| format!("{:?}", pool.dex_type));
        *by_dex_type.entry(dex_type.clone()).or_insert(0) += 1;
        let zero = pool.token0.is_zero() || pool.token1.is_zero();
        if zero {
            zero_token_rows += 1;
        }
        rows.push(Row {
            address: pool.address.to_string(),
            dex_type,
            creation_block: pool.creation_block,
            token0: pool.token0.to_string(),
            token1: pool.token1.to_string(),
            identity_like: !zero,
        });
    }
    rows.sort_by(|a, b| a.address.cmp(&b.address));
    let export = Export {
        chain_id,
        total_pools: rows.len(),
        by_dex_type,
        zero_token_rows,
        rows,
    };
    fs::write(&out, serde_json::to_vec_pretty(&export)?)?;
    println!(
        "exported {} pool(s) to {out}; zero-token rows: {zero_token_rows}",
        export.total_pools
    );
    Ok(())
}
