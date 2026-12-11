//! Paper session / fill persistence on the explorer SQLite database.
use crate::explorer::store::ExplorerStore;
use crate::paper::types::{
    BacktestMetrics, LedgerResult, PaperFill, PaperMode, PaperOrder, PaperOrderState, PaperSession,
    PaperSessionContext, SimMode, SizingEvidence,
};
use crate::utils::epoch_secs;

/// `paper_orders` DDL. Shared with the V20 migration so a fresh database and a
/// migrated one converge on exactly the same table.
///
/// `state` stores the label (it is indexed and readable in SQL); `state_json`
/// stores the enum payload (`net_wei`, `wallet_after`, `ancestor`, …). The two
/// are always written together.
pub(crate) const PAPER_ORDERS_DDL: &str = "
    CREATE TABLE IF NOT EXISTS paper_orders(
      order_id TEXT PRIMARY KEY,
      session_id TEXT NOT NULL,
      block_number INTEGER NOT NULL,
      parent_hash TEXT NOT NULL,
      canonical_id TEXT,
      strategy TEXT NOT NULL,
      state TEXT NOT NULL,
      state_json TEXT NOT NULL,
      reject_reason TEXT,
      planned_net_wei TEXT NOT NULL,
      borrowed_wei TEXT NOT NULL,
      sizing TEXT NOT NULL,
      updated_at INTEGER NOT NULL,
      FOREIGN KEY(session_id) REFERENCES paper_sessions(session_id)
    );
    CREATE INDEX IF NOT EXISTS paper_orders_session
      ON paper_orders(session_id, block_number);
    CREATE INDEX IF NOT EXISTS paper_orders_state
      ON paper_orders(session_id, state);
    CREATE INDEX IF NOT EXISTS paper_orders_open
      ON paper_orders(session_id) WHERE state IN ('planned','simulated','accepted');
";

