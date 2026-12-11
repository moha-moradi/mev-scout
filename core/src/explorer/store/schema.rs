//! Schema migrate + open helpers for ExplorerStore.
use std::path::Path;

use rusqlite::Connection;

use super::ExplorerStore;

/// Milliseconds a writer waits on a locked explorer DB before failing.
///
/// WAL plus `unchecked_transaction` otherwise returns `SQLITE_BUSY`
/// immediately when a live indexer and a backfill share the file.
const BUSY_TIMEOUT_MS: i64 = 5_000;

/// Ordered migrations. `Vn` runs when `user_version < n`. Never edit a landed
/// migration; append one.
///
/// A file created before this list has `user_version = 0` and already contains
/// the V1 tables. That file is stamped at version 1 and does not replay V1.
/// V2+ are idempotent, so a DB that already received the old `ensure_column`
/// / skim rebuild / reject index still opens.
///
/// Not in this list: a `chain` column and composite keys on the fact tables
/// (A18's schema half). `blocks_classified` is still keyed by block number
/// alone. The config-load guard refuses a shared `explorer.db_path`, which is
/// the live safety; a column nothing reads would not isolate two chains.
/// That rebuild has to land with the store API taking a chain id.
const MIGRATIONS: &[fn(&Connection) -> anyhow::Result<()>] = &[
    migrate_v1_create,
    migrate_v2_flashloan_fee_usd,
    migrate_v3_volume_usd,
    migrate_v4_excluded_from_net,
    migrate_v5_kind_skim,
    migrate_v6_rejected_natural_key,
    migrate_v7_mev_ops_natural_key,
    migrate_v8_utility_subkind,
    migrate_v9_report_indexes,
    migrate_v10_pricing_flags,
    migrate_v11_paper_fill_verification,
    migrate_v12_paper_exec,
    migrate_v13_paper_exec_cost,
    migrate_v14_jit_journal,
    migrate_v15_tx_evidence,
    migrate_v16_action_kinds,
    migrate_v17_live_tags,
    migrate_v18_opportunity_contract,
    migrate_v19_backtest_metrics,
    migrate_v20_paper_ops,
];

/// Current schema head (`PRAGMA user_version` after a full migrate).
///
/// Dashboard and other read-only consumers compare a file's `user_version`
/// against this without opening for write / running migrations.
pub const SCHEMA_HEAD: i64 = MIGRATIONS.len() as i64;

fn configure_connection(conn: &Connection) -> anyhow::Result<()> {
    // `:memory:` stays `journal_mode=memory` (SQLite will not put WAL on a
    // memory database) but still accepts `synchronous` and `busy_timeout`,
    // so tests and file opens share one pragma setup.
    conn.execute_batch(
        "PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL; PRAGMA foreign_keys=OFF;",
    )?;
    conn.pragma_update(None, "busy_timeout", BUSY_TIMEOUT_MS)?;
    // `foreign_keys` stays OFF. There is no FOREIGN KEY clause in the schema,
    // and enabling the pragma later has to be its own migration with a
    // pre-flight orphan count — an existing DB with orphans would fail to open.
    Ok(())
}

fn migrate(conn: &Connection) -> anyhow::Result<()> {
    let mut v: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if v == 0 && table_exists(conn, "blocks_classified")? {
        conn.pragma_update(None, "user_version", 1i64)?;
        v = 1;
    }
    for (i, step) in MIGRATIONS.iter().enumerate() {
        let target = (i + 1) as i64;
        if v < target {
            step(conn)?;
            conn.pragma_update(None, "user_version", target)?;
            v = target;
        }
    }
    Ok(())
}

fn table_exists(conn: &Connection, name: &str) -> anyhow::Result<bool> {
    let n: i64 = conn.query_row(
        "SELECT count(*) FROM sqlite_master WHERE type='table' AND name=?1",
        [name],
        |r| r.get(0),
    )?;
    Ok(n > 0)
}

fn migrate_v1_create(conn: &Connection) -> anyhow::Result<()> {
    conn.execute_batch(SCHEMA_V1)?;
    Ok(())
}

fn migrate_v2_flashloan_fee_usd(conn: &Connection) -> anyhow::Result<()> {
    ExplorerStore::ensure_column(conn, "mev_ops", "flashloan_fee_usd", "REAL")
}

fn migrate_v3_volume_usd(conn: &Connection) -> anyhow::Result<()> {
    ExplorerStore::ensure_column(conn, "mev_ops", "volume_usd", "REAL")
}

fn migrate_v4_excluded_from_net(conn: &Connection) -> anyhow::Result<()> {
    ExplorerStore::ensure_column(
        conn,
        "mev_ops",
        "excluded_from_net",
        "INTEGER NOT NULL DEFAULT 0",
    )
}

fn migrate_v5_kind_skim(conn: &Connection) -> anyhow::Result<()> {
    ExplorerStore::ensure_mev_ops_kind_skim(conn)
}

fn migrate_v6_rejected_natural_key(conn: &Connection) -> anyhow::Result<()> {
    ExplorerStore::ensure_rejected_candidates_unique(conn)
}

/// `UNIQUE(canonical_id, tx_hash)` on `mev_ops`.
///
/// `explorer_canonical_id` embeds the kind (and the pool set or the
/// liquidation/jit identity), and `tx_hash` is the transaction. That pair is
/// one persisted event. Kind is part of the key, so a later reclassify that
/// changes kind inserts a new row instead of overwriting the old one.
///
/// Existing duplicates are printed and the migration refuses. Silently
/// keeping one row would pick a winner for P&L.
fn migrate_v7_mev_ops_natural_key(conn: &Connection) -> anyhow::Result<()> {
    if !table_exists(conn, "mev_ops")? {
        return Ok(());
    }
    let mut stmt = conn.prepare(
        "SELECT COALESCE(canonical_id, ''), tx_hash, COUNT(*)
           FROM mev_ops
          GROUP BY canonical_id, tx_hash
         HAVING COUNT(*) > 1",
    )?;
    let dups: Vec<(String, String, i64)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<Result<Vec<_>, _>>()?;
    drop(stmt);
    if !dups.is_empty() {
        for (id, hash, n) in &dups {
            tracing::error!(
                canonical_id = id.as_str(),
                tx_hash = hash.as_str(),
                count = n,
                "mev_ops duplicate natural key"
            );
        }
        anyhow::bail!(
            "mev_ops has {} duplicate (canonical_id, tx_hash) group(s); \
             refusing the unique index. Merge or delete them and reopen.",
            dups.len()
        );
    }
    conn.execute_batch(
        "CREATE UNIQUE INDEX IF NOT EXISTS mev_ops_natural
           ON mev_ops(canonical_id, tx_hash)",
    )?;
    Ok(())
}

