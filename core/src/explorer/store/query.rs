//! Query / stats / report surface for ExplorerStore.
use alloy::primitives::{Address, U256};
use rusqlite::Connection;

use crate::explorer::types::{Confidence, MevKind};
use crate::types::{MevOpportunity, Strategy};

use super::{
    map_mev_op_row, map_report_row, map_stats_row, ExplorerStore, MevOpRow, OpportunityInput,
    PoolSwapRow, RejectCount, ReportOverview, ReportQuality, ReportRow, StatsRow,
};

/// SQL fragment for optional `--kind` / `--confidence` filters on `mev_ops`.
///
/// Takes the enums (not `&str`) so arbitrary strings cannot reach SQL: the
/// SQL spelling is always [`MevKind::as_str`] / [`Confidence::as_str`].
fn report_filter_clause(kind: Option<MevKind>, confidence: Option<Confidence>) -> String {
    let mut s = String::new();
    if let Some(k) = kind {
        s.push_str(&format!("AND kind = '{}' ", k.as_str()));
    }
    if let Some(c) = confidence {
        s.push_str(&format!("AND confidence = '{}' ", c.as_str()));
    }
    // Only verified skims are announced. Candidate/rejected rows remain in
    // `mev_ops` for audit but never enter headline counts or totals.
    s.push_str(
        "AND (kind != 'skim' OR \
         json_extract(details_json, '$.values.evidence_tier') = 'verified') ",
    );
    s
}

/// Leaderboard grouping: the op's sender (`top_senders`).
const GROUP_SENDER: &str = "sender";
/// Leaderboard grouping: competitor bot identity `COALESCE(contract, eoa)`.
const GROUP_COMPETITOR: &str = "competitor";
/// Leaderboard grouping: a pool extracted from `route_json`.
const GROUP_POOL: &str = "pool";

/// Columns read from `mev_ops`, in the exact order [`map_mev_op_row`] consumes
/// them positionally (`r.get(0)` = `id` … `r.get(22)` = `subkind`). This list is
/// NOT derived from `PersistedOp` — keep it and that mapper in lockstep when the
/// schema changes, or every `mev_ops` read silently misaligns its columns.
const MEV_OP_COLUMNS: &str =
    "id, block_number, tx_index, tx_hash, ts, kind, eoa, contract, confidence, canonical_id, profit_token, profit_amount, profit_usd, gas_cost_usd, flashloan_fee_usd, volume_usd, net_profit_usd, route_json, victim_hashes, details_json, detector, created_at, subkind";

/// Loss-gated net-USD aggregate: sums `net_profit_usd` only for ops not flagged
/// `excluded_from_net` (rows flagged at persist keep their row but are dropped
/// from every net sum and `top_ops`).
const NET_USD_AGG: &str =
    "COALESCE(SUM(CASE WHEN excluded_from_net = 0 THEN net_profit_usd ELSE 0 END), 0)";

/// Parse a required string column into `T`, tagging any failure with the column
/// name so schema drift surfaces as `unparseable {field} '{v}'` instead of a
/// bare, contextless parse error.
fn parse_required<T: std::str::FromStr>(field: &str, v: &str) -> anyhow::Result<T>
where
    T::Err: std::fmt::Display,
{
    v.parse::<T>().map_err(|e| {
        anyhow::anyhow!("opportunities table holds unparseable {field} '{v}' (schema drift?): {e}")
    })
}

/// [`parse_required`] for a nullable column: `NULL` becomes `None`, a bad value
/// yields the same tagged error.
fn parse_col<T: std::str::FromStr>(field: &str, raw: Option<&str>) -> anyhow::Result<Option<T>>
where
    T::Err: std::fmt::Display,
{
    raw.map(|v| parse_required(field, v)).transpose()
}

