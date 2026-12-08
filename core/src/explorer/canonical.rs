//! Explorer-side canonical form for realized operations.
//!
//! Mirrors `compute_canonical_id` (opportunity.rs) so the explorer emits IDs
//! that two pipelines can compare. Opportunity canonical IDs are built from
//! simulated pools/route (block-agnostic, sender-agnostic); this function
//! builds the realized-side counterpart from the *observed* flow facts:
//! - arb: kind + sorted pool set + leg count (route direction varies
//!   between searchers and simulation, so the pool *set* is canonical, not order)
//! - liquidation: borrower+liquidator pair rather than asset pair
//!
//! Note: exact canonical-id matching via these strings is *aspirational* —
//! opportunity canonical IDs come from simulation, realized IDs from flows,
//! and they rarely coincide.

use crate::explorer::types::{MevEvent, MevKind};

/// Compute the explorer-side canonical ID for a classified realized op.
pub fn explorer_canonical_id(ev: &MevEvent) -> String {
    match ev.kind {
        MevKind::ArbAtomic => {
            let mut pools = ev.pools.clone();
            pools.sort();
            let pools_s = pools
                .iter()
                .map(|a| format!("{a:#x}"))
                .collect::<Vec<_>>()
                .join(",");
            let legs = ev.details.get("route").and_then(|r| r.as_array()).map(|a| a.len()).unwrap_or(ev.pools.len());
            format!("ArbAtomic|pools:{pools_s}|legs:{legs}")
        }
        MevKind::Liquidation => {
            let pool = ev
                .pools
                .first()
                .map(|a| format!("{a:#x}"))
                .unwrap_or_else(|| "0x0000000000000000000000000000000000000000".into());
            let borrower = ev
                .details
                .get("borrower")
                .and_then(|v| v.as_str())
                .unwrap_or("0x0000000000000000000000000000000000000000");
            let debt = ev
                .details
                .get("debt_asset")
                .and_then(|v| v.as_str())
                .unwrap_or("0x0000000000000000000000000000000000000000");
            format!("Liquidation|pool:{pool}|borrower:{borrower}|debt:{debt}")
        }
    }
}

#[cfg(test)]
mod tests {
    use alloy::primitives::Address;
    use super::*;
    use crate::explorer::types::{Confidence, MevEvent, MevKind};
    use alloy::primitives::{address, b256, U256};

    fn ev(kind: MevKind, pools: Vec<Address>) -> MevEvent {
        MevEvent {
            block: 1,
            ts: 0,
            tx_index: 0,
            tx_hash: b256!("0000000000000000000000000000000000000000000000000000000000000001"),
            kind,
            searcher: Address::ZERO,
            contract: None,
            pools,
            profit_token: None,
            profit_amount: Some(U256::from(1)),
            profit_tokens: vec![],
            profit_usd: None,
            gas_cost_wei: U256::ZERO,
            flashloan_fee_wei: None,
            flashloan_fee_token: None,
            confidence: Confidence::Exact,
            victim_hashes: vec![],
            details: serde_json::json!({}),
        }
    }

    #[test]
    fn arb_canonical_uses_sorted_pool_set() {
        let a = address!("1000000000000000000000000000000000000000");
        let b = address!("2000000000000000000000000000000000000000");
        let e1 = ev(MevKind::ArbAtomic, vec![a, b]);
        let e2 = ev(MevKind::ArbAtomic, vec![b, a]);
        assert_eq!(explorer_canonical_id(&e1), explorer_canonical_id(&e2));
        assert!(explorer_canonical_id(&e1).starts_with("ArbAtomic|"));
    }

    #[test]
    fn arb_canonical_uses_pool_set_and_leg_count() {
        let pool = address!("1000000000000000000000000000000000000000");
        let other = address!("2000000000000000000000000000000000000000");

        // Provenance details no longer feed the ID: the same pool set yields
        // the same canonical ID regardless of router/funding annotations.
        let plain = ev(MevKind::ArbAtomic, vec![pool]);
        let mut tagged = ev(MevKind::ArbAtomic, vec![pool]);
        tagged.details = serde_json::json!({
            "router_version": "v1",
            "funding_source": "aave_v3",
        });
        assert_eq!(explorer_canonical_id(&plain), explorer_canonical_id(&tagged));

        // A different pool set is a different ID.
        let other_pool = ev(MevKind::ArbAtomic, vec![other]);
        assert_ne!(explorer_canonical_id(&plain), explorer_canonical_id(&other_pool));

        // The leg count (route array length) is part of the ID: same pools,
        // 2-leg route vs 1-leg route.
        let mut two_legs = ev(MevKind::ArbAtomic, vec![pool, other]);
        two_legs.details = serde_json::json!({"route": [1, 2]});
        let mut one_leg = ev(MevKind::ArbAtomic, vec![pool, other]);
        one_leg.details = serde_json::json!({"route": [1]});
        assert_ne!(explorer_canonical_id(&two_legs), explorer_canonical_id(&one_leg));
    }
}