/// Rewrite `unknown` → `utility` and add `subkind`.
///
/// SQLite cannot alter a CHECK, so this rebuilds `mev_ops`. The unique index
/// from V7 is dropped with the table and created again here. `subkind` comes
/// from the tag string already stored in `details_json` (`keeper`, then
/// `bundler`, then `claim_and_sell`).
fn migrate_v8_utility_subkind(conn: &Connection) -> anyhow::Result<()> {
    if !table_exists(conn, "mev_ops")? {
        return Ok(());
    }
    let sql: String = conn.query_row(
        "SELECT sql FROM sqlite_master WHERE type='table' AND name='mev_ops'",
        [],
        |r| r.get(0),
    )?;
    if sql.contains("'utility'") && sql.contains("subkind") {
        return Ok(());
    }
    conn.execute_batch(
        "
        BEGIN;
        CREATE TABLE mev_ops_new(
          id INTEGER PRIMARY KEY AUTOINCREMENT,
          block_number INTEGER NOT NULL,
          tx_index INTEGER,
          tx_hash TEXT NOT NULL,
          ts INTEGER NOT NULL,
          -- legacy-only: 'sandwich','frontrun','backrun','jit_arb' appear only
          -- in old DBs; new code never writes them (see types::MevKind).
          kind TEXT NOT NULL CHECK(kind IN
            ('arb_atomic','sandwich','frontrun','backrun','liquidation','jit','jit_arb','skim','utility')),
          eoa TEXT NOT NULL,
          contract TEXT,
          confidence TEXT NOT NULL CHECK(confidence IN ('exact','inferred')),
          canonical_id TEXT,
          profit_token TEXT,
          profit_amount TEXT,
          profit_usd REAL,
          volume_usd REAL,
          gas_cost_usd REAL,
          flashloan_fee_usd REAL,
          net_profit_usd REAL,
          route_json TEXT,
          victim_hashes TEXT,
          details_json TEXT,
          detector TEXT NOT NULL,
          created_at INTEGER NOT NULL,
          excluded_from_net INTEGER NOT NULL DEFAULT 0,
          subkind TEXT
        );
        INSERT INTO mev_ops_new(
          id, block_number, tx_index, tx_hash, ts, kind, eoa, contract, confidence,
          canonical_id, profit_token, profit_amount, profit_usd, volume_usd,
          gas_cost_usd, flashloan_fee_usd, net_profit_usd, route_json,
          victim_hashes, details_json, detector, created_at, excluded_from_net, subkind)
        SELECT
          id, block_number, tx_index, tx_hash, ts,
          CASE WHEN kind = 'unknown' THEN 'utility' ELSE kind END,
          eoa, contract, confidence,
          canonical_id, profit_token, profit_amount, profit_usd, volume_usd,
          gas_cost_usd, flashloan_fee_usd, net_profit_usd, route_json,
          victim_hashes, details_json, detector, created_at, excluded_from_net,
          CASE
            WHEN instr(COALESCE(details_json, ''), '\"keeper\"') > 0 THEN 'keeper'
            WHEN instr(COALESCE(details_json, ''), '\"bundler\"') > 0 THEN 'bundler'
            WHEN instr(COALESCE(details_json, ''), '\"claim_and_sell\"') > 0 THEN 'claim_and_sell'
            ELSE NULL
          END
        FROM mev_ops;
        DROP TABLE mev_ops;
        ALTER TABLE mev_ops_new RENAME TO mev_ops;
        CREATE INDEX IF NOT EXISTS mev_ops_block ON mev_ops(block_number);
        CREATE INDEX IF NOT EXISTS mev_ops_sender ON mev_ops(eoa, block_number);
        CREATE INDEX IF NOT EXISTS mev_ops_kind_ts ON mev_ops(kind, ts);
        CREATE INDEX IF NOT EXISTS mev_ops_canonical ON mev_ops(canonical_id);
        CREATE UNIQUE INDEX IF NOT EXISTS mev_ops_natural
          ON mev_ops(canonical_id, tx_hash);
        COMMIT;
        ",
    )?;
    Ok(())
}

fn migrate_v9_report_indexes(conn: &Connection) -> anyhow::Result<()> {
    if table_exists(conn, "mev_ops")? {
        conn.execute_batch(
            "
            CREATE INDEX IF NOT EXISTS mev_ops_ts ON mev_ops(ts);
            CREATE INDEX IF NOT EXISTS mev_ops_tx_hash ON mev_ops(tx_hash);
            ",
        )?;
    }
    if table_exists(conn, "opportunities")? {
        conn.execute_batch(
            "CREATE INDEX IF NOT EXISTS opportunities_run ON opportunities(run_id);",
        )?;
    }
    if table_exists(conn, "prices")? {
        conn.execute_batch("CREATE INDEX IF NOT EXISTS prices_token_hour ON prices(token, hour);")?;
    }
    Ok(())
}

/// Promote the pricing-quality flags from `details_json` to queryable columns.
/// The report used substring matches (`LIKE '%...%'`) over the JSON, which no
/// index can serve and which would silently break if the flag shape changed.
fn migrate_v10_pricing_flags(conn: &Connection) -> anyhow::Result<()> {
    for column in [
        "usd_approximate",
        "native_unpriced",
        "multi_asset_pricing",
        "pricing_clamped",
        "flash_fee_unpriced",
    ] {
        ExplorerStore::ensure_column(conn, "mev_ops", column, "INTEGER NOT NULL DEFAULT 0")?;
    }
    Ok(())
}

/// Paper fill verification columns for `--sim state` (assumed remains default).
fn migrate_v11_paper_fill_verification(conn: &Connection) -> anyhow::Result<()> {
    ExplorerStore::ensure_column(conn, "paper_sessions", "sim_mode", "TEXT")?;
    ExplorerStore::ensure_column(conn, "paper_sessions", "replay_blocks", "INTEGER")?;
    ExplorerStore::ensure_column(conn, "paper_sessions", "log_only_blocks", "INTEGER")?;
    ExplorerStore::ensure_column(
        conn,
        "paper_fills",
        "sim_mode",
        "TEXT NOT NULL DEFAULT 'assumed'",
    )?;
    ExplorerStore::ensure_column(conn, "paper_fills", "sim_gross_wei", "TEXT")?;
    ExplorerStore::ensure_column(conn, "paper_fills", "sim_net_wei", "TEXT")?;
    ExplorerStore::ensure_column(conn, "paper_fills", "borrowed_wei", "TEXT")?;
    ExplorerStore::ensure_column(conn, "paper_fills", "repay_ok", "INTEGER")?;
    ExplorerStore::ensure_column(
        conn,
        "paper_fills",
        "state_drift",
        "INTEGER NOT NULL DEFAULT 0",
    )?;
    Ok(())
}

/// Execution columns for `--exec revm|anvil`. Assumed/state fills leave them null.
fn migrate_v12_paper_exec(conn: &Connection) -> anyhow::Result<()> {
    ExplorerStore::ensure_column(conn, "paper_sessions", "exec_mode", "TEXT")?;
    ExplorerStore::ensure_column(conn, "paper_sessions", "exec_ok", "INTEGER")?;
    ExplorerStore::ensure_column(conn, "paper_sessions", "exec_revert", "INTEGER")?;
    ExplorerStore::ensure_column(conn, "paper_fills", "exec_mode", "TEXT")?;
    ExplorerStore::ensure_column(conn, "paper_fills", "exec_status", "TEXT")?;
    ExplorerStore::ensure_column(conn, "paper_fills", "exec_gas_used", "INTEGER")?;
    ExplorerStore::ensure_column(conn, "paper_fills", "exec_net_wei", "TEXT")?;
    ExplorerStore::ensure_column(conn, "paper_fills", "tx_hash", "TEXT")?;
    Ok(())
}

/// Revert/loss/setup gas totals for virtual-wallet accounting.
fn migrate_v13_paper_exec_cost(conn: &Connection) -> anyhow::Result<()> {
    ExplorerStore::ensure_column(conn, "paper_sessions", "revert_gas_wei", "TEXT")?;
    ExplorerStore::ensure_column(conn, "paper_sessions", "exec_loss_wei", "TEXT")?;
    ExplorerStore::ensure_column(conn, "paper_sessions", "setup_gas_wei", "TEXT")?;
    Ok(())
}

/// Ordered per-block LP journal for settled V3 JIT reconciliation.
///
/// One row per indexed block, including blocks without LP events: absence of
/// a Mint is only meaningful when the whole canonical receipt set was read.
/// The JSON payload is the receipt-local ordered journal; the scalar columns
/// exist so a reorg unwind or a window read never has to parse unrelated rows.
fn migrate_v14_jit_journal(conn: &Connection) -> anyhow::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS jit_blocks(
           block_number INTEGER PRIMARY KEY,
           block_hash TEXT NOT NULL,
           parent_hash TEXT,
           ts INTEGER NOT NULL,
           complete INTEGER NOT NULL,
           journal TEXT NOT NULL
         );
         CREATE INDEX IF NOT EXISTS idx_jit_blocks_hash ON jit_blocks(block_hash);",
    )?;
    Ok(())
}

/// Full transaction payload for MEV-op transactions: transaction inputs,
/// receipt logs, decoded transfers/swaps, and an explicit trace-availability
/// section for offline verification exports.
fn migrate_v15_tx_evidence(conn: &Connection) -> anyhow::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS tx_evidence(
           tx_hash TEXT PRIMARY KEY,
           block_number INTEGER NOT NULL,
           tx_index INTEGER NOT NULL,
           payload_json TEXT NOT NULL,
           created_at INTEGER NOT NULL
         );
         CREATE INDEX IF NOT EXISTS tx_evidence_block ON tx_evidence(block_number);",
    )?;
    Ok(())
}

