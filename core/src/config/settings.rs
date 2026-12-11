//! Configuration file parsing, types, and defaults for chains, strategies, and runtime parameters.
use std::collections::HashMap;
use std::path::PathBuf;

use alloy::primitives::Address;
use serde::{Deserialize, Serialize};

use super::defaults::{default_chains, merge_default_chains, ChainConfig};
use super::validation::RangeSpec;
use crate::error;

use crate::types::{ChainName, FlashLoanProvider, GasModel, OutputFormat, Strategy};

// ── Sub-config structs ──────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RpcConfig {
    /// Custom RPC endpoint; falls back to publicnode if unset
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rpc_url: Option<String>,
    /// Additional RPC URLs for multi-provider load distribution
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rpc_urls: Vec<String>,
    /// Per-provider RPS limits
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rpc_rps: Vec<f64>,
    /// RPC rate limit in requests per second (default: 500). 0 = unlimited.
    #[serde(default = "default_rps_limit")]
    pub rps_limit: f64,
    /// Block-level concurrency within each provider shard
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub block_concurrency: Option<usize>,
    /// Blocks packed into one JSON-RPC batch POST for explorer backfill and
    /// backtest fetch. `1` keeps one block per POST (public default).
    #[serde(default = "default_rpc_batch_blocks")]
    pub rpc_batch_blocks: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GasConfig {
    /// Gas cost model
    #[serde(
        default = "default_gas_model",
        deserialize_with = "de_gas_model",
        serialize_with = "se_gas_model"
    )]
    pub gas_model: GasModel,
    /// Gas limit used for arb tx cost estimation
    #[serde(default = "default_gas_limit")]
    pub gas_limit: u64,
    /// Priority fee premium in gwei (added on top of base fee)
    #[serde(default = "default_priority_fee_gwei")]
    pub priority_fee_gwei: f64,
    /// PGA winning-bid premium: fractional markup on the priority fee modeling
    /// the cost of winning inclusion in a competitive auction (`0.05` = +5% on
    /// top of `priority_fee_gwei`). `0.0` = disabled, i.e. the plain analytic
    /// priority fee with no auction modeling. Must be finite and non-negative.
    #[serde(default = "default_winning_bid_premium")]
    pub winning_bid_premium: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BacktestConfig {
    /// Flash loan provider (case-insensitive; "auto" picks the cheapest)
    #[serde(
        default = "default_flash_loan_provider",
        deserialize_with = "de_flash_loan_provider"
    )]
    pub flash_loan_provider: FlashLoanProvider,
    /// Comma-separated strategy filter (e.g. "two_hop_arb,jit", "all")
    #[serde(
        default = "default_strategies",
        deserialize_with = "de_strategy_list",
        serialize_with = "se_strategy_list"
    )]
    pub strategies: Vec<Strategy>,
    /// Maximum number of pool pairs per token for two-hop arbitrage search
    #[serde(default = "default_max_pairs_per_token")]
    pub max_pairs_per_token: usize,
    /// Capture pending transactions from the mempool during backtest
    #[serde(default)]
    pub capture_pending: bool,
    /// Minimum profit in wei to keep an opportunity (filters dust). 0 = disabled.
    #[serde(default)]
    pub min_profit_wei: u64,
    /// Maximum candidates to keep per transaction (top by profit). 0 = unlimited.
    #[serde(default)]
    pub max_candidates_per_tx: usize,
    /// Enable JSON-RPC batching (block+receipts in one HTTP POST) for
    /// `job_run`. Off by default. `live` does not read this flag.
    #[serde(default)]
    pub batch_rpc: bool,
    /// Record rejected candidates into the explorer store for false-negative analysis.
    #[serde(default)]
    pub record_rejections: bool,
}

/// Explicitly configured official-API / subgraph source. No endpoint is
/// hardcoded: name, URL, field paths and optional query come from config.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemoteSourceConfig {
    pub name: String,
    pub url: String,
    /// Dotted JSON path to the pool array (e.g. `data.pools`).
    pub pools_path: String,
    pub address_field: String,
    pub token0_field: String,
    pub token1_field: String,
    /// When set, the request is a GraphQL POST with this query string.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dex_hint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tvl_field: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub volume_24h_field: Option<String>,
    /// Environment variable name holding a bearer token; never a literal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_env: Option<String>,
}

/// Discover sub-config: `[discover]` TOML section.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiscoverConfig {
    /// Pool source: `hybrid` (default, explorer-like), `remote`, or `onchain`.
    #[serde(default = "default_discover_source")]
    pub source: String,
    /// Enrich on-chain pools with aggregator TVL/volume without adding
    /// remote-only addresses. Ignored when `source` is `hybrid` or `remote`.
    #[serde(default = "default_false")]
    pub enrich: bool,
    /// Batch size for each activity `eth_getLogs` request (default: 500).
    #[serde(default = "default_discover_batch_size")]
    pub batch_size: u64,
    /// Coarse window for factory-creation logs. Unset uses `batch_size`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub factory_batch_size: Option<u64>,
    /// When set, a discover run with no explicit range covers this many
    /// trailing days instead of the chain's `pool_discovery_lookback_blocks`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lookback_days: Option<u64>,
    /// Max concurrent RPC calls during pool metadata fetch (default: 8).
    #[serde(default = "default_discover_rpc_concurrency")]
    pub rpc_concurrency: usize,
    /// Post-discovery health check filtering drained pools (default: true).
    #[serde(default = "default_true")]
    pub health_check: bool,
    /// Validate persisted pools and emit scoped quote probes (default: true).
    #[serde(default = "default_true")]
    pub validate_onchain: bool,
    /// Skip acquisition and revalidate the existing Master Inventory.
    #[serde(default)]
    pub validate_only: bool,
    /// Raw token amount used for scoped quote probes (default: 1,000,000).
    #[serde(default = "default_quote_probe_amount")]
    pub quote_probe_amount: u64,
    /// Additional raw token amounts probed per direction. Empty probes only
    /// `quote_probe_amount`; each amount creates its own scoped probe.
    #[serde(default)]
    pub quote_probe_amounts: Vec<u64>,
    /// Maximum quote-probe lag in blocks; zero requires the discovery head.
    #[serde(default)]
    pub quote_max_lag_blocks: u64,
    /// Maximum age (seconds) of a token price used for on-chain TVL.
    /// Zero disables the freshness rule; stale prices suppress the TVL metric.
    #[serde(default = "default_tvl_price_max_age_secs")]
    pub tvl_price_max_age_secs: u64,
    /// Minimum USD TVL for explorer-style ranking (default: 25000).
    /// Applied when remote/hybrid sourcing is active; ignored for pure onchain.
    #[serde(default = "default_discover_min_tvl")]
    pub min_tvl: f64,
    /// Cap after TVL ranking for remote/hybrid (default: 1000).
    #[serde(default = "default_discover_max_pools")]
    pub max_pools: usize,
    /// Resolve missing fee/tickSpacing/token metadata for CL pools via Multicall3.
    #[serde(default = "default_true")]
    pub resolve_remote_metadata: bool,
    /// Solidly-style pool fee override in basis points (optional).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub solidly_fee_bps: Option<u32>,
    /// Blocks per `eth_getBlockReceipts` batch for `source = "receipts"`.
    #[serde(default = "default_receipt_batch_blocks")]
    pub receipt_batch_blocks: u64,
    /// Cache fetched block/receipt bundles for `source = "receipts"` so later
    /// runs can reuse `get_receipts` without re-fetching. Off by default.
    #[serde(default)]
    pub receipt_cache_blocks: bool,
    /// Mixed-provider receipts (benchmark M3): trailing block count that must
    /// go to provider 0, with older blocks going to provider 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receipt_recent_blocks: Option<u64>,
    /// Run head-polling continuous discovery (pure local sources only).
    #[serde(default)]
    pub continuous: bool,
    /// Milliseconds between head polls (default: 2000).
    #[serde(default = "default_continuous_poll_ms")]
    pub continuous_poll_ms: u64,
    /// Maximum blocks per polling tick (default: 64).
    #[serde(default = "default_continuous_max_blocks")]
    pub continuous_max_blocks_per_tick: u64,
    /// Add bounded factory enumeration as bootstrap evidence (off by default).
    #[serde(default)]
    pub enumerate_factories: bool,
    /// Hard cap per enumerable factory (default: 10000).
    #[serde(default = "default_factory_enumeration_max_pairs")]
    pub factory_enumeration_max_pairs: usize,
    /// Restrict on-chain enumeration to these protocol families
    /// (`uniswap_v2`, `solidly`, `curve_ng`, ...). Empty means every
    /// enumerable factory; useful for scoped exhaustive snapshots.
    #[serde(default)]
    pub factory_enumeration_protocols: Vec<String>,
    /// Fill missing market fields from DexScreener token-pair lookups.
    #[serde(default)]
    pub dexscreener_enrich: bool,
    /// Fill missing market fields from DefiLlama yields (never creates pools).
    #[serde(default)]
    pub defillama_market: bool,
    /// Calculate on-chain TVL when DefiLlama token prices are available.
    #[serde(default)]
    pub onchain_tvl: bool,
    /// Explicit official-API / subgraph adapters. Empty unless configured.
    #[serde(default)]
    pub remote_sources: Vec<RemoteSourceConfig>,
}

