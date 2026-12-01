//! v17 additive Live-refresh diagnostics.
//!
//! Adds `live_refresh_deferral`: a Live-owned record of scopes deferred by
//! runtime budgets (pool count, memory, RPC, refresh timeout). This is a
//! diagnostics table written by the Live reader through its writable session
//! handle — it is NOT part of the authoritative inventory (identity,
//! evidence, capabilities, admissions), which stays writer-owned.

use rusqlite::{params, Connection};

pub(super) fn create_schema(conn: &Connection) -> anyhow::Result<()> {
    conn.execute_batch(
        "
        CREATE TABLE IF NOT EXISTS live_refresh_deferral (
            id                INTEGER PRIMARY KEY AUTOINCREMENT,
            session_run_id    TEXT NOT NULL,
            pool_key          TEXT NOT NULL,
            scope             TEXT NOT NULL,
            code              TEXT NOT NULL,
            detail            TEXT,
            registry_revision INTEGER NOT NULL DEFAULT 0,
            observed_at       TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_live_refresh_deferral_session
            ON live_refresh_deferral(session_run_id, code);
        ",
    )?;
    Ok(())
}

/// Additive v16 -> v17 upgrade. One short write transaction; reopening a
/// partially upgraded file retries the idempotent DDL.
pub(super) fn migrate_v16_to_v17(conn: &Connection) -> anyhow::Result<()> {
    conn.execute_batch("BEGIN IMMEDIATE;")?;
    let result = (|| -> anyhow::Result<()> {
        create_schema(conn)?;
        conn.execute_batch(
            "DELETE FROM schema_version;
             INSERT INTO schema_version(version) VALUES (17);",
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

/// One deferred scope with a durable reason. `pool_key = "*"` marks a
/// refresh-level deferral (timeout/RPC budget) rather than a single pool.
#[derive(Debug, Clone)]
pub struct LiveDeferral<'a> {
    pub session_run_id: &'a str,
    pub pool_key: &'a str,
    pub scope: &'a str,
    pub code: &'a str,
    pub detail: Option<&'a str>,
    pub registry_revision: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveDeferralRecord {
    pub session_run_id: String,
    pub pool_key: String,
    pub scope: String,
    pub code: String,
    pub detail: Option<String>,
    pub registry_revision: u64,
    pub observed_at: String,
}

impl super::SqliteStore {
    /// Persist Live budget deferrals so every deferred scope has a durable
    /// reason, not just a session log line.
    pub fn record_live_deferrals(&self, deferrals: &[LiveDeferral<'_>]) -> anyhow::Result<usize> {
        if deferrals.is_empty() {
            return Ok(0);
        }
        let conn = self.conn();
        let observed_at = super::v14::now_string();
        conn.execute_batch("BEGIN IMMEDIATE;")?;
        let result = (|| -> anyhow::Result<usize> {
            for deferral in deferrals {
                conn.execute(
                    "INSERT INTO live_refresh_deferral
                     (session_run_id, pool_key, scope, code, detail,
                      registry_revision, observed_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                    params![
                        deferral.session_run_id,
                        deferral.pool_key,
                        deferral.scope,
                        deferral.code,
                        deferral.detail,
                        deferral.registry_revision as i64,
                        observed_at,
                    ],
                )?;
            }
            Ok(deferrals.len())
        })();
        if result.is_err() {
            let _ = conn.execute_batch("ROLLBACK;");
        } else {
            conn.execute_batch("COMMIT;")?;
        }
        result
    }

    /// Read back the deferrals recorded for one Live session.
    pub fn live_deferrals(&self, session_run_id: &str) -> anyhow::Result<Vec<LiveDeferralRecord>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT session_run_id, pool_key, scope, code, detail,
                    registry_revision, observed_at
             FROM live_refresh_deferral WHERE session_run_id = ?1 ORDER BY id",
        )?;
        let rows = stmt.query_map(params![session_run_id], |row| {
            Ok(LiveDeferralRecord {
                session_run_id: row.get(0)?,
                pool_key: row.get(1)?,
                scope: row.get(2)?,
                code: row.get(3)?,
                detail: row.get(4)?,
                registry_revision: row.get::<_, i64>(5)? as u64,
                observed_at: row.get(6)?,
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }
}