/// Phase 2: widen `mev_ops.kind` for first-class LB/DLMM actions. The V1/V8
/// CHECK accepts only the historical P&L kinds, so inserting a
/// `liquidity_add` / `liquidity_remove` / `reward_claim` row would fail. Rebuild
/// the table with the same columns and a wider CHECK; all existing rows (and
/// their ids) are copied verbatim, including retired legacy labels.
fn migrate_v16_action_kinds(conn: &Connection) -> anyhow::Result<()> {
    let sql: Option<String> = conn
        .query_row(
            "SELECT sql FROM sqlite_master WHERE type='table' AND name='mev_ops'",
            [],
            |r| r.get(0),
        )
        .ok();
    let Some(sql) = sql else {
        return Ok(());
    };
    if sql.contains("'reward_claim'") && sql.contains("'liquidity_remove'") {
        return Ok(());
    }
    conn.execute_batch(
        "
        BEGIN;
        CREATE TABLE mev_ops_new(
          id INTEGER PRIMARY KEY AUTOINCREMENT,
          block_number INTEGER NOT NULL,
          tx_index INTEGER,
          tx_hash TEXT NOT NULL,
          ts INTEGER NOT NULL,
          -- Legacy labels remain accepted for old rows only; new code never
          -- writes them (see types::MevKind). Actions are heuristic evidence,
          -- not P&L claims, but they need a row of their own.
          kind TEXT NOT NULL CHECK(kind IN
            ('arb_atomic','sandwich','frontrun','backrun','liquidation','jit','jit_arb',
             'skim','utility','liquidity_add','liquidity_remove','reward_claim')),
          eoa TEXT NOT NULL,
          contract TEXT,
          confidence TEXT NOT NULL CHECK(confidence IN ('exact','inferred')),
          canonical_id TEXT,
          profit_token TEXT,
          profit_amount TEXT,
          profit_usd REAL,
          volume_usd REAL,
          gas_cost_usd REAL,
          flashloan_fee_usd REAL,
          net_profit_usd REAL,
          route_json TEXT,
          victim_hashes TEXT,
          details_json TEXT,
          detector TEXT NOT NULL,
          created_at INTEGER NOT NULL,
          excluded_from_net INTEGER NOT NULL DEFAULT 0,
          subkind TEXT,
          usd_approximate INTEGER NOT NULL DEFAULT 0,
          native_unpriced INTEGER NOT NULL DEFAULT 0,
          multi_asset_pricing INTEGER NOT NULL DEFAULT 0,
          pricing_clamped INTEGER NOT NULL DEFAULT 0,
          flash_fee_unpriced INTEGER NOT NULL DEFAULT 0
        );
        INSERT INTO mev_ops_new(
          id, block_number, tx_index, tx_hash, ts, kind, eoa, contract, confidence,
          canonical_id, profit_token, profit_amount, profit_usd, volume_usd,
          gas_cost_usd, flashloan_fee_usd, net_profit_usd, route_json,
          victim_hashes, details_json, detector, created_at, excluded_from_net,
          subkind, usd_approximate, native_unpriced, multi_asset_pricing,
          pricing_clamped, flash_fee_unpriced)
        SELECT
          id, block_number, tx_index, tx_hash, ts, kind, eoa, contract, confidence,
          canonical_id, profit_token, profit_amount, profit_usd, volume_usd,
          gas_cost_usd, flashloan_fee_usd, net_profit_usd, route_json,
          victim_hashes, details_json, detector, created_at, excluded_from_net,
          subkind, usd_approximate, native_unpriced, multi_asset_pricing,
          pricing_clamped, flash_fee_unpriced
        FROM mev_ops;
        DROP TABLE mev_ops;
        ALTER TABLE mev_ops_new RENAME TO mev_ops;
        CREATE INDEX IF NOT EXISTS mev_ops_block ON mev_ops(block_number);
        CREATE INDEX IF NOT EXISTS mev_ops_sender ON mev_ops(eoa, block_number);
        CREATE INDEX IF NOT EXISTS mev_ops_kind_ts ON mev_ops(kind, ts);
        CREATE INDEX IF NOT EXISTS mev_ops_canonical ON mev_ops(canonical_id);
        CREATE INDEX IF NOT EXISTS mev_ops_ts ON mev_ops(ts);
        CREATE INDEX IF NOT EXISTS mev_ops_tx_hash ON mev_ops(tx_hash);
        CREATE UNIQUE INDEX IF NOT EXISTS mev_ops_natural
          ON mev_ops(canonical_id, tx_hash);
        COMMIT;
        ",
    )?;
    Ok(())
}

/// Live attribution columns: sub-tags, route token order, sAVAX virtual leg,
/// and structured evidence. Additive and nullable; old rows read as untagged.
fn migrate_v17_live_tags(conn: &Connection) -> anyhow::Result<()> {
    ExplorerStore::ensure_column(conn, "opportunities", "tags_json", "TEXT")?;
    ExplorerStore::ensure_column(conn, "opportunities", "details_json", "TEXT")?;
    ExplorerStore::ensure_column(conn, "opportunities", "route_tokens_json", "TEXT")?;
    ExplorerStore::ensure_column(conn, "opportunities", "savax_route_json", "TEXT")?;
    ExplorerStore::ensure_column(conn, "paper_fills", "tags_json", "TEXT")?;
    Ok(())
}

/// V18: the capital-free atomic-arb opportunity contract (§3.2 of the plan)
/// plus explicit cost attribution on the ledger tables.
///
/// Every column is additive and nullable (or defaults to 0), so a row written
/// by an older pipeline still reads with "no quote context / no funding tag".
/// `ensure_column` makes the migration idempotent; no table is rebuilt.
fn migrate_v18_opportunity_contract(conn: &Connection) -> anyhow::Result<()> {
    for (table, column, ty) in [
        // Results-layer opportunity contract.
        ("opportunities", "quote_expires_at", "INTEGER"),
        ("opportunities", "underlying_pools_hash", "TEXT"),
        ("opportunities", "router_version", "TEXT"),
        ("opportunities", "sim_block", "INTEGER"),
        ("opportunities", "basefee_wei", "TEXT"),
        ("opportunities", "priority_fee_wei", "TEXT"),
        ("opportunities", "nonce", "INTEGER"),
        ("opportunities", "balance_wei", "TEXT"),
        ("opportunities", "allowance_wei", "TEXT"),
        ("opportunities", "risk_flags_json", "TEXT"),
        ("opportunities", "optimal_amount", "TEXT"),
        ("opportunities", "revert_gas_cost_wei", "TEXT"),
        ("opportunities", "funding_source", "TEXT"),
        ("opportunities", "net_profit_wei", "TEXT"),
        ("opportunities", "builder_bid_json", "TEXT"),
        // A rejection must be attributable to the same quote/funding context.
        ("rejected_candidates", "quote_expires_at", "INTEGER"),
        ("rejected_candidates", "funding_source", "TEXT"),
        ("rejected_candidates", "sim_block", "INTEGER"),
        ("rejected_candidates", "risk_flags_json", "TEXT"),
        ("rejected_candidates", "revert_gas_cost_wei", "TEXT"),
        // Ledger attribution: `funding_fee_wei` is informational because the
        // state-sim path already nets the fee into `sim_gross_wei`.
        ("paper_sessions", "funding_fee_wei", "TEXT"),
        ("paper_sessions", "basefee_wei", "TEXT"),
        ("paper_sessions", "priority_fee_wei", "TEXT"),
        ("paper_sessions", "sim_block", "INTEGER"),
        ("paper_sessions", "native_usd", "REAL"),
        (
            "paper_sessions",
            "manipulation_risk",
            "INTEGER NOT NULL DEFAULT 0",
        ),
        ("paper_fills", "funding_fee_wei", "TEXT"),
        ("paper_fills", "funding_source", "TEXT"),
        ("paper_fills", "sim_block", "INTEGER"),
        ("paper_fills", "basefee_wei", "TEXT"),
        ("paper_fills", "priority_fee_wei", "TEXT"),
        ("paper_fills", "revert_gas_cost_wei", "TEXT"),
        ("paper_fills", "net_profit_wei", "TEXT"),
        ("paper_fills", "quote_expires_at", "INTEGER"),
    ] {
        ExplorerStore::ensure_column(conn, table, column, ty)?;
    }
    Ok(())
}