/// Live sub-config: `[live]` TOML section.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LiveConfig {
    /// Polling interval in milliseconds when `--loop` is set (default: 2000).
    #[serde(default = "default_live_poll_ms")]
    pub poll_interval_ms: u64,
    /// Apply measured fee-on-transfer taxes per leg in arb quotes and
    /// state-sim (default true; a no-op when no tax has been learned).
    /// `false` falls back to excluding dynamically taxed tokens.
    #[serde(default = "default_true")]
    pub fot_quote: bool,
    /// Reject live quotes older than this many ms before they reach the ledger.
    /// `None` disables the age check (deadline expiry still applies).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_quote_age_ms: Option<u64>,
    /// Maximum execution-ready pools loaded into Live; zero means unlimited.
    #[serde(default)]
    pub max_live_pools: usize,
    /// Maximum arbitrage graph edges; zero means unlimited.
    #[serde(default)]
    pub max_graph_edges: usize,
    /// Maximum hops explored by the multi-hop negative-cycle detector.
    #[serde(default = "default_multihop_depth")]
    pub max_multihop_depth: usize,
    /// Maximum distinct multi-hop cycles emitted per detection pass.
    #[serde(default = "default_negative_cycles")]
    pub max_negative_cycles: usize,
    /// Maximum ban-and-retry attempts for multi-hop cycle discovery.
    #[serde(default = "default_cycle_attempts")]
    pub max_cycle_attempts: usize,
    /// Maximum directed multi-hop edges per token; zero means unlimited.
    #[serde(default)]
    pub max_multihop_edges_per_token: usize,
    /// Maximum RPC attempts for one staged registry refresh; zero means unlimited.
    #[serde(default)]
    pub max_rpc_calls_per_refresh: usize,
    /// Maximum pools staged for state initialization in one registry refresh
    /// before RPC begins; zero means unlimited. Excess scopes are deferred with
    /// a durable `max_pending_inits` reason and retried on a later refresh.
    #[serde(default)]
    pub max_pending_inits: usize,
    /// Structural manager-memory guard in MiB; zero means unlimited.
    #[serde(default)]
    pub max_manager_memory_mb: usize,
    /// Maximum time for one staged registry refresh before keeping the old generation.
    #[serde(default = "default_registry_refresh_timeout_ms")]
    pub registry_refresh_timeout_ms: u64,
    /// Milliseconds between local incremental discovery ticks in Live.
    #[serde(default = "default_discovery_cadence_ms")]
    pub discovery_cadence_ms: u64,
    /// Run the inventory-writing discovery job inside Live. Disable this when a
    /// separate writer process owns discovery so Live only reads the inventory.
    #[serde(default = "default_true")]
    pub in_process_discovery: bool,
    /// Reject any opportunity carrying a risk flag before ledger admission.
    #[serde(default)]
    pub require_risk_clear: bool,
    /// Enable the pending-swap re-quote path: a large pending tx triggers a
    /// fresh backrun quote with an explicit deadline and victim tx index.
    #[serde(default)]
    pub pending_backrun: bool,
    /// Minimum native value (wei, as a string for TOML) for a pending tx to
    /// count as a "large swap" re-quote trigger.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_backrun_min_wei: Option<String>,
}

/// Ledger sub-config: `[paper]` TOML section (virtual-fund bot P&L). The
/// section name is retained for config compatibility; it configures the
/// `live` ledger, which is always on.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PaperConfig {
    /// Starting native gas wallet in wei (default: 10 × 10^18). Stored as
    /// string so TOML round-trips large integers safely.
    #[serde(default = "default_paper_starting_gas_wei_str")]
    pub starting_gas_wei: String,
    /// Wei kept idle so one large fill cannot starve later blocks.
    #[serde(default = "default_zero_str")]
    pub reserve_wei: String,
    /// Soft per-block fill cap (also clamped to hard safety cap of 32).
    #[serde(default = "default_paper_max_fills_per_block")]
    pub max_fills_per_block: usize,
    /// Fill verification: `assumed` (default) or `state`.
    #[serde(default = "default_paper_sim")]
    pub sim: String,
    /// Enforce flash-loan repay check under `--sim state`.
    #[serde(default = "default_true")]
    pub sim_flash_loan: bool,
    /// Seed budget per block when capturing pool snapshots (not fill cap).
    #[serde(default = "default_paper_sim_max_candidates")]
    pub sim_max_candidates_per_block: usize,
    /// Execution backend: `none` (default), `revm`, or `anvil`.
    #[serde(default = "default_paper_exec")]
    pub exec: String,
    /// Hex private key for the virtual searcher / Anvil signer. Empty uses
    /// `MEV_SCOUT_EXEC_KEY`, then the Anvil dev account for `revm` / `anvil`.
    #[serde(default)]
    pub exec_key: String,
    /// Anvil binary name or path. Default `anvil`.
    #[serde(default = "default_anvil_bin")]
    pub anvil_bin: String,
    /// Attach to a loopback Anvil instead of spawning one.
    #[serde(default)]
    pub anvil_url: String,
    /// A-04: enable the candidate-L sweep before ledger admission (default off).
    /// Requires `[paper].sim = "state"` to have any effect.
    #[serde(default)]
    pub optimizer_sweep: bool,
    /// Split-route optimizer mode. Kept off until split allocation is
    /// representable in `MevOpportunity` and the exec planner.
    #[serde(default)]
    pub optimizer_split_route: bool,
    /// Same-block inclusion auction model: `off` (default, legacy
    /// unconditional-win), `probabilistic`, or `always_win`.
    #[serde(default = "default_paper_competition")]
    pub competition: String,
    /// Fraction of gross profit offered to the builder (`0.0..=1.0`). Only used
    /// when `competition != "off"`.
    #[serde(default)]
    pub bid_share: f64,
    /// Keep at least this much net profit after paying the bid (wei, string).
    #[serde(default = "default_zero_str")]
    pub bid_min_profit_wei: String,
    /// Deterministic seed for the probabilistic auction draw.
    #[serde(default)]
    pub bid_seed: u64,
    /// Capital posture: `self_fund` (default) or `zero_balance`. `production`
    /// is real-money and rejected at boot in paper mode.
    #[serde(default = "default_paper_capital")]
    pub capital: String,
    /// When this path exists the loop runs observe-only: it still detects and
    /// reports, but does not write to the virtual ledger.
    #[serde(default)]
    pub kill_switch_file: String,
    /// Per-failure-class policy (`[paper.failure_policy]`).
    #[serde(default)]
    pub failure_policy: PaperFailurePolicyConfig,
}

