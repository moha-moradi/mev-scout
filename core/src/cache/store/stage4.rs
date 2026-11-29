//! Stage 4 inventory evidence writer and readiness recomputation.
//!
//! Every status claim written here is anchored to an observation, an on-chain
//! block, or a persisted quote probe. Readiness is a scoped projection: a pool
//! cannot become Quoteable through an unsupported route or through a remote
//! market-data row alone.

use anyhow::Context;
use rusqlite::{params, Connection, OptionalExtension};

use crate::pool::identity::PoolKey;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ValidationState {
    Verified,
    Unsupported,
    Rejected,
}

impl ValidationState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Verified => "verified",
            Self::Unsupported => "unsupported",
            Self::Rejected => "rejected",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CapabilityState {
    Verified,
    Unsupported,
    Unknown,
}

impl CapabilityState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Verified => "verified",
            Self::Unsupported => "unsupported",
            Self::Unknown => "unknown",
        }
    }
}

#[derive(Debug, Clone)]
pub struct CapabilityEvidence {
    pub pool_key: PoolKey,
    pub capability: &'static str,
    pub scope: &'static str,
    pub state: CapabilityState,
    pub evidence_observation_id: Option<i64>,
    pub block_number: Option<u64>,
    pub reason: Option<String>,
}

#[derive(Debug, Clone)]
pub struct MetricEvidence {
    pub observation_id: i64,
    pub metric: &'static str,
    pub value: Option<f64>,
    pub value_text: Option<String>,
    pub block_number: Option<u64>,
    pub source: &'static str,
    pub provenance: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ValidationEvidence {
    pub pool_key: PoolKey,
    pub state: ValidationState,
    pub reason: Option<String>,
    pub observation_id: Option<i64>,
    pub block_number: Option<u64>,
    pub block_hash: Option<String>,
    pub capabilities: Vec<CapabilityEvidence>,
    pub metrics: Vec<MetricEvidence>,
}

#[derive(Debug, Clone)]
pub struct QuoteProbe {
    pub pool_key: PoolKey,
    pub scope: String,
    pub direction: String,
    pub amount_in: String,
    pub amount_out: String,
    pub slippage_bps: u32,
    pub block_number: u64,
    pub block_hash: Option<String>,
    pub capability: String,
}

#[derive(Debug, Clone)]
pub struct Admission<'a> {
    pub pool_key: &'a PoolKey,
    pub scope: &'a str,
    pub state: &'a str,
    pub status_revision: u64,
    pub quote_probe_id: Option<i64>,
    pub reason: Option<&'a str>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stage4Status {
    pub validation_state: String,
    pub quoteable: bool,
    pub simulation_ready: bool,
    pub status_revision: u64,
}

fn now_string() -> String {
    super::v14::now_string()
}

fn bump_global_revision(conn: &Connection) -> anyhow::Result<u64> {
    let current: Option<String> = conn
        .query_row(
            "SELECT value FROM registry_meta WHERE key = 'registry_revision'",
            [],
            |row| row.get(0),
        )
        .optional()?;
    let next = current.and_then(|v| v.parse::<u64>().ok()).unwrap_or(1) + 1;
    conn.execute(
        "INSERT INTO registry_meta(key, value) VALUES ('registry_revision', ?1)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![next.to_string()],
    )?;
    Ok(next)
}

fn status_of(conn: &Connection, key: &str) -> anyhow::Result<Option<Stage4Status>> {
    Ok(conn
        .query_row(
            "SELECT validation_state, quoteable, simulation_ready, status_revision
             FROM pool_status WHERE pool_key = ?1",
            params![key],
            |row| {
                Ok(Stage4Status {
                    validation_state: row.get(0)?,
                    quoteable: row.get::<_, i64>(1)? != 0,
                    simulation_ready: row.get::<_, i64>(2)? != 0,
                    status_revision: row.get::<_, i64>(3)? as u64,
                })
            },
        )
        .optional()?)
}