/// V19: WP6 (C-08) backtest quality metrics on `paper_sessions`.
///
/// The five named rates are stored verbatim for direct SQL inspection. Raw
/// counts/wei are stored beside them so a dashboard spanning several sessions
/// can aggregate numerators and denominators instead of averaging rates.
fn migrate_v19_backtest_metrics(conn: &Connection) -> anyhow::Result<()> {
    for (column, ty) in [
        ("quote_drift_failure_rate", "REAL"),
        ("quote_expiry_failure_rate", "REAL"),
        ("same_block_competition_loss_rate", "REAL"),
        ("funding_fee_share_of_gas", "REAL"),
        ("revert_gas_share", "REAL"),
        ("quote_gate_attempts", "INTEGER"),
        ("quote_drift_fails", "INTEGER"),
        ("quote_expiry_fails", "INTEGER"),
        ("gas_basis_wei", "TEXT"),
        ("competition_loss_wei", "TEXT"),
    ] {
        ExplorerStore::ensure_column(conn, "paper_sessions", column, ty)?;
    }
    Ok(())
}

/// V20: paper operations module — order ledger + ops columns.
///
/// `paper_orders` may already be created by `ensure_paper_tables` (which runs
/// on every open); creating it here too is a no-op. The columns are guarded by
/// `ensure_column`, so a file whose `paper_*` tables were never created (a
/// legacy V1 file) still migrates cleanly.
fn migrate_v20_paper_ops(conn: &Connection) -> anyhow::Result<()> {
    if table_exists(conn, "paper_sessions")? {
        for (column, ty) in [
            ("phase", "TEXT"),
            ("capital", "TEXT"),
            ("sizing_summary", "TEXT"),
        ] {
            ExplorerStore::ensure_column(conn, "paper_sessions", column, ty)?;
        }
    }
    if table_exists(conn, "paper_fills")? {
        for (column, ty) in [
            ("bid_wei", "TEXT NOT NULL DEFAULT '0'"),
            ("order_id", "TEXT"),
            ("sizing", "TEXT"),
        ] {
            ExplorerStore::ensure_column(conn, "paper_fills", column, ty)?;
        }
    }
    conn.execute_batch(crate::paper::store::PAPER_ORDERS_DDL)?;
    Ok(())
}

