//! Explorer ingest — block/receipt fetch, decode, classify, persist.
//!
//! Consumes the same `get_block_and_receipts_batch` path the scanner uses,
//! decodes logs into explorer facts, runs the classifier, and persists into
//! the explorer store. Idempotent per block (checkpoints in
//! `blocks_classified`); block hashes are stored for reorg detection, but the
//! backfill path treats its range as finalized and never unwinds; confirmation
//! lag applied before indexing.
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use alloy::primitives::{Address, B256, U256};
use futures::stream::FuturesUnordered;
use futures::StreamExt;
use tokio::sync::Semaphore;
use tracing::{debug, warn};

use crate::chain::savax::SavaxRateCache;
use crate::data::{BlockData, ReceiptData, TxData};
use crate::explorer::classify::{self, BlockContext, BlockInput, TxInput};
use crate::explorer::decode;
use crate::explorer::pricing::TokenUsd;
use crate::explorer::store::{
    BlockFactsInput, ExplorerStore, SwapRow, TransferRow, TxEvidenceRow, TxRow,
};
use crate::explorer::types::{MevEvent, UnmappedLog};
use crate::explorer::{RejectReason, RejectedCandidate};
use crate::progress::{JobProgress, ProgressEvent};
use crate::rpc::RpcClient;
use crate::types::ChainName;

/// Block header + txs + receipts from a single batched RPC fetch.
pub type BlockBundle = (BlockData, Vec<TxData>, Vec<ReceiptData>);

/// Per-block fetch payload for [`index_block_fetched`] (not classify [`BlockInput`]).
#[derive(Debug)]
pub struct FetchedBlockInput<'a> {
    pub block_number: u64,
    /// Override for the native price. `None` resolves it from the block's own
    /// timestamp hour (historical), which is what backfill wants.
    pub native_price: Option<f64>,
    pub token_prices: Option<HashMap<Address, TokenUsd>>,
    pub bundle: BlockBundle,
    /// Run-scoped classification context, shared across the whole backfill.
    pub ctx: &'a BlockContext,
    /// Run-scoped hourly memo so a missing historical quote is retried once
    /// per hour, not once per block.
    pub native_prices: &'a mut NativePriceMemo,
}

/// Block range and concurrency for [`run_range`].
#[derive(Debug, Clone, Copy)]
pub struct RangeRequest {
    pub from_block: u64,
    pub to_block: u64,
    pub block_concurrency: usize,
}

/// JIT open-position window: positions opened more than this many
/// blocks before the indexed block are pruned.
pub const JIT_WINDOW_BLOCKS: u64 = 1_000;

/// Ingester configuration.
#[derive(Debug, Clone)]
pub struct IngestConfig {
    pub chain: ChainName,
    pub chain_id: u64,
    /// Blocks of lag behind head before indexing (default 6 ≈ 12s on Polygon).
    pub confirmations: u64,
    /// Wrapped-native token from chain config (wrap-noise filter).
    pub wrapped_native: Address,
    /// Profit-token priority from chain config.
    pub profit_token_priority: Vec<Address>,
    /// Emitter-address → protocol label relabels for liquidation events whose
    /// topic0 is shared with another protocol (Aave-V3 ABI: Spark / Aave V2;
    /// Compound V2 ABI: Benqi qiTokens / Venus vTokens — plan P0.2 /).
    pub liquidation_protocol_aliases: HashMap<Address, &'static str>,
    /// Compound-V2-fork cToken → underlying ERC-20 (seizeTokens conversion
    /// before PnL). Shared by Benqi and Venus.
    pub c_token_underlyings: HashMap<Address, Address>,
    /// Chainlink aggregator → underlying asset (plan P1.1 / P1.4).
    pub chainlink_feeds: HashMap<Address, Address>,
    pub savax: Option<Address>,
    pub gmx_event_emitters: HashSet<Address>,
    /// GMX market tokens an ADL-adjacent arb must touch (P3.7 route linkage).
    pub gmx_market_tokens: HashSet<Address>,
    /// Extra tip/fee-recipient sinks merged with each block's coinbase so
    /// forwarded residuals to builders are not counted as searcher PnL.
    pub tip_sink_addresses: HashSet<Address>,
    /// Persist explorer-classify near-miss drops into `rejected_candidates`
    /// (same flag as scanner `record_rejections`).
    pub record_rejections: bool,
    /// Blocks per JSON-RPC batch POST during [`run_range`]. `1` fetches one
    /// block per POST.
    pub rpc_batch_blocks: usize,
    /// Causal-pair window (D12); defaults to the compiled constant.
    pub causal_window_txs: u64,
    pub causal_price_min_pct: f64,
    pub interest_lookback_blocks: u64,
}

