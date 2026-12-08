//! Phase 6 golden-block end-to-end fixture.
//!
//! One synthetically-built block (one atomic-arb tx and a three-tx
//! sandwich shape that must emit nothing) runs the full realized-MEV path —
//! `classify_block` → `ExplorerStore::insert_block_facts` — and asserts the
//! exact event kinds, profit token/amount, gas, and the persisted `mev_ops`
//! rows with their canonical IDs. No external RPC required.

#![allow(clippy::unwrap_used, clippy::expect_used)]
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use alloy::primitives::{address, Address, B256, U256};

use mev_scout_core::explorer::profit::ProfitTokenPolicy;
use mev_scout_core::explorer::store::{
    BlockFactsInput, ExplorerStore, SwapRow, TransferRow, TxRow,
};
use mev_scout_core::explorer::types::{
    Amm, Confidence, LegSource, MevKind, SwapFact, TransferFact,
};
use mev_scout_core::explorer::{
    classify_block, BlockContext, BlockFacts, BlockInput, TokenUsd, TxInput,
};

const BLOCK: u64 = 10_000;
const USDC: Address = address!("4000000000000000000000000000000000000005");
const TOKA: Address = address!("5000000000000000000000000000000000000006");
const POOL_A: Address = address!("3000000000000000000000000000000000000003");
const POOL_B: Address = address!("3000000000000000000000000000000000000004");
const POOL_S: Address = address!("3000000000000000000000000000000000000033");
const ARB: Address = address!("1000000000000000000000000000000000000001");
const SAND: Address = address!("1000000000000000000000000000000000000021");
const VICTIM: Address = address!("2000000000000000000000000000000000000002");
const WNATIVE: Address = address!("6000000000000000000000000000000000000007");

const GAS_USED: u64 = 100_000;
const GAS_GWEI: f64 = 30.0;

fn swap(pool: Address, tin: Address, tout: Address, ain: u64, aout: u64) -> SwapFact {
    SwapFact {
        tx_index: 0,
        log_index: 0,
        pool,
        amm: Amm::V2,
        token_in: tin,
        token_out: tout,
        token_source: LegSource::Registry,
        amount_in: U256::from(ain),
        amount_out: U256::from(aout),
        tick: None,
        owner: None,
    }
}

fn transfer(li: u64, token: Address, from: Address, to: Address, amt: u64) -> TransferFact {
    TransferFact {
        tx_index: 0,
        log_index: li,
        token,
        from,
        to,
        amount: U256::from(amt),
    }
}

fn tx_input(idx: u64, from: Address, swaps: Vec<SwapFact>, transfers: Vec<TransferFact>) -> TxInput {
    TxInput {
        tx_index: idx,
        tx_hash: B256::repeat_byte(idx as u8),
        from,
        to: None,
        success: true,
        gas_used: GAS_USED,
        effective_gas_price_gwei: GAS_GWEI,
        value: U256::ZERO,
        log_emitters: vec![],
        transfers,
        swaps,
        ..Default::default()
    }
}

/// Empty-but-valid context for synthetic integration tests.
fn test_context() -> BlockContext {
    BlockContext {
        chain: "test".to_string(),
        pool_tokens: HashMap::new(),
        pool_dex: HashMap::new(),
        v2_like_pools: Arc::new(HashSet::new()),
        lending_pools: HashSet::new(),
        comptroller_markets: HashSet::new(),
        liquidation_protocol_aliases: HashMap::new(),
        c_token_underlyings: HashMap::new(),
        chainlink_feeds: HashMap::new(),
        savax: None,
        gmx_event_emitters: HashSet::new(),
        gmx_market_tokens: HashSet::new(),
        tip_sink_addresses: HashSet::new(),
        stable_usd_tokens: HashSet::new(),
        native_wrapped: WNATIVE,
        profit_policy: ProfitTokenPolicy::default(),
        causal_window_txs: 0,
        causal_price_min_pct: 0.0,
    }
}

fn golden_input() -> BlockInput {
    // tx0 — atomic-arb cycle: USDC → TOKA on pool A, TOKA → USDC on pool B.
    let arb_tx = tx_input(
        0,
        ARB,
        vec![
            swap(POOL_A, USDC, TOKA, 100, 200),
            swap(POOL_B, TOKA, USDC, 200, 110),
        ],
        vec![
            transfer(0, USDC, ARB, POOL_A, 100),
            transfer(1, TOKA, POOL_A, ARB, 200),
            transfer(2, TOKA, ARB, POOL_B, 200),
            transfer(3, USDC, POOL_B, ARB, 110),
        ],
    );

    // tx1–tx3 — sandwich-shape negative fixture on POOL_S (USDC 6-dec raw
    // units): no transfers, no closed cycle, so nothing is emitted.
    let front = tx_input(
        1,
        SAND,
        vec![swap(POOL_S, USDC, TOKA, 100_000_000, 200_000_000)],
        vec![],
    );
    let victim = tx_input(
        2,
        VICTIM,
        vec![swap(POOL_S, USDC, TOKA, 200_000_000, 350_000_000)],
        vec![],
    );
    let back = tx_input(
        3,
        SAND,
        vec![swap(POOL_S, TOKA, USDC, 350_000_000, 195_000_000)],
        vec![],
    );

    BlockInput {
        block_number: BLOCK,
        ts: 1_700_000_000,
        base_fee_gwei: None,
        facts: BlockFacts {
            txs: vec![arb_tx, front, victim, back],
            unmapped_logs: vec![],
            spender_owners: HashMap::new(),
            c_token_underlyings: HashMap::new(),
        },
        ctx: BlockContext {
            profit_policy: ProfitTokenPolicy {
                priority: vec![USDC],
                wrapped_native: WNATIVE,
                weth: WNATIVE,
            },
            ..test_context()
        },
    }
}