/// V1 table set. `CREATE TABLE IF NOT EXISTS` so replaying it on a file that
/// already has the tables is a no-op. Columns added after the first release
/// (`flashloan_fee_usd`, `volume_usd`, `excluded_from_net`) are in this DDL
/// for a fresh database and re-applied idempotently by V2–V4 for a file that
/// was created before they existed.
const SCHEMA_V1: &str = "
            -- Legacy columns the logs-only ingest path never populates:
            -- blocks.producer, swaps.dex, swaps.sender, transfers.is_native.
            -- They stay NULL/default so existing files keep their shape;
            -- removing them is a table-rebuild migration, not an INSERT change.
            CREATE TABLE IF NOT EXISTS blocks(
              block_number INTEGER PRIMARY KEY,
              block_hash TEXT NOT NULL,
              ts INTEGER NOT NULL,
              producer TEXT,
              base_fee_gwei REAL,
              tx_count INTEGER,
              indexed_at INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS txs(
              hash TEXT PRIMARY KEY,
              block_number INTEGER NOT NULL,
              tx_index INTEGER NOT NULL,
              \"from\" TEXT NOT NULL,
              \"to\" TEXT,
              success INTEGER NOT NULL,
              gas_used INTEGER,
              effective_gas_price_gwei REAL,
              priority_fee_gwei REAL,
              value_native TEXT
            );
            CREATE INDEX IF NOT EXISTS txs_block ON txs(block_number);

            CREATE TABLE IF NOT EXISTS transfers(
              block_number INTEGER NOT NULL,
              tx_index INTEGER NOT NULL,
              log_index INTEGER NOT NULL,
              token TEXT NOT NULL,
              \"from\" TEXT NOT NULL,
              \"to\" TEXT NOT NULL,
              amount TEXT NOT NULL,
              is_native INTEGER NOT NULL DEFAULT 0,
              PRIMARY KEY(block_number, tx_index, log_index)
            );
            CREATE INDEX IF NOT EXISTS transfers_token ON transfers(token, block_number);

            CREATE TABLE IF NOT EXISTS swaps(
              block_number INTEGER NOT NULL,
              tx_index INTEGER NOT NULL,
              log_index INTEGER NOT NULL,
              pool TEXT NOT NULL,
              dex TEXT,
              amm TEXT,
              token_in TEXT NOT NULL,
              token_out TEXT NOT NULL,
              amount_in TEXT NOT NULL,
              amount_out TEXT NOT NULL,
              sender TEXT,
              PRIMARY KEY(block_number, tx_index, log_index)
            );
            CREATE INDEX IF NOT EXISTS swaps_pool ON swaps(pool, block_number);

            -- USD columns are REAL (f64 math end to end): sums can drift by
            -- sub-cent and are not reproducible to the wei. Read them as
            -- approximations, never as balances; integer basis points would be
            -- a schema + report rewrite of its own.
            CREATE TABLE IF NOT EXISTS mev_ops(
              id INTEGER PRIMARY KEY AUTOINCREMENT,
              block_number INTEGER NOT NULL,
              tx_index INTEGER,
              tx_hash TEXT NOT NULL,
              ts INTEGER NOT NULL,
              -- legacy-only: 'sandwich','frontrun','backrun','jit_arb' appear
              -- only in old DBs; new code never writes them (see types::MevKind).
              kind TEXT NOT NULL CHECK(kind IN
                ('arb_atomic','sandwich','frontrun','backrun','liquidation','jit','jit_arb','skim','unknown')),
              eoa TEXT NOT NULL,
              contract TEXT,
              confidence TEXT NOT NULL CHECK(confidence IN ('exact','inferred')),
              canonical_id TEXT,
              profit_token TEXT,
              profit_amount TEXT,
              profit_usd REAL,
              volume_usd REAL,
              gas_cost_usd REAL,
              flashloan_fee_usd REAL,
              net_profit_usd REAL,
              route_json TEXT,
              victim_hashes TEXT,
              details_json TEXT,
              detector TEXT NOT NULL,
              created_at INTEGER NOT NULL,
              excluded_from_net INTEGER NOT NULL DEFAULT 0
            );
            CREATE INDEX IF NOT EXISTS mev_ops_block ON mev_ops(block_number);
            CREATE INDEX IF NOT EXISTS mev_ops_sender ON mev_ops(eoa, block_number);
            CREATE INDEX IF NOT EXISTS mev_ops_kind_ts ON mev_ops(kind, ts);
            CREATE INDEX IF NOT EXISTS mev_ops_canonical ON mev_ops(canonical_id);

            CREATE TABLE IF NOT EXISTS labels(
              address TEXT PRIMARY KEY,
              kind TEXT,
              name TEXT,
              entity TEXT,
              evidence TEXT,
              first_seen_block INTEGER,
              source TEXT
            );

            CREATE TABLE IF NOT EXISTS prices(
              hour INTEGER NOT NULL,
              token TEXT NOT NULL,
              usd REAL NOT NULL,
              source TEXT,
              PRIMARY KEY(hour, token)
            );

            CREATE TABLE IF NOT EXISTS sync_state(
              chain_id INTEGER PRIMARY KEY,
              head INTEGER,
              indexed_to INTEGER,
              last_indexed_at INTEGER
            );

            CREATE TABLE IF NOT EXISTS blocks_classified(
              block INTEGER PRIMARY KEY,
              classified_at INTEGER NOT NULL,
              event_count INTEGER NOT NULL
            );

            -- JIT open Mint positions, persisted so cross-block JIT detection
            -- survives restarts. Pruned by
            -- opened_block block-window cap.
            CREATE TABLE IF NOT EXISTS jit_open_positions(
              pool TEXT NOT NULL,
              owner TEXT NOT NULL,
              tick_lower INTEGER NOT NULL,
              tick_upper INTEGER NOT NULL,
              opened_block INTEGER NOT NULL,
              liquidity TEXT NOT NULL,
              PRIMARY KEY(pool, owner, tick_lower, tick_upper)
            );
            CREATE INDEX IF NOT EXISTS jit_open_positions_prune
              ON jit_open_positions(opened_block);

            -- prior oracle answers + reserve
            -- borrow-rate series (single-chain, logs-only).
            CREATE TABLE IF NOT EXISTS oracle_answers(
              block_number INTEGER NOT NULL,
              feed TEXT NOT NULL,
              answer TEXT NOT NULL,
              PRIMARY KEY(block_number, feed)
            );
            CREATE INDEX IF NOT EXISTS oracle_answers_feed
              ON oracle_answers(feed, block_number);
            CREATE TABLE IF NOT EXISTS reserve_rates(
              block_number INTEGER NOT NULL,
              reserve TEXT NOT NULL,
              variable_borrow_rate TEXT NOT NULL,
              PRIMARY KEY(block_number, reserve)
            );
            CREATE INDEX IF NOT EXISTS reserve_rates_reserve
              ON reserve_rates(reserve, block_number);

            CREATE TABLE IF NOT EXISTS opportunities(
              run_id TEXT,
              chain TEXT,
              block_number INTEGER NOT NULL,
              tx_index INTEGER,
              strategy TEXT NOT NULL,
              pool_a TEXT,
              pool_b TEXT,
              token_in TEXT,
              token_out TEXT,
              input_amount TEXT,
              expected_profit TEXT,
              gas_cost_wei TEXT,
              path TEXT,
              timestamp INTEGER,
              mempool_only INTEGER,
              confidence TEXT,
              sender TEXT,
              tx_hash TEXT,
              detection_path TEXT,
              canonical_id TEXT
            );
            CREATE INDEX IF NOT EXISTS opportunities_block
              ON opportunities(chain, block_number);
            CREATE INDEX IF NOT EXISTS opportunities_canonical
              ON opportunities(canonical_id);

            CREATE TABLE IF NOT EXISTS rejected_candidates(
              run_id TEXT,
              chain TEXT,
              block_number INTEGER NOT NULL,
              tx_index INTEGER,
              strategy TEXT NOT NULL,
              pool_a TEXT,
              pool_b TEXT,
              path TEXT,
              token_in TEXT,
              token_out TEXT,
              input_amount TEXT,
              expected_profit TEXT,
              expected_profit_usd REAL,
              gas_cost_wei TEXT,
              reject_reason TEXT NOT NULL,
              detail TEXT,
              created_at INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS rejected_block
              ON rejected_candidates(chain, block_number);
            CREATE INDEX IF NOT EXISTS rejected_reason
              ON rejected_candidates(reject_reason);

            CREATE TABLE IF NOT EXISTS paper_sessions(
              session_id TEXT PRIMARY KEY,
              chain TEXT NOT NULL,
              mode TEXT NOT NULL,
              linked_run_id TEXT,
              start_block INTEGER NOT NULL,
              end_block INTEGER NOT NULL,
              starting_gas_wei TEXT NOT NULL,
              ending_gas_wei TEXT NOT NULL,
              reserve_wei TEXT NOT NULL,
              fills INTEGER NOT NULL,
              skipped INTEGER NOT NULL,
              net_profit_wei TEXT NOT NULL,
              max_drawdown_wei TEXT NOT NULL,
              created_at INTEGER NOT NULL,
              sim_mode TEXT,
              replay_blocks INTEGER,
              log_only_blocks INTEGER
            );
            CREATE INDEX IF NOT EXISTS paper_sessions_created
              ON paper_sessions(created_at);
            CREATE INDEX IF NOT EXISTS paper_sessions_chain
              ON paper_sessions(chain, created_at);

            CREATE TABLE IF NOT EXISTS paper_fills(
              id INTEGER PRIMARY KEY AUTOINCREMENT,
              session_id TEXT NOT NULL,
              block_number INTEGER NOT NULL,
              tx_index INTEGER,
              canonical_id TEXT,
              strategy TEXT NOT NULL,
              gross_wei TEXT NOT NULL,
              gas_wei TEXT NOT NULL,
              net_wei TEXT NOT NULL,
              wallet_before TEXT NOT NULL,
              wallet_after TEXT NOT NULL,
              pools_json TEXT,
              mempool_only INTEGER NOT NULL DEFAULT 0,
              sim_mode TEXT NOT NULL DEFAULT 'assumed',
              sim_gross_wei TEXT,
              sim_net_wei TEXT,
              borrowed_wei TEXT,
              repay_ok INTEGER,
              state_drift INTEGER NOT NULL DEFAULT 0
            );
            CREATE INDEX IF NOT EXISTS paper_fills_session
              ON paper_fills(session_id, block_number);
            ";

impl ExplorerStore {
    /// Open (or create) the explorer database at `path`.
    pub fn open(path: impl AsRef<Path>) -> anyhow::Result<Self> {
        if let Some(parent) = path.as_ref().parent() {
            std::fs::create_dir_all(parent).ok();
        }
        let conn = Connection::open(path)?;
        configure_connection(&conn)?;
        migrate(&conn)?;
        Ok(ExplorerStore { conn })
    }
    /// Open an existing explorer DB read-only. Does **not** migrate, create
    /// parent dirs, or set `journal_mode=WAL` (that pragma fails on a
    /// read-only connection). Only `busy_timeout` is applied.
    ///
    /// Use this for forensic dashboards and any path that must leave a stale
    /// `user_version` untouched.
    pub fn open_read_only(path: impl AsRef<Path>) -> anyhow::Result<Self> {
        let path = path.as_ref();
        if !path.exists() {
            anyhow::bail!("explorer database not found: {}", path.display());
        }
        let conn = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(|e| anyhow::anyhow!("open read-only {}: {e}", path.display()))?;
        conn.pragma_update(None, "busy_timeout", BUSY_TIMEOUT_MS)?;
        Ok(ExplorerStore { conn })
    }
    /// `PRAGMA user_version` of the open connection.
    pub fn user_version(&self) -> anyhow::Result<i64> {
        let v: i64 = self
            .conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))?;
        Ok(v)
    }
    /// Open an in-memory database (tests). Same pragmas as [`Self::open`]
    /// except that SQLite keeps `journal_mode=memory`.
    pub fn open_in_memory() -> anyhow::Result<Self> {
        let conn = Connection::open_in_memory()?;
        configure_connection(&conn)?;
        migrate(&conn)?;
        Ok(ExplorerStore { conn })
    }
    /// Natural key of one rejected candidate, as a column list usable in both
    /// a `UNIQUE` index and a `GROUP BY`.
    ///
    /// Identity = where the reject was seen (`chain`, `block_number`,
    /// `tx_index`), which pass produced it (`strategy`), the candidate geometry
    /// that pass was looking at (pool/path/token/amount columns), why it was
    /// dropped (`reject_reason`) and the pass's own note (`detail`).
    ///
    /// `created_at` and `run_id` are deliberately excluded: a re-index
    /// re-derives every other field, and it must be a no-op instead of
    /// appending a second copy of every reject. Scanner rows keep their
    /// distinctness through the geometry columns, so two candidates dropped
    /// from the same tx for the same reason (the per-tx top-N cap) stay
    /// separate rows — only a byte-identical candidate collapses.
    ///
    /// Nullable columns are wrapped in `COALESCE(…, '')` because SQLite treats
    /// NULLs as distinct inside a unique index; without that the classify rows
    /// (whose geometry columns are all NULL) would never conflict and
    /// re-indexing would keep duplicating them.
    const REJECTED_NATURAL_KEY: &str = "
        COALESCE(chain, ''), block_number, COALESCE(tx_index, -1), strategy,
        COALESCE(pool_a, ''), COALESCE(pool_b, ''), COALESCE(path, ''),
        COALESCE(token_in, ''), COALESCE(token_out, ''), COALESCE(input_amount, ''),
        COALESCE(expected_profit, ''), reject_reason, COALESCE(detail, '')";
    /// Create the `rejected_candidates` natural-key unique index.
    ///
    /// V6. A pre-B7 database can already hold duplicate reject rows — that is
    /// the bug this index closes — so a constraint failure on the first
    /// attempt collapses each natural key onto its earliest row and retries
    /// once. Any other error surfaces unchanged.
    fn ensure_rejected_candidates_unique(conn: &rusqlite::Connection) -> anyhow::Result<()> {
        let create = format!(
            "CREATE UNIQUE INDEX IF NOT EXISTS rejected_candidates_natural
               ON rejected_candidates({})",
            Self::REJECTED_NATURAL_KEY
        );
        match conn.execute_batch(&create) {
            Ok(()) => Ok(()),
            Err(rusqlite::Error::SqliteFailure(e, _))
                if e.code == rusqlite::ErrorCode::ConstraintViolation =>
            {
                conn.execute_batch(&format!(
                    "DELETE FROM rejected_candidates
                      WHERE rowid NOT IN (
                        SELECT MIN(rowid) FROM rejected_candidates
                        GROUP BY {}
                      )",
                    Self::REJECTED_NATURAL_KEY
                ))?;
                tracing::warn!(
                    "rejected_candidates held duplicate rows from before the \
                     natural-key index; collapsed them onto the earliest row \
                     of each key before indexing"
                );
                conn.execute_batch(&create)?;
                Ok(())
            }
            Err(e) => Err(e.into()),
        }
    }
    /// Widen `mev_ops.kind` CHECK to include `'skim'` (SQLite cannot ALTER CHECK).
    fn ensure_mev_ops_kind_skim(conn: &rusqlite::Connection) -> anyhow::Result<()> {
        let sql: Option<String> = conn
            .query_row(
                "SELECT sql FROM sqlite_master WHERE type='table' AND name='mev_ops'",
                [],
                |r| r.get(0),
            )
            .ok();
        let Some(sql) = sql else {
            return Ok(());
        };
        if sql.contains("'skim'") {
            return Ok(());
        }
        conn.execute_batch(
            "
            BEGIN;
            CREATE TABLE mev_ops_new(
              id INTEGER PRIMARY KEY AUTOINCREMENT,
              block_number INTEGER NOT NULL,
              tx_index INTEGER,
              tx_hash TEXT NOT NULL,
              ts INTEGER NOT NULL,
              -- legacy-only: 'sandwich','frontrun','backrun','jit_arb' appear
              -- only in old DBs; new code never writes them (see types::MevKind).
              kind TEXT NOT NULL CHECK(kind IN
                ('arb_atomic','sandwich','frontrun','backrun','liquidation','jit','jit_arb','skim','unknown')),
              eoa TEXT NOT NULL,
              contract TEXT,
              confidence TEXT NOT NULL CHECK(confidence IN ('exact','inferred')),
              canonical_id TEXT,
              profit_token TEXT,
              profit_amount TEXT,
              profit_usd REAL,
              volume_usd REAL,
              gas_cost_usd REAL,
              flashloan_fee_usd REAL,
              net_profit_usd REAL,
              route_json TEXT,
              victim_hashes TEXT,
              details_json TEXT,
              detector TEXT NOT NULL,
              created_at INTEGER NOT NULL,
              excluded_from_net INTEGER NOT NULL DEFAULT 0
            );
            INSERT INTO mev_ops_new SELECT
              id, block_number, tx_index, tx_hash, ts, kind, eoa, contract, confidence,
              canonical_id, profit_token, profit_amount, profit_usd, volume_usd,
              gas_cost_usd, flashloan_fee_usd, net_profit_usd, route_json,
              victim_hashes, details_json, detector, created_at, excluded_from_net
            FROM mev_ops;
            DROP TABLE mev_ops;
            ALTER TABLE mev_ops_new RENAME TO mev_ops;
            CREATE INDEX IF NOT EXISTS mev_ops_block ON mev_ops(block_number);
            CREATE INDEX IF NOT EXISTS mev_ops_sender ON mev_ops(eoa, block_number);
            CREATE INDEX IF NOT EXISTS mev_ops_kind_ts ON mev_ops(kind, ts);
            CREATE INDEX IF NOT EXISTS mev_ops_canonical ON mev_ops(canonical_id);
            COMMIT;
            ",
        )?;
        Ok(())
    }
    /// Add `column` to `table` when missing (idempotent, for existing DBs).
    fn ensure_column(
        conn: &rusqlite::Connection,
        table: &str,
        column: &str,
        ty: &str,
    ) -> anyhow::Result<()> {
        // A legacy file stamped at V1 never replayed `CREATE TABLE paper_*`.
        // Later alters must no-op until `ensure_paper_tables` creates them.
        if !table_exists(conn, table)? {
            return Ok(());
        }
        let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
        let mut rows = stmt.query([])?;
        let mut exists = false;
        while let Some(row) = rows.next()? {
            let name: String = row.get(1)?;
            if name == column {
                exists = true;
                break;
            }
        }
        drop(rows);
        drop(stmt);
        if !exists {
            conn.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} {ty}"))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn legacy_db_path(tag: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!(
            "mev-scout-schema-{tag}-{}.sqlite",
            std::process::id()
        ))
    }

    fn remove_db(path: &std::path::Path) {
        for p in [
            path.to_path_buf(),
            path.with_extension("sqlite-wal"),
            path.with_extension("sqlite-shm"),
        ] {
            let _ = std::fs::remove_file(p);
        }
    }

    /// A pre-B7 database can already hold duplicate rejects (the bug the
    /// natural-key index closes). Opening it must collapse each key onto its
    /// earliest row instead of failing on the new unique index, and reopening
    /// must stay a no-op.
    #[test]
    fn opening_a_legacy_db_collapses_duplicate_rejects() {
        let path = legacy_db_path("rejects");
        remove_db(&path);
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                "CREATE TABLE rejected_candidates(
                   run_id TEXT, chain TEXT, block_number INTEGER NOT NULL, tx_index INTEGER,
                   strategy TEXT NOT NULL, pool_a TEXT, pool_b TEXT, path TEXT,
                   token_in TEXT, token_out TEXT, input_amount TEXT, expected_profit TEXT,
                   expected_profit_usd REAL, gas_cost_wei TEXT, reject_reason TEXT NOT NULL,
                   detail TEXT, created_at INTEGER NOT NULL);
                 INSERT INTO rejected_candidates
                   (chain, block_number, tx_index, strategy, reject_reason, created_at)
                 VALUES ('polygon', 7, 1, 'explorer_classify', 'unresolved_cycle', 0),
                        ('polygon', 7, 1, 'explorer_classify', 'unresolved_cycle', 99);",
            )
            .unwrap();
        }

        let count = |store: &ExplorerStore| -> i64 {
            store
                .connection()
                .query_row("SELECT COUNT(*) FROM rejected_candidates", [], |r| r.get(0))
                .unwrap()
        };
        {
            let store = ExplorerStore::open(&path).unwrap();
            assert_eq!(
                count(&store),
                1,
                "duplicates collapse onto the earliest row"
            );
        }
        {
            // Reopening (the index already exists) is a no-op.
            let store = ExplorerStore::open(&path).unwrap();
            assert_eq!(count(&store), 1);
        }
        remove_db(&path);
    }

    fn user_version(store: &ExplorerStore) -> i64 {
        store
            .connection()
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap()
    }

    #[test]
    fn v17_adds_live_tag_columns() {
        let store = ExplorerStore::open_in_memory().unwrap();
        let columns = |table: &str| -> Vec<String> {
            let sql = format!("PRAGMA table_info({table})");
            let mut stmt = store.connection().prepare(&sql).unwrap();
            stmt.query_map([], |r| r.get::<_, String>(1))
                .unwrap()
                .map(|r| r.unwrap())
                .collect()
        };
        let opp = columns("opportunities");
        for col in [
            "tags_json",
            "details_json",
            "route_tokens_json",
            "savax_route_json",
        ] {
            assert!(opp.iter().any(|c| c == col), "missing opportunities.{col}");
        }
        store.ensure_paper_tables().unwrap();
        let fills = columns("paper_fills");
        assert!(fills.iter().any(|c| c == "tags_json"));
    }

    #[test]
    fn v17_round_trips_tags_and_upgrades_a_v16_file() {
        use crate::explorer::store::OpportunityInput;
        use alloy::primitives::{address, Address, U256};

        let path = legacy_db_path("v17-roundtrip");
        remove_db(&path);
        let pool = address!("0x00000000000000000000000000000000000000aa");
        {
            let store = ExplorerStore::open(&path).unwrap();
            store
                .insert_opportunities(&[OpportunityInput {
                    run_id: "legacy",
                    chain: "avalanche",
                    block_number: 1,
                    tx_index: Some(0),
                    strategy: "multi_hop_arb",
                    pool_a: Some(pool),
                    pool_b: None,
                    token_in: Some(Address::ZERO),
                    token_out: Some(Address::ZERO),
                    input_amount: Some(U256::ZERO),
                    expected_profit: Some(U256::ZERO),
                    gas_cost_wei: Some(U256::ZERO),
                    path: None,
                    timestamp: Some(1),
                    mempool_only: false,
                    confidence: None,
                    sender: None,
                    tx_hash: None,
                    detection_path: None,
                    canonical_id: Some("legacy-row"),
                    tags_json: None,
                    details_json: None,
                    route_tokens_json: None,
                    savax_route_json: None,
                    quote_expires_at: None,
                    underlying_pools_hash: None,
                    router_version: None,
                    sim_block: None,
                    basefee_wei: None,
                    priority_fee_wei: None,
                    nonce: None,
                    balance_wei: None,
                    allowance_wei: None,
                    risk_flags_json: None,
                    optimal_amount: None,
                    revert_gas_cost_wei: None,
                    funding_source: None,
                    net_profit_wei: None,
                    builder_bid_json: None,
                }])
                .unwrap();

            // Simulate a file written before v17: drop the four columns and
            // rewind the version head.
            store
                .connection()
                .execute_batch(
                    "ALTER TABLE opportunities DROP COLUMN tags_json;
                     ALTER TABLE opportunities DROP COLUMN details_json;
                     ALTER TABLE opportunities DROP COLUMN route_tokens_json;
                     ALTER TABLE opportunities DROP COLUMN savax_route_json;
                     PRAGMA user_version = 16;",
                )
                .unwrap();
        }

        let store = ExplorerStore::open(&path).unwrap();
        assert_eq!(store.user_version().unwrap(), SCHEMA_HEAD);
        let legacy = store.opportunities_by_run("legacy").unwrap();
        assert_eq!(legacy.len(), 1);
        assert!(legacy[0].tags.is_empty(), "old rows read with empty tags");

        store
            .insert_opportunities(&[OpportunityInput {
                run_id: "tagged",
                chain: "avalanche",
                block_number: 2,
                tx_index: Some(1),
                strategy: "multi_hop_arb",
                pool_a: Some(pool),
                pool_b: None,
                token_in: Some(Address::ZERO),
                token_out: Some(Address::ZERO),
                input_amount: Some(U256::ZERO),
                expected_profit: Some(U256::ZERO),
                gas_cost_wei: Some(U256::ZERO),
                path: None,
                timestamp: Some(2),
                mempool_only: false,
                confidence: None,
                sender: None,
                tx_hash: None,
                detection_path: None,
                canonical_id: Some("tagged-row"),
                tags_json: Some(r#"["flash_arb","long_tail"]"#),
                details_json: Some(r#"{"fot_tax_bps":300}"#),
                route_tokens_json: Some(r#"["0x0000000000000000000000000000000000000001","0x0000000000000000000000000000000000000002"]"#),
                savax_route_json: None,
                quote_expires_at: None,
                underlying_pools_hash: None,
                router_version: None,
                sim_block: None,
                basefee_wei: None,
                priority_fee_wei: None,
                nonce: None,
                balance_wei: None,
                allowance_wei: None,
                risk_flags_json: None,
                optimal_amount: None,
                revert_gas_cost_wei: None,
                funding_source: None,
                net_profit_wei: None,
                builder_bid_json: None,
            }])
            .unwrap();
        let tagged = store.opportunities_by_run("tagged").unwrap();
        assert_eq!(tagged.len(), 1);
        assert_eq!(tagged[0].tags, vec!["flash_arb", "long_tail"]);
        assert_eq!(
            tagged[0]
                .details
                .as_ref()
                .and_then(|d| d.get("fot_tax_bps"))
                .and_then(|v| v.as_u64()),
            Some(300)
        );
        assert_eq!(tagged[0].route_tokens.as_ref().map(Vec::len), Some(2));
        drop(store);
        remove_db(&path);
    }

    /// V18 adds the whole §3.2 contract, stays idempotent on reopen, and a
    /// legacy row (columns dropped, version rewound) still reads afterwards.
    #[test]
    fn v18_adds_contract_columns_and_upgrades_a_v17_file() {
        use crate::explorer::store::OpportunityInput;
        use alloy::primitives::{address, Address, U256};

        let path = legacy_db_path("v18-contract");
        remove_db(&path);
        let pool = address!("0x00000000000000000000000000000000000000aa");
        {
            let store = ExplorerStore::open(&path).unwrap();
            store
                .insert_opportunities(&[OpportunityInput {
                    run_id: "legacy",
                    chain: "avalanche",
                    block_number: 1,
                    tx_index: Some(0),
                    strategy: "multi_hop_arb",
                    pool_a: Some(pool),
                    pool_b: None,
                    token_in: Some(Address::ZERO),
                    token_out: Some(Address::ZERO),
                    input_amount: Some(U256::ZERO),
                    expected_profit: Some(U256::ZERO),
                    gas_cost_wei: Some(U256::ZERO),
                    path: None,
                    timestamp: Some(1),
                    mempool_only: false,
                    confidence: None,
                    sender: None,
                    tx_hash: None,
                    detection_path: None,
                    canonical_id: Some("legacy-row"),
                    tags_json: None,
                    details_json: None,
                    route_tokens_json: None,
                    savax_route_json: None,
                    quote_expires_at: None,
                    underlying_pools_hash: None,
                    router_version: None,
                    sim_block: None,
                    basefee_wei: None,
                    priority_fee_wei: None,
                    nonce: None,
                    balance_wei: None,
                    allowance_wei: None,
                    risk_flags_json: None,
                    optimal_amount: None,
                    revert_gas_cost_wei: None,
                    funding_source: None,
                    net_profit_wei: None,
                    builder_bid_json: None,
                }])
                .unwrap();

            // Simulate a file written before v18: drop a representative column
            // and rewind the version head, then reopen to replay the migration.
            store
                .connection()
                .execute_batch(
                    "ALTER TABLE opportunities DROP COLUMN funding_source;
                     PRAGMA user_version = 17;",
                )
                .unwrap();
        }

        let store = ExplorerStore::open(&path).unwrap();
        assert_eq!(store.user_version().unwrap(), SCHEMA_HEAD);
        let mut cols_stmt = store
            .connection()
            .prepare("PRAGMA table_info(paper_sessions)")
            .unwrap();
        let cols: Vec<String> = cols_stmt
            .query_map([], |r| r.get::<_, String>(1))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        for col in [
            "quote_drift_failure_rate",
            "quote_expiry_failure_rate",
            "same_block_competition_loss_rate",
            "funding_fee_share_of_gas",
            "revert_gas_share",
            "quote_gate_attempts",
            "quote_drift_fails",
            "quote_expiry_fails",
            "gas_basis_wei",
            "competition_loss_wei",
        ] {
            assert!(
                cols.iter().any(|c| c == col),
                "missing paper_sessions.{col}"
            );
        }
        drop(cols_stmt);
        let legacy = store.opportunities_by_run("legacy").unwrap();
        assert_eq!(legacy.len(), 1);
        assert!(legacy[0].funding_source.is_none());
        assert!(legacy[0].risk_flags.is_empty());
        // Reopening is a no-op, not a second ALTER.
        let store2 = ExplorerStore::open(&path).unwrap();
        assert_eq!(store2.user_version().unwrap(), SCHEMA_HEAD);
        drop(store);
        drop(store2);
        remove_db(&path);
    }

    #[test]
    fn v20_adds_paper_ops_table_and_session_fill_columns() {
        let path = legacy_db_path("v20-paper-ops");
        remove_db(&path);
        {
            let store = ExplorerStore::open(&path).unwrap();
            // Simulate a V19 file: no order ledger and none of the ops columns.
            store
                .connection()
                .execute_batch(
                    "DROP TABLE IF EXISTS paper_orders;
                     ALTER TABLE paper_sessions DROP COLUMN phase;
                     ALTER TABLE paper_sessions DROP COLUMN capital;
                     ALTER TABLE paper_sessions DROP COLUMN sizing_summary;
                     ALTER TABLE paper_fills DROP COLUMN bid_wei;
                     ALTER TABLE paper_fills DROP COLUMN order_id;
                     ALTER TABLE paper_fills DROP COLUMN sizing;
                     PRAGMA user_version = 19;",
                )
                .unwrap();
        }

        let store = ExplorerStore::open(&path).unwrap();
        assert_eq!(store.user_version().unwrap(), SCHEMA_HEAD);
        assert!(
            super::table_exists(store.connection(), "paper_orders").unwrap(),
            "paper_orders table missing after V20"
        );
        let mut sessions_stmt = store
            .connection()
            .prepare("PRAGMA table_info(paper_sessions)")
            .unwrap();
        let session_cols: Vec<String> = sessions_stmt
            .query_map([], |r| r.get::<_, String>(1))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        for col in ["phase", "capital", "sizing_summary"] {
            assert!(
                session_cols.iter().any(|c| c == col),
                "missing paper_sessions.{col}"
            );
        }
        drop(sessions_stmt);
        let mut fills_stmt = store
            .connection()
            .prepare("PRAGMA table_info(paper_fills)")
            .unwrap();
        let fill_cols: Vec<String> = fills_stmt
            .query_map([], |r| r.get::<_, String>(1))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        for col in ["bid_wei", "order_id", "sizing"] {
            assert!(
                fill_cols.iter().any(|c| c == col),
                "missing paper_fills.{col}"
            );
        }
        drop(fills_stmt);
        // Reopening is idempotent: no second ALTER, version stays at head.
        let store2 = ExplorerStore::open(&path).unwrap();
        assert_eq!(store2.user_version().unwrap(), SCHEMA_HEAD);
        drop(store);
        drop(store2);
        remove_db(&path);
    }

    #[test]
    fn fresh_store_is_at_head_and_sets_busy_timeout() {
        let store = ExplorerStore::open_in_memory().unwrap();
        assert_eq!(user_version(&store), super::SCHEMA_HEAD);
        assert_eq!(super::SCHEMA_HEAD, super::MIGRATIONS.len() as i64);
        let timeout: i64 = store
            .connection()
            .query_row("PRAGMA busy_timeout", [], |r| r.get(0))
            .unwrap();
        assert_eq!(timeout, super::BUSY_TIMEOUT_MS);

        let path = legacy_db_path("fresh");
        remove_db(&path);
        {
            let store = ExplorerStore::open(&path).unwrap();
            assert_eq!(user_version(&store), super::MIGRATIONS.len() as i64);
        }
        {
            let store = ExplorerStore::open(&path).unwrap();
            assert_eq!(user_version(&store), super::MIGRATIONS.len() as i64);
        }
        remove_db(&path);
    }

    /// A pre-migration file (`user_version = 0`, tables already present) is
    /// stamped at V1 and still receives the later column alters.
    #[test]
    fn legacy_db_gains_mev_ops_columns_and_lands_on_head() {
        let path = legacy_db_path("columns");
        remove_db(&path);
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                "CREATE TABLE blocks_classified(
                   block INTEGER PRIMARY KEY,
                   classified_at INTEGER NOT NULL,
                   event_count INTEGER NOT NULL);
                 CREATE TABLE mev_ops(
                   id INTEGER PRIMARY KEY AUTOINCREMENT,
                   block_number INTEGER NOT NULL,
                   tx_index INTEGER,
                   tx_hash TEXT NOT NULL,
                   ts INTEGER NOT NULL,
                   -- legacy-only: 'sandwich','frontrun','backrun','jit_arb'
                   -- appear only in old DBs; new code never writes them.
                   kind TEXT NOT NULL CHECK(kind IN
                     ('arb_atomic','sandwich','frontrun','backrun','liquidation','jit','jit_arb','skim','unknown')),
                   eoa TEXT NOT NULL,
                   contract TEXT,
                   confidence TEXT NOT NULL,
                   canonical_id TEXT,
                   profit_token TEXT,
                   profit_amount TEXT,
                   profit_usd REAL,
                   gas_cost_usd REAL,
                   net_profit_usd REAL,
                   route_json TEXT,
                   victim_hashes TEXT,
                   details_json TEXT,
                   detector TEXT NOT NULL,
                   created_at INTEGER NOT NULL);
                 CREATE TABLE rejected_candidates(
                   run_id TEXT, chain TEXT, block_number INTEGER NOT NULL, tx_index INTEGER,
                   strategy TEXT NOT NULL, pool_a TEXT, pool_b TEXT, path TEXT,
                   token_in TEXT, token_out TEXT, input_amount TEXT, expected_profit TEXT,
                   expected_profit_usd REAL, gas_cost_wei TEXT, reject_reason TEXT NOT NULL,
                   detail TEXT, created_at INTEGER NOT NULL);",
            )
            .unwrap();
        }
        let store = ExplorerStore::open(&path).unwrap();
        assert_eq!(user_version(&store), super::MIGRATIONS.len() as i64);
        for column in ["flashloan_fee_usd", "volume_usd", "excluded_from_net"] {
            let present: i64 = store
                .connection()
                .query_row(
                    "SELECT COUNT(*) FROM pragma_table_info('mev_ops') WHERE name = ?1",
                    [column],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(
                present, 1,
                "{column} must be migrated onto a legacy mev_ops"
            );
        }
        remove_db(&path);
    }

    #[test]
    fn duplicate_mev_ops_natural_key_refuses_the_index() {
        let path = legacy_db_path("mev-dups");
        remove_db(&path);
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                "CREATE TABLE blocks_classified(
                   block INTEGER PRIMARY KEY,
                   classified_at INTEGER NOT NULL,
                   event_count INTEGER NOT NULL);
                 CREATE TABLE mev_ops(
                   id INTEGER PRIMARY KEY AUTOINCREMENT,
                   block_number INTEGER NOT NULL,
                   tx_index INTEGER,
                   tx_hash TEXT NOT NULL,
                   ts INTEGER NOT NULL,
                   kind TEXT NOT NULL,
                   eoa TEXT NOT NULL,
                   contract TEXT,
                   confidence TEXT NOT NULL,
                   canonical_id TEXT,
                   profit_token TEXT,
                   profit_amount TEXT,
                   profit_usd REAL,
                   gas_cost_usd REAL,
                   net_profit_usd REAL,
                   route_json TEXT,
                   victim_hashes TEXT,
                   details_json TEXT,
                   detector TEXT NOT NULL,
                   created_at INTEGER NOT NULL);
                 CREATE TABLE rejected_candidates(
                   run_id TEXT, chain TEXT, block_number INTEGER NOT NULL, tx_index INTEGER,
                   strategy TEXT NOT NULL, pool_a TEXT, pool_b TEXT, path TEXT,
                   token_in TEXT, token_out TEXT, input_amount TEXT, expected_profit TEXT,
                   expected_profit_usd REAL, gas_cost_wei TEXT, reject_reason TEXT NOT NULL,
                   detail TEXT, created_at INTEGER NOT NULL);
                 INSERT INTO mev_ops(
                   block_number, tx_hash, ts, kind, eoa, confidence, canonical_id, detector, created_at)
                 VALUES
                   (1, '0xabc', 1, 'arb_atomic', '0x1', 'exact', 'ArbAtomic|0x1', 'explorer', 1),
                   (1, '0xabc', 1, 'arb_atomic', '0x1', 'exact', 'ArbAtomic|0x1', 'explorer', 2);",
            )
            .unwrap();
        }
        match ExplorerStore::open(&path) {
            Ok(_) => panic!("duplicate natural key must refuse to open"),
            Err(err) => assert!(
                err.to_string().contains("duplicate"),
                "migration must refuse duplicates, got {err}"
            ),
        }
        remove_db(&path);
    }
}