impl ExplorerStore {
    /// Ensure paper tables exist (idempotent; also called from initialize).
    pub fn ensure_paper_tables(&self) -> anyhow::Result<()> {
        self.connection().execute_batch(
            "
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
              log_only_blocks INTEGER,
              exec_mode TEXT,
              exec_ok INTEGER,
              exec_revert INTEGER,
              revert_gas_wei TEXT,
              exec_loss_wei TEXT,
              setup_gas_wei TEXT,
              funding_fee_wei TEXT,
              basefee_wei TEXT,
              priority_fee_wei TEXT,
              sim_block INTEGER,
              native_usd REAL,
              manipulation_risk INTEGER NOT NULL DEFAULT 0,
              quote_drift_failure_rate REAL,
              quote_expiry_failure_rate REAL,
              same_block_competition_loss_rate REAL,
              funding_fee_share_of_gas REAL,
              revert_gas_share REAL,
              quote_gate_attempts INTEGER,
              quote_drift_fails INTEGER,
              quote_expiry_fails INTEGER,
              gas_basis_wei TEXT,
              competition_loss_wei TEXT,
              phase TEXT,
              capital TEXT,
              sizing_summary TEXT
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
              state_drift INTEGER NOT NULL DEFAULT 0,
              exec_mode TEXT,
              exec_status TEXT,
              exec_gas_used INTEGER,
              exec_net_wei TEXT,
              tx_hash TEXT,
              tags_json TEXT,
              funding_fee_wei TEXT,
              funding_source TEXT,
              sim_block INTEGER,
              basefee_wei TEXT,
              priority_fee_wei TEXT,
              revert_gas_cost_wei TEXT,
              net_profit_wei TEXT,
              quote_expires_at INTEGER,
              bid_wei TEXT NOT NULL DEFAULT '0',
              order_id TEXT,
              sizing TEXT,
              FOREIGN KEY(session_id) REFERENCES paper_sessions(session_id)
            );
            CREATE INDEX IF NOT EXISTS paper_fills_session
              ON paper_fills(session_id, block_number);
            ",
        )?;
        self.connection().execute_batch(PAPER_ORDERS_DDL)?;
        Ok(())
    }

    /// Persist a completed paper session + its fills.
    pub fn insert_paper_session(
        &self,
        session_id: &str,
        chain: &str,
        mode: PaperMode,
        linked_run_id: Option<&str>,
        ledger: &LedgerResult,
        metrics: &BacktestMetrics,
    ) -> anyhow::Result<()> {
        self.insert_paper_session_ctx(
            session_id,
            chain,
            mode,
            linked_run_id,
            ledger,
            metrics,
            &PaperSessionContext::default(),
        )
    }

    /// Persist a session together with its boot-time operational context.
    #[allow(clippy::too_many_arguments)]
    pub fn insert_paper_session_ctx(
        &self,
        session_id: &str,
        chain: &str,
        mode: PaperMode,
        linked_run_id: Option<&str>,
        ledger: &LedgerResult,
        metrics: &BacktestMetrics,
        context: &PaperSessionContext,
    ) -> anyhow::Result<()> {
        self.ensure_paper_tables()?;
        let start = ledger.start_block.unwrap_or(0);
        let end = ledger.end_block.unwrap_or(start);
        let created = epoch_secs();
        self.connection().execute(
            "INSERT INTO paper_sessions(
               session_id, chain, mode, linked_run_id, start_block, end_block,
               starting_gas_wei, ending_gas_wei, reserve_wei, fills, skipped,
               net_profit_wei, max_drawdown_wei, created_at,
               sim_mode, replay_blocks, log_only_blocks,
               exec_mode, exec_ok, exec_revert,
               revert_gas_wei, exec_loss_wei, setup_gas_wei,
               funding_fee_wei, basefee_wei, priority_fee_wei,
               sim_block, native_usd, manipulation_risk,
               quote_drift_failure_rate, quote_expiry_failure_rate,
               same_block_competition_loss_rate, funding_fee_share_of_gas,
               revert_gas_share, quote_gate_attempts, quote_drift_fails,
               quote_expiry_fails, gas_basis_wei, competition_loss_wei,
               phase, capital, sizing_summary
             ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,?23,
                       ?24,?25,?26,?27,?28,?29,?30,?31,?32,?33,?34,?35,?36,?37,?38,?39,?40,?41,?42)",
            rusqlite::params![
                session_id,
                chain,
                mode.as_str(),
                linked_run_id,
                start as i64,
                end as i64,
                ledger.starting_gas_wei.to_string(),
                ledger.ending_gas_wei.to_string(),
                ledger.reserve_wei.to_string(),
                ledger.fills.len() as i64,
                ledger.skips.len() as i64,
                ledger.net_profit_wei.to_string(),
                ledger.max_drawdown_wei.to_string(),
                created as i64,
                ledger.sim_mode.as_str(),
                ledger.replay_blocks as i64,
                ledger.log_only_blocks as i64,
                ledger.exec_mode.as_str(),
                ledger.exec_ok as i64,
                ledger.exec_revert as i64,
                ledger.revert_gas_wei.to_string(),
                ledger.exec_loss_wei.to_string(),
                ledger.setup_gas_wei.to_string(),
                ledger.funding_fee_wei.to_string(),
                ledger.basefee_wei.map(|v| v.to_string()),
                ledger.priority_fee_wei.map(|v| v.to_string()),
                ledger.sim_block.map(|v| v as i64),
                ledger.native_usd,
                ledger.manipulation_risk as i64,
                metrics.quote_drift_failure_rate,
                metrics.quote_expiry_failure_rate,
                metrics.same_block_competition_loss_rate,
                metrics.funding_fee_share_of_gas,
                metrics.revert_gas_share,
                metrics.quote_gate_attempts as i64,
                metrics.quote_drift_fails as i64,
                metrics.quote_expiry_fails as i64,
                metrics.gas_basis_wei.to_string(),
                metrics.competition_loss_wei.to_string(),
                context.phase.as_deref(),
                context.capital.as_deref(),
                sizing_summary(&ledger.fills),
            ],
        )?;
        for f in &ledger.fills {
            self.insert_paper_fill(session_id, f)?;
        }
        Ok(())
    }

    fn insert_paper_fill(&self, session_id: &str, f: &PaperFill) -> anyhow::Result<()> {
        let pools_json = serde_json::to_string(
            &f.pools
                .iter()
                .map(|a| format!("{a:#x}"))
                .collect::<Vec<_>>(),
        )?;
        self.connection().execute(
            "INSERT INTO paper_fills(
               session_id, block_number, tx_index, canonical_id, strategy,
               gross_wei, gas_wei, net_wei, wallet_before, wallet_after,
               pools_json, mempool_only,
               sim_mode, sim_gross_wei, sim_net_wei, borrowed_wei, repay_ok, state_drift,
               exec_mode, exec_status, exec_gas_used, exec_net_wei, tx_hash, tags_json,
               bid_wei, order_id, sizing
             ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,?23,?24,?25,?26,?27)",
            rusqlite::params![
                session_id,
                f.block_number as i64,
                f.tx_index.map(|v| v as i64),
                f.canonical_id,
                f.strategy,
                f.gross_wei.to_string(),
                f.gas_wei.to_string(),
                f.net_wei.to_string(),
                f.wallet_before.to_string(),
                f.wallet_after.to_string(),
                pools_json,
                if f.mempool_only { 1i64 } else { 0i64 },
                f.sim_mode.as_str(),
                f.sim_gross_wei.to_string(),
                f.sim_net_wei.to_string(),
                f.borrowed_wei.to_string(),
                if f.repay_ok { 1i64 } else { 0i64 },
                if f.state_drift { 1i64 } else { 0i64 },
                f.exec_mode.as_deref(),
                f.exec_status.as_deref(),
                f.exec_gas_used.map(|v| v as i64),
                f.exec_net_wei.map(|v| v.to_string()),
                f.tx_hash.as_deref(),
                if f.tags.is_empty() {
                    None
                } else {
                    serde_json::to_string(&f.tags).ok()
                },
                f.bid_wei.to_string(),
                f.order_id.as_deref(),
                f.sizing.db_label(),
            ],
        )?;
        Ok(())
    }

    /// Load a paper session by id.
    pub fn paper_session(&self, session_id: &str) -> anyhow::Result<Option<PaperSession>> {
        self.ensure_paper_tables()?;
        let mut stmt = self.connection().prepare(
            "SELECT session_id, chain, mode, linked_run_id, start_block, end_block,
                    starting_gas_wei, ending_gas_wei, reserve_wei, fills, skipped,
                    net_profit_wei, max_drawdown_wei, created_at,
                    sim_mode, replay_blocks, log_only_blocks,
                    exec_mode, exec_ok, exec_revert,
                    revert_gas_wei, exec_loss_wei, setup_gas_wei,
                    funding_fee_wei, basefee_wei, priority_fee_wei,
                    sim_block, native_usd, manipulation_risk,
                    quote_drift_failure_rate, quote_expiry_failure_rate,
                    same_block_competition_loss_rate, funding_fee_share_of_gas,
                    revert_gas_share, quote_gate_attempts, quote_drift_fails,
                    quote_expiry_fails, gas_basis_wei, competition_loss_wei,
                    phase, capital, sizing_summary
             FROM paper_sessions WHERE session_id = ?1",
        )?;
        let mut rows = stmt.query(rusqlite::params![session_id])?;
        if let Some(r) = rows.next()? {
            Ok(Some(row_to_session(r)?))
        } else {
            Ok(None)
        }
    }

    /// Most recent session linked to `run_id`.
    ///
    /// `live` writes its ledger session once at session end with a stable
    /// `run_id`, so this is the lookup `report` uses to attach P&L to a run.
    pub fn paper_session_for_run(&self, run_id: &str) -> anyhow::Result<Option<PaperSession>> {
        self.ensure_paper_tables()?;
        let conn = self.connection();
        let mut stmt = conn.prepare(
            "SELECT session_id, chain, mode, linked_run_id, start_block, end_block,
                    starting_gas_wei, ending_gas_wei, reserve_wei, fills, skipped,
                    net_profit_wei, max_drawdown_wei, created_at,
                    sim_mode, replay_blocks, log_only_blocks,
                    exec_mode, exec_ok, exec_revert,
                    revert_gas_wei, exec_loss_wei, setup_gas_wei,
                    funding_fee_wei, basefee_wei, priority_fee_wei,
                    sim_block, native_usd, manipulation_risk,
                    quote_drift_failure_rate, quote_expiry_failure_rate,
                    same_block_competition_loss_rate, funding_fee_share_of_gas,
                    revert_gas_share, quote_gate_attempts, quote_drift_fails,
                    quote_expiry_fails, gas_basis_wei, competition_loss_wei,
                    phase, capital, sizing_summary
             FROM paper_sessions
             WHERE linked_run_id = ?1
             ORDER BY created_at DESC
             LIMIT 1",
        )?;
        let mut rows = stmt.query(rusqlite::params![run_id])?;
        if let Some(r) = rows.next()? {
            Ok(Some(row_to_session(r)?))
        } else {
            Ok(None)
        }
    }

    /// List paper sessions, newest first. `since_ts == 0` means all.
    pub fn list_paper_sessions(
        &self,
        since_ts: u64,
        limit: usize,
    ) -> anyhow::Result<Vec<PaperSession>> {
        self.ensure_paper_tables()?;
        let mut stmt = self.connection().prepare(
            "SELECT session_id, chain, mode, linked_run_id, start_block, end_block,
                    starting_gas_wei, ending_gas_wei, reserve_wei, fills, skipped,
                    net_profit_wei, max_drawdown_wei, created_at,
                    sim_mode, replay_blocks, log_only_blocks,
                    exec_mode, exec_ok, exec_revert,
                    revert_gas_wei, exec_loss_wei, setup_gas_wei,
                    funding_fee_wei, basefee_wei, priority_fee_wei,
                    sim_block, native_usd, manipulation_risk,
                    quote_drift_failure_rate, quote_expiry_failure_rate,
                    same_block_competition_loss_rate, funding_fee_share_of_gas,
                    revert_gas_share, quote_gate_attempts, quote_drift_fails,
                    quote_expiry_fails, gas_basis_wei, competition_loss_wei,
                    phase, capital, sizing_summary
             FROM paper_sessions
             WHERE created_at >= ?1
             ORDER BY created_at DESC
             LIMIT ?2",
        )?;
        let rows = stmt.query_map(rusqlite::params![since_ts as i64, limit as i64], |r| {
            row_to_session(r)
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    /// Fills for a session, ordered by block then tx.
    pub fn paper_fills(&self, session_id: &str) -> anyhow::Result<Vec<PaperFill>> {
        self.ensure_paper_tables()?;
        let mut stmt = self.connection().prepare(
            "SELECT block_number, tx_index, canonical_id, strategy,
                    gross_wei, gas_wei, net_wei, wallet_before, wallet_after,
                    pools_json, mempool_only,
                    sim_mode, sim_gross_wei, sim_net_wei, borrowed_wei, repay_ok, state_drift,
                    exec_mode, exec_status, exec_gas_used, exec_net_wei, tx_hash, tags_json,
                    bid_wei, order_id, sizing
             FROM paper_fills
             WHERE session_id = ?1
             ORDER BY block_number, tx_index",
        )?;
        let rows = stmt.query_map(rusqlite::params![session_id], |r| {
            let pools_json: Option<String> = r.get(9)?;
            let pools: Vec<alloy::primitives::Address> = match pools_json.as_deref() {
                Some(s) => serde_json::from_str::<Vec<String>>(s)
                    .unwrap_or_default()
                    .into_iter()
                    .filter_map(|a| a.parse().ok())
                    .collect(),
                None => Vec::new(),
            };
            let net_s: String = r.get(6)?;
            let net_wei: i128 = net_s.parse().unwrap_or(0);
            let gross_wei: u128 = r.get::<_, String>(4)?.parse().unwrap_or(0);
            let sim_mode = r
                .get::<_, Option<String>>(11)?
                .as_deref()
                .and_then(SimMode::parse)
                .unwrap_or(SimMode::Assumed);
            let sim_gross_wei: u128 = r
                .get::<_, Option<String>>(12)?
                .and_then(|s| s.parse().ok())
                .unwrap_or(gross_wei);
            let sim_net_wei: i128 = r
                .get::<_, Option<String>>(13)?
                .and_then(|s| s.parse().ok())
                .unwrap_or(net_wei);
            let borrowed_wei: u128 = r
                .get::<_, Option<String>>(14)?
                .and_then(|s| s.parse().ok())
                .unwrap_or(0);
            let repay_ok = r.get::<_, Option<i64>>(15)?.unwrap_or(1) != 0;
            let state_drift = r.get::<_, Option<i64>>(16)?.unwrap_or(0) != 0;
            let canonical_id: Option<String> = r.get(2)?;
            let strategy: String = r.get(3)?;
            let block_number = r.get::<_, i64>(0)? as u64;
            let tx_index = r.get::<_, Option<i64>>(1)?.map(|v| v as usize);
            let stored_order_id: Option<String> = r.get(24)?;
            let order_id = stored_order_id.or_else(|| {
                canonical_id
                    .as_ref()
                    .map(|cid| format!("{cid}|{block_number}|{}", tx_index.unwrap_or(0)))
            });
            let sizing = r
                .get::<_, Option<String>>(25)?
                .as_deref()
                .and_then(SizingEvidence::parse)
                .unwrap_or(SizingEvidence::DetectorQuote);
            let bid_wei = r
                .get::<_, Option<String>>(23)?
                .and_then(|s| s.parse().ok())
                .unwrap_or(0);
            Ok(PaperFill {
                block_number,
                tx_index,
                canonical_id,
                strategy,
                order_id,
                sizing,
                gross_wei,
                gas_wei: r.get::<_, String>(5)?.parse().unwrap_or(0),
                net_wei,
                bid_wei,
                wallet_before: r.get::<_, String>(7)?.parse().unwrap_or(0),
                wallet_after: r.get::<_, String>(8)?.parse().unwrap_or(0),
                pools,
                mempool_only: r.get::<_, i64>(10)? != 0,
                sim_mode,
                sim_gross_wei,
                sim_net_wei,
                borrowed_wei,
                repay_ok,
                state_drift,
                exec_mode: r.get(17)?,
                exec_status: r.get(18)?,
                exec_gas_used: r.get::<_, Option<i64>>(19)?.map(|v| v as u64),
                exec_net_wei: r.get::<_, Option<String>>(20)?.and_then(|s| s.parse().ok()),
                tx_hash: r.get(21)?,
                tags: r
                    .get::<_, Option<String>>(22)?
                    .as_deref()
                    .and_then(|s| serde_json::from_str(s).ok())
                    .unwrap_or_default(),
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    /// Insert or advance a paper order. The caller owns the state machine
    /// (`PaperOrder::transition`); this is a plain, idempotent by-id upsert.
    pub fn upsert_paper_order(&self, order: &PaperOrder) -> anyhow::Result<()> {
        self.ensure_paper_tables()?;
        let state_json = serde_json::to_string(&order.state)?;
        let reject_reason = match order.state {
            PaperOrderState::Dropped(r) => Some(r.as_str()),
            _ => None,
        };
        self.connection().execute(
            "INSERT INTO paper_orders(
               order_id, session_id, block_number, parent_hash, canonical_id, strategy,
               state, state_json, reject_reason, planned_net_wei, borrowed_wei, sizing, updated_at
             ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13)
             ON CONFLICT(order_id) DO UPDATE SET
               state = excluded.state,
               state_json = excluded.state_json,
               reject_reason = excluded.reject_reason,
               planned_net_wei = excluded.planned_net_wei,
               borrowed_wei = excluded.borrowed_wei,
               sizing = excluded.sizing,
               updated_at = excluded.updated_at",
            rusqlite::params![
                order.order_id,
                order.session_id,
                order.block_number as i64,
                format!("{:#x}", order.parent_hash),
                order.canonical_id,
                order.strategy,
                order.state.label(),
                state_json,
                reject_reason,
                order.planned_net_wei.to_string(),
                order.borrowed_wei.to_string(),
                order.sizing.db_label(),
                order.updated_at as i64,
            ],
        )?;
        Ok(())
    }

    /// Orders for a session, in block order.
    pub fn paper_orders(&self, session_id: &str) -> anyhow::Result<Vec<PaperOrder>> {
        self.ensure_paper_tables()?;
        let mut stmt = self.connection().prepare(
            "SELECT order_id, session_id, block_number, parent_hash, canonical_id, strategy,
                    state, state_json, planned_net_wei, borrowed_wei, sizing, updated_at
             FROM paper_orders
             WHERE session_id = ?1
             ORDER BY block_number, order_id",
        )?;
        let rows = stmt.query_map(rusqlite::params![session_id], row_to_order)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    /// One order by id.
    pub fn paper_order(&self, order_id: &str) -> anyhow::Result<Option<PaperOrder>> {
        self.ensure_paper_tables()?;
        let mut stmt = self.connection().prepare(
            "SELECT order_id, session_id, block_number, parent_hash, canonical_id, strategy,
                    state, state_json, planned_net_wei, borrowed_wei, sizing, updated_at
             FROM paper_orders
             WHERE order_id = ?1",
        )?;
        let mut rows = stmt.query(rusqlite::params![order_id])?;
        match rows.next()? {
            Some(r) => Ok(Some(row_to_order(r)?)),
            None => Ok(None),
        }
    }
}

fn row_to_order(r: &rusqlite::Row<'_>) -> rusqlite::Result<PaperOrder> {
    let state_label: String = r.get(6)?;
    let state_json: String = r.get(7)?;
    let state = serde_json::from_str::<PaperOrderState>(&state_json)
        .unwrap_or_else(|_| state_from_label(&state_label));
    let sizing = r
        .get::<_, String>(10)
        .ok()
        .as_deref()
        .and_then(SizingEvidence::parse)
        .unwrap_or(SizingEvidence::DetectorQuote);
    Ok(PaperOrder {
        order_id: r.get(0)?,
        session_id: r.get(1)?,
        block_number: r.get::<_, i64>(2)? as u64,
        parent_hash: r
            .get::<_, String>(3)?
            .parse()
            .unwrap_or_else(|_| Default::default()),
        canonical_id: r.get(4)?,
        strategy: r.get(5)?,
        state,
        planned_net_wei: r
            .get::<_, String>(8)?
            .parse()
            .unwrap_or(0),
        borrowed_wei: r.get::<_, String>(9)?.parse().unwrap_or(0),
        sizing,
        updated_at: r.get::<_, i64>(11)? as u64,
    })
}

/// Label-only fallback for a corrupt/missing `state_json`. Payloads are
/// unknown, so they get neutral values; the label (the part SQL indexes on)
/// stays correct.
fn state_from_label(label: &str) -> PaperOrderState {
    match label {
        "simulated" => PaperOrderState::Simulated {
            net_wei: 0,
            gas_used: 0,
        },
        "accepted" => PaperOrderState::Accepted {
            wallet_before: 0,
            wallet_after: 0,
        },
        "settled" => PaperOrderState::Settled {
            block: 0,
            net_wei: 0,
        },
        "stale" => PaperOrderState::Stale { at_block: 0 },
        "orphaned" => PaperOrderState::Orphaned { ancestor: 0 },
        "dropped" => PaperOrderState::Dropped(crate::explorer::reject::RejectReason::Other),
        _ => PaperOrderState::Planned,
    }
}

fn row_to_session(r: &rusqlite::Row<'_>) -> rusqlite::Result<PaperSession> {
    Ok(PaperSession {
        session_id: r.get(0)?,
        chain: r.get(1)?,
        mode: r.get(2)?,
        linked_run_id: r.get(3)?,
        start_block: r.get::<_, i64>(4)? as u64,
        end_block: r.get::<_, i64>(5)? as u64,
        starting_gas_wei: r.get(6)?,
        ending_gas_wei: r.get(7)?,
        reserve_wei: r.get(8)?,
        fills: r.get::<_, i64>(9)? as u64,
        skipped: r.get::<_, i64>(10)? as u64,
        net_profit_wei: r.get(11)?,
        max_drawdown_wei: r.get(12)?,
        created_at: r.get::<_, i64>(13)? as u64,
        sim_mode: r.get(14)?,
        replay_blocks: r.get::<_, Option<i64>>(15)?.map(|v| v as u64),
        log_only_blocks: r.get::<_, Option<i64>>(16)?.map(|v| v as u64),
        exec_mode: r.get(17)?,
        exec_ok: r.get::<_, Option<i64>>(18)?.map(|v| v as u64),
        exec_revert: r.get::<_, Option<i64>>(19)?.map(|v| v as u64),
        revert_gas_wei: r.get(20)?,
        exec_loss_wei: r.get(21)?,
        setup_gas_wei: r.get(22)?,
        funding_fee_wei: r.get(23)?,
        basefee_wei: r.get(24)?,
        priority_fee_wei: r.get(25)?,
        sim_block: r.get::<_, Option<i64>>(26)?.map(|v| v as u64),
        native_usd: r.get(27)?,
        manipulation_risk: r.get::<_, Option<i64>>(28)?.unwrap_or(0) != 0,
        quote_drift_failure_rate: r.get(29)?,
        quote_expiry_failure_rate: r.get(30)?,
        same_block_competition_loss_rate: r.get(31)?,
        funding_fee_share_of_gas: r.get(32)?,
        revert_gas_share: r.get(33)?,
        quote_gate_attempts: r.get::<_, Option<i64>>(34)?.map(|v| v as u64),
        quote_drift_fails: r.get::<_, Option<i64>>(35)?.map(|v| v as u64),
        quote_expiry_fails: r.get::<_, Option<i64>>(36)?.map(|v| v as u64),
        gas_basis_wei: r.get(37)?,
        competition_loss_wei: r.get(38)?,
        phase: r.get(39)?,
        capital: r.get(40)?,
        sizing_summary: r.get(41)?,
    })
}

/// `detector_quote=12,grid_bounded:9=3` style summary of a session's fills.
///
/// Shared with the live summary line so the persisted row and the console
/// report cannot disagree about how many fills used a bounded sweep.
pub(crate) fn sizing_summary(fills: &[PaperFill]) -> String {
    use std::collections::BTreeMap;
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for f in fills {
        *counts.entry(f.sizing.db_label()).or_insert(0) += 1;
    }
    counts
        .into_iter()
        .map(|(k, n)| format!("{k}={n}"))
        .collect::<Vec<_>>()
        .join(",")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paper::ledger::LedgerPolicy;
    use crate::paper::types::PaperMode;
    use crate::types::{MevOpportunity, Strategy};
    use alloy::primitives::{address, U256};

    #[test]
    fn persists_session_and_fills() {
        let store = ExplorerStore::open_in_memory().unwrap();
        let a = address!("0x0000000000000000000000000000000000000001");
        let b = address!("0x0000000000000000000000000000000000000002");
        let mut opp = MevOpportunity::new(10, 0, Strategy::TwoHopArb, a, 0);
        opp.pool_b = b;
        opp.expected_profit = U256::from(1_000u64);
        opp.gas_cost_wei = 100;
        opp.canonical_id = Some("cid".into());
        opp.add_tag("flash_arb");
        opp.add_tag("long_tail");
        let policy = LedgerPolicy {
            starting_gas_wei: 10_000,
            reserve_wei: 0,
            max_fills_per_block: 32,
        };
        let ledger = policy.apply(&[opp]);
        let metrics = BacktestMetrics::from_parts(4, 1, 1, 100, 10, 5, 8);
        store
            .insert_paper_session(
                "paper_test_1",
                "polygon",
                PaperMode::Sim,
                Some("run_1"),
                &ledger,
                &metrics,
            )
            .unwrap();
        let s = store.paper_session("paper_test_1").unwrap().unwrap();
        assert_eq!(s.fills, 1);
        assert_eq!(s.mode, "sim");
        assert_eq!(s.sim_mode.as_deref(), Some("assumed"));
        assert_eq!(s.quote_gate_attempts, Some(4));
        assert_eq!(s.quote_drift_fails, Some(1));
        assert_eq!(s.gas_basis_wei.as_deref(), Some("100"));
        assert!((s.quote_drift_failure_rate.unwrap_or(-1.0) - 0.25).abs() < 1e-9);
        assert!((s.funding_fee_share_of_gas.unwrap_or(-1.0) - 0.1).abs() < 1e-9);
        assert!((s.revert_gas_share.unwrap_or(-1.0) - 5.0 / 105.0).abs() < 1e-9);
        let fills = store.paper_fills("paper_test_1").unwrap();
        assert_eq!(fills.len(), 1);
        assert_eq!(fills[0].net_wei, 900);
        assert_eq!(fills[0].sim_mode, SimMode::Assumed);
        assert_eq!(fills[0].sim_net_wei, 900);
        assert_eq!(fills[0].tags, vec!["flash_arb", "long_tail"]);
    }

    /// WP6 acceptance: three back-to-back sessions each persist their metrics.
    #[test]
    fn three_sessions_persist_wp6_metrics() {
        let store = ExplorerStore::open_in_memory().unwrap();
        let policy = LedgerPolicy {
            starting_gas_wei: 1_000_000,
            reserve_wei: 0,
            max_fills_per_block: 32,
        };
        let ledger = policy.apply(&[]);
        for (i, (attempts, drift, expiry, gas, fee, revert, competition)) in [
            (4u64, 1u64, 1u64, 100u128, 10u128, 5u128, 8u128),
            (8, 1, 2, 200, 10, 10, 20),
            (12, 2, 2, 300, 15, 15, 30),
        ]
        .into_iter()
        .enumerate()
        {
            let metrics =
                BacktestMetrics::from_parts(attempts, drift, expiry, gas, fee, revert, competition);
            store
                .insert_paper_session(
                    &format!("wp6_session_{i}"),
                    "avalanche",
                    PaperMode::Live,
                    Some(&format!("wp6_run_{i}")),
                    &ledger,
                    &metrics,
                )
                .unwrap();
        }
        let sessions = store.list_paper_sessions(0, 10).unwrap();
        assert_eq!(sessions.len(), 3);
        for s in &sessions {
            assert!(s.quote_drift_failure_rate.is_some());
            assert!(s.quote_expiry_failure_rate.is_some());
            assert!(s.same_block_competition_loss_rate.is_some());
            assert!(s.funding_fee_share_of_gas.is_some());
            assert!(s.revert_gas_share.is_some());
            assert!(s.quote_gate_attempts.is_some_and(|n| n > 0));
            assert!(s.gas_basis_wei.is_some());
            assert!(s.competition_loss_wei.is_some());
        }
    }

    /// Ops columns survive a write/read cycle, and a session's context is
    /// stored beside its derived sizing summary.
    #[test]
    fn session_context_and_fill_ops_columns_round_trip() {
        let store = ExplorerStore::open_in_memory().unwrap();
        let mut opp = MevOpportunity::new(
            10,
            0,
            Strategy::TwoHopArb,
            address!("0x0000000000000000000000000000000000000001"),
            0,
        );
        opp.expected_profit = U256::from(1_000u64);
        opp.gas_cost_wei = 100;
        let expected_order_id = crate::paper::order_id(&opp);
        let ledger = LedgerPolicy {
            starting_gas_wei: 10_000,
            reserve_wei: 0,
            max_fills_per_block: 32,
        }
        .apply(&[opp]);
        let metrics = BacktestMetrics::from_parts(0, 0, 0, 0, 0, 0, 0);
        store
            .insert_paper_session_ctx(
                "ops_ctx",
                "polygon",
                PaperMode::Live,
                Some("run_ctx"),
                &ledger,
                &metrics,
                &PaperSessionContext {
                    phase: Some("live".into()),
                    capital: Some("self_fund".into()),
                },
            )
            .unwrap();

        let s = store.paper_session("ops_ctx").unwrap().unwrap();
        assert_eq!(s.phase.as_deref(), Some("live"));
        assert_eq!(s.capital.as_deref(), Some("self_fund"));
        assert_eq!(s.sizing_summary.as_deref(), Some("detector_quote=1"));

        let fills = store.paper_fills("ops_ctx").unwrap();
        assert_eq!(fills.len(), 1);
        assert_eq!(fills[0].sizing, SizingEvidence::DetectorQuote);
        assert_eq!(fills[0].bid_wei, 0);
        assert_eq!(fills[0].order_id.as_deref(), Some(expected_order_id.as_str()));
    }

    /// Every state (including payloads) round-trips, and advancing an order is
    /// an idempotent upsert.
    #[test]
    fn paper_order_round_trip_all_states() {
        use alloy::primitives::B256;

        let store = ExplorerStore::open_in_memory().unwrap();
        let empty = LedgerPolicy {
            starting_gas_wei: 10_000,
            reserve_wei: 0,
            max_fills_per_block: 32,
        }
        .apply(&[]);
        store
            .insert_paper_session(
                "s1",
                "polygon",
                PaperMode::Live,
                None,
                &empty,
                &BacktestMetrics::from_parts(0, 0, 0, 0, 0, 0, 0),
            )
            .unwrap();
        let parent = B256::repeat_byte(0x11);
        let mut order = PaperOrder::planned(
            "s1",
            "o1",
            7,
            parent,
            Some("cid".into()),
            "TwoHopArb",
            42,
            1_000,
            SizingEvidence::GridBounded { steps: 9 },
            100,
        );
        store.upsert_paper_order(&order).unwrap();
        let got = store.paper_order("o1").unwrap().unwrap();
        assert_eq!(got.state, PaperOrderState::Planned);
        assert_eq!(got.parent_hash, parent);
        assert_eq!(got.sizing, SizingEvidence::GridBounded { steps: 9 });

        assert!(order.transition(
            PaperOrderState::Simulated {
                net_wei: 42,
                gas_used: 21_000
            },
            101
        ));
        store.upsert_paper_order(&order).unwrap();
        assert!(matches!(
            store.paper_order("o1").unwrap().unwrap().state,
            PaperOrderState::Simulated { net_wei: 42, .. }
        ));

        assert!(order.transition(
            PaperOrderState::Accepted {
                wallet_before: 10_000,
                wallet_after: 10_042
            },
            102
        ));
        assert!(order.transition(
            PaperOrderState::Settled {
                block: 7,
                net_wei: 42
            },
            103
        ));
        store.upsert_paper_order(&order).unwrap();
        let settled = store.paper_order("o1").unwrap().unwrap();
        assert_eq!(
            settled.state,
            PaperOrderState::Settled {
                block: 7,
                net_wei: 42
            }
        );

        // Reorg rewind: settled -> stale is legal and persists.
        assert!(order.transition(PaperOrderState::Stale { at_block: 7 }, 104));
        store.upsert_paper_order(&order).unwrap();
        assert_eq!(
            store.paper_order("o1").unwrap().unwrap().state,
            PaperOrderState::Stale { at_block: 7 }
        );

        // Dropped carries its RejectReason through the JSON payload.
        let mut dropped = PaperOrder::planned(
            "s1",
            "o2",
            8,
            parent,
            None,
            "Jit",
            0,
            0,
            SizingEvidence::DetectorQuote,
            105,
        );
        assert!(dropped.transition(
            PaperOrderState::Dropped(crate::explorer::reject::RejectReason::BelowMinProfit),
            106
        ));
        store.upsert_paper_order(&dropped).unwrap();
        assert_eq!(
            store.paper_order("o2").unwrap().unwrap().state,
            PaperOrderState::Dropped(crate::explorer::reject::RejectReason::BelowMinProfit)
        );
        let orders = store.paper_orders("s1").unwrap();
        assert_eq!(orders.len(), 2);
    }
}