fn capability_fingerprint(conn: &Connection, key: &str) -> anyhow::Result<String> {
    let mut stmt = conn.prepare(
        "SELECT capability, scope, state, COALESCE(block_number, -1), COALESCE(reason, '')
         FROM pool_capability WHERE pool_key = ?1
         ORDER BY capability, scope",
    )?;
    let rows = stmt.query_map(params![key], |row| {
        Ok(format!(
            "{}|{}|{}|{}|{};",
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, i64>(3)?,
            row.get::<_, String>(4)?
        ))
    })?;
    let mut out = String::new();
    for row in rows {
        out.push_str(&row?);
    }
    Ok(out)
}

fn metric_fingerprint(conn: &Connection, key: &str) -> anyhow::Result<String> {
    let mut stmt = conn.prepare(
        "SELECT m.metric, COALESCE(m.value, -1.0), COALESCE(m.value_text, ''),
                COALESCE(m.block_number, -1), m.source, COALESCE(m.provenance, '')
         FROM observation_metric m
         JOIN pool_observation o ON o.id = m.observation_id
         WHERE o.pool_key = ?1
         ORDER BY m.metric, o.id",
    )?;
    let rows = stmt.query_map(params![key], |row| {
        Ok(format!(
            "{}|{}|{}|{}|{}|{};",
            row.get::<_, String>(0)?,
            row.get::<_, f64>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, i64>(3)?,
            row.get::<_, String>(4)?,
            row.get::<_, String>(5)?
        ))
    })?;
    let mut out = String::new();
    for row in rows {
        out.push_str(&row?);
    }
    Ok(out)
}

impl super::SqliteStore {
    /// Write protocol validation evidence and advance the per-pool status
    /// revision only when a material fact actually changed.
    pub fn record_validation_evidence(&self, evidence: &ValidationEvidence) -> anyhow::Result<u64> {
        let conn = self.conn();
        conn.execute_batch("BEGIN IMMEDIATE;")?;
        let result = (|| -> anyhow::Result<u64> {
            let key = evidence.pool_key.to_string();
            let observed_at = now_string();
            let before_caps = capability_fingerprint(&conn, &key)?;
            let before_metrics = metric_fingerprint(&conn, &key)?;
            let before = status_of(&conn, &key)?;

            for cap in &evidence.capabilities {
                conn.execute(
                    "INSERT INTO pool_capability
                     (pool_key, capability, scope, state, evidence_observation_id,
                      block_number, observed_at, reason)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                     ON CONFLICT(pool_key, capability, scope) DO UPDATE SET
                       state = excluded.state,
                       evidence_observation_id = excluded.evidence_observation_id,
                       block_number = excluded.block_number,
                       observed_at = excluded.observed_at,
                       reason = excluded.reason",
                    params![
                        key,
                        cap.capability,
                        cap.scope,
                        cap.state.as_str(),
                        cap.evidence_observation_id,
                        cap.block_number.map(|v| v as i64),
                        observed_at,
                        cap.reason,
                    ],
                )?;
            }

            for metric in &evidence.metrics {
                conn.execute(
                    "INSERT INTO observation_metric
                     (observation_id, metric, value, value_text, block_number,
                      observed_at, source, provenance)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                     ON CONFLICT(observation_id, metric) DO UPDATE SET
                       value = excluded.value,
                       value_text = excluded.value_text,
                       block_number = excluded.block_number,
                       observed_at = excluded.observed_at,
                       source = excluded.source,
                       provenance = excluded.provenance",
                    params![
                        metric.observation_id,
                        metric.metric,
                        metric.value,
                        metric.value_text,
                        metric.block_number.map(|v| v as i64),
                        observed_at,
                        metric.source,
                        metric.provenance,
                    ],
                )?;
            }

            let after_caps = capability_fingerprint(&conn, &key)?;
            let after_metrics = metric_fingerprint(&conn, &key)?;
            let changed = before.as_ref().map(|s| s.validation_state.as_str())
                != Some(evidence.state.as_str())
                || before_caps != after_caps
                || before_metrics != after_metrics;

            let revision = if changed {
                let next = before.as_ref().map(|s| s.status_revision).unwrap_or(0) + 1;
                let global = bump_global_revision(&conn)?;
                conn.execute(
                    "UPDATE pool_status SET
                       validation_state = ?2,
                       admission_reason = ?3,
                       status_revision = ?4,
                       registry_revision = ?5,
                       updated_at = ?6
                     WHERE pool_key = ?1",
                    params![
                        key,
                        evidence.state.as_str(),
                        evidence.reason,
                        next as i64,
                        global as i64,
                        observed_at,
                    ],
                )?;
                suspend_stale_admissions(&conn, &key, next, &observed_at)?;
                next
            } else {
                before.as_ref().map(|s| s.status_revision).unwrap_or(0)
            };
            Ok(revision)
        })();
        if result.is_err() {
            let _ = conn.execute_batch("ROLLBACK;");
        } else {
            conn.execute_batch("COMMIT;")?;
        }
        drop(conn);
        let revision = result?;
        self.recompute_all_readiness()?;
        Ok(revision)
    }

