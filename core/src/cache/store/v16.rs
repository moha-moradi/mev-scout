//! Stage 4 additive validation/readiness schema.
//!
//! v16 adds evidence-backed validation, liquidity/TVL provenance, quote probes,
//! scoped capabilities, and per-pool status revisions. It never rebuilds a
//! Stage 2/3 table: existing Master Inventory rows, observations, segments and
//! cursors survive the upgrade unchanged.

use rusqlite::Connection;

/// Ensure the v14 `pool_status` table carries the Stage 4 revision counter.
/// `PRAGMA table_info` is authoritative, so a partially upgraded file remains
/// safe to reopen.
fn ensure_status_revision_column(conn: &Connection) -> anyhow::Result<()> {
    let mut present = false;
    let mut stmt = conn.prepare("PRAGMA table_info(pool_status)")?;
    let rows = stmt.query_map([], |row| row.get::<_, String>(1))?;
    for name in rows {
        if name? == "status_revision" {
            present = true;
            break;
        }
    }
    drop(stmt);
    if !present {
        conn.execute_batch(
            "ALTER TABLE pool_status ADD COLUMN status_revision INTEGER NOT NULL DEFAULT 0;",
        )?;
    }
    Ok(())
}

pub(super) fn create_schema(conn: &Connection) -> anyhow::Result<()> {
    ensure_status_revision_column(conn)?;
    conn.execute_batch(
        "
        CREATE TABLE IF NOT EXISTS observation_metric (
            observation_id INTEGER NOT NULL REFERENCES pool_observation(id) ON DELETE CASCADE,
            metric         TEXT NOT NULL,
            value          REAL,
            value_text     TEXT,
            block_number   INTEGER,
            observed_at    TEXT NOT NULL,
            source         TEXT NOT NULL DEFAULT 'onchain',
            provenance     TEXT,
            PRIMARY KEY (observation_id, metric)
        );

        CREATE TABLE IF NOT EXISTS pool_capability (
            pool_key              TEXT NOT NULL REFERENCES pool_identity(pool_key) ON DELETE CASCADE,
            capability            TEXT NOT NULL,
            scope                 TEXT NOT NULL,
            state                 TEXT NOT NULL CHECK (state IN ('verified', 'unsupported', 'unknown')),
            evidence_observation_id INTEGER REFERENCES pool_observation(id),
            block_number          INTEGER,
            observed_at           TEXT NOT NULL,
            reason                TEXT,
            PRIMARY KEY (pool_key, capability, scope)
        );
        CREATE INDEX IF NOT EXISTS idx_pool_capability_scope
            ON pool_capability(capability, scope, state);

        CREATE TABLE IF NOT EXISTS pool_quote_probe (
            probe_id       INTEGER PRIMARY KEY AUTOINCREMENT,
            pool_key       TEXT NOT NULL REFERENCES pool_identity(pool_key) ON DELETE CASCADE,
            scope          TEXT NOT NULL,
            direction      TEXT NOT NULL,
            amount_in      TEXT NOT NULL,
            amount_out     TEXT NOT NULL,
            slippage_bps   INTEGER NOT NULL DEFAULT 0,
            block_number   INTEGER NOT NULL,
            block_hash     TEXT,
            state          TEXT NOT NULL DEFAULT 'valid' CHECK (state IN ('valid', 'fresh', 'stale', 'orphaned')),
            capability     TEXT NOT NULL,
            observed_at    TEXT NOT NULL,
            orphaned_at    TEXT
        );
        CREATE INDEX IF NOT EXISTS idx_pool_quote_probe_pool
            ON pool_quote_probe(pool_key, state, block_number);
        CREATE INDEX IF NOT EXISTS idx_pool_quote_probe_capability
            ON pool_quote_probe(capability, scope);

        CREATE TABLE IF NOT EXISTS live_admission (
            id              INTEGER PRIMARY KEY AUTOINCREMENT,
            pool_key        TEXT NOT NULL REFERENCES pool_identity(pool_key) ON DELETE CASCADE,
            scope           TEXT NOT NULL,
            state           TEXT NOT NULL,
            status_revision INTEGER NOT NULL DEFAULT 0,
            quote_probe_id  INTEGER REFERENCES pool_quote_probe(probe_id),
            current         INTEGER NOT NULL DEFAULT 1,
            reason          TEXT,
            observed_at     TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_live_admission_current
            ON live_admission(pool_key, scope, current);

        CREATE TABLE IF NOT EXISTS live_admission_reason (
            admission_id INTEGER NOT NULL REFERENCES live_admission(id) ON DELETE CASCADE,
            code         TEXT NOT NULL,
            detail       TEXT,
            observed_at  TEXT NOT NULL,
            PRIMARY KEY (admission_id, code)
        );

        CREATE VIEW IF NOT EXISTS quoteable_pool_scope AS
        SELECT s.pool_key, s.validation_state, s.status_revision, s.updated_at
        FROM pool_status s
        WHERE s.validation_state = 'verified'
          AND s.quoteable = 1
          AND EXISTS (
              SELECT 1 FROM pool_capability c
              WHERE c.pool_key = s.pool_key
                AND c.capability = 'state_init'
                AND c.state = 'verified'
          )
          AND EXISTS (
              SELECT 1 FROM pool_capability c
              WHERE c.pool_key = s.pool_key
                AND c.capability = 'quote_math'
                AND c.state = 'verified'
          )
          AND EXISTS (
              SELECT 1 FROM pool_quote_probe q
              WHERE q.pool_key = s.pool_key
                AND q.state = 'fresh'
                AND q.orphaned_at IS NULL
          );

        CREATE VIEW IF NOT EXISTS quoteable_pool_registry AS
        SELECT l.address, l.token0, l.token1, l.fee, l.dex_type, l.tick_spacing,
               l.creation_block, l.pool_id, l.factory, l.is_stable,
               l.underlying_tokens, l.balancer_pool_type, l.hook_address,
               l.bin_step, l.maturity_timestamp, l.dex_name, l.token0_symbol,
               l.token1_symbol, l.tvl_usd, l.volume_usd_24h, l.volume_usd_30d,
               l.derivation_version, q.pool_key, q.status_revision
        FROM pool_legacy_snapshot l
        JOIN quoteable_pool_scope q ON q.pool_key = l.pool_key;

        CREATE VIEW IF NOT EXISTS simulation_ready_pool_scope AS
        SELECT s.pool_key, s.validation_state, s.status_revision, s.updated_at
        FROM pool_status s
        WHERE s.validation_state = 'verified'
          AND s.simulation_ready = 1
          AND EXISTS (
              SELECT 1 FROM pool_capability c
              WHERE c.pool_key = s.pool_key
                AND c.capability = 'state_init'
                AND c.state = 'verified'
          )
          AND EXISTS (
              SELECT 1 FROM pool_capability c
              WHERE c.pool_key = s.pool_key
                AND c.capability = 'quote_math'
                AND c.state = 'verified'
          )
          AND EXISTS (
              SELECT 1 FROM pool_capability c
              WHERE c.pool_key = s.pool_key
                AND c.capability = 'swap_replay'
                AND c.state = 'verified'
          )
          AND EXISTS (
              SELECT 1 FROM pool_quote_probe q
              WHERE q.pool_key = s.pool_key
                AND q.state = 'fresh'
                AND q.orphaned_at IS NULL
          );

        CREATE VIEW IF NOT EXISTS simulation_ready_pool_registry AS
        SELECT l.address, l.token0, l.token1, l.fee, l.dex_type, l.tick_spacing,
               l.creation_block, l.pool_id, l.factory, l.is_stable,
               l.underlying_tokens, l.balancer_pool_type, l.hook_address,
               l.bin_step, l.maturity_timestamp, l.dex_name, l.token0_symbol,
               l.token1_symbol, l.tvl_usd, l.volume_usd_24h, l.volume_usd_30d,
               l.derivation_version, q.pool_key, q.status_revision
        FROM pool_legacy_snapshot l
        JOIN simulation_ready_pool_scope q ON q.pool_key = l.pool_key;
        ",
    )?;
    create_read_only_triggers(conn)?;
    Ok(())
}

fn create_read_only_triggers(conn: &Connection) -> anyhow::Result<()> {
    for view in [
        "quoteable_pool_scope",
        "quoteable_pool_registry",
        "simulation_ready_pool_scope",
        "simulation_ready_pool_registry",
    ] {
        for (op, suffix) in [
            ("INSERT", "insert"),
            ("UPDATE", "update"),
            ("DELETE", "delete"),
        ] {
            conn.execute_batch(&format!(
                "CREATE TRIGGER IF NOT EXISTS {view}_stage4_no_{suffix}
                 INSTEAD OF {op} ON {view}
                 BEGIN
                     SELECT RAISE(ABORT, '{view} is read-only; use Stage 4 evidence APIs');
                 END;"
            ))?;
        }
    }
    Ok(())
}

/// Additive v15 -> v16 upgrade. One short write transaction keeps a partially
/// upgraded file readable; reopening retries the idempotent DDL.
pub(super) fn migrate_v15_to_v16(conn: &Connection) -> anyhow::Result<()> {
    conn.execute_batch("BEGIN IMMEDIATE;")?;
    let result = (|| -> anyhow::Result<()> {
        create_schema(conn)?;
        conn.execute_batch(
            "DELETE FROM schema_version;
             INSERT INTO schema_version(version) VALUES (16);",
        )?;
        Ok(())
    })();
    if result.is_err() {
        let _ = conn.execute_batch("ROLLBACK;");
    } else {
        conn.execute_batch("COMMIT;")?;
    }
    result
}
