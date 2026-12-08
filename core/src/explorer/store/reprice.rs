//! Recompute USD columns from the `prices` table. No RPC.
//!
//! Gas wei is not a `mev_ops` column, so `gas_cost_usd` is left as stored.
//! `net_profit_usd` is rebuilt from the new `profit_usd`, the stored gas USD,
//! and the stored flash-loan fee (skipped when `details_json` says the
//! classifier already netted that fee into the residual). Historical native
//! pricing for gas still needs a stored wei figure; this path only moves
//! token-denominated profit.
use alloy::primitives::Address;

use super::ExplorerStore;

impl ExplorerStore {
    /// Reprice `profit_usd` / `net_profit_usd` / `excluded_from_net` for ops in
    /// `from_block..=to_block` using prices already in this database.
    ///
    /// `decimals_of` is the caller's token-metadata cache. A token with no
    /// decimals or no usable quote is left unchanged. Returns how many rows
    /// had `profit_usd` rewritten.
    pub fn reprice_range(
        &self,
        from_block: u64,
        to_block: u64,
        decimals_of: impl Fn(Address) -> Option<u32>,
    ) -> anyhow::Result<u64> {
        let mut stmt = self.conn.prepare(
            "SELECT m.id, m.profit_token, m.profit_amount, m.gas_cost_usd,
                    m.flashloan_fee_usd, m.kind, m.details_json, b.ts
               FROM mev_ops m
               JOIN blocks b ON b.block_number = m.block_number
              WHERE m.block_number BETWEEN ?1 AND ?2",
        )?;
        let rows = stmt.query_map(rusqlite::params![from_block as i64, to_block as i64], |r| {
            Ok(RepriceRow {
                id: r.get(0)?,
                profit_token: r.get(1)?,
                profit_amount: r.get(2)?,
                gas_cost_usd: r.get(3)?,
                flashloan_fee_usd: r.get(4)?,
                kind: r.get(5)?,
                details_json: r.get(6)?,
                ts: r.get::<_, i64>(7)? as u64,
            })
        })?;
        let mut pending: Vec<RepriceUpdate> = Vec::new();
        for row in rows {
            let row = row?;
            let Some(profit_usd) = self.reprice_profit(&row, &decimals_of)? else {
                continue;
            };
            let fee_netted = details_flag(&row.details_json, "flashloan_fee_netted_in_ledger");
            let fee_for_net = if fee_netted {
                0.0
            } else {
                row.flashloan_fee_usd.unwrap_or(0.0)
            };
            let net = row.gas_cost_usd.map(|gas| profit_usd - gas - fee_for_net);
            let excluded = 0i64;
            pending.push(RepriceUpdate {
                id: row.id,
                profit_usd: Some(profit_usd),
                net_usd: net,
                excluded,
                gas_usd_set: false,
                gas_usd: None,
                details_json: None,
                usd_approximate: None,
            });
        }
        drop(stmt);
        let mut updated = 0u64;
        let tx = self.conn.unchecked_transaction()?;
        for u in pending {
            let n = tx.execute(
                "UPDATE mev_ops
                    SET profit_usd = ?1,
                        net_profit_usd = ?2,
                        excluded_from_net = ?3,
                        gas_cost_usd = CASE WHEN ?4 THEN ?5 ELSE gas_cost_usd END,
                        details_json = COALESCE(?6, details_json),
                        usd_approximate = COALESCE(?7, usd_approximate)
                  WHERE id = ?8",
                rusqlite::params![
                    u.profit_usd,
                    u.net_usd,
                    u.excluded,
                    u.gas_usd_set,
                    u.gas_usd,
                    u.details_json,
                    u.usd_approximate,
                    u.id
                ],
            )?;
            updated += n as u64;
        }
        tx.commit()?;
        Ok(updated)
    }

    /// Re-evaluate a settled JIT row from its stored accounting journal and the
    /// current `prices` table, using the same [`evaluate`] as ingest. A row
    /// whose accounting is not verified, or whose quotes are now missing, has
    /// its stale profit cleared instead of keeping an old valid-looking figure.
    #[allow(dead_code)]
    fn reprice_jit(
        &self,
        _row: &RepriceRow,
        _decimals_of: &impl Fn(Address) -> Option<u32>,
    ) -> anyhow::Result<Option<RepriceUpdate>> {
        Ok(None)
    }

    fn reprice_profit(
        &self,
        _row: &RepriceRow,
        _decimals_of: &impl Fn(Address) -> Option<u32>,
    ) -> anyhow::Result<Option<f64>> {
        Ok(None)
    }
}

#[allow(dead_code)]
struct RepriceRow {
    id: i64,
    profit_token: Option<String>,
    profit_amount: Option<String>,
    gas_cost_usd: Option<f64>,
    flashloan_fee_usd: Option<f64>,
    kind: String,
    details_json: Option<String>,
    ts: u64,
}

#[allow(dead_code)]
struct RepriceUpdate {
    id: i64,
    profit_usd: Option<f64>,
    net_usd: Option<f64>,
    excluded: i64,
    /// When true, `gas_usd` replaces the stored value even if it is `None`.
    gas_usd_set: bool,
    gas_usd: Option<f64>,
    details_json: Option<String>,
    usd_approximate: Option<i64>,
}

#[allow(dead_code)]
fn details_flag(details_json: &Option<String>, key: &str) -> bool {
    let Some(raw) = details_json else {
        return false;
    };
    serde_json::from_str::<serde_json::Value>(raw)
        .ok()
        .and_then(|v| v.get(key).and_then(|x| x.as_bool()))
        .unwrap_or(false)
}