    /// Persist a scoped quote probe. The probe is `valid` until freshness is
    /// refreshed against a canonical head; it never overwrites older evidence.
    pub fn record_quote_probe(&self, probe: &QuoteProbe) -> anyhow::Result<i64> {
        let conn = self.conn();
        conn.execute_batch("BEGIN IMMEDIATE;")?;
        let result = (|| -> anyhow::Result<i64> {
            let observed_at = now_string();
            conn.execute(
                "INSERT INTO pool_quote_probe
                 (pool_key, scope, direction, amount_in, amount_out, slippage_bps,
                  block_number, block_hash, state, capability, observed_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'valid', ?9, ?10)",
                params![
                    probe.pool_key.to_string(),
                    probe.scope,
                    probe.direction,
                    probe.amount_in,
                    probe.amount_out,
                    probe.slippage_bps as i64,
                    probe.block_number as i64,
                    probe.block_hash,
                    probe.capability,
                    observed_at,
                ],
            )?;
            let id = conn.last_insert_rowid();
            Ok(id)
        })();
        if result.is_err() {
            let _ = conn.execute_batch("ROLLBACK;");
        } else {
            conn.execute_batch("COMMIT;")?;
        }
        drop(conn);
        let probe_id = result?;
        self.recompute_all_readiness()?;
        Ok(probe_id)
    }

    /// Mark quote probes fresh/stale against a canonical head and recompute
    /// every affected readiness scope. `max_lag_blocks` is the configurable
    /// freshness policy; exact-block backtests can pass zero.
    pub fn refresh_quote_probe_freshness(
        &self,
        head_block: u64,
        max_lag_blocks: u64,
    ) -> anyhow::Result<usize> {
        let conn = self.conn();
        let floor = head_block.saturating_sub(max_lag_blocks) as i64;
        conn.execute_batch("BEGIN IMMEDIATE;")?;
        let result = (|| -> anyhow::Result<usize> {
            let fresh = conn.execute(
                "UPDATE pool_quote_probe SET state = 'fresh'
                 WHERE orphaned_at IS NULL AND state <> 'orphaned'
                   AND block_number >= ?1",
                params![floor],
            )?;
            conn.execute(
                "UPDATE pool_quote_probe SET state = 'stale'
                 WHERE orphaned_at IS NULL AND state <> 'orphaned'
                   AND block_number < ?1",
                params![floor],
            )?;
            Ok(fresh)
        })();
        if result.is_err() {
            let _ = conn.execute_batch("ROLLBACK;");
        } else {
            conn.execute_batch("COMMIT;")?;
        }
        drop(conn);
        let fresh = result?;
        self.recompute_all_readiness()?;
        Ok(fresh)
    }

