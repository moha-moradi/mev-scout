//! Stage 3 provenance and segmented scan bookkeeping.
//!
//! These APIs extend the Stage 2 inventory without changing its compatibility
//! contract. A `source_run` attributes observations and scan work to one
//! invocation; `scan_attempt` and `scan_segment` make partial/retryable work
//! observable; `scan_cursor` keeps a per-source position independent of the
//! legacy chain-wide watermark.

use anyhow::Context;
use rusqlite::{params, OptionalExtension};

use super::{v14, SqliteStore};

const REQUEST_KINDS: &[&str] = &["block_range", "time_range", "cursor", "snapshot"];
const RUN_STATUSES: &[&str] = &["running", "complete", "partial", "failed", "cancelled"];
const WINDOW_STATES: &[&str] = &["pending", "running", "complete", "partial", "failed"];
const COVERAGE_CLASSES: &[&str] = &["exhaustive", "bounded", "provider_limited", "unknown"];

/// Persisted position of one source/scan subject.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanCursorState {
    pub cursor_block: Option<u64>,
    pub cursor_key: Option<String>,
    pub head_hash: Option<String>,
}

/// Inputs used to close one claimed scan window. Successful/failed ranges are
/// recorded as segments first; a per-source cursor advances only when the
/// successful ranges cover the whole window and join the existing cursor
/// without a gap.
pub struct WindowFinalize<'a> {
    pub chain_id: u64,
    pub source: &'a str,
    pub scan_type: &'a str,
    pub subject: &'a str,
    pub request_kind: &'a str,
    pub run_id: Option<&'a str>,
    pub attempt_no: Option<i64>,
    pub head_hash: Option<&'a str>,
    pub coverage: &'a str,
    /// Opaque provider page token. Persisted only when this window actually
    /// advances the cursor; never set from an unverified page response.
    pub cursor_key: Option<&'a str>,
    pub successful: &'a [(u64, u64)],
    pub failed: &'a [(u64, u64)],
    pub error: Option<&'a str>,
}

/// Result of [`SqliteStore::finalize_scan_window`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowFinalizeOutcome {
    pub state: String,
    pub coverage: String,
    pub cursor_block: Option<u64>,
    pub cursor_advanced: bool,
}

struct WindowRow {
    source: String,
    scan_type: String,
    subject: String,
    from_block: u64,
    to_block: u64,
}

fn validate_choice(label: &str, value: &str, allowed: &[&str]) -> anyhow::Result<()> {
    anyhow::ensure!(
        allowed.contains(&value),
        "invalid {label} '{value}'; expected one of {allowed:?}"
    );
    Ok(())
}

fn read_window(conn: &rusqlite::Connection, window_key: &str) -> anyhow::Result<WindowRow> {
    conn.query_row(
        "SELECT source, scan_type, subject, from_block, to_block
         FROM scan_window WHERE window_key = ?1",
        params![window_key],
        |row| {
            Ok(WindowRow {
                source: row.get(0)?,
                scan_type: row.get(1)?,
                subject: row.get(2)?,
                from_block: row.get::<_, i64>(3)? as u64,
                to_block: row.get::<_, i64>(4)? as u64,
            })
        },
    )
    .optional()?
    .with_context(|| format!("unknown scan window '{window_key}'"))
}

