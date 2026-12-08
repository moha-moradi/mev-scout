//! Persist-time PnL / pricing annotation helpers for explorer store.
//!
//! Everything here is pure: no `Connection` enters these functions. `facts.rs`
//! owns the SQL; this module owns the business logic that decides *what* to
//! persist for one event.
use std::collections::HashMap;

use alloy::primitives::{Address, U256};

use crate::explorer::pricing::TokenUsd;
use crate::explorer::types::{MevEvent, MevKind};

/// One fully annotated `mev_ops` row, ready to bind.
///
/// Field order mirrors the `mev_ops` INSERT column list in `facts.rs`:
/// `block_number, tx_index, tx_hash, ts, kind, eoa, contract, confidence,
/// canonical_id, profit_token, profit_amount, volume_usd, profit_usd,
/// gas_cost_usd, flashloan_fee_usd, net_profit_usd, route_json,
/// victim_hashes, details_json, detector, created_at, excluded_from_net`.
/// `detector` is the fixed `'explorer'` SQL literal (not a bind), so it has no
/// field; every other column does.
#[derive(Debug, Clone)]
pub struct PersistedOp {
    pub block_number: u64,
    pub tx_index: u64,
    pub tx_hash: String,
    pub ts: u64,
    pub kind: &'static str,
    pub eoa: String,
    pub contract: Option<String>,
    pub confidence: &'static str,
    pub canonical_id: String,
    pub profit_token: Option<String>,
    pub profit_amount: Option<String>,
    pub volume_usd: Option<f64>,
    pub profit_usd: Option<f64>,
    pub gas_cost_usd: Option<f64>,
    pub flashloan_fee_usd: Option<f64>,
    pub net_profit_usd: Option<f64>,
    pub route_json: Option<String>,
    pub victim_hashes: Option<String>,
    pub details_json: Option<String>,
    pub created_at: i64,
    pub excluded_from_net: i64,
    /// Retired: only `keeper` / `claim_and_sell` utility subkinds ever filled
    /// this. Legacy `bundler` values remain readable from the stored column;
    /// new rows never write one.
    pub subkind: Option<&'static str>,
    /// Pricing-quality flags promoted out of `details_json` so reports can
    /// count them without substring scans.
    pub usd_approximate: i64,
    pub native_unpriced: i64,
    pub multi_asset_pricing: i64,
    pub pricing_clamped: i64,
    pub flash_fee_unpriced: i64,
}