/// `[paper.failure_policy]`. Every key is optional; omitted keys keep the
/// lenient code default.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PaperFailurePolicyConfig {
    #[serde(default = "default_failure_observe")]
    pub rpc_gap: String,
    #[serde(default = "default_failure_event")]
    pub fetch_failed: String,
    #[serde(default = "default_failure_event")]
    pub backtest_failed: String,
    #[serde(default = "default_failure_quarantine")]
    pub pool_state_desync: String,
    #[serde(default = "default_failure_exit")]
    pub ledger_invariant: String,
    #[serde(default = "default_failure_exit")]
    pub reorg_too_deep: String,
    #[serde(default = "default_failure_observe")]
    pub kill_switch: String,
    #[serde(default = "default_max_consecutive_failures")]
    pub max_consecutive_failures: u32,
}

impl Default for PaperFailurePolicyConfig {
    fn default() -> Self {
        Self {
            rpc_gap: default_failure_observe(),
            fetch_failed: default_failure_event(),
            backtest_failed: default_failure_event(),
            pool_state_desync: default_failure_quarantine(),
            ledger_invariant: default_failure_exit(),
            reorg_too_deep: default_failure_exit(),
            kill_switch: default_failure_observe(),
            max_consecutive_failures: default_max_consecutive_failures(),
        }
    }
}

fn default_paper_capital() -> String {
    "self_fund".to_string()
}

fn default_failure_observe() -> String {
    "observe".to_string()
}

fn default_failure_event() -> String {
    "event".to_string()
}

fn default_failure_quarantine() -> String {
    "quarantine".to_string()
}

fn default_failure_exit() -> String {
    "exit".to_string()
}

fn default_max_consecutive_failures() -> u32 {
    5
}

fn default_paper_competition() -> String {
    "off".to_string()
}

fn default_paper_sim() -> String {
    "assumed".to_string()
}

fn default_paper_exec() -> String {
    "none".to_string()
}

fn default_anvil_bin() -> String {
    "anvil".to_string()
}

fn default_paper_sim_max_candidates() -> usize {
    32
}

fn default_paper_starting_gas_wei_str() -> String {
    crate::paper::default_starting_gas_wei().to_string()
}

fn default_zero_str() -> String {
    "0".to_string()
}

fn default_paper_max_fills_per_block() -> usize {
    crate::paper::HARD_MAX_FILLS_PER_BLOCK
}

impl PaperConfig {
    pub fn starting_gas_wei_u128(&self) -> anyhow::Result<u128> {
        self.starting_gas_wei.parse::<u128>().map_err(|e| {
            anyhow::anyhow!(
                "invalid paper.starting_gas_wei '{}': {e}",
                self.starting_gas_wei
            )
        })
    }

    pub fn reserve_wei_u128(&self) -> anyhow::Result<u128> {
        self.reserve_wei
            .parse::<u128>()
            .map_err(|e| anyhow::anyhow!("invalid paper.reserve_wei '{}': {e}", self.reserve_wei))
    }

    pub fn ledger_policy(&self) -> anyhow::Result<crate::paper::LedgerPolicy> {
        Ok(crate::paper::LedgerPolicy {
            starting_gas_wei: self.starting_gas_wei_u128()?,
            reserve_wei: self.reserve_wei_u128()?,
            max_fills_per_block: self.max_fills_per_block,
        })
    }

    /// Resolve the same-block auction model from `[paper]`. An invalid model or
    /// out-of-range share is a boot error rather than a silent downgrade.
    pub fn bid_policy(&self) -> anyhow::Result<crate::paper::BidPolicy> {
        let model = crate::paper::CompetitionModel::parse(&self.competition).ok_or_else(|| {
            anyhow::anyhow!(
                "invalid paper.competition '{}': expected 'off', 'probabilistic', or 'always_win'",
                self.competition
            )
        })?;
        if !self.bid_share.is_finite() || !(0.0..=1.0).contains(&self.bid_share) {
            anyhow::bail!(
                "invalid paper.bid_share '{}': expected a finite fraction in [0.0, 1.0]",
                self.bid_share
            );
        }
        let min_profit_wei = self.bid_min_profit_wei.parse::<u128>().map_err(|e| {
            anyhow::anyhow!(
                "invalid paper.bid_min_profit_wei '{}': {e}",
                self.bid_min_profit_wei
            )
        })?;
        Ok(crate::paper::BidPolicy {
            model,
            bid_share: self.bid_share,
            min_profit_wei,
            seed: self.bid_seed,
        })
    }

    /// Resolve the capital posture. `production` is a hard boot error: paper
    /// mode must never quietly behave like a funded live wallet.
    pub fn capital_posture(&self) -> anyhow::Result<crate::paper::CapitalPosture> {
        let posture = crate::paper::CapitalPosture::parse(&self.capital).ok_or_else(|| {
            anyhow::anyhow!(
                "invalid paper.capital '{}': expected 'self_fund' or 'zero_balance'",
                self.capital
            )
        })?;
        if posture == crate::paper::CapitalPosture::Production {
            anyhow::bail!(
                "paper.capital = 'production' is not allowed: paper mode never trades real funds; \
                 use 'self_fund' or 'zero_balance'"
            );
        }
        Ok(posture)
    }

    /// Resolve `[paper.failure_policy]`. Unknown actions are a boot error.
    pub fn failure_policy(&self) -> anyhow::Result<crate::paper::FailurePolicy> {
        let p = &self.failure_policy;
        let parse = |raw: &str, key: &str| {
            crate::paper::FailureAction::parse(raw).ok_or_else(|| {
                anyhow::anyhow!(
                    "invalid paper.failure_policy.{key} '{raw}': expected \
                     'observe', 'event', 'quarantine', or 'exit'"
                )
            })
        };
        Ok(crate::paper::FailurePolicy {
            rpc_gap: parse(&p.rpc_gap, "rpc_gap")?,
            fetch_failed: parse(&p.fetch_failed, "fetch_failed")?,
            backtest_failed: parse(&p.backtest_failed, "backtest_failed")?,
            pool_state_desync: parse(&p.pool_state_desync, "pool_state_desync")?,
            ledger_invariant: parse(&p.ledger_invariant, "ledger_invariant")?,
            reorg_too_deep: parse(&p.reorg_too_deep, "reorg_too_deep")?,
            kill_switch: parse(&p.kill_switch, "kill_switch")?,
            max_consecutive_failures: p.max_consecutive_failures.max(1),
        })
    }

    /// Boot-time validation for the ledger/budget numbers. Keep this separate
    /// from the accessors so `Config` load can fail fast once.
    pub fn validate(&self) -> anyhow::Result<()> {
        let starting = self.starting_gas_wei_u128()?;
        let reserve = self.reserve_wei_u128()?;
        if reserve > starting {
            anyhow::bail!(
                "paper.reserve_wei {reserve} exceeds paper.starting_gas_wei {starting}"
            );
        }
        if self.max_fills_per_block == 0 {
            anyhow::bail!("paper.max_fills_per_block must be >= 1");
        }
        self.capital_posture()?;
        self.failure_policy()?;
        self.bid_policy()?;
        Ok(())
    }

    pub fn sim_mode(&self) -> anyhow::Result<crate::paper::SimMode> {
        crate::paper::SimMode::parse(&self.sim).ok_or_else(|| {
            anyhow::anyhow!(
                "invalid paper.sim '{}': expected 'assumed' or 'state'",
                self.sim
            )
        })
    }

    pub fn exec_mode(&self) -> anyhow::Result<crate::exec::ExecMode> {
        crate::exec::ExecMode::parse(&self.exec).ok_or_else(|| {
            anyhow::anyhow!(
                "invalid paper.exec '{}': expected 'none', 'revm', or 'anvil'",
                self.exec
            )
        })
    }

    pub fn sim_policy(&self) -> anyhow::Result<crate::paper::SimPolicy> {
        Ok(crate::paper::SimPolicy {
            mode: self.sim_mode()?,
            flash_loan: self.sim_flash_loan,
            fee_bps: 0, // resolved from gas flash-loan provider at session start
            max_candidates_per_block: self.sim_max_candidates_per_block.max(1),
        })
    }

