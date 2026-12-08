//! Per-block realized-MEV classifier (narrowed scope).
//!
//! Keeps only:
//! - Liquidation / BuyCollateral
//! - Atomic arb
//! - Backrun tag annotation on emitted ArbAtomic events

use std::collections::{HashMap, HashSet};

use alloy::primitives::{Address, B256, U256};

use crate::explorer::decode;
use crate::explorer::profit::ProfitTokenPolicy;
use crate::explorer::strategy_tags::ArbTagOpts;
use crate::explorer::types::{
    BuyCollateralFact, Confidence, EpochRewardFact, GmxEventFact, MevEvent, MevKind, OracleUpdateFact,
    PnlBasis, RateCacheFact, ReserveDataFact, SwapFact, TransferFact, UnmappedLog,
};

mod arb;
mod causal;
mod drops;
mod gas;
mod legs;
mod liquidation;

pub(crate) use legs::{CAUSAL_PRICE_MIN_PCT, CAUSAL_WINDOW_TXS};
pub(crate) use arb::{flow_attributable, is_long_tail_arb};

pub(crate) fn has_unresolved_tokens(swaps: &[SwapFact]) -> bool {
    swaps.iter().any(|s| s.token_in.is_zero() || s.token_out.is_zero())
}

pub(crate) fn append_tag(details: &mut serde_json::Value, tag: &str) {
    let Some(obj) = details.as_object_mut() else { return; };
    let tags = obj.entry("tags").or_insert_with(|| serde_json::json!([]));
    if let Some(arr) = tags.as_array_mut() {
        if !arr.iter().any(|v| v.as_str() == Some(tag)) {
            arr.push(serde_json::json!(tag));
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct ClassifyOutput {
    pub events: Vec<MevEvent>,
    pub rejects: Vec<crate::explorer::RejectedCandidate>,
}

pub fn kind_precedence(kind: MevKind) -> u8 {
    match kind {
        MevKind::Liquidation => 0,
        MevKind::ArbAtomic => 1,
    }
}


use causal::classify_backruns;
use liquidation::{classify_liquidations, LiqBlockCtx};

/// Raw per-tx input the classifier consumes (decoded by ingest).
#[derive(Debug, Clone, Default)]
pub struct TxInput {
    pub tx_index: u64,
    pub tx_hash: B256,
    pub from: Address,
    pub to: Option<Address>,
    pub success: bool,
    pub gas_used: u64,
    pub effective_gas_price_gwei: f64,
    pub value: U256,
    /// Every log emitter in this receipt.
    pub log_emitters: Vec<Address>,
    pub transfers: Vec<TransferFact>,
    pub swaps: Vec<SwapFact>,
    pub liquidations: Vec<crate::explorer::types::LiquidationFact>,
    pub flashloans: Vec<crate::explorer::types::FlashLoanFact>,
    /// Compound V3 BuyCollateral facts (discount capture after Absorb).
    pub buy_collaterals: Vec<BuyCollateralFact>,
    /// Chainlink AnswerUpdated facts.
    pub oracle_updates: Vec<OracleUpdateFact>,
    /// Aave ReserveDataUpdated facts.
    pub reserve_updates: Vec<ReserveDataFact>,
    /// Balancer TokenRateCacheUpdated facts.
    pub rate_cache_updates: Vec<RateCacheFact>,
    /// ve(3,3) NotifyReward facts.
    pub epoch_rewards: Vec<EpochRewardFact>,
    /// GMX V2 EventEmitter ADL/liq facts.
    pub gmx_events: Vec<GmxEventFact>,
}

/// Registry and configuration inputs shared by every block in a run.
#[derive(Debug, Clone)]
pub struct BlockContext {
    pub chain: String,
    pub pool_tokens: HashMap<Address, (Address, Address)>,
    /// Pool → normalized DEX name from discovery; feeds realized cross-DEX
    /// metadata in `arb_route_meta` (empty when discovery recorded no names).
    pub pool_dex: HashMap<Address, String>,
    pub lending_pools: HashSet<Address>,
    pub comptroller_markets: HashSet<Address>,
    pub liquidation_protocol_aliases: HashMap<Address, &'static str>,
    pub c_token_underlyings: HashMap<Address, Address>,
    pub chainlink_feeds: HashMap<Address, Address>,
    pub savax: Option<Address>,
    pub gmx_event_emitters: HashSet<Address>,
    pub gmx_market_tokens: HashSet<Address>,
    pub tip_sink_addresses: HashSet<Address>,
    pub stable_usd_tokens: HashSet<Address>,
    pub native_wrapped: Address,
    pub profit_policy: ProfitTokenPolicy,
    pub causal_window_txs: u64,
    pub causal_price_min_pct: f64,
}

#[derive(Debug, Clone)]
pub struct BlockFacts {
    pub txs: Vec<TxInput>,
    /// Decoded-but-unmapped log observations (sanity counters).
    pub unmapped_logs: Vec<UnmappedLog>,
    /// Per-tx spender -> actual owner map derived from decoded ERC-20
    /// Transfer logs (from/to) and V3 Collect logs (recipient).
    pub spender_owners: HashMap<Address, Address>,
    /// Compound V2 market -> underlying token, seeded per chain at startup
    /// and extended at runtime by MarketListed discovery.
    pub c_token_underlyings: HashMap<Address, Address>,
}

#[derive(Debug, Clone)]
pub struct BlockInput {
    pub block_number: u64,
    pub ts: u64,
    pub base_fee_gwei: Option<f64>,
    pub facts: BlockFacts,
    pub ctx: BlockContext,
}

pub fn classify_block(input: &BlockInput) -> Vec<MevEvent> {
    let (events, _rejects) = classify_block_inner(input);
    events
}

/// Liquidation + atomic-arb + backrun-tag classification of one block.
fn classify_block_inner(input: &BlockInput) -> (Vec<MevEvent>, Vec<crate::explorer::RejectedCandidate>) {
    let mut events: Vec<MevEvent> = Vec::new();
    let mut rejects: Vec<crate::explorer::RejectedCandidate> = Vec::new();
    let mut drops = drops::DropSink::new(input.block_number);

    // Block-wide oracle / reserve facts (P1.1 / P1.4 co-block checks). Borrow
    // the per-tx facts instead of cloning them into block-wide vectors.
    let block_oracle: Vec<&OracleUpdateFact> = input
        .facts
        .txs
        .iter()
        .flat_map(|t| t.oracle_updates.iter())
        .collect();
    let block_reserve: Vec<&ReserveDataFact> = input
        .facts
        .txs
        .iter()
        .flat_map(|t| t.reserve_updates.iter())
        .collect();
    let epoch_reward_tokens: Vec<Address> = input
        .facts
        .txs
        .iter()
        .flat_map(|t| t.epoch_rewards.iter())
        .filter(|e| !e.amount.is_zero() && !e.emitter.is_zero())
        .map(|e| e.reward_token)
        .collect();
    let block_rate_cache: Vec<&RateCacheFact> = input
        .facts
        .txs
        .iter()
        .flat_map(|t| t.rate_cache_updates.iter())
        .collect();

    // 1. Liquidation pass (exact, zero-heuristic).
    let liq = LiqBlockCtx {
        block_oracle: &block_oracle,
        block_reserve: &block_reserve,
    };
    events.extend(classify_liquidations(input, &liq, &mut drops));

    // 2. Swap attribution + atomic arb.
    let arb_opts = ArbTagOpts {
        wrapped_native: input.ctx.native_wrapped,
        savax: input.ctx.savax,
        savax_exchange_rate_wad: None,
        epoch_reward_tokens: &epoch_reward_tokens,
        epoch_venue_pools: &[],
        // Per-tx: the arb pass only tags when an ADL appears in this or a
        // prior tx, never a later one.
        gmx_adl_signal: false,
        rate_cache_updates: &block_rate_cache,
    };
    let (arb_events, arb_rejects) = arb::classify_arbs(input, &arb_opts);
    events.extend(arb_events);
    rejects.extend(arb_rejects);

    // 3. Causal backrun annotation (a tag on an emitted ArbAtomic).
    classify_backruns(input, &mut events, &mut drops);

    for ev in &mut events {
        if ev.kind == MevKind::ArbAtomic {
            crate::explorer::strategy_tags::normalize_arb_tags(&mut ev.details);
        }
        normalize_confidence(ev);
    }

    arb::apply_block_precedence(input, &mut events, &mut drops);
    rejects.extend(drops.into_rejects());

    events.sort_by(|a, b| {
        a.tx_index
            .cmp(&b.tx_index)
            .then_with(|| kind_precedence(a.kind).cmp(&kind_precedence(b.kind)))
    });
    (events, rejects)
}

fn normalize_confidence(ev: &mut MevEvent) {
    let has_reasons = ev
        .details
        .get("reasons")
        .and_then(|r| r.as_array())
        .is_some_and(|a| !a.is_empty());
    let amount_present = ev
        .profit_amount
        .as_ref()
        .is_some_and(|a| *a != U256::ZERO)
        || ev
            .profit_tokens
            .iter()
            .any(|(_, amount)| *amount != U256::ZERO);
    let has_profit_amount = amount_present && !has_reasons;
    let basis = ev
        .details
        .get("pnl_basis")
        .and_then(|v| v.as_str())
        .and_then(|s| match s { "R" => Some(PnlBasis::R), "O" => Some(PnlBasis::O), "F" => Some(PnlBasis::F), _ => None });
    let realized = basis == Some(PnlBasis::R);
    let gas_known = gas::has_gas(ev);

    match ev.kind {
        MevKind::ArbAtomic => {
            let zero_pnl_neutral = realized && has_profit_amount && has_reasons
                && ev
                    .details
                    .get("reasons")
                    .and_then(|v| v.as_array())
                    .is_some_and(|arr| {
                        !arr.is_empty()
                            && arr.iter().all(|r| {
                                matches!(
                                    r.as_str(),
                                    Some("zero_pnl_profitable_route" | "ATOMIC_ARB_PROFIT_BELOW_GAS")
                                )
                            })
                    });
            let exact = realized && has_profit_amount && (!has_reasons || zero_pnl_neutral);
            if basis != Some(PnlBasis::O) {
                let b = if exact { "R" } else { "F" };
                if let Some(obj) = ev.details.as_object_mut() {
                    obj.insert("pnl_basis".into(), serde_json::json!(b));
                }
            }
            ev.confidence = if exact
                || (realized && has_profit_amount && gas_known && !reasons_block_confidence(ev))
            {
                Confidence::Exact
            } else {
                Confidence::Inferred
            };
        }
        MevKind::Liquidation => {
            let has_priced = ev.details.get("pnl_usd").and_then(|v| v.as_f64()).is_some();
            ev.confidence = if has_profit_amount && gas_known && realized {
                Confidence::Exact
            } else if has_priced && gas_known {
                Confidence::Inferred
            } else {
                Confidence::Inferred
            };
        }
    }
}

/// True when residual diagnostic reasons should block an Exact label.
fn reasons_block_confidence(ev: &MevEvent) -> bool {
    ev.details
        .get("reasons")
        .and_then(|v| v.as_array())
        .is_some_and(|arr| {
            arr.iter().any(|r| {
                matches!(
                    r.as_str(),
                    Some(
                        "TRANSFER_MISMATCH"
                            | "FLASHLOAN_FEE_UNRESOLVED"
                            | "PROFIT_TOKEN_AMBIGUOUS"
                            | "MULTI_ASSET_PRICING"
                            | "NATIVE_UNPRICED"
                            | "STABLE_PRICE_MISSING"
                            | "USD_PRICING_UNAVAILABLE"
                    )
                )
            })
        })
}



#[cfg(test)]
mod unresolved_token_tests {
    use super::*;
    use crate::explorer::decode::{TOKEN0_SENTINEL, TOKEN1_SENTINEL};
    use crate::explorer::test_fixtures::{
        block, swap, transfer, tx, ATK, POOL_A, POOL_B, TOKA, USDC, WNATIVE,
    };

    fn arb_opts() -> ArbTagOpts<'static> {
        ArbTagOpts {
            wrapped_native: WNATIVE,
            savax: None,
            savax_exchange_rate_wad: None,
            epoch_reward_tokens: &[],
            epoch_venue_pools: &[],
            gmx_adl_signal: false,
            rate_cache_updates: &[],
        }
    }

    /// Sanity baseline: the same two-leg USDC→TOKA→USDC cycle with fully
    /// resolved tokens classifies as an atomic arb.
    #[test]
    fn resolved_cycle_classifies() {
        let input = block(vec![tx(
            0,
            ATK,
            true,
            vec![
                swap(POOL_A, USDC, TOKA, 100, 200),
                swap(POOL_B, TOKA, USDC, 200, 110),
            ],
            vec![
                transfer(0, USDC, ATK, POOL_A, 100),
                transfer(1, TOKA, POOL_A, ATK, 200),
                transfer(2, TOKA, ATK, POOL_B, 200),
                transfer(3, USDC, POOL_B, ATK, 110),
            ],
        )]);
        let (events, _) = arb::classify_atomic_arbs(&input, &arb_opts());
        assert_eq!(events.len(), 1, "baseline cycle must classify");
    }

    /// A decode sentinel on either side of a leg means that leg is not a
    /// cycle edge, so the arb candidate is dropped.
    #[test]
    fn unresolved_sentinel_on_either_side_drops_candidate() {
        let sentinel_in = SwapFact {
            token_in: TOKEN0_SENTINEL,
            ..swap(POOL_A, USDC, TOKA, 100, 200)
        };
        let input = block(vec![tx(
            0,
            ATK,
            true,
            vec![sentinel_in, swap(POOL_B, TOKA, USDC, 200, 110)],
            vec![],
        )]);
        let (events, _) = arb::classify_atomic_arbs(&input, &arb_opts());
        assert!(
            !events.iter().any(|e| e.kind == MevKind::ArbAtomic),
            "a sentinel token_in leg must drop the arb candidate"
        );

        let sentinel_out = SwapFact {
            token_out: TOKEN1_SENTINEL,
            ..swap(POOL_B, TOKA, USDC, 200, 110)
        };
        let input = block(vec![tx(
            0,
            ATK,
            true,
            vec![swap(POOL_A, USDC, TOKA, 100, 200), sentinel_out],
            vec![],
        )]);
        let (events, _) = arb::classify_atomic_arbs(&input, &arb_opts());
        assert!(
            !events.iter().any(|e| e.kind == MevKind::ArbAtomic),
            "a sentinel token_out leg must drop the arb candidate"
        );
    }
}


/// Decoded facts for one transaction (narrowed scope: liquidation / arb /
/// backrun only; JIT, skim and keeper families are decoded-but-ignored).
#[derive(Debug, Clone, Default)]
pub struct DecodedTxFacts {
    pub transfers: Vec<TransferFact>,
    pub swaps: Vec<SwapFact>,
    pub liquidations: Vec<crate::explorer::types::LiquidationFact>,
    pub flashloans: Vec<crate::explorer::types::FlashLoanFact>,
    pub buy_collaterals: Vec<BuyCollateralFact>,
    pub oracle_updates: Vec<OracleUpdateFact>,
    pub reserve_updates: Vec<ReserveDataFact>,
    pub rate_cache_updates: Vec<RateCacheFact>,
    pub epoch_rewards: Vec<EpochRewardFact>,
    pub gmx_events: Vec<GmxEventFact>,
    /// Logs no decoder claimed. Phase 0 visibility: recorded, never acted on.
    pub unmapped_logs: Vec<UnmappedLog>,
}

fn push_swap(facts: &mut DecodedTxFacts, tx_index: u64, log_idx: u64, log: &crate::data::LogData) {
    if let Some((amm, mut s)) = decode::decode_swap(log) {
        s.tx_index = tx_index;
        s.log_index = log_idx;
        s.amm = amm;
        facts.swaps.push(s);
    }
}

/// Decode a tx's receipt logs into facts (used by ingest / scenarios).
/// `pool_tokens` = pool → (token0, token1) registry for swap direction (1.1).
/// `liquidation_protocol_aliases` remaps shared-topic0 emitters (Spark, Benqi).
pub(crate) fn decode_tx_logs_with_aliases(
    tx_index: u64,
    logs: &[crate::data::LogData],
    pool_tokens: &HashMap<Address, (Address, Address)>,
    liquidation_protocol_aliases: &HashMap<Address, &'static str>,
) -> DecodedTxFacts {
    let mut facts = DecodedTxFacts::default();
    for (log_idx, log) in logs.iter().enumerate() {
        let log_idx = log_idx as u64;
        // Set when no decoder claims this log; cleared when the GMX name-hash
        // path below claims it.
        let mut unmapped = None;
        if let Some(&topic0) = log.topics.first() {
            match decode::log_family(topic0) {
                Some(decode::LogFamily::Transfer) => {
                    if let Some(mut t) = decode::decode_transfer(log) {
                        t.tx_index = tx_index;
                        t.log_index = log_idx;
                        facts.transfers.push(t);
                    }
                }
                // Aggregator topics also emit a swap edge.
                Some(decode::LogFamily::Aggregator) | Some(decode::LogFamily::Swap) => {
                    push_swap(&mut facts, tx_index, log_idx, log);
                }
                Some(decode::LogFamily::Liquidation) => {
                    if let Some(mut l) = decode::decode_liquidation(log) {
                        l.tx_index = tx_index;
                        l.log_index = log_idx;
                        decode::remap_liquidation_protocol(&mut l, liquidation_protocol_aliases);
                        facts.liquidations.push(l);
                    }
                }
                Some(decode::LogFamily::FlashLoan) => {
                    if let Some(mut f) = decode::decode_flash_loan(log) {
                        f.tx_index = tx_index;
                        f.log_index = log_idx;
                        facts.flashloans.push(f);
                    }
                }
                Some(decode::LogFamily::BuyCollateral) => {
                    if let Some(mut b) = decode::decode_buy_collateral(log) {
                        b.tx_index = tx_index;
                        b.log_index = log_idx;
                        facts.buy_collaterals.push(b);
                    }
                }
                Some(decode::LogFamily::Oracle) => {
                    if let Some(mut o) = decode::decode_oracle_update(log) {
                        o.tx_index = tx_index;
                        o.log_index = log_idx;
                        facts.oracle_updates.push(o);
                    }
                }
                Some(decode::LogFamily::Reserve) => {
                    if let Some(mut r) = decode::decode_reserve_data(log) {
                        r.tx_index = tx_index;
                        r.log_index = log_idx;
                        facts.reserve_updates.push(r);
                    }
                }
                Some(decode::LogFamily::RateCache) => {
                    if let Some(mut rc) = decode::decode_rate_cache_update(log) {
                        rc.tx_index = tx_index;
                        rc.log_index = log_idx;
                        facts.rate_cache_updates.push(rc);
                    }
                }
                Some(decode::LogFamily::EpochReward) => {
                    if let Some(mut e) = decode::decode_epoch_reward(log) {
                        e.tx_index = tx_index;
                        e.log_index = log_idx;
                        facts.epoch_rewards.push(e);
                    }
                }
                // JIT / LB / keeper / V2-pair families are decoded by the
                // family table but intentionally ignored by the narrowed
                // classifier; they are not "unmapped".
                _ => {}
            }
        } else {
            // Anonymous log (no indexed signature) — also unmapped.
            unmapped = Some(UnmappedLog {
                tx_index,
                log_index: log_idx,
                emitter: log.address,
                topic0: None,
            });
        }
        // GMX EventEmitter keys eventNameHash on topics[1]; topic0 is not stable.
        if let Some(mut g) = decode::decode_gmx_event(log) {
            g.tx_index = tx_index;
            g.log_index = log_idx;
            facts.gmx_events.push(g);
            unmapped = None;
        }
        if let Some(u) = unmapped {
            facts.unmapped_logs.push(u);
        }
    }
    decode::attach_swap_tokens(&mut facts.swaps, &facts.transfers, pool_tokens);
    // drop aggregator edges already covered by DEX swap edges.
    decode::dedup_aggregator_facts(&mut facts.swaps);
    // V2 flash swaps have no log event; infer them from the transfer stream
    // only when no explicit provider already funded the tx.
    if facts.flashloans.is_empty() {
        if let Some(mut fl) = decode::infer_v2_flash_swap(&facts.swaps, &facts.transfers) {
            fl.tx_index = tx_index;
            facts.flashloans.push(fl);
        }
    }
    facts
}

pub(crate) fn filter_unresolved(events: Vec<MevEvent>) -> Vec<MevEvent> { events }