/// Apply every persist-time business rule for one event and return the row to
/// bind: PnL annotation (liquidation or residual pricing), volume, flash-fee
/// conversion, native-residual pricing (A16) and the A19 `pnl_basis`/confidence
/// handling. The `excluded_from_net` column is always 0 now (the A10 sandwich
/// loss gate retired with the strategy); the column stays for schema stability.
///
/// Pure: the caller supplies the block-level price inputs, the event's
/// precomputed volume and whether any of its legs were unpriced (one swap scan
/// per block, not one per event); no store handle is involved.
pub fn annotate_event_with_volume(
    ev: &MevEvent,
    volume_usd: Option<f64>,
    volume_partial: bool,
    token_prices: &HashMap<Address, TokenUsd>,
    native_price_usd: Option<f64>,
    native_price_approximate: bool,
    created_at: i64,
) -> PersistedOp {
    let mut details: serde_json::Map<String, serde_json::Value> =
        ev.details.as_object().cloned().unwrap_or_default();
    let mut confidence = ev.confidence.as_str();
    let mut pricing_clamped = false;
    let mut unpriced_residual = false;
    let mut native_unpriced = false;

    let realized_profit_usd = if ev.kind == MevKind::Liquidation {
        let (usd, conf) = liquidation_pnl(ev, token_prices, &mut details);
        // Persist may only lower confidence. Liquidation P&L is always `O`
        // basis (A19), so it can never promote an inferred event to exact.
        confidence = min_confidence(confidence, conf);
        usd
    } else if !ev.profit_tokens.is_empty() {
        // Contract (see `MevEvent::profit_tokens`): USD is summed across the
        // selected tokens only, not across every residual — arbs keep their
        // other positives in `details.other_residuals`. A missing quote is not
        // zero: the sum is partial and marked approximate instead of being
        // stored as complete.
        let mut total = 0.0f64;
        for (tok, amt) in &ev.profit_tokens {
            if *tok == crate::explorer::profit::NATIVE_MARKER {
                // The native price used for gas is already in scope: price the
                // native residual with it instead of persisting NULL profit
                // for ETH-denominated MEV. Only a genuinely missing price is a
                // data limit worth flagging.
                match native_price_usd {
                    Some(np) => {
                        total += crate::explorer::pricing::wei_to_usd(*amt, np);
                    }
                    None => native_unpriced = true,
                }
                continue;
            }
            match crate::explorer::pricing::amount_usd_realized(
                *tok,
                *amt,
                token_prices,
                &ev.details,
            ) {
                Some(q) if q.usd.is_finite() => {
                    total += q.usd;
                    pricing_clamped |= q.clamped;
                }
                _ => unpriced_residual = true,
            }
        }
        if !total.is_finite() {
            total = 0.0;
            unpriced_residual = true;
        }
        details.insert(
            "profit_tokens".into(),
            serde_json::json!(ev
                .profit_tokens
                .iter()
                .map(|(tok, amt)| serde_json::json!({
                    "token": format!("{tok:#x}"),
                    "amount": amt.to_string(),
                }))
                .collect::<Vec<_>>()),
        );
        (total > 0.0).then_some(total)
    } else {
        match (ev.profit_token, ev.profit_amount) {
            (Some(tok), Some(amt)) if tok == crate::explorer::profit::NATIVE_MARKER => {
                match native_price_usd {
                    Some(np) => Some(crate::explorer::pricing::wei_to_usd(amt, np)),
                    None => {
                        native_unpriced = true;
                        None
                    }
                }
            }
            (Some(tok), _) if tok == crate::explorer::profit::NATIVE_MARKER => {
                native_unpriced = true;
                None
            }
            (Some(tok), Some(amt)) => {
                match crate::explorer::pricing::amount_usd_realized(
                    tok,
                    amt,
                    token_prices,
                    &ev.details,
                ) {
                    Some(q) if q.usd.is_finite() => {
                        pricing_clamped |= q.clamped;
                        Some(q.usd)
                    }
                    _ => {
                        unpriced_residual = true;
                        None
                    }
                }
            }
            _ => None,
        }
    };

    let profit_usd = realized_profit_usd;
    if unpriced_residual {
        note_pricing_issue(&mut details, "MULTI_ASSET_PRICING");
    }
    annotate_other_residuals_usd(&mut details, token_prices, native_price_usd);
    if native_unpriced {
        note_pricing_issue(&mut details, "NATIVE_UNPRICED");
    } else if native_price_approximate && native_price_usd.is_some() {
        // Gas / native residual USD used a fallback quote (current or nearby
        // hour) instead of the block hour's own historical price.
        note_pricing_issue(&mut details, "NATIVE_PRICE_APPROX");
    }
    if pricing_clamped {
        note_pricing_issue(&mut details, "pricing_clamped");
    }
    // FOT / rebase profit tokens are flagged approximate (recorded amounts are
    // distorted by the token mechanics).
    if let Some(reason) = ev
        .profit_tokens
        .iter()
        .map(|(tok, _)| *tok)
        .chain(ev.profit_token)
        .find_map(|t| crate::explorer::pricing::approximate_token(&t))
    {
        details.insert("usd_approximate".into(), serde_json::json!(true));
        details.insert("approximate_reason".into(), serde_json::json!(reason));
    }
    // Gas in USD via native price (gas wei × native → USD).
    let gas_usd = native_price_usd
        .map(|np| crate::explorer::pricing::wei_to_usd(ev.gas_cost_wei, np));
    // Flash-loan fee in USD via the borrowed token's price (2.2). A non-zero
    // fee whose token has no usable quote is not worth $0: the row keeps NULL
    // (never an invented zero) and the op is flagged so the report can say the
    // fee is unmeasurable. A zero quote is not a price (A14), so a
    // non-positive/non-finite USD value counts as unpriced too.
    let mut flash_fee_unpriced = false;
    let flashloan_fee_usd = match (ev.flashloan_fee_token, ev.flashloan_fee_wei) {
        (Some(tok), Some(amt)) if !amt.is_zero() => match token_prices.get(&tok) {
            Some(p) => {
                let usd = crate::explorer::pricing::token_amount_to_usd(amt, p);
                if usd.is_finite() && usd > 0.0 {
                    Some(usd)
                } else {
                    flash_fee_unpriced = true;
                    None
                }
            }
            None => {
                flash_fee_unpriced = true;
                None
            }
        },
        _ => None,
    };
    // The classifier netted `borrowed + fee` into the ledger when the repay
    // Transfer was absent, so the residual it reported is already fee-netted:
    // subtracting the fee here would count it twice. The fee is still written
    // to the row for display.
    let fee_netted = ev
        .details
        .get("flashloan_fee_netted_in_ledger")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    // Only an unpriced fee the ledger did *not* already absorb makes `net`
    // incomplete. A netted fee sits inside the token residual, so its missing
    // USD quote changes nothing downstream — flagging it would claim a gap
    // that does not exist.
    if flash_fee_unpriced && !fee_netted {
        note_pricing_issue(&mut details, "FLASH_FEE_UNPRICED");
    }
    let fee_for_net = if fee_netted {
        0.0
    } else {
        flashloan_fee_usd.unwrap_or(0.0)
    };
    let net_profit_usd = match (profit_usd, gas_usd) {
        (Some(g), Some(gg)) => Some(g - gg - fee_for_net),
        _ => None,
    };
    // Volume is the sum of *priced* legs only. When any leg had no quote the
    // reported volume is a floor, not the real notional, so say so instead of
    // silently folding unpriced legs in as zero (mirrors A9's fee mechanism).
    if volume_partial {
        note_pricing_issue(&mut details, "VOLUME_PARTIAL");
    }

    let volume_usd = volume_usd.filter(|v| v.is_finite() && *v > 0.0);
    let usd_approximate =
        details.get("usd_approximate").and_then(|v| v.as_bool()) == Some(true);
    let native_unpriced_flag = has_reason(&details, "NATIVE_UNPRICED");
    let multi_asset_pricing = has_reason(&details, "MULTI_ASSET_PRICING");
    let pricing_clamped_flag = has_reason(&details, "pricing_clamped");
    let flash_fee_unpriced_flag = has_reason(&details, "FLASH_FEE_UNPRICED");

    PersistedOp {
        block_number: ev.block,
        tx_index: ev.tx_index,
        tx_hash: format!("{:#x}", ev.tx_hash),
        ts: ev.ts,
        kind: ev.kind.as_str(),
        eoa: format!("{:#x}", ev.searcher),
        contract: ev.contract.map(|a| format!("{:#x}", a)),
        confidence,
        canonical_id: crate::explorer::canonical::explorer_canonical_id(ev),
        profit_token: ev.profit_token.map(|a| format!("{:#x}", a)),
        profit_amount: ev.profit_amount.map(|a| a.to_string()),
        volume_usd,
        profit_usd,
        gas_cost_usd: gas_usd,
        flashloan_fee_usd,
        net_profit_usd,
        route_json: ev.details.get("route").map(|r| r.to_string()),
        victim_hashes: serde_json::to_string(
            &ev.victim_hashes
                .iter()
                .map(|h| format!("{:#x}", h))
                .collect::<Vec<_>>(),
        )
        .ok(),
        details_json: Some(serde_json::Value::Object(details).to_string()),
        created_at,
        excluded_from_net: 0,
        subkind: None,
        usd_approximate: i64::from(usd_approximate),
        native_unpriced: i64::from(native_unpriced_flag),
        multi_asset_pricing: i64::from(multi_asset_pricing),
        pricing_clamped: i64::from(pricing_clamped_flag),
        flash_fee_unpriced: i64::from(flash_fee_unpriced_flag),
    }
}