impl IngestConfig {
    pub fn from_chain(chain: ChainName, chain_config: &crate::config::ChainConfig) -> Self {
        let wrapped_native = chain_config.wrapped_native_token.unwrap_or(Address::ZERO);
        let priority = build_profit_priority(chain_config, wrapped_native);
        // `LiquidationFact.protocol` is a borrowed `&'static str`, so config
        // labels are interned once here. The leak is bounded by the config: a
        // handful of aliases per chain, at process start. Removing it means
        // turning `protocol` into an owned String across decode/classify.
        let intern = |s: &str| -> &'static str { Box::leak(s.to_owned().into_boxed_str()) };
        let mut liquidation_protocol_aliases = HashMap::new();
        if let Some(v2) = chain_config.aave_v2_pool {
            liquidation_protocol_aliases.insert(v2, "aave_v2");
        }
        if let Some(spark) = chain_config.spark_pool {
            liquidation_protocol_aliases.insert(spark, "spark");
        }
        if let Some(aliases) = &chain_config.liquidation_protocol_aliases {
            liquidation_protocol_aliases.extend(aliases.iter().map(|(a, l)| (*a, intern(l))));
        }
        let chainlink_feeds = chain_config.chainlink_feeds.clone().unwrap_or_default();
        let c_token_underlyings = chain_config.c_token_underlyings.clone().unwrap_or_default();
        let gmx_event_emitters = chain_config
            .gmx_event_emitters
            .clone()
            .unwrap_or_default()
            .into_iter()
            .collect();
        let gmx_market_tokens = chain_config
            .gmx_market_tokens
            .clone()
            .unwrap_or_default()
            .into_iter()
            .collect();
        IngestConfig {
            chain,
            chain_id: chain.chain_id(),
            confirmations: 6,
            wrapped_native,
            profit_token_priority: priority,
            liquidation_protocol_aliases,
            c_token_underlyings,
            chainlink_feeds,
            savax: chain_config.savax,
            gmx_event_emitters,
            gmx_market_tokens,
            tip_sink_addresses: HashSet::new(),
            record_rejections: false,
            rpc_batch_blocks: 1,
            causal_window_txs: crate::explorer::classify::CAUSAL_WINDOW_TXS,
            causal_price_min_pct: crate::explorer::classify::CAUSAL_PRICE_MIN_PCT,
            interest_lookback_blocks: crate::explorer::interest_attr::LOOKBACK_BLOCKS,
        }
    }

    /// `from_chain` plus the explorer/backtest runtime overlays used by
    /// historical `explorer index` (CLI backfill).
    pub fn from_app_config(
        chain: ChainName,
        chain_config: &crate::config::ChainConfig,
        config: &crate::config::Config,
    ) -> Self {
        let mut cfg = Self::from_chain(chain, chain_config);
        cfg.confirmations = config.explorer.confirmations;
        cfg.rpc_batch_blocks = config.effective_rpc(chain).rpc_batch_blocks;
        cfg.record_rejections = config.backtest.record_rejections;
        cfg.tip_sink_addresses = config.explorer.tip_sink_addresses.iter().cloned().collect();
        cfg.causal_window_txs = config.explorer.causal_window_txs;
        cfg.causal_price_min_pct = config.explorer.causal_price_min_pct;
        cfg.interest_lookback_blocks = config.explorer.interest_lookback_blocks;
        cfg
    }
}

/// Native-token USD for one hour, plus whether it is only an approximation.
#[derive(Debug, Clone, Copy)]
pub struct ResolvedNativePrice {
    pub usd: Option<f64>,
    /// True when no exact-hour historical quote existed and a nearby or
    /// current quote was used instead.
    pub approximate: bool,
}

/// Run-scoped memo for [`native_price_at`], keyed by hour. Keeps a failing
/// historical lookup from re-hitting the network on every block of that hour.
#[derive(Debug, Default)]
#[allow(dead_code)]
pub struct NativePriceMemo(HashMap<u64, ResolvedNativePrice>);

/// Profit-token priority: the chain's stable majors (from `chains.toml`) then
/// wrapped native. An empty chain list falls through to the largest-delta
/// selection in `select_profit_token`.
fn build_profit_priority(
    chain_config: &crate::config::ChainConfig,
    wrapped_native: Address,
) -> Vec<Address> {
    let mut v = chain_config
        .profit_stable_tokens
        .clone()
        .unwrap_or_default();
    if !wrapped_native.is_zero() {
        v.push(wrapped_native);
    }
    v.retain(|a| !a.is_zero());
    v
}

/// Token0/token1 map plus V2-like skim-eligible and epoch-venue pairs.
#[derive(Debug, Clone, Copy)]
pub struct PoolViews<'a> {
    pub tokens: &'a HashMap<Address, (Address, Address)>,
    pub v2_like: &'a HashSet<Address>,
    /// Pharaoh / Blackhole pools for plan P3.15.
    pub epoch_venue: &'a HashSet<Address>,
    /// Known V3-style pool fee tiers in bps (JIT fee capture).
    pub fee_bps: &'a HashMap<Address, u32>,
    /// Pool → normalized DEX name for realized cross-DEX metadata.
    pub dex_name: &'a HashMap<Address, String>,
}

/// Result of indexing one block.
#[derive(Debug, Clone)]
pub struct IndexedBlock {
    pub block: u64,
    pub ops: usize,
}

/// Outcome of a historical `run_range` backfill.
#[derive(Debug, Clone, Default)]
pub struct RangeOutcome {
    pub blocks_processed: u64,
    pub ops: u64,
    /// Blocks whose fetch or persist failed after retries and were skipped,
    /// sorted ascending. A re-run of the same range fills the gap via
    /// `unclassified_blocks`.
    pub skipped_blocks: Vec<u64>,
}

/// Fetch block + receipts (batched JSON-RPC POST).
pub async fn fetch_block_bundle(rpc: &RpcClient, block_number: u64) -> anyhow::Result<BlockBundle> {
    rpc.get_block_and_receipts_batch(block_number).await
}

/// Build the run-scoped classification context once per backfill session.
///
/// The registry maps/sets are cloned here once per backfill, not per block.
fn run_block_context(cfg: &IngestConfig, pools: PoolViews<'_>) -> BlockContext {
    BlockContext {
        chain: cfg.chain.to_string(),
        pool_tokens: pools.tokens.clone(),
        pool_dex: pools.dex_name.clone(),
        lending_pools: HashSet::new(),
        comptroller_markets: HashSet::new(),
        liquidation_protocol_aliases: cfg.liquidation_protocol_aliases.clone(),
        c_token_underlyings: cfg.c_token_underlyings.clone(),
        chainlink_feeds: cfg.chainlink_feeds.clone(),
        savax: cfg.savax,
        gmx_event_emitters: cfg.gmx_event_emitters.clone(),
        gmx_market_tokens: cfg.gmx_market_tokens.clone(),
        tip_sink_addresses: cfg.tip_sink_addresses.clone(),
        stable_usd_tokens: HashSet::new(),
        native_wrapped: cfg.wrapped_native,
        profit_policy: crate::explorer::profit::ProfitTokenPolicy {
            priority: cfg.profit_token_priority.clone(),
            wrapped_native: cfg.wrapped_native,
            weth: cfg.wrapped_native,
        },
        causal_window_txs: cfg.causal_window_txs,
        causal_price_min_pct: cfg.causal_price_min_pct,
    }
}

