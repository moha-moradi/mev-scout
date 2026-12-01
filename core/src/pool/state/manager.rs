use crate::chain::events::TRANSFER_TOPIC as ERC20_TRANSFER_TOPIC;
use crate::data::ExecutedLog;
use crate::pool::decoders;
use crate::pool::identity::PoolKey;
use crate::pool::math::consts::LIQUIDITY_CHANGE_THRESHOLD_DIVISOR;
use crate::pool::state::apply::SWAP_TOPIC;
use crate::pool::state::pool_types::{
    is_fee_on_transfer_token, is_rebase_token, PoolState, RateCacheEntry, UniswapV3PoolState,
};
use crate::utils::u128_from_be_bytes;
use alloy::primitives::Address;
use std::cmp;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

/// Relative shortfall between a swap's declared amount and what the token
/// contract actually transferred beyond which the token is flagged taxed.
/// Well above any modeled DEX fee, so only off-invariant shortfalls trip it.
const TAX_SHORTFALL_MARGIN: f64 = 0.05;
/// Declared amounts below this are ignored when checking tax shortfalls
/// (dust rounding noise).
const MIN_TAX_CHECK_AMOUNT: u128 = 1_000;

/// Actual ERC20 transfer totals per (pool, token), split by direction.
type TransferTotals = HashMap<(Address, Address), u128>;
/// One swap's declared amounts as seen in the event log.
#[derive(Clone, Copy)]
struct SwapDeclaration {
    pool: Address,
    token_in: Option<Address>,
    amount_in: u128,
    token_out: Option<Address>,
    amount_out: u128,
}

/// Detection scan scope for incremental arbitrage scanning.
///
/// Pool states untouched since the last detection pass cannot produce *new*
/// opportunities, so after the first full scan of a block only pairs containing
/// at least one dirty (recently-updated) pool need to be re-checked.
pub enum ScanScope<'a> {
    /// Scan every arbitrage pair (first detection pass of a block).
    Full,
    /// Restrict to pairs containing at least one pool in the given dirty set.
    Dirty(&'a HashSet<Address>),
}

impl<'a> ScanScope<'a> {
    /// Whether the pair (a, b) is in scope for this scan.
    pub fn contains_pair(&self, a: &Address, b: &Address) -> bool {
        match self {
            ScanScope::Full => true,
            ScanScope::Dirty(dirty) => dirty.contains(a) || dirty.contains(b),
        }
    }
}

/// Manages runtime pool state for all tracked pools during block replay.
///
/// Responsibilities:
/// - Stores and updates `PoolState` for every pool in the registry
/// - Maintains a `token_index` for fast token→pool lookups (used by arb detectors)
/// - Caches computed arbitrage pairs (invalidated on `add_pool`)
/// - Dispatches on-chain event logs to the appropriate state update method
///
/// `PoolManager` is the single source of truth for pool state during a run.
/// An arbitrage pair is (pool A, pool B, token in).
/// One arbitrage candidate: two pools sharing `shared_token` as the hop token
/// (`pool_a < pool_b` by address).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ArbPair {
    pub pool_a: Address,
    pub pool_b: Address,
    pub pool_a_key: Option<PoolKey>,
    pub pool_b_key: Option<PoolKey>,
    pub shared_token: Address,
}

/// Explicit record of one graph prune. `token` is `None` for the global edge
/// budget and `Some(token)` for a per-token pool cap.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairTruncation {
    pub token: Option<Address>,
    pub kept: usize,
    pub total: usize,
    pub dropped_pairs: usize,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
/// Measured transfer tax for a token, learned from replayed swaps.
pub struct TaxEstimate {
    pub bps: u16,
    pub samples: u32,
}

#[derive(Debug)]
pub struct PoolManager {
    pub(crate) pools: HashMap<Address, PoolState>,
    pub(crate) key_index: HashMap<PoolKey, Address>,
    pub(crate) chain_id: u64,
    /// token address -> list of pool addresses that trade this token
    pub(crate) token_index: HashMap<Address, Vec<Address>>,
    /// Cached arbitrage pairs (invalidated on add_pool). Shared via `Arc` so
    /// per-block detection can clone the handle instead of the whole Vec.
    pub(crate) pairs_cache: Mutex<Option<Arc<Vec<ArbPair>>>>,
    /// Explicit graph-prune records produced by the last `arbitrage_pairs`
    /// computation. Read via [`PoolManager::pair_truncations`].
    pub(crate) pair_truncations: Mutex<Vec<PairTruncation>>,
    /// Pools whose state changed since the last `take_dirty_pools` call.
    /// Used to restrict per-transaction detection to affected pairs only.
    pub(crate) dirty_pools: HashSet<Address>,
    /// Tokens learned to be transfer-taxed at runtime: declared swap
    /// amounts exceeded what the ERC20 contract actually moved. Session-only.
    /// The value is the conservative measured tax in basis points.
    pub(crate) dynamic_fot: HashMap<Address, TaxEstimate>,
    /// Apply measured transfer taxes to arb quotes (default true). When off,
    /// dynamically taxed tokens are excluded instead — the conservative
    /// pre-tax behavior. Static-registry FoT tokens are always excluded.
    pub(crate) tax_quoting: bool,
    /// Address of the wrapped native token (WMATIC/WETH/WBNB) per chain.
    pub(crate) wrapped_native: Option<Address>,
    /// Address of the Balancer V2 vault for flash loans and pool state queries.
    pub(crate) balancer_vault: Option<Address>,
    /// Pre-filter set of known pool addresses for fast log filtering.
    pub(crate) known_set: HashSet<Address>,
    /// Maximum number of pools per token when computing arbitrage pairs.
    pub(crate) max_pairs_per_token: usize,
    pub(crate) max_graph_edges: usize,
    /// Per-token overrides for max_pairs_per_token.
    /// Allows configuring different caps for high/medium/low-connectivity tokens.
    /// Key = token address, value = per-token max pairs limit.
    pub(crate) token_max_pairs: HashMap<Address, usize>,
    /// Maximum number of concurrent RPC calls during pool initialization.
    pub(crate) concurrency_limit: u32,
    /// When true, pool-state init queries use the `latest` block tag instead of
    /// a numeric block. Served by any full node (no archive requirement) — used
    /// by live mode. Backtest/replay keep numeric blocks for historical state.
    pub(crate) use_latest: bool,
    /// Active block-level undo log. `Some` while a mutating block is
    /// being processed; replaces the old "deep-clone the whole manager per
    /// block" checkpoint with pre-state captures of only the touched pools.
    undo: Option<UndoLog>,
    /// Monotone manager generation. Each atomic Live refresh applies exactly
    /// one new generation; caches derived from an older generation (pair
    /// graph, detector seeds) must never be reused across a bump.
    generation: u64,
}

/// Pre-mutation state recorded for a single block (see
/// [`PoolManager::begin_undo`]).
///
/// On a failed block, [`PoolManager::undo`] re-inserts the captured pool
/// states, removes pools added during the block, and restores the small
/// auxiliary sets — everything the previous full-manager checkpoint restored,
/// but at the cost of cloning only pools the block actually touched.
#[derive(Debug, Default)]
struct UndoLog {
    /// Pool state from before its first mutation in the block.
    previous: HashMap<Address, PoolState>,
    /// Pool addresses first inserted during the block (removed on undo).
    added: Vec<Address>,
    /// `dirty_pools` as it was when recording began.
    dirty_before: Option<HashSet<Address>>,
    /// `dynamic_fot` as it was when recording began.
    fot_before: Option<HashMap<Address, TaxEstimate>>,
    /// Token index snapshot, captured only if `add_pool` replaced an
    /// existing pool (would otherwise duplicate index entries).
    token_index_before: Option<HashMap<Address, Vec<Address>>>,
}