    /// A-04: candidate-L sweep policy. Split mode is only honoured when the
    /// sweep itself is enabled, so a stray flag cannot change behaviour.
    pub fn amount_sweep(&self) -> crate::paper::optimizer::AmountSweep {
        crate::paper::optimizer::AmountSweep::new(
            self.optimizer_sweep,
            self.optimizer_sweep && self.optimizer_split_route,
        )
    }
}

impl Default for PaperConfig {
    fn default() -> Self {
        PaperConfig {
            starting_gas_wei: default_paper_starting_gas_wei_str(),
            reserve_wei: default_zero_str(),
            max_fills_per_block: default_paper_max_fills_per_block(),
            sim: default_paper_sim(),
            sim_flash_loan: default_true(),
            sim_max_candidates_per_block: default_paper_sim_max_candidates(),
            exec: default_paper_exec(),
            exec_key: String::new(),
            anvil_bin: default_anvil_bin(),
            anvil_url: String::new(),
            optimizer_sweep: false,
            optimizer_split_route: false,
            competition: default_paper_competition(),
            bid_share: 0.0,
            bid_min_profit_wei: default_zero_str(),
            bid_seed: 0,
            capital: default_paper_capital(),
            kill_switch_file: String::new(),
            failure_policy: PaperFailurePolicyConfig::default(),
        }
    }
}

/// Explorer sub-config: `[explorer]` TOML section.
/// All fields optional — defaults keep existing config files valid.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExplorerConfig {
    /// Explorer SQLite database path (forensic layer). Empty = derived per chain.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub db_path: String,
    /// Confirmation lag before a block is indexed (default 6 ≈ 12s on Polygon).
    #[serde(default = "default_explorer_confirmations")]
    pub confirmations: u64,
    /// Detector-vs-realized profit tolerance for corpus / MEV gate checks
    /// (percent, absolute value). `|profit_error_pct| > this` => `Fail`.
    #[serde(default = "default_explorer_mev_tolerance_pct")]
    pub mev_tolerance_pct: f64,
    /// Absolute USD tolerance used to derive the wei band for the MEV gate
    /// when the expected net profit is ~0 (degenerate branch).
    #[serde(default = "default_explorer_mev_error_usd_tol")]
    pub mev_error_usd_tol: f64,
    /// Extra tip/fee-recipient addresses merged with each block's coinbase so
    /// forwarded residuals to builders are not counted as searcher PnL.
    /// Optional; empty by default. Coinbase is always merged per-block.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tip_sink_addresses: Vec<Address>,
    /// Max tx-index distance for a causal (frontrun/backrun) pair. Defaults to
    /// the legacy constant; lowering produces frontruns as a hypothesis, not
    /// as verification.
    #[serde(default = "default_causal_window_txs")]
    pub causal_window_txs: u64,
    /// Minimum relative price move for a causal leg to count as material.
    #[serde(default = "default_causal_price_min_pct")]
    pub causal_price_min_pct: f64,
    /// Oracle/reserve lookback used for interest-attribution mode B.
    #[serde(default = "default_interest_lookback_blocks")]
    pub interest_lookback_blocks: u64,
}

fn default_causal_window_txs() -> u64 {
    crate::explorer::classify::CAUSAL_WINDOW_TXS
}
fn default_causal_price_min_pct() -> f64 {
    crate::explorer::classify::CAUSAL_PRICE_MIN_PCT
}
fn default_interest_lookback_blocks() -> u64 {
    crate::explorer::interest_attr::LOOKBACK_BLOCKS
}

fn default_false() -> bool {
    false
}
fn default_true() -> bool {
    true
}
fn default_discover_source() -> String {
    "hybrid".to_string()
}
fn default_discover_batch_size() -> u64 {
    500
}
fn default_rpc_batch_blocks() -> usize {
    1
}
fn default_discover_rpc_concurrency() -> usize {
    8
}

fn default_quote_probe_amount() -> u64 {
    1_000_000
}
fn default_discover_min_tvl() -> f64 {
    25_000.0
}
fn default_discover_max_pools() -> usize {
    1000
}
fn default_tvl_price_max_age_secs() -> u64 {
    3600
}
fn default_receipt_batch_blocks() -> u64 {
    4
}
fn default_continuous_poll_ms() -> u64 {
    2000
}
fn default_continuous_max_blocks() -> u64 {
    64
}
fn default_factory_enumeration_max_pairs() -> usize {
    10_000
}
fn default_live_poll_ms() -> u64 {
    2000
}

fn default_registry_refresh_timeout_ms() -> u64 {
    30_000
}

fn default_discovery_cadence_ms() -> u64 {
    2000
}

fn default_multihop_depth() -> usize {
    4
}

fn default_negative_cycles() -> usize {
    16
}

fn default_cycle_attempts() -> usize {
    64
}
fn default_explorer_confirmations() -> u64 {
    6
}
fn default_explorer_mev_tolerance_pct() -> f64 {
    20.0
}
fn default_explorer_mev_error_usd_tol() -> f64 {
    0.50
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OutputConfig {
    /// Output format: "table", "json", or "csv"
    #[serde(default = "default_output_format")]
    pub output: OutputFormat,
    /// Directory for SQLite database file
    #[serde(default = "default_db_path")]
    pub db_path: String,
}

// ── Default helpers ─────────────────────────────────────────────────

fn default_rps_limit() -> f64 {
    0.0
}
fn default_chain() -> ChainName {
    ChainName::Polygon
}
fn default_flash_loan_provider() -> FlashLoanProvider {
    FlashLoanProvider::Auto
}
fn default_strategies() -> Vec<Strategy> {
    Strategy::all().to_vec()
}
fn default_gas_model() -> GasModel {
    GasModel::default()
}
fn default_gas_limit() -> u64 {
    200_000
}
fn default_priority_fee_gwei() -> f64 {
    0.0
}
fn default_winning_bid_premium() -> f64 {
    0.0
}
fn default_output_format() -> OutputFormat {
    OutputFormat::Table
}

// ── Typed serde helpers (config strings reuse the enums' FromStr) ──

fn de_gas_model<'de, D>(d: D) -> Result<GasModel, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let s = String::deserialize(d)?;
    s.parse().map_err(serde::de::Error::custom)
}

fn se_gas_model<S>(model: &GasModel, s: S) -> Result<S::Ok, S::Error>
where
    S: serde::Serializer,
{
    s.serialize_str(&model.to_string())
}

fn de_flash_loan_provider<'de, D>(d: D) -> Result<FlashLoanProvider, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let s = String::deserialize(d)?;
    s.parse().map_err(serde::de::Error::custom)
}

fn de_strategy_list<'de, D>(d: D) -> Result<Vec<Strategy>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let s = String::deserialize(d)?;
    Strategy::from_comma_list(&s).map_err(serde::de::Error::custom)
}

fn se_strategy_list<S>(strategies: &[Strategy], s: S) -> Result<S::Ok, S::Error>
where
    S: serde::Serializer,
{
    s.serialize_str(
        &strategies
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(", "),
    )
}
fn default_db_path() -> String {
    String::new()
}
fn default_max_pairs_per_token() -> usize {
    50
}

// ── Default impls for sub-structs ───────────────────────────────────

impl Default for RpcConfig {
    fn default() -> Self {
        RpcConfig {
            rpc_url: None,
            rpc_urls: Vec::new(),
            rpc_rps: Vec::new(),
            rps_limit: default_rps_limit(),
            block_concurrency: None,
            rpc_batch_blocks: default_rpc_batch_blocks(),
        }
    }
}

impl Default for GasConfig {
    fn default() -> Self {
        GasConfig {
            gas_model: default_gas_model(),
            gas_limit: default_gas_limit(),
            priority_fee_gwei: default_priority_fee_gwei(),
            winning_bid_premium: default_winning_bid_premium(),
        }
    }
}