/// Per-block indexing request for [`index_block`].
pub struct IndexBlockRequest<'a> {
    pub rpc: &'a RpcClient,
    pub store: &'a ExplorerStore,
    pub cfg: &'a IngestConfig,
    pub pools: PoolViews<'a>,
    pub ctx: &'a BlockContext,
    pub block_number: u64,
    /// Override for the native price; `None` resolves it per block timestamp.
    pub native_price: Option<f64>,
    pub token_prices: Option<HashMap<Address, TokenUsd>>,
    pub savax_rates: &'a mut SavaxRateCache,
    pub qi_rates: &'a mut crate::explorer::benqi_liq::QiRateCache,
    pub native_prices: &'a mut NativePriceMemo,
}

/// Fetch one block + receipts, decode, classify, persist. Idempotent: an
/// already-classified block is skipped. When `token_prices` is `None`, USD
/// prices for the block's profit tokens are warmed on demand.
pub async fn index_block(req: IndexBlockRequest<'_>) -> anyhow::Result<IndexedBlock> {
    let IndexBlockRequest {
        rpc,
        store,
        cfg,
        pools,
        ctx,
        block_number,
        native_price,
        token_prices: _,
        savax_rates,
        qi_rates,
        native_prices: _,
    } = req;
    if store.block_classified(block_number)? {
        // A classified block is normally skipped. Re-check the canonical hash
        // first so a live caller can re-index a reorged block instead of
        // silently keeping the abandoned-chain facts. A failed header lookup
        // keeps the old skip semantics (the backfill treats finalized blocks
        // as done), so this never turns a skip into an error.
        match rpc.get_block_hash(block_number).await {
            Ok(canonical) => {
                if store.reconcile_block_hash(block_number, &format!("{canonical:#x}"))? {
                    warn!(
                        block = block_number,
                        "reorg: stored hash differs from the canonical hash; \
                         unwound stale facts and re-indexing"
                    );
                } else {
                    debug!(block = block_number, "already classified, skipping");
                    return Ok(IndexedBlock {
                        block: block_number,
                        ops: 0,
                    });
                }
            }
            Err(e) => {
                warn!(
                    block = block_number,
                    error = %e,
                    "reorg hash check failed; keeping the classified block skipped"
                );
                return Ok(IndexedBlock {
                    block: block_number,
                    ops: 0,
                });
            }
        }
    }

    let bundle = fetch_block_bundle(rpc, block_number).await?;
    index_block_fetched(
        rpc,
        store,
        cfg,
        pools,
        FetchedBlockInput {
            block_number,
            native_price,
            token_prices: None,
            bundle,
            ctx,
            native_prices: &mut NativePriceMemo::default(),
        },
        savax_rates,
        qi_rates,
    )
    .await
}

struct DecodedTxs {
    tx_inputs: Vec<TxInput>,
    tx_rows: Vec<TxRow>,
    swap_rows: Vec<SwapRow>,
    transfer_rows: Vec<TransferRow>,
    /// Logs no decoder claimed, across the whole block. Recorded on the
    /// op-producing txs' evidence payloads; summarised once per block.
    unmapped_logs: Vec<UnmappedLog>,
    /// WP5: reverted arb-shaped attempts (status=0) kept as revert-gas evidence
    /// only — never as P&L events.
    failed_arb_rejects: Vec<RejectedCandidate>,
}