fn upsert_segment_on(
    conn: &rusqlite::Connection,
    window_key: &str,
    run_id: Option<&str>,
    from_block: u64,
    to_block: u64,
    state: &str,
    coverage: &str,
    head_hash: Option<&str>,
    error: Option<&str>,
) -> anyhow::Result<()> {
    anyhow::ensure!(from_block <= to_block, "scan segment has inverted bounds");
    conn.execute(
        "INSERT INTO scan_segment
         (window_key, run_id, from_block, to_block, state, coverage,
          head_hash, error, observed_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
         ON CONFLICT(window_key, from_block, to_block) DO UPDATE SET
             run_id = excluded.run_id, state = excluded.state,
             coverage = excluded.coverage, head_hash = excluded.head_hash,
             error = excluded.error, observed_at = excluded.observed_at",
        params![
            window_key,
            run_id,
            from_block as i64,
            to_block as i64,
            state,
            coverage,
            head_hash,
            error,
            v14::now_string(),
        ],
    )?;
    Ok(())
}

fn finish_attempt_on(
    conn: &rusqlite::Connection,
    window_key: &str,
    attempt_no: i64,
    state: &str,
    coverage: &str,
    error: Option<&str>,
) -> anyhow::Result<()> {
    conn.execute(
        "UPDATE scan_attempt SET state = ?1, coverage = ?2, finished_at = ?3, error = ?4
         WHERE window_key = ?5 AND attempt_no = ?6 AND state = 'running'",
        params![
            state,
            coverage,
            v14::now_string(),
            error,
            window_key,
            attempt_no
        ],
    )?;
    Ok(())
}

fn merge_ranges(mut ranges: Vec<(u64, u64)>) -> Vec<(u64, u64)> {
    ranges.sort_unstable();
    let mut merged: Vec<(u64, u64)> = Vec::new();
    for (from, to) in ranges {
        if let Some(last) = merged.last_mut() {
            if from <= last.1.saturating_add(1) {
                last.1 = last.1.max(to);
                continue;
            }
        }
        merged.push((from, to));
    }
    merged
}

fn covers_range(ranges: &[(u64, u64)], from: u64, to: u64) -> bool {
    let mut next = from;
    for &(seg_from, seg_to) in ranges {
        if seg_from > next {
            return false;
        }
        if seg_to >= next {
            next = seg_to.saturating_add(1);
            if next > to {
                return true;
            }
        }
    }
    false
}

impl SqliteStore {
    /// Register (or refresh the description of) a discovery source.
    pub fn register_source(
        &self,
        source: &str,
        kind: &str,
        description: Option<&str>,
    ) -> anyhow::Result<()> {
        validate_choice(
            "source kind",
            kind,
            &["onchain", "external", "enrichment", "legacy"],
        )?;
        let conn = self.conn();
        conn.execute(
            "INSERT INTO discovery_source(source, kind, description, created_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(source) DO UPDATE SET kind = excluded.kind,
                 description = excluded.description",
            params![source, kind, description, v14::now_string()],
        )?;
        Ok(())
    }

    /// Start a source run. `run_id` is caller-generated so a retry can reuse
    /// the same idempotency key for observations.
    pub fn start_source_run(
        &self,
        run_id: &str,
        chain_id: u64,
        source: &str,
        request_kind: &str,
        from_block: Option<u64>,
        to_block: Option<u64>,
        cursor_key: Option<&str>,
        snapshot_hash: Option<&str>,
    ) -> anyhow::Result<()> {
        validate_choice("request kind", request_kind, REQUEST_KINDS)?;
        anyhow::ensure!(chain_id > 0, "source runs require a non-zero chain id");
        let conn = self.conn();
        let stored: Option<i64> = conn
            .query_row(
                "SELECT value FROM registry_meta WHERE key = 'chain_id'",
                [],
                |row| row.get::<_, String>(0),
            )
            .optional()?
            .and_then(|value| value.parse().ok());
        anyhow::ensure!(
            stored.map(|id| id as u64 == chain_id).unwrap_or(true),
            "source run chain {chain_id} does not match cache chain {}",
            stored.unwrap_or(0)
        );
        conn.execute(
            "INSERT OR REPLACE INTO source_run
             (run_id, chain_id, source, request_kind, from_block, to_block,
              cursor_key, snapshot_hash, started_at, status)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 'running')",
            params![
                run_id,
                chain_id as i64,
                source,
                request_kind,
                from_block.map(|v| v as i64),
                to_block.map(|v| v as i64),
                cursor_key,
                snapshot_hash,
                v14::now_string(),
            ],
        )?;
        Ok(())
    }

    /// Finish a source run. Status transitions are validated to keep a failed
    /// run from being silently reported as complete.
    pub fn finish_source_run(
        &self,
        run_id: &str,
        status: &str,
        metadata_json: Option<&str>,
    ) -> anyhow::Result<()> {
        validate_choice("run status", status, RUN_STATUSES)?;
        let conn = self.conn();
        let updated = conn.execute(
            "UPDATE source_run SET status = ?1, finished_at = ?2, metadata_json = ?3
             WHERE run_id = ?4 AND status = 'running'",
            params![status, v14::now_string(), metadata_json, run_id],
        )?;
        anyhow::ensure!(
            updated == 1,
            "source run '{run_id}' is unknown or already finished"
        );
        Ok(())
    }

    /// Open a numbered attempt for a claimed window.
    pub fn begin_scan_attempt(
        &self,
        window_key: &str,
        run_id: Option<&str>,
    ) -> anyhow::Result<i64> {
        let conn = self.conn();
        conn.execute_batch("BEGIN IMMEDIATE;")?;
        let result = (|| -> anyhow::Result<i64> {
            let attempt_no: i64 = conn.query_row(
                "SELECT COALESCE(MAX(attempt_no), 0) + 1 FROM scan_attempt WHERE window_key = ?1",
                params![window_key],
                |row| row.get(0),
            )?;
            conn.execute(
                "INSERT INTO scan_attempt
                 (window_key, run_id, attempt_no, state, coverage, started_at)
                 VALUES (?1, ?2, ?3, 'running', 'unknown', ?4)",
                params![window_key, run_id, attempt_no, v14::now_string()],
            )?;
            Ok(attempt_no)
        })();
        if result.is_err() {
            let _ = conn.execute_batch("ROLLBACK;");
        } else {
            conn.execute_batch("COMMIT;")?;
        }
        result
    }

    /// Close an attempt with its final state/coverage and optional metrics.
    pub fn finish_scan_attempt(
        &self,
        window_key: &str,
        attempt_no: i64,
        state: &str,
        coverage: &str,
        error: Option<&str>,
        metrics_json: Option<&str>,
    ) -> anyhow::Result<()> {
        validate_choice("window state", state, WINDOW_STATES)?;
        validate_choice("coverage", coverage, COVERAGE_CLASSES)?;
        let conn = self.conn();
        let updated = conn.execute(
            "UPDATE scan_attempt SET state = ?1, coverage = ?2, finished_at = ?3,
                    error = ?4, metrics_json = ?5
             WHERE window_key = ?6 AND attempt_no = ?7 AND state = 'running'",
            params![
                state,
                coverage,
                v14::now_string(),
                error,
                metrics_json,
                window_key,
                attempt_no
            ],
        )?;
        anyhow::ensure!(
            updated == 1,
            "scan attempt {window_key}/{attempt_no} is not running"
        );
        Ok(())
    }

    /// Record one contiguous successfully scanned sub-range of a window.
    pub fn upsert_scan_segment(
        &self,
        window_key: &str,
        run_id: Option<&str>,
        from_block: u64,
        to_block: u64,
        state: &str,
        coverage: &str,
        head_hash: Option<&str>,
        error: Option<&str>,
    ) -> anyhow::Result<()> {
        anyhow::ensure!(from_block <= to_block, "scan segment has inverted bounds");
        validate_choice("window state", state, WINDOW_STATES)?;
        validate_choice("coverage", coverage, COVERAGE_CLASSES)?;
        let conn = self.conn();
        conn.execute(
            "INSERT INTO scan_segment
             (window_key, run_id, from_block, to_block, state, coverage,
              head_hash, error, observed_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(window_key, from_block, to_block) DO UPDATE SET
                 run_id = excluded.run_id, state = excluded.state,
                 coverage = excluded.coverage, head_hash = excluded.head_hash,
                 error = excluded.error, observed_at = excluded.observed_at",
            params![
                window_key,
                run_id,
                from_block as i64,
                to_block as i64,
                state,
                coverage,
                head_hash,
                error,
                v14::now_string(),
            ],
        )?;
        Ok(())
    }

    /// Read a per-source cursor. Absence is a legitimate "never scanned" state.
    pub fn scan_cursor(
        &self,
        chain_id: u64,
        source: &str,
        scan_type: &str,
        subject: &str,
        request_kind: &str,
    ) -> anyhow::Result<Option<ScanCursorState>> {
        validate_choice("request kind", request_kind, REQUEST_KINDS)?;
        let conn = self.conn();
        Ok(conn
            .query_row(
                "SELECT cursor_block, cursor_key, head_hash FROM scan_cursor
                 WHERE chain_id = ?1 AND source = ?2 AND scan_type = ?3
                   AND subject = ?4 AND request_kind = ?5",
                params![chain_id as i64, source, scan_type, subject, request_kind],
                |row| {
                    Ok(ScanCursorState {
                        cursor_block: row.get::<_, Option<i64>>(0)?.map(|v| v as u64),
                        cursor_key: row.get(1)?,
                        head_hash: row.get(2)?,
                    })
                },
            )
            .optional()?)
    }

    /// Advance a cursor. Block positions never move backwards; cursor/page
    /// requests may legitimately change key or head hash at the same block.
    pub fn advance_scan_cursor(
        &self,
        chain_id: u64,
        source: &str,
        scan_type: &str,
        subject: &str,
        request_kind: &str,
        cursor_block: Option<u64>,
        cursor_key: Option<&str>,
        head_hash: Option<&str>,
    ) -> anyhow::Result<bool> {
        validate_choice("request kind", request_kind, REQUEST_KINDS)?;
        let conn = self.conn();
        conn.execute_batch("BEGIN IMMEDIATE;")?;
        let result = (|| -> anyhow::Result<bool> {
            let current: Option<ScanCursorState> = conn
                .query_row(
                    "SELECT cursor_block, cursor_key, head_hash FROM scan_cursor
                     WHERE chain_id = ?1 AND source = ?2 AND scan_type = ?3
                       AND subject = ?4 AND request_kind = ?5",
                    params![chain_id as i64, source, scan_type, subject, request_kind],
                    |row| {
                        Ok(ScanCursorState {
                            cursor_block: row.get::<_, Option<i64>>(0)?.map(|v| v as u64),
                            cursor_key: row.get(1)?,
                            head_hash: row.get(2)?,
                        })
                    },
                )
                .optional()?;
            if let Some(existing) = &current {
                let regressed = match (existing.cursor_block, cursor_block) {
                    (Some(old), Some(new)) => new < old,
                    (Some(_), None) => true,
                    _ => false,
                };
                if regressed {
                    return Ok(false);
                }
            }
            conn.execute(
                "INSERT INTO scan_cursor
                 (chain_id, source, scan_type, subject, request_kind,
                  cursor_block, cursor_key, head_hash, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                 ON CONFLICT(chain_id, source, scan_type, subject, request_kind)
                 DO UPDATE SET cursor_block = excluded.cursor_block,
                     cursor_key = excluded.cursor_key, head_hash = excluded.head_hash,
                     updated_at = excluded.updated_at",
                params![
                    chain_id as i64,
                    source,
                    scan_type,
                    subject,
                    request_kind,
                    cursor_block.map(|v| v as i64),
                    cursor_key,
                    head_hash,
                    v14::now_string(),
                ],
            )?;
            Ok(current
                .as_ref()
                .map(|old| {
                    old.cursor_block != cursor_block || old.cursor_key.as_deref() != cursor_key
                })
                .unwrap_or(true))
        })();
        if result.is_err() {
            let _ = conn.execute_batch("ROLLBACK;");
        } else {
            conn.execute_batch("COMMIT;")?;
        }
        result
    }

    /// Close a claimed window from recorded segments. This is the only Stage 3
    /// path that may mark a window complete and advance a per-source cursor.
    /// Failed or silently truncated windows stay retryable.
    pub fn finalize_scan_window(
        &self,
        window_key: &str,
        input: WindowFinalize<'_>,
    ) -> anyhow::Result<WindowFinalizeOutcome> {
        validate_choice("request kind", input.request_kind, REQUEST_KINDS)?;
        validate_choice("coverage", input.coverage, COVERAGE_CLASSES)?;
        let conn = self.conn();
        conn.execute_batch("BEGIN IMMEDIATE;")?;
        let result = (|| -> anyhow::Result<WindowFinalizeOutcome> {
            let window = read_window(&conn, window_key)?;
            anyhow::ensure!(
                window.source == input.source
                    && window.scan_type == input.scan_type
                    && window.subject == input.subject
                    && window.from_block <= window.to_block,
                "scan window {window_key} does not match the finalize request"
            );

            let current: Option<ScanCursorState> = conn
                .query_row(
                    "SELECT cursor_block, cursor_key, head_hash FROM scan_cursor
                     WHERE chain_id = ?1 AND source = ?2 AND scan_type = ?3
                       AND subject = ?4 AND request_kind = ?5",
                    params![
                        input.chain_id as i64,
                        input.source,
                        input.scan_type,
                        input.subject,
                        input.request_kind
                    ],
                    |row| {
                        Ok(ScanCursorState {
                            cursor_block: row.get::<_, Option<i64>>(0)?.map(|v| v as u64),
                            cursor_key: row.get(1)?,
                            head_hash: row.get(2)?,
                        })
                    },
                )
                .optional()?;

            for &(from, to) in input.successful {
                anyhow::ensure!(
                    from >= window.from_block && to <= window.to_block,
                    "successful segment {from}..{to} is outside {window_key}"
                );
                upsert_segment_on(
                    &conn,
                    window_key,
                    input.run_id,
                    from,
                    to,
                    "complete",
                    input.coverage,
                    input.head_hash,
                    None,
                )?;
            }
            for &(from, to) in input.failed {
                anyhow::ensure!(
                    from >= window.from_block && to <= window.to_block,
                    "failed segment {from}..{to} is outside {window_key}"
                );
                upsert_segment_on(
                    &conn,
                    window_key,
                    input.run_id,
                    from,
                    to,
                    "failed",
                    "unknown",
                    input.head_hash,
                    input.error.or(Some("scan segment failed")),
                )?;
            }

            let complete_ranges = merge_ranges(input.successful.to_vec());
            let fully_covered = input.failed.is_empty()
                && covers_range(&complete_ranges, window.from_block, window.to_block);
            // A cursor may move forward only when the window is exhaustive,
            // starts at the current cursor (or overlaps it and finishes beyond
            // it), and does not rewind a completed older window.
            let cursor_adjacent = current
                .as_ref()
                .and_then(|state| state.cursor_block)
                .map(|existing| {
                    window.from_block <= existing.saturating_add(1) && window.to_block > existing
                })
                .unwrap_or(true);
            let cursor_advanced =
                fully_covered && input.coverage == "exhaustive" && cursor_adjacent;

            let (state, effective_coverage, cursor_block, error_text) = if fully_covered {
                (
                    "complete".to_string(),
                    input.coverage.to_string(),
                    Some(window.to_block),
                    None,
                )
            } else if input.failed.is_empty() {
                (
                    "partial".to_string(),
                    "unknown".to_string(),
                    None,
                    Some(
                        input
                            .error
                            .unwrap_or("successful segments do not cover the window"),
                    ),
                )
            } else {
                let all_failed = input.successful.is_empty();
                (
                    if all_failed {
                        "failed".to_string()
                    } else {
                        "partial".to_string()
                    },
                    if all_failed {
                        input.coverage.to_string()
                    } else {
                        "provider_limited".to_string()
                    },
                    None,
                    Some(input.error.unwrap_or("one or more scan segments failed")),
                )
            };

            conn.execute(
                "UPDATE scan_window SET state = ?1, coverage = ?2, cursor_block = ?3,
                     canonical_head_hash = ?4, last_error = ?5, updated_at = ?6
                 WHERE window_key = ?7",
                params![
                    state,
                    effective_coverage,
                    cursor_block.map(|v| v as i64),
                    input.head_hash,
                    error_text,
                    v14::now_string(),
                    window_key,
                ],
            )?;

            if cursor_advanced {
                conn.execute(
                    "INSERT INTO scan_cursor
                     (chain_id, source, scan_type, subject, request_kind,
                      cursor_block, cursor_key, head_hash, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                     ON CONFLICT(chain_id, source, scan_type, subject, request_kind)
                     DO UPDATE SET cursor_block = excluded.cursor_block,
                         cursor_key = excluded.cursor_key,
                         head_hash = excluded.head_hash,
                         updated_at = excluded.updated_at",
                    params![
                        input.chain_id as i64,
                        input.source,
                        input.scan_type,
                        input.subject,
                        input.request_kind,
                        window.to_block as i64,
                        input.cursor_key,
                        input.head_hash,
                        v14::now_string(),
                    ],
                )?;
            }

            if let Some(attempt_no) = input.attempt_no {
                let attempt_coverage = if state == "complete" {
                    effective_coverage.as_str()
                } else if !input.failed.is_empty() {
                    "provider_limited"
                } else {
                    "unknown"
                };
                finish_attempt_on(
                    &conn,
                    window_key,
                    attempt_no,
                    &state,
                    attempt_coverage,
                    error_text,
                )?;
            }

            Ok(WindowFinalizeOutcome {
                state,
                coverage: effective_coverage,
                cursor_block,
                cursor_advanced,
            })
        })();
        if result.is_err() {
            let _ = conn.execute_batch("ROLLBACK;");
        } else {
            conn.execute_batch("COMMIT;")?;
        }
        result
    }

    /// Rewind a per-source cursor after a reorg. This is intentionally not
    /// monotonic: reorg recovery must be able to move back to the ancestor.
    pub fn rewind_scan_cursor(
        &self,
        chain_id: u64,
        source: &str,
        scan_type: &str,
        subject: &str,
        request_kind: &str,
        cursor_block: Option<u64>,
        head_hash: Option<&str>,
    ) -> anyhow::Result<()> {
        validate_choice("request kind", request_kind, REQUEST_KINDS)?;
        let conn = self.conn();
        conn.execute(
            "INSERT INTO scan_cursor
             (chain_id, source, scan_type, subject, request_kind,
              cursor_block, cursor_key, head_hash, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(chain_id, source, scan_type, subject, request_kind)
             DO UPDATE SET cursor_block = excluded.cursor_block,
                 cursor_key = excluded.cursor_key, head_hash = excluded.head_hash,
                 updated_at = excluded.updated_at",
            params![
                chain_id as i64,
                source,
                scan_type,
                subject,
                request_kind,
                cursor_block.map(|v| v as i64),
                Option::<&str>::None,
                head_hash,
                v14::now_string(),
            ],
        )?;
        Ok(())
    }

    /// Cached canonical hash observed at a completed window boundary. Used by
    /// reorg detection to find a common ancestor without asking SQLite to
    /// perform network discovery.
    pub fn canonical_hash_for_block(
        &self,
        chain_id: u64,
        source: &str,
        block_number: u64,
    ) -> anyhow::Result<Option<String>> {
        let conn = self.conn();
        conn.query_row(
            "SELECT canonical_head_hash FROM scan_window
             WHERE chain_id = ?1 AND source = ?2 AND to_block = ?3
               AND canonical_head_hash IS NOT NULL
             ORDER BY updated_at DESC LIMIT 1",
            params![chain_id as i64, source, block_number as i64],
            |row| row.get(0),
        )
        .optional()
        .map_err(anyhow::Error::from)
    }

    /// Completed ranges that are safe to treat as chain coverage. Unlike the
    /// Stage 2 compatibility API, `bounded`/`provider_limited` windows do not
    /// count as exhaustive here.
    pub fn exhaustive_scan_ranges(
        &self,
        chain_id: u64,
        source: &str,
        scan_type: &str,
        subject: &str,
    ) -> anyhow::Result<Vec<(u64, u64)>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT from_block, to_block FROM scan_window
             WHERE chain_id = ?1 AND source = ?2 AND scan_type = ?3
               AND subject = ?4 AND state = 'complete' AND coverage = 'exhaustive'
             ORDER BY from_block, to_block",
        )?;
        let rows = stmt.query_map(
            params![chain_id as i64, source, scan_type, subject],
            |row| Ok((row.get::<_, i64>(0)? as u64, row.get::<_, i64>(1)? as u64)),
        )?;
        let mut merged: Vec<(u64, u64)> = Vec::new();
        for range in rows {
            let (from, to) = range
                .with_context(|| format!("read complete scan window for {source}/{scan_type}"))?;
            if let Some(last) = merged.last_mut() {
                if from <= last.1.saturating_add(1) {
                    last.1 = last.1.max(to);
                    continue;
                }
            }
            merged.push((from, to));
        }
        Ok(merged)
    }
}