/// Bind + insert one `opportunities` row on any connection or transaction.
fn insert_opportunity_row(conn: &Connection, row: &OpportunityInput<'_>) -> anyhow::Result<()> {
    let OpportunityInput {
        run_id,
        chain,
        block_number,
        tx_index,
        strategy,
        pool_a,
        pool_b,
        token_in,
        token_out,
        input_amount,
        expected_profit,
        gas_cost_wei,
        path,
        timestamp,
        mempool_only,
        confidence,
        sender,
        tx_hash,
        detection_path,
        canonical_id,
        tags_json,
        details_json,
        route_tokens_json,
        savax_route_json,
        quote_expires_at,
        underlying_pools_hash,
        router_version,
        sim_block,
        basefee_wei,
        priority_fee_wei,
        nonce,
        balance_wei,
        allowance_wei,
        risk_flags_json,
        optimal_amount,
        revert_gas_cost_wei,
        funding_source,
        net_profit_wei,
        builder_bid_json,
    } = *row;
    conn.execute(
        "INSERT INTO opportunities
           (run_id, chain, block_number, tx_index, strategy, pool_a, pool_b,
            token_in, token_out, input_amount, expected_profit, gas_cost_wei,
            path, timestamp, mempool_only, confidence, sender, tx_hash,
            detection_path, canonical_id, tags_json, details_json,
            route_tokens_json, savax_route_json, quote_expires_at,
            underlying_pools_hash, router_version, sim_block, basefee_wei,
            priority_fee_wei, nonce, balance_wei, allowance_wei,
            risk_flags_json, optimal_amount, revert_gas_cost_wei,
            funding_source, net_profit_wei, builder_bid_json)
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,?23,?24,
                ?25,?26,?27,?28,?29,?30,?31,?32,?33,?34,?35,?36,?37,?38,?39)",
        rusqlite::params![
            run_id,
            chain,
            block_number as i64,
            tx_index.map(|v| v as i64),
            strategy,
            pool_a.map(|a| format!("{:#x}", a)),
            pool_b.map(|a| format!("{:#x}", a)),
            token_in.map(|a| format!("{:#x}", a)),
            token_out.map(|a| format!("{:#x}", a)),
            input_amount.map(|v| v.to_string()),
            expected_profit.map(|v| v.to_string()),
            gas_cost_wei.map(|v| v.to_string()),
            path,
            timestamp.map(|v| v as i64),
            mempool_only as i64,
            confidence,
            sender.map(|a| format!("{:#x}", a)),
            tx_hash.map(|h| format!("{:#x}", h)),
            detection_path,
            canonical_id,
            tags_json,
            details_json,
            route_tokens_json,
            savax_route_json,
            quote_expires_at.map(|v| v as i64),
            underlying_pools_hash,
            router_version,
            sim_block.map(|v| v as i64),
            basefee_wei.map(|v| v.to_string()),
            priority_fee_wei.map(|v| v.to_string()),
            nonce.map(|v| v as i64),
            balance_wei.map(|v| v.to_string()),
            allowance_wei.map(|v| v.to_string()),
            risk_flags_json,
            optimal_amount.map(|v| v.to_string()),
            revert_gas_cost_wei.map(|v| v.to_string()),
            funding_source,
            net_profit_wei.map(|v| v.to_string()),
            builder_bid_json,
        ],
    )?;
    Ok(())
}