fn decode_successful_txs(
    block_number: u64,
    txs: &[TxData],
    receipts: &[ReceiptData],
    pools: PoolViews<'_>,
    cfg: &IngestConfig,
    base_fee_gwei: Option<f64>,
) -> DecodedTxs {
    let receipt_by_index: HashMap<u64, &ReceiptData> =
        receipts.iter().map(|r| (r.tx_index, r)).collect();
    let mut out = DecodedTxs {
        tx_inputs: Vec::with_capacity(txs.len()),
        tx_rows: Vec::with_capacity(txs.len()),
        swap_rows: Vec::new(),
        transfer_rows: Vec::new(),
        unmapped_logs: Vec::new(),
        failed_arb_rejects: Vec::new(),
    };
    for tx in txs {
        let Some(receipt) = receipt_by_index.get(&tx.index).copied() else {
            continue;
        };
        let max_priority_gwei = tx
            .max_priority_fee_per_gas
            .map(|p| p as f64 / 1e9)
            .unwrap_or(0.0);
        if !receipt.status {
            // WP5: a reverted transaction cannot carry realized P&L, but an
            // arb-shaped route that burned gas is evidence of a failed attempt.
            // Keep it in `rejected_candidates` with `revert_gas_cost_wei`;
            // never turn it into a `MevEvent` (that would invent profit/loss).
            if cfg.record_rejections {
                let failed_facts = classify::decode_tx_logs_with_aliases(
                    tx.index,
                    &receipt.logs,
                    pools.tokens,
                    &cfg.liquidation_protocol_aliases,
                );
                if failed_facts.swaps.len() >= 2 {
                    let effective_gwei =
                        effective_gas_gwei(tx, receipt, base_fee_gwei, max_priority_gwei);
                    let gas_wei = U256::from(receipt.gas_used)
                        .saturating_mul(U256::from((effective_gwei * 1e9).round() as u128));
                    out.failed_arb_rejects.push(RejectedCandidate {
                        block_number,
                        tx_index: Some(tx.index),
                        strategy: "explorer_classify".to_string(),
                        pool_a: failed_facts.swaps.first().map(|s| format!("{:#x}", s.pool)),
                        pool_b: failed_facts.swaps.get(1).map(|s| format!("{:#x}", s.pool)),
                        reject_reason: RejectReason::RepayFailed.as_str().to_string(),
                        detail: Some(format!(
                            "reverted arb attempt: status=0, {} swap legs",
                            failed_facts.swaps.len()
                        )),
                        revert_gas_cost_wei: u128::try_from(gas_wei).ok(),
                        created_at: crate::utils::epoch_secs(),
                        ..Default::default()
                    });
                }
            }
            continue;
        }
        let mut facts = classify::decode_tx_logs_with_aliases(
            tx.index,
            &receipt.logs,
            pools.tokens,
            &cfg.liquidation_protocol_aliases,
        );
        let effective_gwei = effective_gas_gwei(tx, receipt, base_fee_gwei, max_priority_gwei);
        let priority_gwei = if tx.max_priority_fee_per_gas.is_some() {
            max_priority_gwei.min(effective_gwei)
        } else {
            (effective_gwei - base_fee_gwei.unwrap_or(0.0)).max(0.0)
        };
        out.tx_rows.push(TxRow {
            hash: tx.hash,
            tx_index: tx.index,
            from: tx.from,
            to: tx.to,
            success: receipt.status,
            gas_used: receipt.gas_used,
            effective_gas_price_gwei: effective_gwei,
            priority_fee_gwei: priority_gwei,
            value: tx.value,
        });
        for s in &facts.swaps {
            out.swap_rows.push(SwapRow {
                tx_index: s.tx_index,
                log_index: s.log_index,
                pool: s.pool,
                amm: s.amm,
                token_in: s.token_in,
                token_out: s.token_out,
                amount_in: s.amount_in,
                amount_out: s.amount_out,
            });
        }
        for t in &facts.transfers {
            out.transfer_rows.push(TransferRow {
                tx_index: t.tx_index,
                log_index: t.log_index,
                token: t.token,
                from: t.from,
                to: t.to,
                amount: t.amount,
            });
        }
        out.unmapped_logs.append(&mut facts.unmapped_logs);
        out.tx_inputs.push(TxInput {
            tx_index: tx.index,
            tx_hash: tx.hash,
            from: tx.from,
            to: tx.to,
            success: receipt.status,
            gas_used: receipt.gas_used,
            effective_gas_price_gwei: effective_gwei,
            value: tx.value,
            log_emitters: receipt.logs.iter().map(|l| l.address).collect(),
            transfers: facts.transfers,
            swaps: facts.swaps,
            liquidations: facts.liquidations,
            flashloans: facts.flashloans,
            buy_collaterals: facts.buy_collaterals,
            oracle_updates: facts.oracle_updates,
            reserve_updates: facts.reserve_updates,
            rate_cache_updates: facts.rate_cache_updates,
            epoch_rewards: facts.epoch_rewards,
            gmx_events: facts.gmx_events,
        });
    }
    out
}

/// Prefer the receipt's `effectiveGasPrice`, then the tx's legacy `gasPrice`,
/// and only fall back to `base_fee + max_priority_fee` when the node omitted both.
fn effective_gas_gwei(
    tx: &TxData,
    receipt: &ReceiptData,
    base_fee_gwei: Option<f64>,
    max_priority_gwei: f64,
) -> f64 {
    receipt
        .effective_gas_price
        .or(tx.gas_price)
        .map(|p| p as f64 / 1e9)
        .unwrap_or_else(|| base_fee_gwei.unwrap_or(0.0).max(0.0) + max_priority_gwei)
}

#[allow(dead_code)]
fn persist_mode_b_lookback(store: &ExplorerStore, block_number: u64, txs: &[TxInput]) {
    let mut oracle_rows: Vec<(Address, i128)> = Vec::new();
    let mut reserve_rows: Vec<(Address, U256)> = Vec::new();
    for t in txs {
        for o in &t.oracle_updates {
            oracle_rows.push((o.feed, o.answer));
        }
        for r in &t.reserve_updates {
            reserve_rows.push((r.reserve, r.variable_borrow_rate));
        }
    }
    if let Err(e) = store.record_oracle_answers(block_number, &oracle_rows) {
        tracing::warn!(
            block = block_number,
            error = %e,
            "failed to persist oracle answers for mode-B lookback"
        );
    }
    if let Err(e) = store.record_reserve_rates(block_number, &reserve_rows) {
        tracing::warn!(
            block = block_number,
            error = %e,
            "failed to persist reserve rates for mode-B lookback"
        );
    }
}