impl Default for BacktestConfig {
    fn default() -> Self {
        BacktestConfig {
            flash_loan_provider: default_flash_loan_provider(),
            strategies: default_strategies(),
            max_pairs_per_token: default_max_pairs_per_token(),
            capture_pending: false,
            min_profit_wei: 0,
            max_candidates_per_tx: 0,
            batch_rpc: false,
            record_rejections: false,
        }
    }
}

impl Default for DiscoverConfig {
    fn default() -> Self {
        DiscoverConfig {
            source: default_discover_source(),
            enrich: false,
            batch_size: default_discover_batch_size(),
            factory_batch_size: None,
            lookback_days: None,
            rpc_concurrency: default_discover_rpc_concurrency(),
            health_check: true,
            validate_onchain: true,
            validate_only: false,
            quote_probe_amount: default_quote_probe_amount(),
            quote_probe_amounts: Vec::new(),
            quote_max_lag_blocks: 0,
            tvl_price_max_age_secs: default_tvl_price_max_age_secs(),
            min_tvl: default_discover_min_tvl(),
            max_pools: default_discover_max_pools(),
            resolve_remote_metadata: true,
            solidly_fee_bps: None,
            receipt_batch_blocks: default_receipt_batch_blocks(),
            receipt_cache_blocks: false,
            receipt_recent_blocks: None,
            continuous: false,
            continuous_poll_ms: default_continuous_poll_ms(),
            continuous_max_blocks_per_tick: default_continuous_max_blocks(),
            enumerate_factories: false,
            factory_enumeration_max_pairs: default_factory_enumeration_max_pairs(),
            factory_enumeration_protocols: Vec::new(),
            dexscreener_enrich: false,
            defillama_market: false,
            onchain_tvl: false,
            remote_sources: Vec::new(),
        }
    }
}

impl Default for LiveConfig {
    fn default() -> Self {
        LiveConfig {
            poll_interval_ms: default_live_poll_ms(),
            fot_quote: true,
            max_quote_age_ms: None,
            max_live_pools: 0,
            max_graph_edges: 0,
            max_multihop_depth: default_multihop_depth(),
            max_negative_cycles: default_negative_cycles(),
            max_cycle_attempts: default_cycle_attempts(),
            max_multihop_edges_per_token: 0,
            max_rpc_calls_per_refresh: 0,
            max_pending_inits: 0,
            max_manager_memory_mb: 0,
            registry_refresh_timeout_ms: default_registry_refresh_timeout_ms(),
            discovery_cadence_ms: default_discovery_cadence_ms(),
            in_process_discovery: true,
            require_risk_clear: false,
            pending_backrun: false,
            pending_backrun_min_wei: None,
        }
    }
}

impl Default for OutputConfig {
    fn default() -> Self {
        OutputConfig {
            output: default_output_format(),
            db_path: default_db_path(),
        }
    }
}

impl Default for ExplorerConfig {
    fn default() -> Self {
        ExplorerConfig {
            db_path: String::new(),
            confirmations: default_explorer_confirmations(),
            mev_tolerance_pct: default_explorer_mev_tolerance_pct(),
            mev_error_usd_tol: default_explorer_mev_error_usd_tol(),
            tip_sink_addresses: Vec::new(),
            causal_window_txs: default_causal_window_txs(),
            causal_price_min_pct: default_causal_price_min_pct(),
            interest_lookback_blocks: default_interest_lookback_blocks(),
        }
    }
}

// ── Top-level Config ────────────────────────────────────────────────

/// Top-level runtime configuration for MEV backtest runs.
///
/// Loaded from TOML files, with CLI overrides merged at startup.
/// Uses `#[serde(flatten)]` on sub-configs so existing flat TOML files
/// continue to work without changes.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    /// Target EVM chain name (e.g. "polygon", "ethereum")
    #[serde(default = "default_chain")]
    pub chain: ChainName,
    /// Per-chain configuration overrides keyed by chain name
    #[serde(default)]
    pub chains: HashMap<String, ChainConfig>,
    /// Path to the loaded config file, if any
    #[serde(skip)]
    pub config_path: Option<PathBuf>,

    // ── Block range (not serialized to TOML, CLI-only) ──────────────
    #[serde(skip)]
    pub days: Option<u64>,
    #[serde(skip)]
    pub blocks: Option<u64>,
    #[serde(skip)]
    pub block: Option<u64>,
    #[serde(skip)]
    pub from_block: Option<u64>,
    #[serde(skip)]
    pub to_block: Option<u64>,

    // ── Sub-configs (flattened for TOML compat) ─────────────────────
    #[serde(flatten)]
    pub rpc: RpcConfig,
    #[serde(flatten)]
    pub gas: GasConfig,
    #[serde(flatten)]
    pub backtest: BacktestConfig,
    #[serde(flatten)]
    pub output: OutputConfig,
    /// Explorer sub-config — a named section so its keys never collide with
    /// the flattened top-level fields above.
    #[serde(default)]
    pub explorer: ExplorerConfig,
    /// Discover tuning knobs — `[discover]` TOML section.
    #[serde(default)]
    pub discover: DiscoverConfig,
    /// Live polling knobs — `[live]` TOML section.
    #[serde(default)]
    pub live: LiveConfig,
    /// Virtual-fund P&L knobs — `[paper]` TOML section, used by the always-on
    /// `live` ledger.
    #[serde(default)]
    pub paper: PaperConfig,
}

impl Config {
    /// Return the effective database path for the given chain.
    pub fn effective_db_path(&self, chain: &ChainName) -> String {
        if self.output.db_path.is_empty() {
            format!("./cache/{}-mev-scout.sqlite", chain)
        } else {
            self.output.db_path.clone()
        }
    }

    /// Validate this config's block-range fields into a `RangeSpec`, owning
    /// the "exactly one range flag" invariant once instead of at every caller.
    pub fn range_spec(&self) -> error::Result<RangeSpec> {
        Ok(RangeSpec::from_flags(
            self.days,
            self.blocks,
            self.block,
            self.from_block,
            self.to_block,
        )?)
    }
}

impl Default for Config {
    fn default() -> Self {
        Config {
            chain: default_chain(),
            chains: default_chains(),
            config_path: None,
            days: None,
            blocks: None,
            block: None,
            from_block: None,
            to_block: None,
            rpc: RpcConfig::default(),
            gas: GasConfig::default(),
            backtest: BacktestConfig::default(),
            output: OutputConfig::default(),
            explorer: ExplorerConfig::default(),
            discover: DiscoverConfig::default(),
            live: LiveConfig::default(),
            paper: PaperConfig::default(),
        }
    }
}

/// One resolved RPC endpoint: URL, optional RPS limit, archive capability.
#[derive(Clone, Debug)]
pub struct ProviderConfig {
    pub url: String,
    pub rps: Option<f64>,
    pub archive: bool,
}

impl Config {
    /// Effective explorer database path for the given chain.
    pub fn effective_explorer_db_path(&self, chain: &ChainName) -> String {
        if self.explorer.db_path.is_empty() {
            format!("./cache/explorer-{}.sqlite", chain)
        } else {
            self.explorer.db_path.clone()
        }
    }

    /// Reject a shared `explorer.db_path` when the config targets more than
    /// one chain. The explorer fact tables carry no chain column, so two
    /// chains pointed at one file overwrite each other's rows (a classified
    /// block on one chain makes the other skip it, and `unwind_from` deletes
    /// the other chain's facts). Must run on the *user-authored* chain
    /// sections — before `merge_default_chains` inserts the built-in
    /// registry — and keeps the single-chain config working (`hist.toml`).
    /// Per-chain schema keying is Task B6's migration; this guard is the
    /// immediate safety (plan Task A18).
    pub fn validate_explorer_db_isolation(&self) -> error::Result<()> {
        if self.explorer.db_path.is_empty() || self.chains.len() <= 1 {
            return Ok(());
        }
        let mut names: Vec<&str> = self.chains.keys().map(String::as_str).collect();
        names.sort_unstable();
        Err(error::Error::Other(format!(
            "explorer.db_path = '{}' is set while the config defines multiple chains ({}). \
             Explorer fact tables are not chain-keyed, so every chain would share one \
             database and corrupt each other's rows. Remove `[explorer] db_path` to use \
             the per-chain defaults (./cache/explorer-<chain>.sqlite), or keep a single \
             `[chains.*]` section.",
            self.explorer.db_path,
            names.join(", ")
        )))
    }