    /// Orphan quote probes above a reorg ancestor while retaining all evidence.
    pub fn orphan_quote_probes_after_block(&self, ancestor_block: u64) -> anyhow::Result<usize> {
        let conn = self.conn();
        conn.execute_batch("BEGIN IMMEDIATE;")?;
        let result = (|| -> anyhow::Result<usize> {
            let orphaned = conn.execute(
                "UPDATE pool_quote_probe
                 SET state = 'orphaned', orphaned_at = ?2
                 WHERE orphaned_at IS NULL AND block_number > ?1",
                params![ancestor_block as i64, now_string()],
            )?;
            Ok(orphaned)
        })();
        if result.is_err() {
            let _ = conn.execute_batch("ROLLBACK;");
        } else {
            conn.execute_batch("COMMIT;")?;
        }
        drop(conn);
        let orphaned = result?;
        self.recompute_all_readiness()?;
        Ok(orphaned)
    }

    /// Recompute Quoteable/Simulation-ready flags for one pool from its current
    /// capabilities and fresh probes. A change advances `status_revision` and
    /// suspends prior admissions in the same transaction.
    pub fn recompute_readiness(&self, pool_key: &PoolKey) -> anyhow::Result<Stage4Status> {
        let conn = self.conn();
        conn.execute_batch("BEGIN IMMEDIATE;")?;
        let result = (|| -> anyhow::Result<Stage4Status> {
            let key = pool_key.to_string();
            let Some(before) = status_of(&conn, &key)? else {
                anyhow::bail!("pool_key {key} has no inventory status");
            };
            let verified = before.validation_state == "verified";
            let has = |capability: &str| -> anyhow::Result<bool> {
                Ok(conn
                    .query_row(
                        "SELECT 1 FROM pool_capability
                     WHERE pool_key = ?1 AND capability = ?2 AND state = 'verified'",
                        params![key, capability],
                        |_| Ok(()),
                    )
                    .optional()?
                    .is_some())
            };
            let fresh_probe = conn
                .query_row(
                    "SELECT 1 FROM pool_quote_probe
                     WHERE pool_key = ?1 AND state = 'fresh' AND orphaned_at IS NULL",
                    params![key],
                    |_| Ok(()),
                )
                .optional()?
                .is_some();
            let quoteable = verified && fresh_probe && has("state_init")? && has("quote_math")?;
            let simulation_ready = quoteable && has("swap_replay")?;
            if quoteable == before.quoteable && simulation_ready == before.simulation_ready {
                return Ok(before);
            }
            let next = before.status_revision + 1;
            let observed_at = now_string();
            let global = bump_global_revision(&conn)?;
            conn.execute(
                "UPDATE pool_status SET
                   quoteable = ?2, simulation_ready = ?3, status_revision = ?4,
                   registry_revision = ?5, updated_at = ?6
                 WHERE pool_key = ?1",
                params![
                    key,
                    quoteable as i64,
                    simulation_ready as i64,
                    next as i64,
                    global as i64,
                    observed_at,
                ],
            )?;
            suspend_stale_admissions(&conn, &key, next, &observed_at)?;
            Ok(Stage4Status {
                validation_state: before.validation_state,
                quoteable,
                simulation_ready,
                status_revision: next,
            })
        })();
        if result.is_err() {
            let _ = conn.execute_batch("ROLLBACK;");
        } else {
            conn.execute_batch("COMMIT;")?;
        }
        result
    }

    pub fn recompute_all_readiness(&self) -> anyhow::Result<usize> {
        let keys = {
            let conn = self.conn();
            let mut stmt = conn.prepare("SELECT DISTINCT pool_key FROM pool_status")?;
            let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
            let mut keys = Vec::new();
            for row in rows {
                keys.push(row?);
            }
            keys
        };
        let mut changed = 0usize;
        for key in keys {
            let pool_key = parse_pool_key(&key)?;
            let before = self.pool_stage4_status(&pool_key)?;
            self.recompute_readiness(&pool_key)?;
            let after = self.pool_stage4_status(&pool_key)?;
            if before != after {
                changed += 1;
            }
        }
        Ok(changed)
    }

    pub fn pool_stage4_status(&self, pool_key: &PoolKey) -> anyhow::Result<Option<Stage4Status>> {
        let conn = self.conn();
        status_of(&conn, &pool_key.to_string())
    }