/// Decode, classify, and persist a pre-fetched block bundle. Callers that
/// overlap RPC fetches must still invoke this in ascending block order so
/// JIT / oracle / interest lookbacks stay coherent.
pub async fn index_block_fetched(
    _rpc: &RpcClient,
    store: &ExplorerStore,
    cfg: &IngestConfig,
    pools: PoolViews<'_>,
    input: FetchedBlockInput<'_>,
    savax_rates: &mut SavaxRateCache,
    _qi_rates: &mut crate::explorer::benqi_liq::QiRateCache,
) -> anyhow::Result<IndexedBlock> {
    let FetchedBlockInput {
        block_number,
        native_price,
        token_prices: _,
        bundle,
        ctx,
        native_prices: _,
    } = input;
    let (block_data, txs, receipts) = bundle;
    // Reorg guard for callers that already have the bundle (both backfill
    // paths): if the stored hash for this height changed, remove the stale
    // facts before they mix with the new block. This also replaces the
    // `INSERT OR IGNORE` stale-hash window (R3).
    if store.reconcile_block_hash(block_number, &format!("{:#x}", block_data.hash))? {
        warn!(
            block = block_number,
            "reorg: stored hash differs from the fetched hash; \
             unwound stale facts before re-indexing"
        );
    }
    let native = match native_price {
        Some(usd) => ResolvedNativePrice {
            usd: Some(usd),
            approximate: false,
        },
        None => ResolvedNativePrice { usd: None, approximate: false },
    };
    let base_fee_gwei = block_data.base_fee_per_gas.map(|b| b as f64 / 1e9);
    let DecodedTxs {
        tx_inputs,
        tx_rows,
        swap_rows,
        transfer_rows,
        unmapped_logs,
        failed_arb_rejects,
    } = decode_successful_txs(block_number, &txs, &receipts, pools, cfg, base_fee_gwei);
    if !unmapped_logs.is_empty() {
        let mut by_topic: HashMap<B256, usize> = HashMap::new();
        for u in &unmapped_logs {
            if let Some(topic0) = u.topic0 {
                *by_topic.entry(topic0).or_default() += 1;
            }
        }
        let distinct = by_topic.len();
        let mut ranked: Vec<(B256, usize)> = by_topic.into_iter().collect();
        ranked.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        let sample: Vec<String> = ranked
            .iter()
            .take(3)
            .map(|(topic0, n)| format!("{topic0:#x}x{n}"))
            .collect();
        debug!(
            block = block_number,
            logs = unmapped_logs.len(),
            topics = distinct,
            sample = ?sample,
            "receipt logs with no decoder (kept in tx_evidence for op txs)"
        );
    }

    let _ = (savax_rates, _qi_rates);
    let input = BlockInput {
        block_number,
        ts: block_data.timestamp,
        base_fee_gwei,
        facts: crate::explorer::classify::BlockFacts {
            txs: tx_inputs,
            unmapped_logs: unmapped_logs.clone(),
            spender_owners: HashMap::new(),
            c_token_underlyings: HashMap::new(),
        },
        ctx: ctx.clone(),
    };

    let events: Vec<MevEvent> = crate::explorer::classify::filter_unresolved(crate::explorer::classify_block(&input));
    blocking_store(|| -> anyhow::Result<()> {
        if cfg.record_rejections && !failed_arb_rejects.is_empty() {
            let chain_str = cfg.chain.to_string();
            let run_id = format!("explorer-index-{block_number}");
            let tx = store.connection().unchecked_transaction()?;
            for r in failed_arb_rejects.iter() {
                if let Err(e) = store.insert_rejected_candidate(&run_id, &chain_str, r) {
                    tracing::warn!("explorer_classify reject insert failed: {e}");
                }
            }
            tx.commit()?;
        }
        Ok(())
    })?;
    let ops = events.len();
    let tx_index_by_hash: HashMap<B256, u64> = txs.iter().map(|t| (t.hash, t.index)).collect();

    let mut evidence_tx_indices: BTreeSet<u64> = events.iter().map(|e| e.tx_index).collect();
    for ev in &events {
        for victim in &ev.victim_hashes {
            if let Some(idx) = tx_index_by_hash.get(victim) {
                evidence_tx_indices.insert(*idx);
            }
        }
    }
    let mut tx_evidence = build_tx_evidence(
        cfg.chain,
        block_number,
        &txs,
        &receipts,
        &evidence_tx_indices,
        &transfer_rows,
        &swap_rows,
    );
    let mut seen_evidence = HashSet::new();
    tx_evidence.retain(|row| seen_evidence.insert(row.tx_hash));

    blocking_store(|| -> anyhow::Result<()> {
        store
            .insert_block_facts(BlockFactsInput {
                block_number,
                block_hash: &block_data.hash,
                ts: block_data.timestamp,
                base_fee_gwei,
                tx_count: txs.len(),
                txs: &tx_rows,
                swaps: &swap_rows,
                transfers: &transfer_rows,
                events: &events,
                tx_evidence: &tx_evidence,
                native_price_usd: native.usd,
                native_price_approximate: native.approximate,
                token_prices: &std::collections::HashMap::new(),
            })
            .map(|_| ())
    })?;

    Ok(IndexedBlock {
        block: block_number,
        ops,
    })
}