    /// Parse a TOML configuration file from disk.
    pub fn load(path: &str) -> error::Result<Self> {
        let content = std::fs::read_to_string(path).map_err(|e| {
            error::Error::Other(format!("Failed to read config file '{}': {}", path, e))
        })?;
        let mut cfg: Config = toml::from_str(&content).map_err(|e| {
            error::Error::Other(format!("Failed to parse config file '{}': {}", path, e))
        })?;
        cfg.expand_env_secrets();
        cfg.config_path = Some(PathBuf::from(path));
        cfg.validate_explorer_db_isolation()?;
        // Same field-wise merge as `load_or_default`: partial `[chains.<name>]`
        // must not wipe built-in pool_discovery_start_block / factories / vaults.
        merge_default_chains(&mut cfg.chains);
        Ok(cfg)
    }

    /// Load a config file, returning `Ok(None)` only when the file does
    /// not exist. Read/parse failures are hard errors so a broken or
    /// malformed config never silently runs with defaults.
    pub fn load_optional(path: &str) -> error::Result<Option<Self>> {
        let content = match std::fs::read_to_string(path) {
            Ok(c) => c,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => {
                return Err(error::Error::Other(format!(
                    "Failed to read config file '{}': {}",
                    path, e
                )))
            }
        };
        let mut cfg: Config = toml::from_str(&content).map_err(|e| {
            error::Error::Other(format!("Failed to parse config file '{}': {}", path, e))
        })?;
        cfg.expand_env_secrets();
        cfg.config_path = Some(PathBuf::from(path));
        Ok(Some(cfg))
    }

    /// Expand `${ENV_VAR}` references in secret-bearing string fields
    /// (`rpc_url`, `rpc_urls`) from the process
    /// environment. Lets committed config files stay free of live API keys:
    /// write `rpc_urls = ["https://.../v2/${ALCHEMY_API_KEY}"]` and export the
    /// variable instead. Unset variables are left verbatim so a missing env
    /// never silently corrupts a URL (the provider then fails loudly).
    pub fn expand_env_secrets(&mut self) {
        self.apply_env_expansion(|name| std::env::var(name).ok());
    }

    fn apply_env_expansion(&mut self, lookup: impl Fn(&str) -> Option<String>) {
        let expand = |s: &str| expand_placeholders(s, &lookup);
        if let Some(u) = &self.rpc.rpc_url {
            self.rpc.rpc_url = Some(expand(u));
        }
        for u in &mut self.rpc.rpc_urls {
            *u = expand(u);
        }
        // Per-chain overrides carry the same secret-bearing fields.
        for chain_cfg in self.chains.values_mut() {
            if let Some(rpc) = &mut chain_cfg.rpc {
                if let Some(u) = &rpc.rpc_url {
                    rpc.rpc_url = Some(expand(u));
                }
                for u in &mut rpc.rpc_urls {
                    *u = expand(u);
                }
            }
        }
    }

    /// Load a config file, falling back to defaults only when the file
    /// does not exist. Parse/validation failures propagate so a malformed
    /// config never silently runs with wrong chain/RPC/strategy defaults.
    pub fn load_or_default(path: &str) -> error::Result<Self> {
        let mut cfg = match Self::load_optional(path)? {
            Some(mut cfg) => {
                cfg.config_path = Some(PathBuf::from(path));
                cfg
            }
            None => {
                tracing::info!("config file '{path}' not found; using built-in defaults");
                Config {
                    config_path: Some(PathBuf::from(path)),
                    ..Config::default()
                }
            }
        };
        cfg.validate_explorer_db_isolation()?;
        // Field-wise merge: a partial `[chains.<name>]` (RPC-only) must not
        // wipe built-in pool_discovery_start_block / factories / vaults.
        merge_default_chains(&mut cfg.chains);
        Ok(cfg)
    }

    #[cfg(test)]
    fn from_toml_str_with(s: &str, env: &[(&str, &str)]) -> Self {
        let mut cfg: Config = toml::from_str(s).unwrap();
        cfg.apply_env_expansion(|name| {
            env.iter()
                .find(|(k, _)| *k == name)
                .map(|(_, v)| (*v).to_string())
        });
        cfg
    }

    /// Resolve the effective RPC config for a chain: the top-level (global
    /// default) config with any `[chains.<name>.rpc]` override applied
    /// field-wise. A per-chain value wins when set; unset fields fall back to
    /// the global value. `rps_limit` / `block_concurrency` always come from the
    /// global config.
    pub fn effective_rpc(&self, chain: ChainName) -> RpcConfig {
        let mut rpc = self.rpc.clone();
        let Some(chain_rpc) = self
            .chains
            .get(chain.to_string().as_str())
            .and_then(|c| c.rpc.as_ref())
        else {
            return rpc;
        };
        if let Some(url) = &chain_rpc.rpc_url {
            rpc.rpc_url = Some(url.clone());
        }
        if !chain_rpc.rpc_urls.is_empty() {
            rpc.rpc_urls = chain_rpc.rpc_urls.clone();
        }
        if !chain_rpc.rpc_rps.is_empty() {
            rpc.rpc_rps = chain_rpc.rpc_rps.clone();
        }
        rpc
    }

    /// Resolved RPC URL list for a chain: user overrides (per-chain first,
    /// then global) and no public fallbacks but the provider layer.
    pub fn effective_rpc_urls(&self, chain: ChainName) -> error::Result<Vec<String>> {
        let rpc = self.effective_rpc(chain);
        let urls = Self::merge_rpc_urls(&rpc.rpc_urls, &rpc.rpc_url);
        if urls.is_empty() {
            return Err(error::Error::Other(
                "No RPC URL provided. Use --rpc <URL>, --rpc-urls, or set rpc_url in config."
                    .into(),
            ));
        }
        Ok(urls)
    }

    /// Build full provider configs by merging the chain-effective user URLs
    /// with public fallbacks.
    pub fn effective_provider_configs(
        &self,
        chain_name: ChainName,
    ) -> error::Result<Vec<ProviderConfig>> {
        let rpc = self.effective_rpc(chain_name);
        let urls = Self::merge_rpc_urls(&rpc.rpc_urls, &rpc.rpc_url);
        if !urls.is_empty() {
            let public_endpoints = chain_name.public_rpc_endpoints();
            let result: Vec<ProviderConfig> = urls
                .into_iter()
                .enumerate()
                .map(|(i, url)| {
                    let rps = rpc.rpc_rps.get(i).copied();
                    if let Some(r) = rps {
                        let archive = public_endpoints
                            .iter()
                            .find(|e| url.contains(e.url) || e.url.contains(&url))
                            .map(|e| e.archive)
                            .unwrap_or(false);
                        return ProviderConfig {
                            url,
                            rps: Some(r),
                            archive,
                        };
                    }
                    let (default_rps, archive) = public_endpoints
                        .iter()
                        .find(|e| url.contains(e.url) || e.url.contains(&url))
                        .map(|e| (Some(e.default_rps), e.archive))
                        .unwrap_or((Some(rpc.rps_limit), false));
                    ProviderConfig {
                        url,
                        rps: default_rps,
                        archive,
                    }
                })
                .collect();
            Ok(result)
        } else {
            let public = chain_name.public_rpc_endpoints();
            if public.is_empty() {
                return Err(error::Error::Other(
                    "No RPC URL provided and no public endpoints available for this chain. Use --rpc <URL>, --rpc-urls, or set rpc_url in config.".into()
                ));
            }
            Ok(public
                .into_iter()
                .map(|e| ProviderConfig {
                    url: e.url.to_string(),
                    rps: Some(e.default_rps),
                    archive: e.archive,
                })
                .collect())
        }
    }