impl PoolManager {
    /// Create an empty pool manager with no pools loaded.
    ///
    /// Pools must be added via `add_pool` and initialized via `init_from_rpc`
    /// before use in detection.
    pub fn new() -> Self {
        PoolManager {
            pools: HashMap::new(),
            key_index: HashMap::new(),
            chain_id: 0,
            token_index: HashMap::new(),
            pairs_cache: Mutex::new(None),
            pair_truncations: Mutex::new(Vec::new()),
            dirty_pools: HashSet::new(),
            dynamic_fot: HashMap::new(),
            tax_quoting: true,
            wrapped_native: None,
            balancer_vault: None,
            known_set: HashSet::new(),
            max_pairs_per_token: 50,
            max_graph_edges: 0,
            token_max_pairs: HashMap::new(),
            concurrency_limit: 1,
            use_latest: false,
            undo: None,
            generation: 0,
        }
    }

    /// Current manager generation (0 = never refreshed).
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Stamp a new generation and invalidate every generation-derived cache.
    /// Called once per atomic refresh apply, never per pool.
    pub fn set_generation(&mut self, generation: u64) {
        self.generation = generation;
        *self.pairs_cache.lock().unwrap_or_else(|e| e.into_inner()) = None;
        self.dirty_pools.clear();
    }

    /// Start recording an undo log for the current block.
    ///
    /// While recording is active, every pool mutation funneled through
    /// [`PoolManager::pool_mut`] or [`PoolManager::add_pool`] captures the
    /// pool's pre-state once. The caller finishes a block with either
    /// [`PoolManager::end_undo`] (keep changes) or [`PoolManager::undo`]
    /// (roll back to this point). Replaces the per-block full `PoolManager`
    /// clone in the backtest hot loop.
    pub fn begin_undo(&mut self) {
        self.undo = Some(UndoLog {
            dirty_before: Some(self.dirty_pools.clone()),
            fot_before: Some(self.dynamic_fot.clone()),
            ..UndoLog::default()
        });
    }

    /// Stop recording and keep the block's changes.
    pub fn end_undo(&mut self) {
        self.undo = None;
    }