/// Build offline-verification payloads for the transactions that produced MEV
/// ops. Trace methods are not part of the block+receipt ingest path, so their
/// sections are explicit `null` values with an availability reason instead of
/// silently looking like an empty call tree.
fn build_tx_evidence(
    chain: ChainName,
    block_number: u64,
    txs: &[TxData],
    receipts: &[ReceiptData],
    op_tx_indices: &BTreeSet<u64>,
    transfers: &[TransferRow],
    swaps: &[SwapRow],
) -> Vec<TxEvidenceRow> {
    if op_tx_indices.is_empty() {
        return Vec::new();
    }
    let tx_by_index: HashMap<u64, &TxData> = txs.iter().map(|t| (t.index, t)).collect();
    let receipt_by_index: HashMap<u64, &ReceiptData> =
        receipts.iter().map(|r| (r.tx_index, r)).collect();
    let mut out = Vec::with_capacity(op_tx_indices.len());
    for tx_index in op_tx_indices {
        let Some(tx) = tx_by_index.get(tx_index) else {
            continue;
        };
        let Some(receipt) = receipt_by_index.get(tx_index) else {
            continue;
        };
        let transaction = serde_json::json!({
            "hash": format!("{:#x}", tx.hash),
            "block_number": block_number,
            "tx_index": tx.index,
            "type": tx.tx_type,
            "from": format!("{:#x}", tx.from),
            "to": tx.to.map(|a| format!("{a:#x}")),
            "value_wei": tx.value.to_string(),
            "input": format!("0x{}", hex::encode(tx.input.as_ref())),
            "gas_limit": tx.gas_limit,
            "max_fee_per_gas_wei": tx.max_fee_per_gas.to_string(),
            "max_priority_fee_per_gas_wei": tx.max_priority_fee_per_gas.map(|v| v.to_string()),
            "gas_price_wei": tx.gas_price.map(|v| v.to_string()),
            "nonce": tx.nonce,
            "access_list": tx.access_list.iter().map(|item| serde_json::json!({
                "address": format!("{:#x}", item.address),
                "storage_keys": item.slots.iter().map(|s| format!("{s:#x}")).collect::<Vec<_>>(),
            })).collect::<Vec<_>>(),
            "authorization_list": tx.authorization_list.iter().map(|a| serde_json::json!({
                "chain_id": a.chain_id.to_string(),
                "address": format!("{:#x}", a.address),
                "nonce": a.nonce,
                "y_parity": a.y_parity,
                "r": a.r.to_string(),
                "s": a.s.to_string(),
            })).collect::<Vec<_>>(),
        });
        let receipt_json = serde_json::json!({
            "block_hash": receipt.block_hash.map(|h| format!("{h:#x}")),
            "status": receipt.status,
            "gas_used": receipt.gas_used,
            "cumulative_gas_used": receipt.cumulative_gas_used,
            "effective_gas_price_wei": receipt.effective_gas_price.map(|v| v.to_string()),
            "contract_address": receipt.contract_address.map(|a| format!("{a:#x}")),
        });
        let event_logs: Vec<serde_json::Value> = receipt
            .logs
            .iter()
            .enumerate()
            .map(|(position, log)| {
                serde_json::json!({
                    "log_index": log.log_index,
                    "tx_log_position": position,
                    "address": format!("{:#x}", log.address),
                    "topics": log.topics.iter().map(|t| format!("{t:#x}")).collect::<Vec<_>>(),
                    "data": format!("0x{}", hex::encode(log.data.as_ref())),
                })
            })
            .collect();
        let token_transfers: Vec<serde_json::Value> = transfers
            .iter()
            .filter(|t| t.tx_index == *tx_index)
            .map(|t| {
                serde_json::json!({
                    "log_index": t.log_index,
                    "token": format!("{:#x}", t.token),
                    "from": format!("{:#x}", t.from),
                    "to": format!("{:#x}", t.to),
                    "amount_raw": t.amount.to_string(),
                })
            })
            .collect();
        let swap_events: Vec<serde_json::Value> = swaps
            .iter()
            .filter(|s| s.tx_index == *tx_index)
            .map(|s| {
                serde_json::json!({
                    "log_index": s.log_index,
                    "pool": format!("{:#x}", s.pool),
                    "amm": s.amm.as_str(),
                    "token_in": format!("{:#x}", s.token_in),
                    "token_out": format!("{:#x}", s.token_out),
                    "amount_in_raw": s.amount_in.to_string(),
                    "amount_out_raw": s.amount_out.to_string(),
                })
            })
            .collect();
        // Logs no decoder claimed. Kept explicitly so a reader can tell
        // "nothing was there" from "we could not see it" — the distinction
        // that hid the Pharaoh `ClaimRewards`/`TransferBatch` path.
        let unmapped_logs: Vec<serde_json::Value> = receipt
            .logs
            .iter()
            .filter(|log| !decode::is_mapped_log(log))
            .map(|log| {
                serde_json::json!({
                    "log_index": log.log_index,
                    "address": format!("{:#x}", log.address),
                    "topic0": log.topics.first().map(|topic0| format!("{topic0:#x}")),
                    "topic_count": log.topics.len(),
                    "data_bytes": log.data.len(),
                })
            })
            .collect();
        let payload = serde_json::json!({
            "export_version": 1,
            "chain": chain.to_string(),
            "block_number": block_number,
            "tx_hash": format!("{:#x}", tx.hash),
            "tx_index": tx.index,
            "transaction": transaction,
            "receipt": receipt_json,
            "event_logs": event_logs,
            "token_transfers": token_transfers,
            "swap_events": swap_events,
            "unmapped_logs": unmapped_logs,
            "internal_calls": serde_json::Value::Null,
            "internal_transactions": serde_json::Value::Null,
            "trace": {
                "status": "unavailable",
                "reason": "Ingest stores block and receipt data but does not call a trace RPC.",
                "required_methods": ["debug_traceTransaction", "trace_transaction"],
            },
        });
        out.push(TxEvidenceRow {
            tx_hash: tx.hash,
            tx_index: tx.index,
            payload_json: payload.to_string(),
        });
    }
    out
}

/// cursor for both arms.
fn settle_pipelined_persist(
    block: u64,
    result: anyhow::Result<IndexedBlock>,
    skipped: &mut BTreeSet<u64>,
) -> anyhow::Result<IndexedBlock> {
    if result.is_err() {
        skipped.insert(block);
    }
    result
}