    /// Auto-calculate optimal `block_concurrency` from the chain-effective
    /// provider RPS limits.
    pub fn effective_block_concurrency(
        &self,
        chain_name: ChainName,
        provider_configs: &[ProviderConfig],
    ) -> usize {
        let rpc = self.effective_rpc(chain_name);
        if let Some(bc) = rpc.block_concurrency {
            tracing::info!("block_concurrency: using explicit value {bc}");
            return bc;
        }

        const MIN_PER_SHARD: usize = 5;
        const MAX_PER_SHARD: usize = 15;
        const DEFAULT_BC: usize = 10;

        let min_rps = provider_configs
            .iter()
            .filter_map(|p| p.rps)
            .filter(|r| *r > 0.0)
            .fold(f64::INFINITY, f64::min);

        let bc = if min_rps.is_finite() && min_rps > 0.0 {
            let raw = (min_rps * 2.0).ceil() as usize;
            raw.clamp(MIN_PER_SHARD, MAX_PER_SHARD)
        } else {
            DEFAULT_BC
        };

        tracing::info!(
            "block_concurrency: auto-calculated {bc} (min_rps={min_rps:.1}, providers={})",
            provider_configs.len(),
        );
        bc
    }

    /// Merge `rpc_urls` (Vec) and `rpc_url` (legacy single) into a deduplicated list.
    fn merge_rpc_urls(base: &[String], extra: &Option<String>) -> Vec<String> {
        let mut urls = base.to_vec();
        if let Some(single) = extra {
            if !urls.iter().any(|u| u == single) {
                urls.push(single.clone());
            }
        }
        urls
    }

    pub fn to_toml_string(&self) -> error::Result<String> {
        let value = toml::Value::try_from(self)
            .map_err(|e| error::Error::Other(format!("Failed to serialize config: {}", e)))?;
        toml::to_string(&value)
            .map_err(|e| error::Error::Other(format!("Failed to serialize config: {}", e)))
    }
}

/// Merge an optional CLI override into a config field.
macro_rules! merge_opt {
    ($cfg:expr, $cli:expr, $field:ident) => {
        if let Some(ref v) = $cli.$field {
            $cfg.$field = v.clone();
        }
    };
    ($cfg:expr, $cli:expr, $field:ident, into_option) => {
        if let Some(ref v) = $cli.$field {
            $cfg.$field = Some(v.clone());
        }
    };
    ($cfg:expr, $cli:expr, $field:ident, copy) => {
        if let Some(v) = $cli.$field {
            $cfg.$field = v;
        }
    };
    ($cfg:expr, $cli:expr, $field:ident, copy_some) => {
        if let Some(v) = $cli.$field {
            $cfg.$field = Some(v);
        }
    };
    ($cfg:expr, $cli:expr, $field:ident, parse) => {
        if let Some(ref v) = $cli.$field {
            $cfg.$field = v.parse().map_err(|e| {
                error::Error::Other(format!("invalid {} '{}': {e}", stringify!($field), v))
            })?;
        }
    };
    ($cfg:expr, $cli:expr, $field:ident, parse_list) => {
        if let Some(ref v) = $cli.$field {
            $cfg.$field = Strategy::from_comma_list(v).map_err(|e| {
                error::Error::Other(format!("invalid {} '{}': {e}", stringify!($field), v))
            })?;
        }
    };
}

// ── CliOverrides (mirrors Config structure) ─────────────────────────

#[derive(Debug, Clone, Default)]
pub struct RpcOverrides {
    pub rpc_url: Option<String>,
    pub rpc_urls: Option<Vec<String>>,
    pub rpc_rps: Option<Vec<f64>>,
    pub rps_limit: Option<f64>,
    pub block_concurrency: Option<usize>,
}

#[derive(Debug, Clone, Default)]
pub struct GasOverrides {
    pub gas_model: Option<String>,
    pub gas_limit: Option<u64>,
    pub priority_fee_gwei: Option<f64>,
}

#[derive(Debug, Clone, Default)]
pub struct BacktestOverrides {
    pub flash_loan_provider: Option<String>,
    pub strategies: Option<String>,
    pub max_pairs_per_token: Option<usize>,
    pub capture_pending: Option<bool>,
    pub min_profit_wei: Option<u64>,
    pub max_candidates_per_tx: Option<usize>,
    pub batch_rpc: Option<bool>,
    pub record_rejections: Option<bool>,
}

#[derive(Debug, Clone, Default)]
pub struct OutputOverrides {
    pub output: Option<String>,
    pub db_path: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct ExplorerOverrides {
    pub db_path: Option<String>,
    pub confirmations: Option<u64>,
}

#[derive(Debug, Clone, Default)]
pub struct CliOverrides {
    pub days: Option<u64>,
    pub blocks: Option<u64>,
    pub block: Option<u64>,
    pub from_block: Option<u64>,
    pub to_block: Option<u64>,
    pub chain: Option<String>,
    pub rpc: RpcOverrides,
    pub gas: GasOverrides,
    pub backtest: BacktestOverrides,
    pub output: OutputOverrides,
    pub explorer: ExplorerOverrides,
}

macro_rules! merge_sub {
    ($cfg:expr, $cli:expr, $sub:ident, [$(($field:ident $(, $variant:ident)?)),*]) => {
        $(
            merge_opt!($cfg.$sub, $cli.$sub, $field $(, $variant)*);
        )*
    };
}

// ── ConfigBuilder ───────────────────────────────────────────────────

/// Builder for programmatic `Config` construction without TOML files.
///
/// Starts from `Config::default` and overrides only the fields explicitly
/// set via chaining methods. Replaces ad-hoc struct construction in tests
/// and CLI command adapters.
///
/// # Example
///
/// ```
/// use mev_scout_core::config::ConfigBuilder;
/// use mev_scout_core::types::chain::ChainName;
///
/// let config = ConfigBuilder::default()
///     .with_chain(ChainName::Polygon)
///     .build();
/// ```
#[derive(Debug, Clone, Default)]
pub struct ConfigBuilder {
    chain: Option<ChainName>,
    output: Option<OutputConfig>,
}

impl ConfigBuilder {
    /// Set the chain (e.g. `ChainName::Polygon`).
    pub fn with_chain(mut self, chain: ChainName) -> Self {
        self.chain = Some(chain);
        self
    }
    /// Replace the output sub-config entirely.
    pub fn with_output(mut self, output: OutputConfig) -> Self {
        self.output = Some(output);
        self
    }