    /// Most recent valid observation for a canonical pool key. Stage 4 evidence
    /// is attached to this row so every status claim has a provenance anchor.
    pub fn latest_observation_id(&self, pool_key: &PoolKey) -> anyhow::Result<Option<i64>> {
        let conn = self.conn();
        conn.query_row(
            "SELECT id FROM pool_observation
             WHERE pool_key = ?1 AND valid = 1 AND orphaned_at IS NULL
             ORDER BY id DESC LIMIT 1",
            params![pool_key.to_string()],
            |row| row.get(0),
        )
        .optional()
        .map_err(Into::into)
    }

    /// Record an admission attempt bound to the exact status revision and quote
    /// probe used for the decision. Superseded rows are suspended atomically.
    pub fn record_admission(&self, admission: &Admission<'_>) -> anyhow::Result<i64> {
        let conn = self.conn();
        conn.execute_batch("BEGIN IMMEDIATE;")?;
        let result = (|| -> anyhow::Result<i64> {
            let key = admission.pool_key.to_string();
            let observed_at = now_string();
            conn.execute(
                "UPDATE live_admission SET current = 0, state = 'superseded'
                 WHERE pool_key = ?1 AND scope = ?2 AND current = 1",
                params![key, admission.scope],
            )?;
            conn.execute(
                "INSERT INTO live_admission
                 (pool_key, scope, state, status_revision, quote_probe_id, current,
                  reason, observed_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, 1, ?6, ?7)",
                params![
                    key,
                    admission.scope,
                    admission.state,
                    admission.status_revision as i64,
                    admission.quote_probe_id,
                    admission.reason,
                    observed_at,
                ],
            )?;
            let id = conn.last_insert_rowid();
            if let Some(reason) = admission.reason {
                conn.execute(
                    "INSERT OR IGNORE INTO live_admission_reason
                     (admission_id, code, detail, observed_at) VALUES (?1, 'admission', ?2, ?3)",
                    params![id, reason, observed_at],
                )?;
            }
            Ok(id)
        })();
        if result.is_err() {
            let _ = conn.execute_batch("ROLLBACK;");
        } else {
            conn.execute_batch("COMMIT;")?;
        }
        result
    }

    pub fn quoteable_pool_keys(&self) -> anyhow::Result<Vec<String>> {
        let conn = self.conn();
        let mut stmt =
            conn.prepare("SELECT pool_key FROM quoteable_pool_scope ORDER BY pool_key")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    pub fn simulation_ready_pool_keys(&self) -> anyhow::Result<Vec<String>> {
        let conn = self.conn();
        let mut stmt =
            conn.prepare("SELECT pool_key FROM simulation_ready_pool_scope ORDER BY pool_key")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    pub fn current_admission_revisions(&self, pool_key: &PoolKey) -> anyhow::Result<Vec<u64>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT status_revision FROM live_admission
             WHERE pool_key = ?1 AND current = 1",
        )?;
        let rows = stmt.query_map(params![pool_key.to_string()], |row| {
            row.get::<_, i64>(0).map(|v| v as u64)
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }
}

fn suspend_stale_admissions(
    conn: &Connection,
    key: &str,
    revision: u64,
    observed_at: &str,
) -> anyhow::Result<()> {
    conn.execute(
        "UPDATE live_admission SET current = 0, state = 'suspended'
         WHERE pool_key = ?1 AND current = 1 AND status_revision < ?2",
        params![key, revision as i64],
    )?;
    conn.execute(
        "INSERT OR IGNORE INTO live_admission_reason
         (admission_id, code, detail, observed_at)
         SELECT id, 'status_revision_advanced', ?2, ?3
         FROM live_admission
         WHERE pool_key = ?1 AND state = 'suspended' AND status_revision < ?4",
        params![
            key,
            format!("status_revision={revision}"),
            observed_at,
            revision as i64
        ],
    )?;
    Ok(())
}

fn parse_pool_key(text: &str) -> anyhow::Result<PoolKey> {
    text.parse()
        .with_context(|| format!("invalid stored pool key '{text}'"))
}