/// Historical / range backfill: index every block in `[from_block, to_block]`
/// (inclusive), clamped to `head − confirmations`. Idempotent via
/// `blocks_classified` and gap-resumable — an interrupted backfill can be
/// re-run over the same range and it will pick up where it left off.
///
/// When `block_concurrency > 1`, overlaps up to that many batched
/// block+receipts RPC fetches while classify/persist stays in ascending
/// block order (oracle / interest lookbacks require it).
///
/// Feeds the all-time revenue report: without history in the store the report
/// has nothing to show.
///
/// Everything in the range is treated as finalized once it lags
/// `confirmations`. Profit and native/gas USD are priced at the block's own
/// timestamp hour (Llama). A per-block persist failure is logged and skipped
/// (recorded in `skipped_blocks`) instead of aborting the whole range.
///
/// Reorg behavior: the range is not proactively scanned for forks, but every
/// block that is actually (re-)indexed is hashed-checked. If the stored hash
/// differs from the fetched canonical hash, `reconcile_block_hash` unwinds
/// that block's facts before the new block is persisted, so a re-run heals a
/// reorg instead of mixing two chains.
pub async fn run_range(
    rpc: &RpcClient,
    store: &ExplorerStore,
    cfg: &IngestConfig,
    pools: PoolViews<'_>,
    range: RangeRequest,
    progress: &dyn JobProgress,
) -> anyhow::Result<RangeOutcome> {
    let RangeRequest {
        from_block,
        to_block,
        block_concurrency,
    } = range;
    let ctx = run_block_context(cfg, pools);
    if to_block < from_block {
        anyhow::bail!("to_block ({to_block}) < from_block ({from_block})");
    }
    // A failed head fetch cannot be skipped: nothing can be indexed without a
    // safe tip, so it must surface instead of clamping to `to_block`.
    let tip = rpc.get_block_number().await?;
    let safe_tip = tip.saturating_sub(cfg.confirmations);
    let end = to_block.min(safe_tip);
    if end < from_block {
        warn!(
            from_block,
            to_block,
            safe_tip,
            confirmations = cfg.confirmations,
            "range end is inside the confirmation lag — nothing to index yet"
        );
        return Ok(RangeOutcome::default());
    }

    let total = end - from_block + 1;
    let missing = store.unclassified_blocks(from_block, end)?;
    let mut outcome = RangeOutcome::default();
    let t0 = std::time::Instant::now();
    let mut last_emit = t0;
    // Emit every concurrency stride or ~1s wall-clock, whichever comes first.
    let emit_stride = (block_concurrency.max(1) as u64).max(1);
    let mut emit_progress = |done: u64, ops: u64, force: bool| {
        let due = force
            || done == 0
            || done == total
            || done.is_multiple_of(emit_stride)
            || last_emit.elapsed() >= std::time::Duration::from_secs(1);
        if !due {
            return;
        }
        let mut evt = ProgressEvent::stage("backfill");
        evt.done = Some(done);
        evt.total = Some(total);
        evt.ops = Some(ops);
        evt.elapsed_ms = Some(t0.elapsed().as_millis() as u64);
        progress.emit(evt);
        last_emit = std::time::Instant::now();
    };
    emit_progress(0, 0, true);

    if missing.is_empty() {
        store.set_sync_state(cfg.chain_id, tip, end)?;
        if total > 0 {
            emit_progress(total, 0, true);
        }
        let mut done = ProgressEvent::stage("complete");
        done.ops = Some(0);
        done.elapsed_ms = Some(t0.elapsed().as_millis() as u64);
        progress.emit(done);
        return Ok(outcome);
    }

    let mut savax_rates = SavaxRateCache::default();
    let mut qi_rates = crate::explorer::benqi_liq::QiRateCache::default();
    // Native USD is resolved per block from its own timestamp hour, so
    // backfilled gas is priced historically. The memo bounds failed lookups to
    // one per hour.
    let mut native_prices = NativePriceMemo::default();
    // Blocks dropped because their fetch/index failed after retries. Both the
    // serial and pipelined paths record them so a re-run fills the gap.
    let mut skipped: BTreeSet<u64> = BTreeSet::new();
    let cap = block_concurrency.max(1).min(missing.len());
    // One POST of `chunk` blocks. In-flight blocks stay at `cap`: a chunk of
    // 32 with concurrency 32 is one POST, not 32×32.
    let chunk = cfg.rpc_batch_blocks.max(1).min(cap);
    if cap <= 1 {
        for &block in &missing {
            let indexed = match index_block(IndexBlockRequest {
                rpc,
                store,
                cfg,
                pools,
                ctx: &ctx,
                block_number: block,
                native_price: None,
                token_prices: None,
                savax_rates: &mut savax_rates,
                qi_rates: &mut qi_rates,
                native_prices: &mut native_prices,
            })
            .await
            {
                Ok(indexed) => indexed,
                Err(e) => {
                    warn!(
                        block,
                        error = %e,
                        "backfill block failed after retries; skipping \
                         (re-run the same range later to fill the gap)"
                    );
                    skipped.insert(block);
                    let done = block - from_block + 1;
                    emit_progress(done, outcome.ops, done == total);
                    continue;
                }
            };
            outcome.blocks_processed += 1;
            outcome.ops += indexed.ops as u64;
            let done = block - from_block + 1;
            emit_progress(done, outcome.ops, done == total);
        }
    } else {
        let posts = (cap / chunk).max(1);
        let sem = Arc::new(Semaphore::new(posts));
        let mut inflight = FuturesUnordered::new();
        let mut ready: BTreeMap<u64, BlockBundle> = BTreeMap::new();
        let mut next_spawn = 0usize;
        let mut next_persist = 0usize;

        let spawn_one =
            |next_spawn: &mut usize, inflight: &mut FuturesUnordered<_>| -> anyhow::Result<()> {
                if *next_spawn >= missing.len() {
                    return Ok(());
                }
                let end = (*next_spawn + chunk).min(missing.len());
                let blocks = missing[*next_spawn..end].to_vec();
                *next_spawn = end;
                let sem = sem.clone();
                let rpc = rpc.clone();
                inflight.push(async move {
                    // Return the chunk's block list alongside the result so a
                    // failed fetch is attributable to blocks that can be skipped.
                    let chunk_blocks = blocks.clone();
                    let result = async {
                        let _permit = sem
                            .acquire_owned()
                            .await
                            .map_err(|e| anyhow::anyhow!("backfill fetch semaphore closed: {e}"))?;
                        let rows = if blocks.len() == 1 {
                            vec![(blocks[0], fetch_block_bundle(&rpc, blocks[0]).await?)]
                        } else {
                            let fetched = rpc.get_blocks_and_receipts_batch(&blocks).await?;
                            if fetched.len() != blocks.len() {
                                anyhow::bail!(
                                    "batch returned {} blocks, expected {}",
                                    fetched.len(),
                                    blocks.len()
                                );
                            }
                            blocks.into_iter().zip(fetched).collect()
                        };
                        Ok::<_, anyhow::Error>(rows)
                    }
                    .await;
                    (chunk_blocks, result)
                });
                Ok(())
            };

        while next_spawn < missing.len() && inflight.len() < posts {
            spawn_one(&mut next_spawn, &mut inflight)?;
        }

        while next_persist < missing.len() {
            let need = missing[next_persist];
            if skipped.contains(&need) {
                next_persist += 1;
                continue;
            }
            if let Some(bundle) = ready.remove(&need) {
                let indexed = settle_pipelined_persist(
                    need,
                    index_block_fetched(
                        rpc,
                        store,
                        cfg,
                        pools,
                        FetchedBlockInput {
                            block_number: need,
                            native_price: None,
                            token_prices: None,
                            bundle,
                            ctx: &ctx,
                            native_prices: &mut native_prices,
                        },
                        &mut savax_rates,
                        &mut qi_rates,
                    )
                    .await,
                    &mut skipped,
                );
                match indexed {
                    Ok(indexed) => {
                        outcome.blocks_processed += 1;
                        outcome.ops += indexed.ops as u64;
                    }
                    Err(e) => warn!(
                        block = need,
                        error = %e,
                        "backfill block failed after retries; skipping \
                         (re-run the same range later to fill the gap)"
                    ),
                }
                next_persist += 1;
                let done = need - from_block + 1;
                emit_progress(done, outcome.ops, done == total);
                // Refill exactly like the fetch branches: a skipped persist
                // must not let the pipeline drain and bail out as stalled.
                while next_spawn < missing.len() && inflight.len() < posts {
                    spawn_one(&mut next_spawn, &mut inflight)?;
                }
                continue;
            }

            match inflight.next().await {
                Some((_chunk_blocks, Ok(rows))) => {
                    for (block, bundle) in rows {
                        ready.insert(block, bundle);
                    }
                    while next_spawn < missing.len() && inflight.len() < posts {
                        spawn_one(&mut next_spawn, &mut inflight)?;
                    }
                }
                Some((chunk_blocks, Err(e))) => {
                    // The fetch path already exhausted `retry_call` backoff.
                    // Skip the chunk, keep the pipeline full, and let a re-run
                    // heal the gap via `unclassified_blocks`.
                    warn!(
                        blocks = ?chunk_blocks,
                        error = %e,
                        "backfill chunk fetch failed after retries; skipping blocks \
                         (re-run the same range later to fill the gap)"
                    );
                    skipped.extend(chunk_blocks);
                    // Refill exactly like the success branch: without this the
                    // loop can drain `inflight` while `next_spawn` is still
                    // pending and bail out as stalled.
                    while next_spawn < missing.len() && inflight.len() < posts {
                        spawn_one(&mut next_spawn, &mut inflight)?;
                    }
                }
                None => anyhow::bail!(
                    "backfill fetch pipeline stalled waiting for block {need} \
                     (spawned {next_spawn}/{}, ready {})",
                    missing.len(),
                    ready.len()
                ),
            }
        }
    }

    outcome.skipped_blocks = skipped.into_iter().collect();
    store.set_sync_state(cfg.chain_id, tip, end)?;
    if total > 0 {
        // Report the blocks actually indexed: a run with gaps must not look
        // 100% complete.
        emit_progress(outcome.blocks_processed, outcome.ops, true);
    }
    let mut done = ProgressEvent::stage("complete");
    done.ops = Some(outcome.ops);
    done.elapsed_ms = Some(t0.elapsed().as_millis() as u64);
    progress.emit(done);
    Ok(outcome)
}