fn has_reason(details: &serde_json::Map<String, serde_json::Value>, needle: &str) -> bool {
    details
        .get("reasons")
        .and_then(|r| r.as_array())
        .is_some_and(|a| a.iter().any(|v| v.as_str() == Some(needle)))
}

pub(super) fn liquidation_pnl(
    ev: &crate::explorer::types::MevEvent,
    token_prices: &HashMap<Address, TokenUsd>,
    details: &mut serde_json::Map<String, serde_json::Value>,
) -> (Option<f64>, &'static str) {
    let Some(liq) = crate::explorer::types::LiquidationDetails::from_details(&ev.details) else {
        return (None, "inferred");
    };
    let collateral = crate::explorer::pricing::amount_usd_realized(
        liq.collateral_asset,
        liq.collateral_amount,
        token_prices,
        &ev.details,
    );
    let debt = crate::explorer::pricing::amount_usd_realized(
        liq.debt_asset,
        liq.debt_to_cover,
        token_prices,
        &ev.details,
    );
    let (Some(c), Some(d)) = (collateral, debt) else {
        return (None, "inferred");
    };
    let usd = c.usd - d.usd;
    details.insert("pnl_usd".into(), serde_json::json!(usd));
    details.insert("pnl_basis".into(), serde_json::json!("O"));
    if c.clamped || d.clamped {
        note_pricing_issue(details, "pricing_clamped");
    }
    (Some(usd), "inferred")
}