    /// Roll all recorded pool mutations back to the state captured by
    /// `begin_undo`, then stop recording.
    pub fn undo(&mut self) {
        let Some(mut log) = self.undo.take() else {
            return;
        };
        for (addr, state) in std::mem::take(&mut log.previous) {
            self.pools.insert(addr, state);
        }
        for addr in std::mem::take(&mut log.added) {
            self.pools.remove(&addr);
            self.known_set.remove(&addr);
            for pool_list in self.token_index.values_mut() {
                pool_list.retain(|p| *p != addr);
            }
        }
        if let Some(ti) = log.token_index_before {
            self.token_index = ti;
        }
        if let Some(dirty) = log.dirty_before {
            self.dirty_pools = dirty;
        }
        if let Some(fot) = log.fot_before {
            self.dynamic_fot = fot;
        }
        self.rebuild_key_index();
        *self.pairs_cache.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    /// Record the pre-state of `addr` if undo recording is active and this is
    /// its first touch in the block.
    fn undo_record_pool(&mut self, addr: Address) {
        let Some(log) = self.undo.as_mut() else {
            return;
        };
        if log.added.contains(&addr) {
            return;
        }
        if let Some(state) = self.pools.get(&addr) {
            log.previous.entry(addr).or_insert_with(|| state.clone());
        }
    }

    /// Get a mutable pool reference with undo recording (apply.rs chokepoint).
    ///
    /// Records the pool's pre-state before handing out `&mut`, so a failed
    /// block can be rolled back without a full-manager checkpoint clone.
    pub(crate) fn pool_mut(&mut self, address: &Address) -> Option<&mut PoolState> {
        self.undo_record_pool(*address);
        self.pools.get_mut(address)
    }

    /// Set the maximum number of pool pairs per token for arbitrage pair computation.
    pub fn set_max_pairs_per_token(&mut self, max: usize) {
        self.max_pairs_per_token = max;
    }

    pub fn set_max_graph_edges(&mut self, max: usize) {
        self.max_graph_edges = max;
        *self.pairs_cache.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    /// Get the effective max_pairs for a given token, accounting for per-token overrides.
    fn effective_max_pairs(&self, token: &Address) -> usize {
        self.token_max_pairs
            .get(token)
            .copied()
            .unwrap_or(self.max_pairs_per_token)
    }

    /// Set the maximum number of concurrent RPC calls during pool initialization.
    /// Lower values (1-3) are safer for public RPCs with rate limits.
    pub fn set_concurrency_limit(&mut self, limit: u32) {
        self.concurrency_limit = limit.max(1);
    }

    /// Query pool-state init at the `latest` block tag instead of a numeric
    /// block (archive-free, for live mode).
    pub fn use_latest(&mut self) {
        self.use_latest = true;
    }

    /// Query pool-state init at numeric blocks (archive-capable mode, for
    /// replay/backtest).
    pub fn use_numeric_blocks(&mut self) {
        self.use_latest = false;
    }

    /// Add a pool and update the token index.
    ///
    /// Invalidates the cached arbitrage pairs (recomputed on next `arbitrage_pairs` call).
    /// Skips ZERO addresses in token index to avoid polluting pair computation.
    pub fn add_pool(&mut self, state: PoolState) {
        let addr = state.address();
        let info = state.info().clone();
        let canonical = (self.chain_id > 0).then(|| PoolKey::from_pool_info(self.chain_id, &info));
        if let Some(key) = &canonical {
            if let Some(existing) = self.key_index.get(key) {
                if *existing != addr {
                    return;
                }
            }
        }
        if let Some(log) = self.undo.as_mut() {
            match self.pools.get(&addr) {
                Some(prev) => {
                    // Re-adding an existing pool also re-pushes token index
                    // entries; capture the index once so undo can reset it.
                    if log.token_index_before.is_none() {
                        log.token_index_before = Some(self.token_index.clone());
                    }
                    log.previous.entry(addr).or_insert_with(|| prev.clone());
                }
                None => {
                    if !log.added.contains(&addr) {
                        log.added.push(addr);
                    }
                }
            }
        }
        self.known_set.insert(addr);
        if matches!(
            info.dex_type,
            crate::dex_type::DexType::UniswapV4
                | crate::dex_type::DexType::PancakeInfinity
                | crate::dex_type::DexType::Balancer
        ) {
            if let Some(emitter) = info.factory {
                self.known_set.insert(emitter);
            }
        }
        self.pools.insert(addr, state);
        self.key_index.retain(|_, existing| *existing != addr);
        if let Some(key) = canonical {
            self.key_index.insert(key, addr);
        }
        if !info.token0.is_zero() {
            self.token_index.entry(info.token0).or_default().push(addr);
        }
        if !info.token1.is_zero() {
            self.token_index.entry(info.token1).or_default().push(addr);
        }
        *self.pairs_cache.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    /// Scratch manager containing only `addrs` (cloned pool states).
    ///
    /// Used by paper state-sim so overlay walks do not mutate the live manager.
    /// Source manager is left untouched.
    pub fn subset(&self, addrs: &[Address]) -> PoolManager {
        let mut out = PoolManager::new();
        out.wrapped_native = self.wrapped_native;
        out.balancer_vault = self.balancer_vault;
        out.max_pairs_per_token = self.max_pairs_per_token;
        out.max_graph_edges = self.max_graph_edges;
        out.concurrency_limit = self.concurrency_limit;
        out.use_latest = self.use_latest;
        out.chain_id = self.chain_id;
        for addr in addrs {
            if let Some(state) = self.pools.get(addr) {
                out.add_pool(state.clone());
            }
        }
        out
    }

    /// Look up a pool by address.
    pub fn get(&self, address: &Address) -> Option<&PoolState> {
        self.pools.get(address)
    }

    /// Mutable lookup — used to update reserves after events.
    pub fn get_mut(&mut self, address: &Address) -> Option<&mut PoolState> {
        self.pools.get_mut(address)
    }

    /// Iterate over all tracked pools.
    pub fn all_pools(&self) -> impl Iterator<Item = &PoolState> {
        self.pools.values()
    }

    /// Number of pools currently tracked.
    pub fn pool_count(&self) -> usize {
        self.pools.len()
    }

    pub fn estimated_memory_bytes(&self) -> usize {
        let mut bytes = std::mem::size_of::<Self>()
            + self.pools.capacity() * std::mem::size_of::<(Address, PoolState)>()
            + self.key_index.capacity() * std::mem::size_of::<(PoolKey, Address)>()
            + self.known_set.capacity() * std::mem::size_of::<Address>()
            + self.dirty_pools.capacity() * std::mem::size_of::<Address>();
        for (token, pools) in &self.token_index {
            bytes += std::mem::size_of::<(Address, Vec<Address>)>()
                + pools.capacity() * std::mem::size_of::<Address>();
            let _ = token;
        }
        for state in self.pools.values() {
            bytes += state_estimated_heap_bytes(state);
        }
        bytes
    }

    pub fn enforce_memory_budget(&mut self, max_bytes: usize) -> usize {
        let mut bytes = self.estimated_memory_bytes();
        if bytes <= max_bytes {
            return 0;
        }
        let mut addresses: Vec<Address> = self.pools.keys().copied().collect();
        addresses.sort_by(|left, right| {
            self.pool_liquidity_estimate(left)
                .cmp(&self.pool_liquidity_estimate(right))
                .then_with(|| left.cmp(right))
        });
        let mut removed = 0usize;
        for address in addresses {
            if bytes <= max_bytes {
                break;
            }
            if let Some(state) = self.pools.remove(&address) {
                bytes = bytes.saturating_sub(
                    std::mem::size_of::<PoolState>() + state_estimated_heap_bytes(&state),
                );
                removed += 1;
            }
        }
        if removed > 0 {
            self.pools.shrink_to_fit();
            self.rebuild_token_index();
            self.key_index.shrink_to_fit();
            *self.pairs_cache.lock().unwrap_or_else(|e| e.into_inner()) = None;
        }
        removed
    }

    /// All pool addresses (used for transaction filtering during replay).
    pub fn pool_addresses(&self) -> Vec<Address> {
        self.pools.keys().copied().collect()
    }

    /// Returns all unique token addresses tracked by the pool manager.
    ///
    /// Used by the transaction filter in `replay.rs` to determine whether
    /// a transaction touches any tracked token (and thus needs full EVM replay).
    pub fn token_addresses(&self) -> Vec<Address> {
        self.token_index.keys().copied().collect()
    }

    /// Returns all pool addresses that trade the given token.
    pub fn pools_for_token(&self, token: &Address) -> Option<&[Address]> {
        self.token_index.get(token).map(|v| v.as_slice())
    }

    /// Find a pool that trades both `token_a` and `token_b`.
    ///
    /// Typically used to find a WMATIC pair for USD pricing fallback.
    /// Returns the first match found in the token index.
    pub fn find_pair_pool(&self, token_a: &Address, token_b: &Address) -> Option<Address> {
        let pools_a = self.token_index.get(token_a)?;
        let pools_b = self.token_index.get(token_b)?;
        // Find the first address common to both sets
        // Use the smaller set for iteration
        let (smaller, larger) = if pools_a.len() < pools_b.len() {
            (pools_a, pools_b)
        } else {
            (pools_b, pools_a)
        };
        smaller.iter().find(|addr| larger.contains(addr)).copied()
    }

    /// Estimate a pool's total liquidity/TVL for sorting purposes.
    /// Higher values mean more meaningful arbitrage candidates.
    pub fn pool_liquidity_estimate(&self, addr: &Address) -> u128 {
        match self.pools.get(addr) {
            Some(PoolState::UniswapV2(v2)) => {
                // Use the smaller reserve as a conservative liquidity bound
                v2.reserve0.min(v2.reserve1)
            }
            Some(PoolState::UniswapV3(v3)) => v3.liquidity,
            Some(PoolState::UniswapV4(v4)) => v4.liquidity,
            Some(PoolState::PancakeInfinity(v4)) => v4.liquidity,
            Some(PoolState::Curve(c)) => c.balances.iter().sum(),
            Some(PoolState::Balancer(b)) => b.balances.iter().sum(),
            Some(PoolState::TraderJoeLB(lb)) => lb.reserve_x.min(lb.reserve_y),
            Some(PoolState::Pendle(p)) => p.total_pt.min(p.total_sy),
            Some(PoolState::Metric(_)) | Some(PoolState::Fluid(_)) => 0,
            None => 0,
        }
    }

    /// Returns pairs of pool addresses that share at least one common token.
    /// Each pair is returned once (pool_a < pool_b by address), with the shared token.
    /// Pools are sorted by liquidity estimate (descending) before truncation to
    /// `max_pairs_per_token`, so high-volume pairs are preferred over low-volume ones.
    /// Result is cached behind an `Arc` and invalidated on add_pool; callers clone
    /// the handle (cheap) rather than the whole pair list.
    pub fn arbitrage_pairs(&self) -> Arc<Vec<ArbPair>> {
        if let Some(cached) = &*self.pairs_cache.lock().unwrap_or_else(|e| e.into_inner()) {
            return Arc::clone(cached);
        }
        let mut pairs = Vec::new();
        let mut truncations = Vec::new();
        let mut seen = std::collections::HashSet::new();

        // Deterministic bucket order (ascending address): a pair that shares
        // more than one token is claimed by the first bucket that contains it,
        // and that bucket decides `shared_token` — and therefore the token pair
        // two_hop reports. HashMap iteration order would make that choice vary
        // per process.
        let mut tokens: Vec<Address> = self.token_index.keys().copied().collect();
        tokens.sort_unstable();
        for token in &tokens {
            let pool_addrs = &self.token_index[token];
            let mut sorted: Vec<Address> = pool_addrs.clone();
            // Sort by estimated liquidity descending so the most meaningful pairs come first
            sorted.sort_by(|a, b| {
                let la = self.pool_liquidity_estimate(a);
                let lb = self.pool_liquidity_estimate(b);
                lb.cmp(&la)
            });
            // Use per-token-tier max_pairs if configured, else global default
            let token_limit = self.effective_max_pairs(token);
            let limit = if token_limit == 0 {
                sorted.len()
            } else {
                token_limit.min(sorted.len())
            };
            if limit < sorted.len() {
                let total = sorted.len();
                let dropped_pairs = total.saturating_mul(total.saturating_sub(1)) / 2
                    - limit.saturating_mul(limit.saturating_sub(1)) / 2;
                truncations.push(PairTruncation {
                    token: Some(*token),
                    kept: limit,
                    total,
                    dropped_pairs,
                });
                tracing::warn!(
                    token = ?token,
                    kept = limit,
                    total,
                    dropped_pairs,
                    "per-token pair graph budget pruned pools"
                );
            }
            for i in 0..limit {
                for j in (i + 1)..limit {
                    let a = sorted[i];
                    let b = sorted[j];
                    let key = if a < b { (a, b) } else { (b, a) };
                    if seen.insert(key) {
                        pairs.push(ArbPair {
                            pool_a: key.0,
                            pool_b: key.1,
                            pool_a_key: self.pool_key(&key.0),
                            pool_b_key: self.pool_key(&key.1),
                            shared_token: *token,
                        });
                    }
                }
            }
        }

        let mut pairs = pairs;
        if self.max_graph_edges > 0 && pairs.len() > self.max_graph_edges {
            let dropped = pairs.len() - self.max_graph_edges;
            truncations.push(PairTruncation {
                token: None,
                kept: self.max_graph_edges,
                total: pairs.len(),
                dropped_pairs: dropped,
            });
            pairs.truncate(self.max_graph_edges);
            tracing::info!("graph edge budget dropped {dropped} pair(s)");
        }
        *self
            .pair_truncations
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = truncations;
        let cached = Arc::new(pairs);
        *self.pairs_cache.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::clone(&cached));
        cached
    }

    /// Explicit per-token and global graph prunes from the current pair cache.
    /// Callers must not treat a non-empty list as an error: the graph is still
    /// valid, but the dropped pairs are visible instead of silent.
    pub fn pair_truncations(&self) -> Vec<PairTruncation> {
        let _ = self.arbitrage_pairs();
        self.pair_truncations
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Keep only pools matching `keep`, rebuilding the token index and pair
    /// cache. Used by parity/tests to bound the venue set after hydration.
    pub fn retain_pools<F: FnMut(&PoolState) -> bool>(&mut self, mut keep: F) {
        self.pools.retain(|_, state| keep(state));
        self.rebuild_token_index();
        *self.pairs_cache.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    /// Mark a pool as dirty (state changed). Dirty pools restrict subsequent
    /// incremental detection passes via [`ScanScope::Dirty`].
    pub fn mark_dirty_pool(&mut self, address: Address) {
        self.dirty_pools.insert(address);
    }

    /// Drain the current dirty-pool set, returning it and resetting tracking.
    pub fn take_dirty_pools(&mut self) -> HashSet<Address> {
        std::mem::take(&mut self.dirty_pools)
    }

    /// Number of pools currently marked dirty.
    pub fn dirty_pool_count(&self) -> usize {
        self.dirty_pools.len()
    }

    // ------------------------------------------------------------------
    // runtime transfer-tax learning
    // ------------------------------------------------------------------

    /// Whether `token` is known to be transfer-taxed: listed in the static FOT
    /// registry or dynamically learned from replayed swaps this session.
    pub fn is_taxed_token(&self, token: &Address) -> bool {
        is_fee_on_transfer_token(token) || self.dynamic_fot.contains_key(token)
    }

    /// Measured (or conservative) transfer tax in bps for a token.
    /// Static registry tokens carry no measured value and stay excluded.
    pub fn tax_bps(&self, token: &Address) -> Option<u16> {
        self.dynamic_fot.get(token).map(|t| t.bps)
    }

    /// Whether arb quotes apply measured transfer taxes per leg.
    pub fn tax_quoting(&self) -> bool {
        self.tax_quoting
    }

    /// Configure [`Self::tax_quoting`]. Off restores the conservative
    /// behavior: dynamically taxed tokens are excluded from arb detection.
    pub fn set_tax_quoting(&mut self, enabled: bool) {
        self.tax_quoting = enabled;
    }

    /// Mark a token as transfer-taxed for the remainder of the run.
    pub fn flag_taxed_token(&mut self, token: Address) {
        self.dynamic_fot
            .entry(token)
            .or_insert(TaxEstimate { bps: 0, samples: 1 });
    }

    /// Set a measured tax directly (tests and externally supplied estimates).
    pub fn set_tax_bps(&mut self, token: Address, bps: u16) {
        let entry = self
            .dynamic_fot
            .entry(token)
            .or_insert(TaxEstimate { bps: 0, samples: 1 });
        entry.bps = bps;
    }

    /// Learn taxed tokens from one transaction's logs.
    ///
    /// Correlates each swap event's *declared* amounts with what the involved
    /// ERC20 contracts actually transferred to/from the pool in the same
    /// transaction. A persistent shortfall beyond [`TAX_SHORTFALL_MARGIN`]
    /// means value vanished inside a token transfer (sell/buy tax), so the
    /// token is flagged and the measured bps are applied per leg in arb
    /// quoting and state-sim (`[live] fot_quote = false` falls back to
    /// exclusion). Rebase tokens are skipped — their supply mechanics mimic
    /// taxes without being one.
    pub fn learn_taxes_from_tx(&mut self, logs: &[ExecutedLog]) {
        // Pass 1: actual ERC20 movements touching tracked pools, per (pool, token).
        let mut incoming: TransferTotals = HashMap::new();
        let mut outgoing: TransferTotals = HashMap::new();
        for log in logs {
            if log.topics.len() < 3 || log.data.len() < 32 || log.topics[0] != ERC20_TRANSFER_TOPIC
            {
                continue;
            }
            let value = u128_from_be_bytes(&log.data[..32]);
            if value == 0 {
                continue;
            }
            let from = Address::from_word(log.topics[1]);
            let to = Address::from_word(log.topics[2]);
            // The Transfer emitter is the token contract (`log.address`);
            // pools are identified by their role as sender / recipient.
            if self.known_set.contains(&to) {
                *incoming.entry((to, log.address)).or_default() += value;
            }
            if self.known_set.contains(&from) {
                *outgoing.entry((from, log.address)).or_default() += value;
            }
        }
        // No early exit when both maps are empty: a declared swap output with
        // no corresponding transfer at all is itself a total-shortfall signal.

        // Pass 2: gather declared swap amounts (immutable borrows), then flag.
        let mut declarations: Vec<SwapDeclaration> = Vec::new();
        for log in logs {
            if log.topics.is_empty() || !self.pools.contains_key(&log.address) {
                continue;
            }
            let topic0 = log.topics[0];
            if topic0 == SWAP_TOPIC || topic0 == *decoders::SOLIDLY_SWAP_TOPIC {
                // V2-family Swap (also Solidly/Camelot stable pools): tokens
                // come from pool info, declared amounts from event data.
                // Solidly-family pools emit `SOLIDLY_SWAP_TOPIC` but share
                // the same four-amount data layout as Uniswap V2.
                let Some(info) = self.pools.get(&log.address).map(|p| p.info().clone()) else {
                    continue;
                };
                if log.data.len() < 128 {
                    continue;
                }
                let amt0_in = u128_from_be_bytes(&log.data[..32]);
                let amt1_in = u128_from_be_bytes(&log.data[32..64]);
                let amt0_out = u128_from_be_bytes(&log.data[64..96]);
                let amt1_out = u128_from_be_bytes(&log.data[96..128]);
                // One row per token: its own input and output declarations.
                declarations.push(SwapDeclaration {
                    pool: log.address,
                    token_in: Some(info.token0),
                    amount_in: amt0_in,
                    token_out: Some(info.token0),
                    amount_out: amt0_out,
                });
                declarations.push(SwapDeclaration {
                    pool: log.address,
                    token_in: Some(info.token1),
                    amount_in: amt1_in,
                    token_out: Some(info.token1),
                    amount_out: amt1_out,
                });
                continue;
            }
            if topic0 == decoders::V3_SWAP_TOPIC {
                let Some(d) = decoders::decode_v3_swap(log) else {
                    continue;
                };
                let Some(info) = self.pools.get(&log.address).map(|p| p.info().clone()) else {
                    continue;
                };
                // Positive amount = pool received (input); negative = paid out.
                let (tin, din) = if d.amount0 > 0 {
                    (Some(info.token0), d.amount0.unsigned_abs())
                } else {
                    (Some(info.token1), 0)
                };
                let (tout, dout) = if d.amount1 < 0 {
                    (Some(info.token1), d.amount1.unsigned_abs())
                } else {
                    (Some(info.token0), 0)
                };
                declarations.push(SwapDeclaration {
                    pool: log.address,
                    token_in: tin,
                    amount_in: din,
                    token_out: tout,
                    amount_out: dout,
                });
                continue;
            }
            if topic0 == *decoders::CURVE_TOKEN_EXCHANGE_TOPIC
                || topic0 == *decoders::CURVE_V2_TOKEN_EXCHANGE_TOPIC
            {
                let Some(d) = decoders::decode_curve_swap(log) else {
                    continue;
                };
                let Some(PoolState::Curve(state)) = self.pools.get(&log.address) else {
                    continue;
                };
                let token_at = |idx: u128| -> Option<Address> {
                    state
                        .token_index
                        .iter()
                        .find(|(_, &i)| i as u128 == idx)
                        .map(|(t, _)| *t)
                };
                declarations.push(SwapDeclaration {
                    pool: log.address,
                    token_in: token_at(d.coin_sold),
                    amount_in: d.amount_sold,
                    token_out: token_at(d.coin_bought),
                    amount_out: d.amount_bought,
                });
                continue;
            }
            if topic0 == *decoders::BALANCER_SWAP_TOPIC {
                let Some(d) = decoders::decode_balancer_swap(log) else {
                    continue;
                };
                declarations.push(SwapDeclaration {
                    pool: log.address,
                    token_in: Some(d.token_in),
                    amount_in: d.amount_in,
                    token_out: Some(d.token_out),
                    amount_out: d.amount_out,
                });
                continue;
            }
            if topic0 == *decoders::LB_SWAP_TOPIC {
                let Some(d) = decoders::decode_lb_swap(log) else {
                    continue;
                };
                let (token_in, token_out) =
                    if let Some(PoolState::TraderJoeLB(state)) = self.pools.get(&log.address) {
                        if d.swap_for_y {
                            (state.info.token0, state.info.token1)
                        } else {
                            (state.info.token1, state.info.token0)
                        }
                    } else {
                        continue;
                    };
                declarations.push(SwapDeclaration {
                    pool: log.address,
                    token_in: Some(token_in),
                    amount_in: d.amount_in,
                    token_out: Some(token_out),
                    amount_out: d.amount_out,
                });
                continue;
            }
            if topic0 == *decoders::PENDLE_SWAP_TOPIC {
                let Some(d) = decoders::decode_pendle_swap(log) else {
                    continue;
                };
                let Some(PoolState::Pendle(state)) = self.pools.get(&log.address) else {
                    continue;
                };
                let (pt, sy) = (state.pt_address, state.sy_address);
                // Net PT out: SY paid in, PT received out (and vice versa).
                let (tin, tout) = if d.is_net_pt_out { (sy, pt) } else { (pt, sy) };
                declarations.push(SwapDeclaration {
                    pool: log.address,
                    token_in: Some(tin),
                    amount_in: d.amount_in,
                    token_out: Some(tout),
                    amount_out: d.amount_out,
                });
            }
        }

        for decl in declarations {
            if decl.amount_in >= MIN_TAX_CHECK_AMOUNT {
                if let Some(t) = decl.token_in {
                    let actual = incoming.get(&(decl.pool, t)).copied().unwrap_or(0);
                    Self::flag_if_shortfall(&mut self.dynamic_fot, t, actual, decl.amount_in);
                }
            }
            if decl.amount_out >= MIN_TAX_CHECK_AMOUNT {
                if let Some(t) = decl.token_out {
                    let actual = outgoing.get(&(decl.pool, t)).copied().unwrap_or(0);
                    Self::flag_if_shortfall(&mut self.dynamic_fot, t, actual, decl.amount_out);
                }
            }
        }
    }

    fn flag_if_shortfall(
        set: &mut HashMap<Address, TaxEstimate>,
        token: Address,
        actual: u128,
        declared: u128,
    ) {
        if is_rebase_token(&token) {
            return; // elastic supply mimics taxes without being one
        }
        let limit = declared as f64 * (1.0 - TAX_SHORTFALL_MARGIN);
        if (actual as f64) < limit && declared > 0 {
            let bps = declared
                .saturating_sub(actual)
                .saturating_mul(10_000)
                .saturating_div(declared)
                .min(9_999) as u16;
            let entry = set
                .entry(token)
                .or_insert(TaxEstimate { bps: 0, samples: 0 });
            entry.bps = entry.bps.max(bps);
            entry.samples = entry.samples.saturating_add(1);
        }
    }
}

impl PoolManager {
    /// Count pools that have non-zero reserves (i.e., initialized).
    pub fn initialized_count(&self) -> usize {
        self.pools
            .values()
            .filter(|p| match p {
                PoolState::UniswapV2(s) => s.reserve0 > 0 && s.reserve1 > 0,
                PoolState::UniswapV3(s) => s.liquidity > 0,
                PoolState::UniswapV4(s) => s.liquidity > 0,
                PoolState::PancakeInfinity(s) => s.liquidity > 0,
                PoolState::Curve(s) => s.balances.iter().all(|b| *b > 0),
                PoolState::Balancer(s) => s.balances.iter().all(|b| *b > 0),
                PoolState::TraderJoeLB(s) => s.reserve_x > 0 && s.reserve_y > 0,
                PoolState::Pendle(s) => s.total_pt > 0 && s.total_sy > 0,
                PoolState::Metric(_) | PoolState::Fluid(_) => false,
            })
            .count()
    }

    /// Get the wrapped native token address (e.g., WMATIC, WETH), if set.
    pub fn wrapped_native(&self) -> Option<Address> {
        self.wrapped_native
    }

    /// Convert an amount from the given token to its wrapped native equivalent,
    /// using a V2/V3/Curve/Balancer pool that pairs the token with wrapped native,
    /// or a 2-hop path through an intermediate token.
    ///
    /// For the direct path: uses the pool's quoting function (V2 spot rate, V3 exact-in,
    /// Curve StableSwap, Balancer weighted product).
    ///
    /// When no direct pool exists, searches for a 2-hop path:
    ///   token -> intermediate -> native
    /// using V2 pools (fast, closed-form). Returns None if no path is found.
    pub fn normalize_to_native(&self, token: Address, amount: u128) -> Option<u128> {
        let native = self.wrapped_native()?;
        if token == native {
            return Some(amount);
        }
        // 1. Try direct pair via unified dispatcher
        if let Some(pool_addr) = self.find_pair_pool(&token, &native) {
            if let Some(pool) = self.get(&pool_addr) {
                let result = crate::pool::math::quote_exact_in(pool, token, native, amount);
                if result.is_some() {
                    return result;
                }
            }
        }

        // 2. fallback: try a 2-hop path through an intermediate token
        //    token -> intermediate -> native
        self.normalize_to_native_multi_hop(token, amount, native)
    }

    /// 2-hop normalization fallback: token -> intermediate -> native.
    /// Iterates through pools trading `token` to find an intermediate token
    /// that itself has a pool pairing with `native`.
    fn normalize_to_native_multi_hop(
        &self,
        token: Address,
        amount: u128,
        native: Address,
    ) -> Option<u128> {
        let token_pools = self.pools_for_token(&token)?;
        // Limit search to avoid excessive iteration
        for &pool_addr in token_pools.iter().take(10) {
            let pool = self.get(&pool_addr)?;
            let intermediate = if pool.info().token0 == token {
                pool.info().token1
            } else {
                pool.info().token0
            };
            if intermediate.is_zero() || intermediate == native {
                continue;
            }
            let Some(native_pool) = self
                .find_pair_pool(&intermediate, &native)
                .and_then(|address| self.get(&address))
            else {
                continue;
            };
            // Step 1: token -> intermediate via unified dispatcher
            let mid_amount = match pool {
                PoolState::UniswapV2(v2) => {
                    let (reserve_token, reserve_intermediate) = if v2.info.token0 == token {
                        (v2.reserve0, v2.reserve1)
                    } else {
                        (v2.reserve1, v2.reserve0)
                    };
                    if reserve_token == 0 {
                        continue;
                    }
                    amount
                        .saturating_mul(reserve_intermediate)
                        .saturating_div(reserve_token)
                }
                other => crate::pool::math::quote_exact_in(other, token, intermediate, amount)?,
            };
            if mid_amount == 0 {
                continue;
            }
            // A recursive normalizer here can cycle forever when dust quotes round to zero.
            if let Some(native_amount) =
                crate::pool::math::quote_exact_in(native_pool, intermediate, native, mid_amount)
            {
                return Some(native_amount);
            }
        }
        None
    }

    /// Get V3 pool state by address (returns None if not a V3 pool or not found).
    pub fn get_v3_state(&self, address: &Address) -> Option<&UniswapV3PoolState> {
        self.pools.get(address).and_then(|p| {
            if let PoolState::UniswapV3(state) = p {
                Some(state)
            } else {
                None
            }
        })
    }

    pub fn with_chain_id(mut self, chain_id: u64) -> Self {
        self.chain_id = chain_id;
        self.rebuild_key_index();
        self
    }

    pub fn pool_key(&self, address: &Address) -> Option<PoolKey> {
        let state = self.pools.get(address)?;
        (self.chain_id > 0).then(|| PoolKey::from_pool_info(self.chain_id, state.info()))
    }

    pub fn pool_address(&self, key: &PoolKey) -> Option<Address> {
        self.key_index.get(key).copied()
    }

    pub(crate) fn rebuild_key_index(&mut self) {
        self.key_index = self
            .pools
            .iter()
            .filter_map(|(address, state)| {
                (self.chain_id > 0).then(|| {
                    (
                        PoolKey::from_pool_info(self.chain_id, state.info()),
                        *address,
                    )
                })
            })
            .collect();
    }

    /// Set the wrapped native token address.
    pub fn with_wrapped_native(mut self, addr: Address) -> Self {
        self.wrapped_native = Some(addr);
        self
    }

    /// Set the Balancer V2 vault address for flash loans and pool state queries.
    pub fn with_balancer_vault(mut self, addr: Address) -> Self {
        self.balancer_vault = Some(addr);
        self
    }
}

impl Clone for PoolManager {
    fn clone(&self) -> Self {
        let cache = self
            .pairs_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        PoolManager {
            pools: self.pools.clone(),
            key_index: self.key_index.clone(),
            chain_id: self.chain_id,
            token_index: self.token_index.clone(),
            pairs_cache: Mutex::new(cache),
            pair_truncations: Mutex::new(
                self.pair_truncations
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone(),
            ),
            dirty_pools: self.dirty_pools.clone(),
            dynamic_fot: self.dynamic_fot.clone(),
            tax_quoting: self.tax_quoting,
            wrapped_native: self.wrapped_native,
            balancer_vault: self.balancer_vault,
            known_set: self.known_set.clone(),
            max_pairs_per_token: self.max_pairs_per_token,
            max_graph_edges: self.max_graph_edges,
            token_max_pairs: self.token_max_pairs.clone(),
            concurrency_limit: self.concurrency_limit,
            use_latest: self.use_latest,
            undo: None,
            generation: self.generation,
        }
    }
}

impl Default for PoolManager {
    fn default() -> Self {
        Self::new()
    }
}

fn state_estimated_heap_bytes(state: &PoolState) -> usize {
    match state {
        PoolState::UniswapV3(state)
        | PoolState::UniswapV4(state)
        | PoolState::PancakeInfinity(state) => {
            state.ticks.len() * std::mem::size_of::<(i32, i128)>()
        }
        PoolState::Curve(state) => {
            state.balances.capacity() * std::mem::size_of::<u128>()
                + state.token_index.capacity() * std::mem::size_of::<(Address, usize)>()
                + state.price_scale.capacity() * std::mem::size_of::<u128>()
        }
        PoolState::Balancer(state) => {
            state.balances.capacity() * std::mem::size_of::<u128>()
                + state.token_index.capacity() * std::mem::size_of::<(Address, usize)>()
                + state.weights.capacity() * std::mem::size_of::<u128>()
                + state.scaling_factors.capacity() * std::mem::size_of::<u128>()
                + state.rate_providers.capacity() * std::mem::size_of::<Option<Address>>()
                + state.rate_cache.capacity() * std::mem::size_of::<Option<RateCacheEntry>>()
        }
        _ => 0,
    }
}

/// Check whether a dedup entry has changed sufficiently to re-emit an opportunity.
/// Returns true if the entry is new or pool reserves changed by >0.1%.
///
/// The key is a caller-built canonical string (see
/// `mev::detectors::arb_common::canonical_dedup_key`), so singleton routes can
/// be distinguished by their full `PoolKey` while the liquidity snapshot stays
/// address-based for the two executable pools.
pub fn check_dedup_key(
    seen: &mut HashMap<String, (u128, u128)>,
    key: &str,
    pm: &PoolManager,
    pool_a: Address,
    pool_b: Address,
) -> bool {
    let la = pm.pool_liquidity_estimate(&pool_a);
    let lb = pm.pool_liquidity_estimate(&pool_b);
    let new_snapshot = (la, lb);

    if let Some(&(prev_la, prev_lb)) = seen.get(key) {
        let threshold_a = cmp::max(prev_la / LIQUIDITY_CHANGE_THRESHOLD_DIVISOR, 1);
        let threshold_b = cmp::max(prev_lb / LIQUIDITY_CHANGE_THRESHOLD_DIVISOR, 1);
        if la.abs_diff(prev_la) <= threshold_a && lb.abs_diff(prev_lb) <= threshold_b {
            return false;
        }
    }

    seen.insert(key.to_string(), new_snapshot);
    true
}

#[cfg(test)]
mod manager_tests {
    use super::*;
    use crate::data::ExecutedLog;
    use crate::pool::state::pool_types::{PoolInfo, UniswapV2PoolState};
    use alloy::primitives::{address, Bytes, B256, U256};

    const POOL: Address = address!("aa00000000000000000000000000000000000001");
    const T_IN: Address = address!("bb00000000000000000000000000000000000001");
    const T_OUT: Address = address!("bb00000000000000000000000000000000000002");

    fn fixture() -> PoolManager {
        let mut pm = PoolManager::new();
        pm.add_pool(PoolState::UniswapV2(UniswapV2PoolState {
            info: crate::pool::state::PoolInfo {
                address: POOL,
                token0: T_IN,
                token1: T_OUT,
                fee: 30,
                dex_type: crate::dex_type::DexType::UniswapV2,
                ..Default::default()
            },
            reserve0: 1_000_000,
            reserve1: 1_000_000,
        }));
        pm
    }

    #[test]
    fn canonical_keys_dedupe_singleton_pools_with_different_legacy_addresses() {
        let manager = Address::repeat_byte(0x44);
        let pool_id = [7u8; 32];
        let mut pm = PoolManager::new().with_chain_id(43114);
        for address in [Address::repeat_byte(0x51), Address::repeat_byte(0x52)] {
            let info = PoolInfo {
                address,
                token0: T_IN,
                token1: T_OUT,
                fee: 3000,
                dex_type: crate::dex_type::DexType::UniswapV4,
                factory: Some(manager),
                pool_id: Some(pool_id),
                ..Default::default()
            };
            pm.add_pool(PoolState::UniswapV4(
                crate::pool::state::UniswapV3PoolState::new(info),
            ));
        }
        assert_eq!(pm.pool_count(), 1);
        let key = PoolKey::EvmSingletonPool {
            chain_id: 43114,
            singleton: manager,
            pool_id,
        };
        assert_eq!(pm.pool_address(&key), Some(Address::repeat_byte(0x51)));
    }

    #[test]
    fn singleton_swap_is_routed_by_full_pool_id() {
        let manager = Address::repeat_byte(0x45);
        let pool = Address::repeat_byte(0x53);
        let pool_id = [9u8; 32];
        let info = PoolInfo {
            address: pool,
            token0: T_IN,
            token1: T_OUT,
            fee: 3000,
            dex_type: crate::dex_type::DexType::UniswapV4,
            factory: Some(manager),
            pool_id: Some(pool_id),
            ..Default::default()
        };
        let mut state = crate::pool::state::UniswapV3PoolState::new(info);
        state.sqrt_price_x96 = U256::from(1u8);
        state.liquidity = 1;
        let mut pm = PoolManager::new().with_chain_id(43114);
        pm.add_pool(PoolState::UniswapV4(state));

        let mut data = vec![0u8; 160];
        data[64..96].copy_from_slice(&U256::from(2u8).to_be_bytes::<32>());
        data[96..128].copy_from_slice(&U256::from(7u8).to_be_bytes::<32>());
        let log = ExecutedLog {
            address: manager,
            topics: vec![*decoders::V4_SWAP_TOPIC, B256::from(pool_id)],
            data: Bytes::from(data),
        };
        pm.update_from_logs(&[log]);

        let PoolState::UniswapV4(updated) = pm.get(&pool).unwrap() else {
            panic!("V4 state missing");
        };
        assert_eq!(updated.sqrt_price_x96, U256::from(2u8));
        assert_eq!(updated.liquidity, 7);
        assert!(pm.take_dirty_pools().contains(&pool));
    }

    #[test]
    fn arbitrage_pairs_keep_legacy_addresses_and_canonical_keys() {
        let mut pm = PoolManager::new().with_chain_id(43114);
        for address in [Address::repeat_byte(0x61), Address::repeat_byte(0x62)] {
            pm.add_pool(PoolState::UniswapV2(UniswapV2PoolState {
                info: PoolInfo {
                    address,
                    token0: T_IN,
                    token1: T_OUT,
                    fee: 30,
                    dex_type: crate::dex_type::DexType::UniswapV2,
                    ..Default::default()
                },
                reserve0: 1_000,
                reserve1: 1_000,
            }));
        }
        let pairs = pm.arbitrage_pairs();
        assert_eq!(pairs.len(), 1);
        assert!(pairs[0].pool_a_key.is_some());
        assert!(pairs[0].pool_b_key.is_some());
        assert_ne!(pairs[0].pool_a, pairs[0].pool_b);
    }

    #[test]
    fn memory_budget_defers_low_liquidity_pools() {
        let mut pm = PoolManager::new().with_chain_id(43114);
        for index in 1..=100u8 {
            pm.add_pool(PoolState::UniswapV2(UniswapV2PoolState {
                info: PoolInfo {
                    address: Address::repeat_byte(index),
                    token0: T_IN,
                    token1: T_OUT,
                    fee: 30,
                    dex_type: crate::dex_type::DexType::UniswapV2,
                    ..Default::default()
                },
                reserve0: index as u128 * 1_000,
                reserve1: index as u128 * 2_000,
            }));
        }
        let before = pm.estimated_memory_bytes();
        let budget = before / 2;
        let removed = pm.enforce_memory_budget(budget);
        assert!(removed > 0);
        assert!(pm.pool_count() < 100);
        assert!(pm.estimated_memory_bytes() <= budget);
    }

    #[test]
    fn native_normalization_dust_cycle_terminates() {
        let native = Address::repeat_byte(9);
        let mut pm = fixture().with_wrapped_native(native);
        for (address, token) in [
            (Address::repeat_byte(10), T_IN),
            (Address::repeat_byte(11), T_OUT),
        ] {
            pm.add_pool(PoolState::UniswapV2(UniswapV2PoolState {
                info: PoolInfo {
                    address,
                    token0: token,
                    token1: native,
                    fee: 30,
                    dex_type: crate::dex_type::DexType::UniswapV2,
                    ..Default::default()
                },
                reserve0: 1_000_000,
                reserve1: 1_000_000,
            }));
        }
        assert_eq!(pm.normalize_to_native(T_IN, 1), None);
        assert!(pm.normalize_to_native(T_IN, 1_000).is_some());
    }

    #[test]
    fn native_normalization_keeps_two_hop_fallback() {
        let native = Address::repeat_byte(9);
        let mut pm = fixture().with_wrapped_native(native);
        pm.add_pool(PoolState::UniswapV2(UniswapV2PoolState {
            info: PoolInfo {
                address: Address::repeat_byte(10),
                token0: T_OUT,
                token1: native,
                fee: 30,
                dex_type: crate::dex_type::DexType::UniswapV2,
                ..Default::default()
            },
            reserve0: 1_000_000,
            reserve1: 1_000_000,
        }));
        assert!(pm.normalize_to_native(T_IN, 1_000).is_some());
        assert_eq!(pm.normalize_to_native(T_IN, 1), None);
    }

    fn word(addr: Address) -> B256 {
        addr.into_word()
    }

    fn amount_word(v: u128) -> Bytes {
        let mut b = vec![0u8; 32];
        b[16..].copy_from_slice(&v.to_be_bytes());
        Bytes::from(b)
    }

    fn transfer(token: Address, from: Address, to: Address, value: u128) -> ExecutedLog {
        ExecutedLog {
            address: token,
            topics: vec![ERC20_TRANSFER_TOPIC, word(from), word(to)],
            data: amount_word(value),
        }
    }

    /// V2 Swap on POOL: spends `amt_in` of T_IN (token0), receives `amt_out`
    /// of T_OUT (token1). Data layout: (amt0_in, amt1_in, amt0_out, amt1_out).
    fn swap(amt_in: u128, amt_out: u128) -> ExecutedLog {
        ExecutedLog {
            address: POOL,
            topics: vec![SWAP_TOPIC, B256::ZERO, B256::ZERO],
            data: Bytes::from(
                [
                    amount_word(amt_in).to_vec(),  // amt0_in  = T_IN paid in
                    amount_word(0).to_vec(),       // amt1_in
                    amount_word(0).to_vec(),       // amt0_out
                    amount_word(amt_out).to_vec(), // amt1_out = T_OUT paid out
                ]
                .concat(),
            ),
        }
    }

    #[test]
    fn sell_tax_shortfall_flags_token() {
        let mut pm = fixture();
        let logs = vec![
            swap(50_000, 10_000),
            transfer(
                T_IN,
                address!("cc00000000000000000000000000000000000001"),
                POOL,
                50_000,
            ),
            transfer(
                T_OUT,
                POOL,
                address!("dd00000000000000000000000000000000000001"),
                7_500,
            ), // 25% short
        ];
        pm.learn_taxes_from_tx(&logs);
        assert!(pm.is_taxed_token(&T_OUT), "output token must be flagged");
        assert!(
            !pm.is_taxed_token(&T_IN),
            "fully-delivered input must not be flagged"
        );
    }

    #[test]
    fn exact_delivery_flags_nothing() {
        let mut pm = fixture();
        let logs = vec![
            swap(50_000, 10_000),
            transfer(
                T_IN,
                address!("cc00000000000000000000000000000000000001"),
                POOL,
                50_000,
            ),
            transfer(
                T_OUT,
                POOL,
                address!("dd00000000000000000000000000000000000001"),
                10_000,
            ),
        ];
        pm.learn_taxes_from_tx(&logs);
        assert!(!pm.is_taxed_token(&T_OUT));
        assert!(!pm.is_taxed_token(&T_IN));
    }

    #[test]
    fn rebase_tokens_are_never_flagged() {
        let Some(rb) = crate::pool::state::pool_types::test_rebase_token() else {
            return; // empty registry in this build
        };
        let mut pm = PoolManager::new();
        pm.add_pool(PoolState::UniswapV2(UniswapV2PoolState {
            info: crate::pool::state::PoolInfo {
                address: POOL,
                token0: T_IN,
                token1: rb,
                fee: 30,
                dex_type: crate::dex_type::DexType::UniswapV2,
                ..Default::default()
            },
            reserve0: 1_000_000,
            reserve1: 1_000_000,
        }));
        let logs = vec![
            ExecutedLog {
                address: POOL,
                topics: vec![SWAP_TOPIC, B256::ZERO, B256::ZERO],
                data: Bytes::from(
                    [
                        amount_word(0).to_vec(),
                        amount_word(0).to_vec(),
                        amount_word(0).to_vec(),
                        amount_word(10_000).to_vec(), // token1 (=rb) declared out
                        amount_word(0).to_vec(),
                    ]
                    .concat(),
                ),
            },
            transfer(
                rb,
                POOL,
                address!("ee00000000000000000000000000000000000001"),
                100,
            ),
        ];
        pm.learn_taxes_from_tx(&logs);
        assert!(
            !pm.dynamic_fot.contains_key(&rb),
            "rebase tokens must be exempt from dynamic tax flagging"
        );
    }

    #[test]
    fn missing_transfer_counts_as_total_shortfall() {
        let mut pm = fixture();
        // Swap declares output but no Transfer for T_OUT exists at all.
        let logs = vec![swap(50_000, 10_000)];
        pm.learn_taxes_from_tx(&logs);
        assert!(pm.is_taxed_token(&T_OUT));
    }

    #[test]
    fn undo_rolls_back_pool_mutations_additions_and_aux_state() {
        let mut pm = fixture();
        const NEW_POOL: Address = address!("ff000000000000000000000000000000000000f1");

        pm.mark_dirty_pool(POOL);
        pm.begin_undo();

        // In-place mutation through the apply.rs chokepoint.
        {
            let Some(PoolState::UniswapV2(s)) = pm.pool_mut(&POOL) else {
                panic!("fixture is a V2 pool");
            };
            s.reserve0 = 5;
        }
        // A pool added during the failed "block".
        pm.add_pool(PoolState::UniswapV2(UniswapV2PoolState {
            info: crate::pool::state::PoolInfo {
                address: NEW_POOL,
                token0: T_IN,
                token1: T_OUT,
                fee: 30,
                dex_type: crate::dex_type::DexType::UniswapV2,
                ..Default::default()
            },
            reserve0: 7,
            reserve1: 7,
        }));
        pm.flag_taxed_token(T_OUT);
        assert_eq!(pm.take_dirty_pools().len(), 1);

        pm.undo();

        let Some(PoolState::UniswapV2(s)) = pm.get(&POOL) else {
            panic!("fixture is a V2 pool");
        };
        assert_eq!(s.reserve0, 1_000_000, "pre-block reserve restored");
        assert!(pm.get(&NEW_POOL).is_none(), "added pool removed on undo");
        assert!(!pm.known_set.contains(&NEW_POOL));
        assert_eq!(
            pm.token_index[&T_IN]
                .iter()
                .filter(|p| **p == NEW_POOL)
                .count(),
            0,
            "token index cleaned up"
        );
        assert!(!pm.is_taxed_token(&T_OUT), "learned tax flag rolled back");
        assert!(pm.dirty_pools.contains(&POOL), "dirty set restored");
    }

    #[test]
    fn end_undo_keeps_changes_and_next_cycle_restores_them() {
        let mut pm = fixture();
        pm.begin_undo();
        {
            let Some(PoolState::UniswapV2(s)) = pm.pool_mut(&POOL) else {
                panic!("fixture is a V2 pool");
            };
            s.reserve0 = 42;
        }
        pm.end_undo();

        let Some(PoolState::UniswapV2(s)) = pm.get(&POOL) else {
            panic!("fixture is a V2 pool");
        };
        assert_eq!(s.reserve0, 42, "committed change persists");

        // A second block records from the new baseline.
        pm.begin_undo();
        {
            let Some(PoolState::UniswapV2(s)) = pm.pool_mut(&POOL) else {
                panic!("fixture is a V2 pool");
            };
            s.reserve0 = 7;
        }
        pm.undo();
        let Some(PoolState::UniswapV2(s)) = pm.get(&POOL) else {
            panic!("fixture is a V2 pool");
        };
        assert_eq!(s.reserve0, 42, "second undo restores to this block's start");
    }

    #[test]
    fn undo_without_begin_is_noop() {
        let mut pm = fixture();
        pm.undo();
        assert!(pm.get(&POOL).is_some());
    }

    #[test]
    fn generation_bump_invalidates_generation_derived_caches() {
        let mut pm = PoolManager::new().with_chain_id(43114);
        for address in [Address::repeat_byte(0x71), Address::repeat_byte(0x72)] {
            pm.add_pool(PoolState::UniswapV2(UniswapV2PoolState {
                info: PoolInfo {
                    address,
                    token0: T_IN,
                    token1: T_OUT,
                    fee: 30,
                    dex_type: crate::dex_type::DexType::UniswapV2,
                    ..Default::default()
                },
                reserve0: 1_000_000,
                reserve1: 1_000_000,
            }));
        }
        assert_eq!(pm.generation(), 0);
        let pairs = pm.arbitrage_pairs();
        assert!(!pairs.is_empty());
        assert!(pm.pairs_cache.lock().unwrap().is_some());
        pm.mark_dirty_pool(Address::repeat_byte(0x71));

        // A new generation must never reuse the previous pair graph or
        // dirty-pool tracking.
        pm.set_generation(1);
        assert_eq!(pm.generation(), 1);
        assert!(pm.pairs_cache.lock().unwrap().is_none());
        assert_eq!(pm.dirty_pool_count(), 0);
        let recomputed = pm.arbitrage_pairs();
        assert_eq!(recomputed.len(), pairs.len());

        // Clones carry the generation; a staged refresh bumps it exactly once.
        let mut staged = pm.clone();
        assert_eq!(staged.generation(), 1);
        staged.set_generation(pm.generation() + 1);
        assert_eq!(staged.generation(), 2);
        assert_eq!(pm.generation(), 1, "source generation is untouched");
    }

    #[test]
    fn large_universe_pair_graph_respects_budgets_and_generation_invalidation() {
        let mut pm = PoolManager::new().with_chain_id(43114);
        pm.set_max_pairs_per_token(25);
        // 300 pools sharing one token pair: the per-token budget must bound
        // the graph instead of silently enumerating every combination.
        for i in 0..300u16 {
            let mut bytes = [0u8; 20];
            bytes[18..].copy_from_slice(&i.to_be_bytes());
            bytes[0] = 0x80;
            pm.add_pool(PoolState::UniswapV2(UniswapV2PoolState {
                info: PoolInfo {
                    address: Address::from(bytes),
                    token0: T_IN,
                    token1: T_OUT,
                    fee: 30,
                    dex_type: crate::dex_type::DexType::UniswapV2,
                    ..Default::default()
                },
                reserve0: 1_000_000,
                reserve1: 1_000_000,
            }));
        }
        assert_eq!(pm.pool_count(), 300);
        let pairs = pm.arbitrage_pairs();
        assert!(!pairs.is_empty());
        // Each token keeps at most 25 pools; pairs come from the retained
        // subset only (25 * 24 / 2 per shared token, two shared tokens).
        assert!(
            pairs.len() <= 2 * (25 * 24 / 2),
            "pair graph exceeded the per-token budget: {}",
            pairs.len()
        );
        let first = Arc::clone(&pairs);
        // Per-token pruning is reported, not silent.
        let truncations = pm.pair_truncations();
        assert_eq!(truncations.len(), 2, "both shared tokens are pruned");
        for truncation in &truncations {
            assert_eq!(truncation.kept, 25);
            assert_eq!(truncation.total, 300);
            assert!(truncation.dropped_pairs > 0);
        }
        // A new generation invalidates the cached graph and recomputes it.
        pm.set_generation(1);
        assert!(pm.pairs_cache.lock().unwrap().is_none());
        let recomputed = pm.arbitrage_pairs();
        assert_eq!(recomputed.len(), first.len());
    }
}