impl ExplorerStore {
    /// Insert one opportunity row from a `ResultsFile` entry.
    pub fn insert_opportunity(&self, row: OpportunityInput<'_>) -> anyhow::Result<()> {
        insert_opportunity_row(&self.conn, &row)
    }
    /// Insert a run's opportunity rows in one transaction.
    ///
    /// Either the whole batch lands or none does, so a mid-run failure cannot
    /// leave a partial results set behind (the per-row autocommit this
    /// replaces could).
    pub fn insert_opportunities(&self, rows: &[OpportunityInput<'_>]) -> anyhow::Result<()> {
        if rows.is_empty() {
            return Ok(());
        }
        let tx = self.conn.unchecked_transaction()?;
        for row in rows {
            insert_opportunity_row(&tx, row)?;
        }
        tx.commit()?;
        Ok(())
    }
    /// Shared leaderboard query: the top `limit` groups of `group_col` by
    /// gross USD inside the window.
    ///
    /// `group_col` is one of [`GROUP_SENDER`] / [`GROUP_COMPETITOR`] /
    /// [`GROUP_POOL`] — a closed set chosen by the public wrappers, so no user
    /// string can reach the SQL. Kind/confidence filters still go through the
    /// domain enums. `GROUP_POOL` is the one grouping that has to mine
    /// `route_json` (`json_each`), which is why the FROM/count/label fragments
    /// differ per grouping while the aggregate, ordering and limit are shared.
    fn top_by(
        &self,
        since: i64,
        group_col: &str,
        limit: usize,
        kind: Option<MevKind>,
        confidence: Option<Confidence>,
    ) -> anyhow::Result<Vec<StatsRow>> {
        let (label, ops, source, grouping_guard) = match group_col {
            GROUP_POOL => (
                "j.value->>'$.pool'",
                "COUNT(DISTINCT m.id)",
                "mev_ops m, json_each(COALESCE(m.route_json, '[]')) j",
                "AND j.value->>'$.pool' IS NOT NULL",
            ),
            GROUP_COMPETITOR => (
                "COALESCE(NULLIF(m.contract, ''), m.eoa)",
                "COUNT(*)",
                "mev_ops m",
                "",
            ),
            // GROUP_SENDER
            _ => ("m.eoa", "COUNT(*)", "mev_ops m", "AND m.eoa IS NOT NULL"),
        };
        // Unqualified `kind`/`confidence` resolve to `mev_ops` in every
        // grouping: `json_each` has no such column.
        let filter = report_filter_clause(kind, confidence);
        let sql = format!(
            "SELECT {label} AS label, {ops} AS ops,
                    COALESCE(SUM(m.profit_usd), 0) AS gross_usd,
                    COALESCE(SUM(CASE WHEN m.excluded_from_net = 0
                                      THEN m.net_profit_usd ELSE 0 END), 0) AS net_usd
             FROM {source}
             WHERE m.ts >= {since} {filter} {grouping_guard}
             GROUP BY label
             ORDER BY gross_usd DESC, label ASC
             LIMIT {limit}"
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map([], map_stats_row)?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }
    /// Sender leaderboard restricted to one kind/confidence (report `--kind`).
    pub fn top_senders_filtered(
        &self,
        since_ts: u64,
        limit: usize,
        kind: Option<MevKind>,
        confidence: Option<Confidence>,
    ) -> anyhow::Result<Vec<StatsRow>> {
        self.top_by(since_ts as i64, GROUP_SENDER, limit, kind, confidence)
    }
    /// Competitor leaderboard: group by bot identity
    /// `COALESCE(contract, eoa)` so EOAs sharing an executor collapse.
    pub fn top_competitors_filtered(
        &self,
        since_ts: u64,
        limit: usize,
        kind: Option<MevKind>,
        confidence: Option<Confidence>,
    ) -> anyhow::Result<Vec<StatsRow>> {
        self.top_by(since_ts as i64, GROUP_COMPETITOR, limit, kind, confidence)
    }
    /// Pool leaderboard restricted to one kind/confidence (report `--kind`).
    pub fn top_pools_filtered(
        &self,
        since_ts: u64,
        limit: usize,
        kind: Option<MevKind>,
        confidence: Option<Confidence>,
    ) -> anyhow::Result<Vec<StatsRow>> {
        // Pools live inside route_json; `top_by` extracts them with json_each.
        self.top_by(since_ts as i64, GROUP_POOL, limit, kind, confidence)
    }
    /// Every op persisted for one tx hash. Test/report drill-down: the CLI has
    /// no per-tx subcommand, and `tests/mev_corpus.rs` is the only caller.
    pub fn ops_for_tx(&self, tx_hash: &str) -> anyhow::Result<Vec<MevOpRow>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {cols} FROM mev_ops WHERE tx_hash = ?1 ORDER BY id",
            cols = MEV_OP_COLUMNS
        ))?;
        let rows = stmt.query_map([tx_hash], map_mev_op_row)?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }
    /// Distinct pools seen in realized swaps: `(pool, amm, token_in, token_out)`.
    ///
    /// Re-scoped for the detector corpus (MEV-VERIFICATION §D): the backtest
    /// detector's pool registry is normally built by live runs, but the repo's
    /// seed block cache holds none, so the corpus re-seeds it from the swap
    /// endpoints the realizer actually saw, then lets `init_from_rpc` hydrate
    /// fee/tick/reserves over RPC before detection.
    pub fn pools_from_swaps(&self) -> anyhow::Result<Vec<PoolSwapRow>> {
        let mut stmt = self.conn.prepare(
            "SELECT DISTINCT pool, amm, token_in, token_out FROM swaps
             WHERE pool IS NOT NULL AND token_in IS NOT NULL AND token_out IS NOT NULL",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, Option<String>>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
            ))
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }
    /// Realized ops in a block window. `limit` caps the read so a caller that
    /// scans a whole database (e.g. `0..=u64::MAX`) cannot pull every row into
    /// RAM at once; `None` is unbounded and only for genuinely full reads.
    pub fn ops_in_range(
        &self,
        from_block: u64,
        to_block: u64,
        kinds: &[MevKind],
        limit: Option<usize>,
    ) -> anyhow::Result<Vec<MevOpRow>> {
        let kind_filter = if kinds.is_empty() {
            String::new()
        } else {
            let list: Vec<String> = kinds.iter().map(|k| format!("'{}'", k.as_str())).collect();
            format!("AND kind IN ({})", list.join(","))
        };
        let sql = format!(
            "SELECT {cols}
             FROM mev_ops
             WHERE block_number BETWEEN {from_block} AND {to_block} {kind_filter}
             ORDER BY block_number, tx_index, id{}",
            if limit.is_some() {
                "\n             LIMIT ?"
            } else {
                ""
            },
            cols = MEV_OP_COLUMNS
        );
        let mut stmt = self.conn.prepare(&sql)?;
        match limit {
            Some(n) => {
                let rows = stmt.query_map(rusqlite::params![n as i64], map_mev_op_row)?;
                Ok(rows.collect::<Result<Vec<_>, _>>()?)
            }
            None => {
                let rows = stmt.query_map([], map_mev_op_row)?;
                Ok(rows.collect::<Result<Vec<_>, _>>()?)
            }
        }
    }

    /// Native USD price at the hour bucket nearest `ts` (native keyed at
    /// `0x…0` / `0x0`). Drives the USD→wei conversion for the detector-vs-
    /// realized verdict when a trace native delta is unavailable.
    ///
    /// `ts` is epoch seconds and is divided down to an hour bucket before
    /// matching, because `prices.hour` stores hour buckets, not seconds. The
    /// exact bucket wins; otherwise only observations at or before it within
    /// 24h are considered. A future quote is never used, so repricing a
    /// historical block cannot borrow a later price.
    pub fn native_price_near(&self, ts: u64) -> anyhow::Result<Option<f64>> {
        let bucket = ts / 3600;
        let mut stmt = self.conn.prepare(
            "SELECT usd FROM prices
             WHERE token IN (
               '0x0000000000000000000000000000000000000000',
               '0x0')
               AND hour <= ?1 AND hour > ?1 - 24
             ORDER BY hour DESC LIMIT 1",
        )?;
        let mut rows = stmt.query([bucket as i64])?;
        Ok(match rows.next()? {
            Some(row) => {
                let usd: f64 = row.get(0)?;
                (usd.is_finite() && usd > 0.0).then_some(usd)
            }
            None => None,
        })
    }

    /// Reconstruct the `MevOpportunity` list recorded for a run id
    /// (SQLite-backed `report`). Rows whose strategy string cannot be parsed
    /// are skipped with a warning. Fields not persisted in the `opportunities`
    /// table (raw/slippage profit variants, JIT tick bounds) come back as
    /// defaults.
    pub fn opportunities_by_run(&self, run_id: &str) -> anyhow::Result<Vec<MevOpportunity>> {
        let mut stmt = self.conn.prepare(
            "SELECT block_number, tx_index, strategy, pool_a, pool_b,
                    token_in, token_out, input_amount, expected_profit, gas_cost_wei,
                    path, timestamp, mempool_only, confidence, sender, tx_hash,
                    detection_path, canonical_id, tags_json, details_json,
                    route_tokens_json, savax_route_json, quote_expires_at,
                    underlying_pools_hash, router_version, sim_block, basefee_wei,
                    priority_fee_wei, nonce, balance_wei, allowance_wei,
                    risk_flags_json, optimal_amount, revert_gas_cost_wei,
                    funding_source, net_profit_wei, builder_bid_json
             FROM opportunities
             WHERE run_id = ?1
             ORDER BY block_number, tx_index, tx_hash, strategy",
        )?;
        let rows = stmt.query_map(rusqlite::params![run_id], |r| {
            Ok((
                r.get::<_, i64>(0)? as u64,
                r.get::<_, Option<i64>>(1)?.map(|v| v as usize),
                r.get::<_, String>(2)?,
                r.get::<_, Option<String>>(3)?,
                r.get::<_, Option<String>>(4)?,
                r.get::<_, Option<String>>(5)?,
                r.get::<_, Option<String>>(6)?,
                r.get::<_, Option<String>>(7)?,
                r.get::<_, Option<String>>(8)?,
                r.get::<_, Option<String>>(9)?,
                r.get::<_, Option<String>>(10)?,
                r.get::<_, Option<i64>>(11)?.map(|v| v as u64),
                r.get::<_, Option<i64>>(12)?.unwrap_or(0) != 0,
                r.get::<_, Option<String>>(13)?,
                r.get::<_, Option<String>>(14)?,
                r.get::<_, Option<String>>(15)?,
                r.get::<_, Option<String>>(16)?,
                r.get::<_, Option<String>>(17)?,
                r.get::<_, Option<String>>(18)?,
                r.get::<_, Option<String>>(19)?,
                r.get::<_, Option<String>>(20)?,
                r.get::<_, Option<String>>(21)?,
                r.get::<_, Option<i64>>(22)?.map(|v| v as u64),
                r.get::<_, Option<String>>(23)?,
                r.get::<_, Option<String>>(24)?,
                r.get::<_, Option<i64>>(25)?.map(|v| v as u64),
                r.get::<_, Option<String>>(26)?,
                r.get::<_, Option<String>>(27)?,
                r.get::<_, Option<i64>>(28)?.map(|v| v as u64),
                r.get::<_, Option<String>>(29)?,
                r.get::<_, Option<String>>(30)?,
                r.get::<_, Option<String>>(31)?,
                r.get::<_, Option<String>>(32)?,
                r.get::<_, Option<String>>(33)?,
                r.get::<_, Option<String>>(34)?,
                r.get::<_, Option<String>>(35)?,
                r.get::<_, Option<String>>(36)?,
            ))
        })?;
        let parse_addr = |s: &Option<String>| -> anyhow::Result<Address> {
            match s {
                Some(v) => parse_required("address", v),
                None => Ok(Address::ZERO),
            }
        };
        let mut out = Vec::new();
        for row in rows {
            let (
                block_number,
                tx_index,
                strategy_str,
                pool_a,
                pool_b,
                token_in,
                token_out,
                input_amount,
                expected_profit,
                gas_cost_wei,
                path,
                timestamp,
                mempool_only,
                confidence,
                sender,
                tx_hash,
                detection_path,
                canonical_id,
                tags_json,
                details_json,
                route_tokens_json,
                savax_route_json,
                quote_expires_at,
                underlying_pools_hash,
                router_version,
                sim_block,
                basefee_wei,
                priority_fee_wei,
                nonce,
                balance_wei,
                allowance_wei,
                risk_flags_json,
                optimal_amount,
                revert_gas_cost_wei,
                funding_source,
                net_profit_wei,
                builder_bid_json,
            ) = row?;
            let strategy = match strategy_str.parse::<Strategy>() {
                Ok(s) => s,
                Err(_) => {
                    tracing::warn!(
                        "opportunities_by_run: skipping row with unknown strategy '{strategy_str}'"
                    );
                    continue;
                }
            };
            out.push(MevOpportunity {
                canonical_id,
                block_number,
                tx_index: tx_index.unwrap_or(0),
                strategy,
                pool_a: parse_addr(&pool_a)?,
                pool_b: parse_addr(&pool_b)?,
                pool_keys: None,
                token_in: parse_addr(&token_in)?,
                token_out: parse_addr(&token_out)?,
                input_amount: match &input_amount {
                    Some(v) => parse_required("input_amount", v)?,
                    None => U256::ZERO,
                },
                expected_profit: match &expected_profit {
                    Some(v) => parse_required("expected_profit", v)?,
                    None => U256::ZERO,
                },
                raw_profit: None,
                profit_slippage_p1: None,
                profit_slippage_m1: None,
                profit_slippage_p2: None,
                profit_slippage_m2: None,
                gas_cost_wei: match &gas_cost_wei {
                    Some(v) => parse_required("gas_cost_wei", v)?,
                    None => 0,
                },
                timestamp: timestamp.unwrap_or(0),
                path: match &path {
                    Some(p) => {
                        if p.is_empty() {
                            None
                        } else {
                            let parsed: anyhow::Result<Vec<Address>> = p
                                .split(',')
                                .map(|a| parse_required("path address", a))
                                .collect();
                            Some(parsed?).filter(|v| !v.is_empty())
                        }
                    }
                    None => None,
                },
                tick_lower: None,
                tick_upper: None,
                liquidity_amount: None,
                victim_tx_index: None,
                backrun_tx_index: None,
                mempool_only,
                confidence: confidence.as_deref().and_then(|v| v.parse().ok()),
                sender: parse_col("sender", sender.as_deref())?,
                tx_hash: parse_col("tx_hash", tx_hash.as_deref())?,
                detection_path: detection_path
                    .as_deref()
                    .and_then(|v| v.parse::<crate::types::DetectionPath>().ok()),
                tags: tags_json
                    .as_deref()
                    .and_then(|v| serde_json::from_str(v).ok())
                    .unwrap_or_default(),
                route_tokens: route_tokens_json
                    .as_deref()
                    .and_then(|v| serde_json::from_str(v).ok()),
                savax_route: savax_route_json
                    .as_deref()
                    .and_then(|v| serde_json::from_str(v).ok()),
                details: details_json
                    .as_deref()
                    .and_then(|v| serde_json::from_str(v).ok()),
                quote_expires_at,
                underlying_pools_hash: underlying_pools_hash
                    .as_deref()
                    .and_then(|v| v.parse().ok()),
                router_version,
                sim_block,
                basefee_wei: parse_col("basefee_wei", basefee_wei.as_deref())?,
                priority_fee_wei: parse_col("priority_fee_wei", priority_fee_wei.as_deref())?,
                nonce,
                balance_wei: parse_col("balance_wei", balance_wei.as_deref())?,
                allowance_wei: parse_col("allowance_wei", allowance_wei.as_deref())?,
                risk_flags: risk_flags_json
                    .as_deref()
                    .and_then(|v| serde_json::from_str(v).ok())
                    .unwrap_or_default(),
                optimal_amount: parse_col("optimal_amount", optimal_amount.as_deref())?,
                revert_gas_cost_wei: parse_col(
                    "revert_gas_cost_wei",
                    revert_gas_cost_wei.as_deref(),
                )?,
                funding_source,
                net_profit_wei: parse_col("net_profit_wei", net_profit_wei.as_deref())?,
                builder_bid: builder_bid_json
                    .as_deref()
                    .and_then(|v| serde_json::from_str(v).ok()),
            });
        }
        Ok(out)
    }
    /// Count of ops by kind since a timestamp (quick overview).
    pub fn op_count_since(&self, since_ts: u64) -> anyhow::Result<u64> {
        let n: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM mev_ops WHERE ts >= ?1
             AND (kind != 'skim' OR
                  json_extract(details_json, '$.values.evidence_tier') = 'verified')",
            [since_ts as i64],
            |r| r.get(0),
        )?;
        Ok(n as u64)
    }
    /// Window-wide revenue aggregates (bare `explorer` overview).
    pub fn report_window_overview(
        &self,
        since_ts: u64,
        kind: Option<MevKind>,
        confidence: Option<Confidence>,
    ) -> anyhow::Result<ReportOverview> {
        let filter = report_filter_clause(kind, confidence);
        // Pricing-quality counts read the columns promoted in V10. `SUM` skips
        // NULL, so `gross` already counts only priced ops (unpriced rows carry
        // NULL `profit_usd`).
        let sql = format!(
            "SELECT COUNT(*),
                    COALESCE(SUM(volume_usd), 0),
                    COALESCE(SUM(profit_usd), 0),
                    COALESCE(SUM(gas_cost_usd), 0),
                    COALESCE(SUM(flashloan_fee_usd), 0),
                    {net},
                    COALESCE(MAX(profit_usd), 0),
                    COUNT(DISTINCT eoa),
                    COUNT(DISTINCT COALESCE(NULLIF(contract, ''), eoa)),
                    COALESCE(SUM(CASE WHEN profit_usd IS NOT NULL THEN 1 ELSE 0 END), 0),
                    COALESCE(SUM(CASE WHEN profit_usd IS NULL THEN 1 ELSE 0 END), 0),
                    COALESCE(SUM(CASE WHEN confidence = 'exact' THEN 1 ELSE 0 END), 0),
                    COALESCE(SUM(CASE WHEN confidence = 'inferred' THEN 1 ELSE 0 END), 0),
                    COALESCE(SUM(CASE WHEN confidence = 'exact'
                                          AND excluded_from_net = 0
                                      THEN net_profit_usd ELSE 0 END), 0),
                    COALESCE(SUM(CASE WHEN confidence = 'inferred'
                                          AND excluded_from_net = 0
                                      THEN net_profit_usd ELSE 0 END), 0),
                    COALESCE(SUM(usd_approximate), 0),
                    COALESCE(SUM(native_unpriced), 0),
                    COALESCE(SUM(multi_asset_pricing), 0),
                    COALESCE(SUM(pricing_clamped), 0),
                    COALESCE(SUM(flash_fee_unpriced), 0),
                    COALESCE(SUM(CASE WHEN excluded_from_net = 1 THEN 1 ELSE 0 END), 0)
             FROM mev_ops WHERE ts >= {since_ts} {filter}",
            net = NET_USD_AGG
        );
        let row = self.conn.query_row(&sql, [], |r| {
            let ops = r.get::<_, i64>(0)?;
            let ops_priced = r.get::<_, i64>(9).unwrap_or(0);
            Ok(ReportOverview {
                ops,
                volume_usd: r.get(1)?,
                gross_usd: r.get(2)?,
                gas_usd: r.get(3)?,
                flash_fee_usd: r.get(4)?,
                net_usd: r.get(5)?,
                highest_single_usd: r.get(6)?,
                searchers: r.get::<_, i64>(7)?,
                competitors: r.get::<_, i64>(8)?,
                quality: ReportQuality {
                    ops_priced,
                    ops_unpriced: r.get::<_, i64>(10).unwrap_or(0),
                    ops_exact: r.get::<_, i64>(11).unwrap_or(0),
                    ops_inferred: r.get::<_, i64>(12).unwrap_or(0),
                    net_usd_exact: r.get(13).unwrap_or(0.0),
                    net_usd_inferred: r.get(14).unwrap_or(0.0),
                    ops_approx: r.get::<_, i64>(15).unwrap_or(0),
                    gross_usd_priced_only: r.get(2)?,
                    pricing_coverage_pct: if ops == 0 {
                        100.0
                    } else {
                        (ops_priced as f64 / ops as f64) * 100.0
                    },
                    ops_native_unpriced: r.get::<_, i64>(16).unwrap_or(0),
                    ops_multi_asset: r.get::<_, i64>(17).unwrap_or(0),
                    ops_pricing_clamped: r.get::<_, i64>(18).unwrap_or(0),
                    ops_flash_fee_unpriced: r.get::<_, i64>(19).unwrap_or(0),
                    ops_excluded_from_net: r.get::<_, i64>(20).unwrap_or(0),
                },
            })
        })?;
        Ok(row)
    }
    /// `explorer_classify` reject counts by reason inside a window.
    ///
    /// Window membership uses the block's indexed ts when the block row
    /// exists, falling back to the reject row's `created_at` (approximate for
    /// backfilled blocks whose block row is missing).
    pub fn report_classify_rejects(&self, since_ts: u64) -> anyhow::Result<Vec<RejectCount>> {
        let mut stmt = self.conn.prepare(
            "SELECT r.reject_reason, COUNT(*)
             FROM rejected_candidates r
             LEFT JOIN blocks b ON b.block_number = r.block_number
             WHERE r.strategy = 'explorer_classify'
               AND COALESCE(b.ts, r.created_at) >= ?1
             GROUP BY r.reject_reason
             ORDER BY COUNT(*) DESC, r.reject_reason",
        )?;
        let rows = stmt
            .query_map([since_ts as i64], |r| {
                Ok(RejectCount {
                    reason: r.get(0)?,
                    count: r.get(1)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }
    /// Per-kind revenue rows in a window (bare `explorer` kinds table).
    pub fn report_by_kind(
        &self,
        since_ts: u64,
        kind: Option<MevKind>,
        confidence: Option<Confidence>,
    ) -> anyhow::Result<Vec<ReportRow>> {
        let filter = report_filter_clause(kind, confidence);
        let sql = format!(
            "SELECT kind AS label, COUNT(*) AS ops,
                    COALESCE(SUM(volume_usd), 0),
                    COALESCE(SUM(profit_usd), 0) AS gross,
                    COALESCE(SUM(gas_cost_usd), 0),
                    COALESCE(SUM(flashloan_fee_usd), 0),
                    {net}
             FROM mev_ops
             WHERE ts >= {since_ts} {filter}
             GROUP BY kind
             ORDER BY gross DESC, label ASC",
            net = NET_USD_AGG
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map([], map_report_row)?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }
    /// Daily revenue series in a window (bare `explorer` trend).
    pub fn report_daily(
        &self,
        since_ts: u64,
        kind: Option<MevKind>,
        confidence: Option<Confidence>,
    ) -> anyhow::Result<Vec<ReportRow>> {
        let filter = report_filter_clause(kind, confidence);
        let sql = format!(
            "SELECT date(ts, 'unixepoch') AS label, COUNT(*),
                    COALESCE(SUM(volume_usd), 0),
                    COALESCE(SUM(profit_usd), 0),
                    COALESCE(SUM(gas_cost_usd), 0),
                    COALESCE(SUM(flashloan_fee_usd), 0),
                    {net}
             FROM mev_ops
             WHERE ts >= {since_ts} {filter}
             GROUP BY label
             ORDER BY label DESC",
            net = NET_USD_AGG
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map([], map_report_row)?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }
    /// Highest net-value ops in a window (drill-down detail list), by
    /// `net_profit_usd` descending.
    pub fn top_ops(
        &self,
        since_ts: u64,
        limit: usize,
        kind: Option<MevKind>,
        confidence: Option<Confidence>,
    ) -> anyhow::Result<Vec<MevOpRow>> {
        let filter = report_filter_clause(kind, confidence);
        let sql = format!(
            "SELECT {cols}
             FROM mev_ops
             WHERE ts >= {since_ts} {filter} AND excluded_from_net = 0
             ORDER BY COALESCE(net_profit_usd, 0) DESC, id DESC
             LIMIT {limit}",
            cols = MEV_OP_COLUMNS
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map([], map_mev_op_row)?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }
    /// Blocks indexed whose timestamp falls in the window (coverage). Each
    /// classified block persists a `blocks` row, so this counts indexed blocks
    /// even when they carried no realized ops.
    pub fn blocks_in_window(&self, since_ts: u64) -> anyhow::Result<i64> {
        let n: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM blocks WHERE ts >= ?1",
            [since_ts as i64],
            |r| r.get(0),
        )?;
        Ok(n)
    }
}

#[cfg(test)]
mod filter_tests {
    use super::*;
    use crate::explorer::types::{Confidence, MevKind};

    #[test]
    fn filter_clause_takes_enums_not_strings() {
        let s = report_filter_clause(Some(MevKind::Liquidation), Some(Confidence::Exact));
        assert!(s.contains("kind = 'liquidation'"));
        assert!(s.contains("confidence = 'exact'"));
        assert!(s.contains("evidence_tier") && s.contains("'verified'"));
    }

    #[test]
    fn opportunities_by_run_round_trips_and_rejects_drift() {
        use alloy::primitives::address;
        let store = ExplorerStore::open_in_memory().unwrap();
        let pool = address!("1111111111111111111111111111111111111111");
        store
            .insert_opportunity(OpportunityInput {
                run_id: "run-1",
                chain: "test",
                // A strategy that actually parses — an unknown one is skipped
                // before the address columns are read, which would mask drift.
                strategy: "two_hop_arb",
                block_number: 7,
                tx_index: Some(0),
                pool_a: Some(pool),
                pool_b: None,
                token_in: None,
                token_out: None,
                input_amount: None,
                expected_profit: None,
                gas_cost_wei: None,
                path: None,
                timestamp: None,
                mempool_only: false,
                confidence: None,
                sender: None,
                tx_hash: None,
                detection_path: None,
                canonical_id: None,
                tags_json: Some("[\"long_tail\",\"flash_arb\"]"),
                details_json: Some("{\"gmx_signal_tx\":3}"),
                route_tokens_json: Some(
                    "[\"0x1111111111111111111111111111111111111111\",\"0x2222222222222222222222222222222222222222\"]",
                ),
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
            })
            .unwrap();

        // Round-trip: the stored hex address parses back to the same value.
        let read = store.opportunities_by_run("run-1").unwrap();
        assert_eq!(read.len(), 1, "a parseable strategy must not be skipped");
        assert_eq!(read[0].pool_a, pool);
        assert_eq!(read[0].block_number, 7);
        assert_eq!(read[0].tags, vec!["long_tail", "flash_arb"]);
        assert_eq!(
            read[0]
                .details
                .as_ref()
                .and_then(|d| d.get("gmx_signal_tx")),
            Some(&serde_json::json!(3))
        );
        assert_eq!(read[0].route_tokens.as_ref().map(Vec::len), Some(2));

        // Schema drift: a non-address string persisted in `pool_a` surfaces the
        // tagged parse error, not a bare alloy ParseError.
        store
            .conn
            .execute("UPDATE opportunities SET pool_a = ?1", ["not-an-address"])
            .unwrap();
        let err = store.opportunities_by_run("run-1").unwrap_err();
        assert!(
            err.to_string().starts_with(
                "opportunities table holds unparseable address 'not-an-address' (schema drift?)"
            ),
            "unexpected drift error: {err}"
        );
    }
}
