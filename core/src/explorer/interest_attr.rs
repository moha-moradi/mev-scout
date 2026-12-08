#![allow(dead_code)]
//! Stubbed interest-attribution APIs. The full interest attribution pass was
//! removed with the narrowed classifier scope (arb + liquidation only); these
//! minimal types keep the remaining call sites and store schema compiling.
use std::collections::{HashMap, HashSet};
use alloy::primitives::{Address, U256};

pub const LOOKBACK_BLOCKS: u64 = 0;

#[derive(Debug, Clone, Default)]
pub struct InterestLookback {
    pub reserve_updates: HashMap<Address, Vec<crate::explorer::types::ReserveDataFact>>,
    pub oracle_updates: HashMap<Address, Vec<crate::explorer::types::OracleUpdateFact>>,
}

#[derive(Debug, Clone, Copy)]
pub struct InterestContext<'a> {
    pub oracle_updates: &'a [crate::explorer::types::OracleUpdateFact],
    pub reserve_updates: &'a [crate::explorer::types::ReserveDataFact],
    pub chainlink_feeds: &'a HashMap<Address, Address>,
    pub aave_reserves: &'a HashSet<Address>,
    pub comptroller_markets: &'a HashSet<Address>,
    pub block_number: u64,
    pub lookback_blocks: u64,
}

#[derive(Debug, Clone, Default)]
pub struct InterestDelta {
    pub prev_block: Option<u64>,
    pub current_block: Option<u64>,
    bps: i64,
}
impl InterestDelta { pub fn bps(&self) -> i64 { self.bps } }

#[derive(Debug, Clone, Default)]
pub struct InterestAttr {
    pub label: &'static str,
    pub confidence: &'static str,
    pub delta: Option<InterestDelta>,
}

pub fn attribute(_deltas: &[ (Address, i128) ], _ctx: &InterestContext<'_>) -> InterestAttr {
    InterestAttr { label: "none", confidence: "none", delta: None }
}

pub fn oracle_pre_poke_divergence_bps(_prior: U256, _answer: U256) -> Option<i64> { None }

pub fn interest_evidence(_tx: &super::classify::TxInput, _ctx: &InterestContext<'_>) -> Option<serde_json::Value> { None }