#[test]
fn golden_block_classifies_arb() {
    let events = classify_block(&golden_input());
    // Exactly the one golden event — the sandwich-shape front/back/victim
    // txs carry no ledger transfers and no closed cycle, so they emit nothing.
    let kinds: Vec<MevKind> = events.iter().map(|e| e.kind).collect();
    assert_eq!(events.len(), 1, "got {kinds:?}");

    let arb = events
        .iter()
        .find(|e| e.kind == MevKind::ArbAtomic)
        .expect("golden arb missing");
    assert_eq!(arb.searcher, ARB);
    assert_eq!(arb.profit_token, Some(USDC));
    assert_eq!(arb.profit_amount, Some(U256::from(10)));
    assert_eq!(arb.confidence, Confidence::Exact);
    assert_eq!(
        arb.gas_cost_wei,
        U256::from(GAS_USED * (GAS_GWEI as u64) * 1_000_000_000)
    );
}

#[test]
fn golden_block_persists_mev_ops_rows() {
    let input = golden_input();
    let txs: Vec<TxInput> = input.facts.txs.clone();
    let events = classify_block(&input);

    let tx_rows: Vec<TxRow> = txs
        .iter()
        .map(|t| TxRow {
            hash: t.tx_hash,
            tx_index: t.tx_index,
            from: t.from,
            to: t.to,
            success: t.success,
            gas_used: t.gas_used,
            effective_gas_price_gwei: t.effective_gas_price_gwei,
            priority_fee_gwei: 0.0,
            value: t.value,
        })
        .collect();
    let swap_rows: Vec<SwapRow> = txs
        .iter()
        .flat_map(|t| {
            t.swaps.iter().map(|s| SwapRow {
                tx_index: t.tx_index,
                log_index: s.log_index,
                pool: s.pool,
                amm: s.amm,
                token_in: s.token_in,
                token_out: s.token_out,
                amount_in: s.amount_in,
                amount_out: s.amount_out,
            })
        })
        .collect();
    let transfer_rows: Vec<TransferRow> = txs
        .iter()
        .flat_map(|t| {
            t.transfers.iter().map(|tr| TransferRow {
                tx_index: t.tx_index,
                log_index: tr.log_index,
                token: tr.token,
                from: tr.from,
                to: tr.to,
                amount: tr.amount,
            })
        })
        .collect();

    let store = ExplorerStore::open_in_memory().unwrap();
    let block_hash = B256::repeat_byte(0xAB);

    let mut prices = HashMap::new();
    // USDC (6 decimals) @ $1.00.
    prices.insert(
        USDC,
        TokenUsd {
            usd: 1.0,
            decimals: 6,
        },
    );

    let n = store
        .insert_block_facts(BlockFactsInput {
            block_number: BLOCK,
            block_hash: &block_hash,
            ts: 1_700_000_000,
            base_fee_gwei: Some(25.0),
            tx_count: tx_rows.len(),
            txs: &tx_rows,
            swaps: &swap_rows,
            transfers: &transfer_rows,
            events: &events,
            tx_evidence: &[],
            native_price_usd: Some(0.75),
            native_price_approximate: false,
            token_prices: &prices,
        })
        .unwrap();
    assert_eq!(n, 1);

    let rows = store.ops_in_range(BLOCK, BLOCK, &[], None).unwrap();
    assert_eq!(rows.len(), 1);

    let usdc_str = format!("{USDC:#x}");
    let row_by_kind = |kind: &str| {
        rows.iter()
            .find(|r| r.kind == kind)
            .unwrap_or_else(|| panic!("missing mev_ops row kind {kind}"))
    };

    let arb = row_by_kind("arb_atomic");
    assert_eq!(arb.confidence, "exact");
    assert_eq!(arb.tx_index, Some(0));
    assert_eq!(arb.profit_token.as_deref(), Some(usdc_str.as_str()));
    assert_eq!(arb.profit_amount.as_deref(), Some("10"));
    assert!(arb
        .canonical_id
        .as_deref()
        .unwrap()
        .starts_with("ArbAtomic|"));
    assert!(arb.profit_usd.unwrap() > 0.0);
    assert!(arb.gas_cost_usd.unwrap() > 0.0);
}