/// Record why a persisted USD figure is incomplete or capped, and mark it
/// approximate. Reasons stack (`MULTI_ASSET_PRICING`, `NATIVE_UNPRICED`,
/// `pricing_clamped`) instead of replacing one another.
pub(super) fn note_pricing_issue(
    details: &mut serde_json::Map<String, serde_json::Value>,
    reason: &str,
) {
    if !has_reason(details, reason) {
        let reasons = details
            .entry("reasons")
            .or_insert_with(|| serde_json::json!([]));
        if let Some(arr) = reasons.as_array_mut() {
            arr.push(serde_json::json!(reason));
        }
    }
    details.insert("usd_approximate".into(), serde_json::json!(true));
    if reason == "pricing_clamped" {
        details.insert("pricing_clamped".into(), serde_json::json!(true));
    }
}

fn annotate_other_residuals_usd(
    details: &mut serde_json::Map<String, serde_json::Value>,
    token_prices: &HashMap<Address, TokenUsd>,
    native_price_usd: Option<f64>,
) {
    let Some(other) = details.get("other_residuals").cloned() else {
        return;
    };
    let Some(arr) = other.as_array() else {
        return;
    };
    let mut out = Vec::new();
    for item in arr {
        let mut obj = item.as_object().cloned().unwrap_or_default();
        let token = obj
            .get("token")
            .and_then(|v| v.as_str())
            .and_then(|s| s.parse::<Address>().ok());
        let amount = obj
            .get("amount")
            .and_then(|v| v.as_str())
            .and_then(|s| s.parse::<U256>().ok());
        if let (Some(tok), Some(amt)) = (token, amount) {
            let usd = if tok == crate::explorer::profit::NATIVE_MARKER {
                native_price_usd.map(|p| crate::explorer::pricing::wei_to_usd(amt, p))
            } else {
                crate::explorer::pricing::amount_usd_realized(
                    tok,
                    amt,
                    token_prices,
                    &serde_json::Value::Object(obj.clone()),
                )
                .map(|q| q.usd)
            };
            if let Some(u) = usd {
                obj.insert("usd".into(), serde_json::json!(u));
            }
        }
        out.push(serde_json::Value::Object(obj));
    }
    details.insert("other_residuals".into(), serde_json::Value::Array(out));
}

fn min_confidence(current: &'static str, candidate: &'static str) -> &'static str {
    match (current, candidate) {
        ("exact", "exact") => "exact",
        _ => "inferred",
    }
}