/// Run a synchronous SQLite write on a blocking context when the runtime can
/// spare the worker.
///
/// `rusqlite::Connection` is `Send` but not `Sync`, so the store cannot be
/// moved into `spawn_blocking` (the closure would need `'static` ownership of
/// a `Sync` value). `block_in_place` is the ownership-free equivalent: the
/// runtime replaces the worker while the statement runs. A current-thread
/// runtime has no spare worker, so tests take the inline path.

fn blocking_store<T>(f: impl FnOnce() -> T) -> T {
    match tokio::runtime::Handle::try_current() {
        Ok(handle) if handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => {
            tokio::task::block_in_place(f)
        }
        _ => f(),
    }
}

#[allow(dead_code)]
async fn parent_hash_for(rpc: &RpcClient, block_data: &BlockData) -> Option<B256> {
    if block_data.number == 0 {
        return None;
    }
    rpc.parent_hash_at(block_data.hash, block_data.number)
        .await
        .ok()
}

pub async fn safe_head(rpc: &RpcClient, cfg: &IngestConfig) -> anyhow::Result<u64> {
    let head = rpc.get_block_number().await?;
    Ok(head.saturating_sub(cfg.confirmations))
}

#[allow(dead_code)]
fn known_token_cache(chain_id: u64) -> std::sync::Arc<crate::cache::TokenCache> {
    use std::sync::{Arc, Mutex, OnceLock};
    static CACHE: OnceLock<Mutex<HashMap<u64, Arc<crate::cache::TokenCache>>>> = OnceLock::new();
    let map = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = map.lock().unwrap_or_else(|e| e.into_inner());
    guard
        .entry(chain_id)
        .or_insert_with(|| Arc::new(crate::cache::TokenCache::warm(chain_id)))
        .clone()
}

#[allow(dead_code)]
const LLAMA_CHUNK: usize = 50;
#[allow(dead_code)]
const LLAMA_CONCURRENCY: usize = 4;

#[allow(dead_code)]
fn llama_token_chunks(tokens: &[Address]) -> Vec<Vec<Address>> {
    tokens.chunks(LLAMA_CHUNK).map(|c| c.to_vec()).collect()
}

pub async fn warm_prices_for_tokens(
    _cfg: &IngestConfig,
    _rpc: &RpcClient,
    _tokens: &[Address],
    _ts: u64,
    _store: &ExplorerStore,
) -> anyhow::Result<HashMap<Address, TokenUsd>> {
    Ok(HashMap::new())
}