    /// Build a `Config`, starting from defaults and overriding set fields.
    pub fn build(self) -> Config {
        let mut cfg = Config::default();
        if let Some(v) = self.chain {
            cfg.chain = v;
        }
        if let Some(v) = self.output {
            cfg.output = v;
        }
        cfg
    }
}

impl Config {
    /// Merge CLI overrides into this config. A malformed `--chain` value is a
    /// hard error rather than a silent no-op (previously a typo'd chain name
    /// with an overridden value would silently keep the wrong chain).
    pub fn merge_cli(&mut self, overrides: &CliOverrides) -> error::Result<()> {
        merge_opt!(self, overrides, days, copy_some);
        merge_opt!(self, overrides, blocks, copy_some);
        merge_opt!(self, overrides, block, copy_some);
        merge_opt!(self, overrides, from_block, copy_some);
        merge_opt!(self, overrides, to_block, copy_some);
        if let Some(chain) = &overrides.chain {
            self.chain = chain
                .parse()
                .map_err(|e| error::Error::Other(format!("invalid --chain '{chain}': {e}")))?;
        }

        merge_sub!(
            self,
            overrides,
            rpc,
            [
                (rpc_url, into_option),
                (rpc_urls),
                (rpc_rps),
                (rps_limit, copy),
                (block_concurrency, copy_some)
            ]
        );
        merge_sub!(
            self,
            overrides,
            gas,
            [
                (gas_model, parse),
                (gas_limit, copy),
                (priority_fee_gwei, copy)
            ]
        );
        merge_sub!(
            self,
            overrides,
            backtest,
            [
                (flash_loan_provider, parse),
                (strategies, parse_list),
                (max_pairs_per_token, copy),
                (capture_pending, copy),
                (min_profit_wei, copy),
                (max_candidates_per_tx, copy),
                (batch_rpc, copy),
                (record_rejections, copy)
            ]
        );
        merge_sub!(self, overrides, output, [(output, parse), (db_path)]);
        merge_sub!(
            self,
            overrides,
            explorer,
            [(db_path), (confirmations, copy)]
        );
        Ok(())
    }
}

/// Substitute `${NAME}` placeholders. `lookup` returning `None` keeps the
/// literal `${NAME}` so a missing variable never silently corrupts a URL.
fn expand_placeholders(s: &str, lookup: &impl Fn(&str) -> Option<String>) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(start) = rest.find("${") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        match after.find('}') {
            Some(end) => {
                let name = &after[..end];
                match lookup(name) {
                    Some(val) => out.push_str(&val),
                    None => out.push_str(&rest[start..start + 2 + end + 1]),
                }
                rest = &after[end + 1..];
            }
            None => {
                out.push_str(&rest[start..]);
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod explorer_db_isolation_tests {
    use super::Config;

    fn parse(body: &str) -> Config {
        Config::from_toml_str_with(body, &[])
    }

    #[test]
    fn explorer_threshold_defaults_match_legacy_constants() {
        let cfg = parse("chain = \"avalanche\"\n");
        assert_eq!(
            cfg.explorer.causal_window_txs,
            crate::explorer::classify::CAUSAL_WINDOW_TXS
        );
        assert_eq!(
            cfg.explorer.causal_price_min_pct,
            crate::explorer::classify::CAUSAL_PRICE_MIN_PCT
        );
        assert_eq!(
            cfg.explorer.interest_lookback_blocks,
            crate::explorer::interest_attr::LOOKBACK_BLOCKS
        );
    }

    #[test]
    fn shared_explorer_db_with_multiple_chain_sections_is_rejected() {
        let cfg = parse(
            r#"
[explorer]
db_path = "./cache/shared-explorer.sqlite"

[chains.polygon]
chain_id = 137

[chains.avalanche]
chain_id = 43114
"#,
        );
        let err = cfg.validate_explorer_db_isolation().unwrap_err();
        let msg = format!("{err}");
        assert!(
            msg.contains("explorer.db_path"),
            "error must name the offending key: {msg}"
        );
        assert!(
            msg.contains("polygon") && msg.contains("avalanche"),
            "error must name the chains involved: {msg}"
        );
    }

    #[test]
    fn single_chain_section_with_explorer_db_path_still_loads() {
        // The hist.toml pattern: one [chains.*] section plus an explicit
        // explorer db_path must keep working.
        let cfg = parse(
            r#"
[explorer]
db_path = "./cache/explorer-hist.sqlite"

[chains.avalanche]
chain_id = 43114
"#,
        );
        cfg.validate_explorer_db_isolation().unwrap();
        assert_eq!(cfg.explorer.db_path, "./cache/explorer-hist.sqlite");
    }

    #[test]
    fn multiple_chain_sections_without_explorer_db_path_still_load() {
        // Per-chain default paths (./cache/explorer-<chain>.sqlite) keep the
        // chains isolated, so a multi-chain registry without a shared
        // explorer.db_path is fine.
        let cfg = parse(
            r#"
[chains.polygon]
chain_id = 137

[chains.avalanche]
chain_id = 43114
"#,
        );
        cfg.validate_explorer_db_isolation().unwrap();
        assert!(cfg.explorer.db_path.is_empty());
    }

    #[test]
    fn no_chain_sections_with_explorer_db_path_still_loads() {
        // No [chains.*] sections means the config runs the single default
        // chain; nothing can share the explorer DB yet.
        let cfg = parse(
            r#"
[explorer]
db_path = "./cache/explorer-solo.sqlite"
"#,
        );
        cfg.validate_explorer_db_isolation().unwrap();
        assert_eq!(cfg.explorer.db_path, "./cache/explorer-solo.sqlite");
    }
}

#[cfg(test)]
mod env_expansion_tests {
    use super::{Config, PaperConfig};

    #[test]
    fn expands_set_env_vars_in_rpc_urls() {
        let cfg = Config::from_toml_str_with(
            r#"
rpc_urls = ["https://polygon-mainnet.g.alchemy.com/v2/${MS_CONFIG_TEST_RPC_KEY}"]
"#,
            &[("MS_CONFIG_TEST_RPC_KEY", "sekret123")],
        );
        assert_eq!(
            cfg.rpc.rpc_urls[0],
            "https://polygon-mainnet.g.alchemy.com/v2/sekret123"
        );
    }

    #[test]
    fn leaves_unset_vars_verbatim() {
        let cfg = Config::from_toml_str_with(
            r#"
rpc_urls = ["https://rpc.example/v2/${MS_CONFIG_TEST_MISSING_KEY}"]
"#,
            &[],
        );
        assert_eq!(
            cfg.rpc.rpc_urls[0],
            "https://rpc.example/v2/${MS_CONFIG_TEST_MISSING_KEY}"
        );
    }

    #[test]
    fn expands_plain_urls_and_env_reference() {
        let cfg = Config::from_toml_str_with(
            r#"
rpc_urls = ["https://plain.example/v3"]
rpc_url = "https://single.example/${MS_CONFIG_TEST_CG_KEY}"
"#,
            &[("MS_CONFIG_TEST_CG_KEY", "CG-1")],
        );
        assert_eq!(cfg.rpc.rpc_urls[0], "https://plain.example/v3");
        assert_eq!(
            cfg.rpc.rpc_url.as_deref(),
            Some("https://single.example/CG-1")
        );
    }

    #[test]
    fn unterminated_placeholder_is_kept_verbatim() {
        let cfg = Config::from_toml_str_with(
            r#"
rpc_urls = ["https://broken.example/${NO_CLOSING"]
"#,
            &[],
        );
        assert_eq!(cfg.rpc.rpc_urls[0], "https://broken.example/${NO_CLOSING");
    }

    /// A-04: defaults must be byte-identical to pre-optimizer behaviour.
    #[test]
    fn optimizer_sweep_defaults_off_and_split_implies_sweep() {
        let paper = PaperConfig::default();
        let sweep = paper.amount_sweep();
        assert!(!sweep.enabled);
        assert!(!sweep.split_route);

        let enabled = PaperConfig {
            optimizer_sweep: true,
            ..PaperConfig::default()
        };
        assert!(enabled.amount_sweep().enabled);

        let split_only = PaperConfig {
            optimizer_split_route: true,
            ..PaperConfig::default()
        };
        assert!(!split_only.amount_sweep().enabled);
        assert!(!split_only.amount_sweep().split_route);
    }

    #[test]
    fn bid_policy_defaults_off_and_rejects_bad_input() {
        let paper = PaperConfig::default();
        let bid = paper.bid_policy().unwrap();
        assert!(bid.is_off());
        assert_eq!(bid.bid_share, 0.0);

        let bad_model = PaperConfig {
            competition: "sometimes".into(),
            ..PaperConfig::default()
        };
        assert!(bad_model.bid_policy().is_err());

        let bad_share = PaperConfig {
            competition: "probabilistic".into(),
            bid_share: 1.5,
            ..PaperConfig::default()
        };
        assert!(bad_share.bid_policy().is_err());

        let ok = PaperConfig {
            competition: "probabilistic".into(),
            bid_share: 0.6,
            bid_min_profit_wei: "1000".into(),
            bid_seed: 42,
            ..PaperConfig::default()
        };
        let bid = ok.bid_policy().unwrap();
        assert!(!bid.is_off());
        assert_eq!(bid.bid_share, 0.6);
        assert_eq!(bid.min_profit_wei, 1_000);
        assert_eq!(bid.seed, 42);
    }
}
