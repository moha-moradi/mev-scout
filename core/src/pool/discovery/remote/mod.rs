//! Remote pool sourcing — free market-data clients (no API key required).
//!
//! "Aggregator" here means GeckoTerminal / DexScreener TVL listing APIs — **not**
//! on-chain DEX routers (1inch / 0x / ParaSwap/Velora). Router events live in explorer
//! decode as swap edges, never as a `DiscoveredPool` / `DexType`.
//!
//! GeckoTerminal provides chain-wide top-pool listings with TVL and volume
//! metadata. Every `RemotePool` is converted into a `DiscoveredPool` via
//! `From<RemotePool>` and then deduped by address with on-chain results
//! using `DiscoveredPool::merge_from`.
//!
//! All remote fetching is best-effort: a failing source logs a warning and
//! is skipped. Discovery never hard-fails because the remote source is down.
//!
//! Note: DefiLlama's yields API (`yields.llama.fi/pools`) was evaluated and
//! intentionally **not** wired as a pool source. Live probes (2026-09) showed
//! every row keyed by UUID with `poolTokenAddress` absent (~0% coverage) and
//! no `0x` address inside the pool id — so entries cannot become usable
//! `DiscoveredPool`s. DEX rows may list `underlyingTokens` + fee hints in
//! `poolMeta`, but that is not a pool contract address. Use GeckoTerminal /
//! DexScreener for remote pool discovery instead.

pub(crate) mod configured;
pub(crate) mod defillama;
pub(crate) mod dexscreener;
pub(crate) mod geckoterminal;

use std::collections::HashMap;

use alloy::primitives::Address;
use serde_json::Value;

use crate::dex_type::DexType;
use crate::pool::discovery::source::{
    Coverage, DiscoveryAdapter, FailureKind, RequestKind, SourceError, SourceResult,
};
use crate::pool::discovery::DiscoveredPool;

// ── Shared remote helpers ───────────────────────────────────────────────
// Canonical implementations shared by every remote source so retry policy,
// address parsing, DEX classification and unsupported-DEX gating behave the
// same regardless of which aggregator produced the pool.

/// GET with bounded exponential-backoff retry (429 / 5xx / network errors).
///
/// Shared by every remote source so the retry policy stays identical;
/// `source` names the provider in error and log messages.
pub(crate) async fn fetch_with_retry(
    client: &reqwest::Client,
    source: &str,
    url: &str,
) -> anyhow::Result<Value> {
    const MAX_RETRIES: u32 = 3;
    const BASE_DELAY_MS: u64 = 600;
    let mut last_err = None;

    for attempt in 0..MAX_RETRIES {
        match client.get(url).send().await {
            Ok(resp) => {
                let status = resp.status();
                if status.is_success() {
                    let text = resp.text().await.unwrap_or_default();
                    let json: Value = serde_json::from_str(&text).map_err(|e| {
                        anyhow::anyhow!(
                            "invalid JSON from {source}: {e} — {}",
                            &text[..text.len().min(500)]
                        )
                    })?;
                    return Ok(json);
                }
                let body = resp.text().await.unwrap_or_default();
                let msg = format!(
                    "HTTP {} from {source}: {}",
                    status.as_u16(),
                    &body[..body.len().min(300)]
                );
                let retryable = status.as_u16() == 429 || status.is_server_error();
                if retryable && attempt + 1 < MAX_RETRIES {
                    let delay = BASE_DELAY_MS * 2u64.pow(attempt);
                    tracing::debug!(
                        "{source} HTTP {}, retry {}/{} after {delay}ms",
                        status.as_u16(),
                        attempt + 1,
                        MAX_RETRIES
                    );
                    tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
                    last_err = Some(anyhow::anyhow!(msg));
                    continue;
                }
                last_err = Some(anyhow::anyhow!(msg));
                break;
            }
            Err(e) => {
                let msg = format!("{source} request failed: {e:#}");
                let retryable = e.is_timeout() || e.is_connect();
                if retryable && attempt + 1 < MAX_RETRIES {
                    let delay = BASE_DELAY_MS * 2u64.pow(attempt);
                    tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
                    last_err = Some(anyhow::anyhow!(msg));
                    continue;
                }
                last_err = Some(anyhow::anyhow!(msg));
                break;
            }
        }
    }
    Err(last_err.unwrap_or_else(|| anyhow::anyhow!("{source} request failed")))
}

/// Parse a 20-byte hex address with optional `0x` prefix.
pub(crate) fn parse_addr(s: &str) -> Option<Address> {
    let s = s.trim();
    let hex = s.trim_start_matches("0x").trim_start_matches("0X");
    if hex.len() != 40 {
        return None;
    }
    let mut bytes = [0u8; 20];
    hex::decode_to_slice(hex, &mut bytes).ok()?;
    Some(Address::from_slice(&bytes))
}

/// Canonical remote-source → DexType classifier.
///
/// Every remote source routes through this function so the same pool gets the
/// same `DexType` regardless of which aggregator discovered it. Explicit
/// concentrated-liquidity markers run before classic-AMM defaults: a CL pool
/// mislabeled as V2 poisons its pool state and is later pruned as
/// "uninitialized" instead of being quoted correctly.
///
/// `dex_id` is the source's dex identifier string; `label_hints` are optional
/// free-text classifiers from sources that expose them (e.g. DexScreener
/// `labels` / `types` arrays).
///
/// Falls back to `UniswapV2` for unrecognised classic-AMM ids so discovery
/// keeps those pools. Callers that rewrite *stored* metadata must use
/// [`infer_dex_type_strict`] instead: the fallback is a discovery convenience,
/// not a classification.
pub fn infer_dex_type(dex_id: Option<&str>, label_hints: &[&str]) -> DexType {
    infer_dex_type_strict(dex_id, label_hints).unwrap_or(DexType::UniswapV2)
}

/// Positive-identification variant of [`infer_dex_type`].
///
/// Returns `Some` only when the source name/labels positively identify a
/// family, and `None` when the answer would have been the classic-AMM
/// fallback. Re-deriving a stored row with the lenient function is unsafe:
/// names that do not round-trip (e.g. `"Trader Joe LB"`, aggregator labels)
/// would be silently downgraded to `UniswapV2` — the exact provenance of the
/// Pharaoh false-positive skim.
pub fn infer_dex_type_strict(dex_id: Option<&str>, label_hints: &[&str]) -> Option<DexType> {
    let id = dex_id.unwrap_or("").to_ascii_lowercase();
    let hints = label_hints.join(" ").to_ascii_lowercase();
    if id.trim().is_empty() && hints.trim().is_empty() {
        return None;
    }

    // Source labels are the authoritative CL markers (DexScreener "v3"/"cl"/
    // "algebra"/"slipstream"/"v4" types beat any dex-id default).
    if hints.contains("v4") {
        return Some(DexType::UniswapV4);
    }
    if hints.contains("v3")
        || hints.contains("cl")
        || hints.contains("algebra")
        || hints.contains("slipstream")
    {
        return Some(DexType::UniswapV3);
    }
    // Dex-id level markers (GeckoTerminal network ids, DexScreener dex ids).
    if id.contains("v4") {
        return Some(DexType::UniswapV4);
    }
    if id.contains("algebra") || id.contains("slipstream") || id.contains("v3") {
        return Some(DexType::UniswapV3);
    }
    if id.contains("pancakeswap") && id.contains("infinity") {
        return Some(DexType::PancakeInfinity);
    }
    if id == "pharaoh" || (id.contains("pharaoh") && id.contains("dlmm")) {
        return Some(DexType::TraderJoeLB);
    }
    if id.contains("velodrome")
        || id.contains("aerodrome")
        || id.contains("solidly")
        || id.contains("equalizer")
        || id.contains("thena")
    {
        return Some(DexType::Solidly);
    }
    if id.contains("trader-joe")
        || id.contains("traderjoe")
        || id.contains("liquidity-book")
        || id.contains("lfj")
    {
        return Some(DexType::TraderJoeLB);
    }
    if id.contains("balancer") {
        return Some(DexType::Balancer);
    }
    if id.contains("curve") {
        return Some(DexType::Curve);
    }
    if id.contains("camelot") {
        return Some(DexType::Camelot);
    }
    if id.contains("pendle") {
        return Some(DexType::Pendle);
    }
    if id.contains("metric") {
        return Some(DexType::Metric);
    }
    if id.contains("fluid") {
        return Some(DexType::Fluid);
    }
    // Classic AMMs — only when the name actually identifies one. Plain
    // Uniswap/QuickSwap/Sushi/PancakeSwap V2 pairs and their common forks.
    const CLASSIC_V2: &[&str] = &[
        "uniswap",
        "quickswap",
        "sushi",
        "pancake",
        "biswap",
        "pangolin",
        "spooky",
        "waka",
        "honeyswap",
        "elk",
        "solarbeam",
    ];
    if CLASSIC_V2
        .iter()
        .any(|m| id.contains(m) || hints.contains(m))
    {
        return Some(DexType::UniswapV2);
    }
    None
}

/// DEX ids/labels with meaningful TVL but no decoder yet — importing them
/// under a wrong `DexType` poisons pool state, so they are skipped (with a
/// warning) until a decoder lands. Guarded before `infer_dex_type`.
pub(crate) fn is_unsupported_dex(s: &str) -> bool {
    const UNSUPPORTED: &[&str] = &["dodo", "woofi", "hashflow", "maverick", "ekubo"];
    UNSUPPORTED.iter().any(|n| s.contains(n))
}

/// Pool metadata returned by a remote source.
///
/// Mirrors the fields of `DiscoveredPool` but is decoupled so that remote
/// parsing does not depend on storage details.
#[derive(Debug, Clone)]
pub struct RemotePool {
    pub address: Address,
    pub token0: Address,
    pub token1: Address,
    pub fee: u32,
    pub tick_spacing: Option<i32>,
    pub dex_type: DexType,
    pub dex_name: Option<String>,
    pub token0_symbol: Option<String>,
    pub token1_symbol: Option<String>,
    pub tvl_usd: Option<f64>,
    pub volume_usd_24h: Option<f64>,
    pub volume_usd_30d: Option<f64>,
    /// Full token list for multi-token pools (Curve 3+, Balancer 2-8).
    pub underlying_tokens: Option<Vec<Address>>,
    /// Aggregators do not expose creation blocks; always 0 (incremental mode stays RPC-only).
    pub creation_block: u64,
}

impl From<RemotePool> for DiscoveredPool {
    fn from(r: RemotePool) -> Self {
        DiscoveredPool::new(
            r.address,
            r.token0,
            r.token1,
            r.fee,
            r.dex_type,
            r.creation_block,
        )
        .with_tick_spacing(r.tick_spacing)
        .with_dex_name(r.dex_name)
        .with_token0_symbol(r.token0_symbol)
        .with_token1_symbol(r.token1_symbol)
        .with_tvl_usd(r.tvl_usd)
        .with_volume_usd_24h(r.volume_usd_24h)
        .with_volume_usd_30d(r.volume_usd_30d)
        .with_underlying_tokens(r.underlying_tokens)
    }
}

/// Fetch pools from GeckoTerminal (free, no key).
///
/// When the chain-wide top-pools query under-delivers (fewer pools than the
/// requested cap), the GeckoTerminal per-DEX ladder rung tops up the result:
/// each DEX endpoint on the network is queried and its label classifies the
/// pools by construction.
pub async fn discover_via_geckoterminal(
    chain: &str,
    max_pools: Option<usize>,
    min_tvl: Option<f64>,
) -> Vec<DiscoveredPool> {
    discover_via_geckoterminal_result(chain, max_pools, min_tvl)
        .await
        .values
}

/// Adapter-level GeckoTerminal result. Errors are returned alongside whatever
/// chain-wide rows succeeded so sibling adapters cannot be zeroed out.
async fn discover_via_geckoterminal_result(
    chain: &str,
    max_pools: Option<usize>,
    min_tvl: Option<f64>,
) -> SourceResult<DiscoveredPool> {
    discover_via_geckoterminal_with_client(
        geckoterminal::GeckoTerminalClient::new(),
        chain,
        max_pools,
        min_tvl,
    )
    .await
}

/// Same as [`discover_via_geckoterminal_result`] with an injectable client.
/// Keeps the chain-wide result even when the per-DEX ladder fails: a failed
/// enrichment step must never erase a successful source result.
async fn discover_via_geckoterminal_with_client(
    client: geckoterminal::GeckoTerminalClient,
    chain: &str,
    max_pools: Option<usize>,
    min_tvl: Option<f64>,
) -> SourceResult<DiscoveredPool> {
    let mut result = SourceResult::new("geckoterminal", RequestKind::Snapshot);
    let mut pools = match client.fetch_top_pools(chain, max_pools, min_tvl).await {
        Ok(pools) => pools,
        Err(e) => {
            let message = format!("GeckoTerminal fetch failed: {e:#}");
            tracing::warn!("{message}");
            result.add_error(SourceError::new(
                FailureKind::from_message(&message),
                message,
            ));
            return result;
        }
    };
    result.coverage = Coverage::Bounded;
    if max_pools.is_none() || pools.len() < max_pools.unwrap_or(0) {
        let cap = max_pools.unwrap_or(pools.len());
        tracing::info!(
            "GeckoTerminal chain-wide query returned {}/{} pools — trying per-DEX fallback",
            pools.len(),
            cap
        );
        let chain_wide = pools.clone();
        match supplement_via_per_dex(&client, chain, pools, max_pools, min_tvl).await {
            Ok((supplemented, errors)) => {
                pools = supplemented;
                result.errors.extend(errors);
            }
            Err(e) => {
                let message = format!(
                    "GeckoTerminal per-DEX fallback failed; preserving chain-wide result: {e:#}"
                );
                tracing::warn!("{message}");
                result.add_error(SourceError::new(
                    FailureKind::from_message(&message),
                    message,
                ));
                pools = chain_wide;
            }
        }
    }
    result.values = pools.into_iter().map(|r| r.into()).collect();
    result
}

/// Curated per-DEX slug priority list, mirroring
/// the volume ranks per chain.
///
/// Slugs are GeckoTerminal dex ids (verified against
/// `api.geckoterminal.com/api/v2/networks/{n}/dexes` on 2026-09-09). They gate
/// the per-DEX fallback ladder: venues are queried in this order before the
/// network-wide enumeration is drained, so the top venues by volume are pulled
/// even when the enumeration is truncated. Unknown/renamed slugs 404 and are
/// skipped (best-effort), so this list degrades gracefully.
fn curated_dex_slugs(chain: &str) -> &'static [&'static str] {
    match chain.to_ascii_lowercase().as_str() {
        "ethereum" | "eth" => &[
            "uniswap-v4-ethereum", // #2
            "uniswap_v3",          // #3
            "fluid-ethereum",      // #4
            "pancakeswap-v3-ethereum",
            "curve",
            "balancer_ethereum",
            "uniswap_v2",
        ],
        "base" => &[
            "aerodrome-slipstream", // #1 CL
            "uniswap-v3-base",
            "pancakeswap-v3-base",
            "uniswap-v4-base",
            "aerodrome-base",
            "pancakeswap-infinity-clmm-base",
            "curve-base",
            "fluid-base",
            "uniswap-v2-base",
        ],
        "bsc" => &[
            "pancakeswap-v3-bsc", // #1
            "pancakeswap_v2",     // #5
            "uniswap-v2-bsc",
            "traderjoe-v2-bsc",
            "traderjoe-v2-1-bsc",
        ],
        "arbitrum" => &[
            "uniswap_v3_arbitrum", // #1
            "uniswap-v4-arbitrum",
            "camelot-v3",
            "ramses-v3-arbitrum",
            "fluid-arbitrum",
            "curve_arbitrum",
            "traderjoe-v2-2-arbitrum",
            "pancakeswap-v3-arbitrum",
            "balancer_arbitrum",
        ],
        "polygon" => &[
            "uniswap_v3_polygon_pos", // #4
            "uniswap-v4-polygon",     // #2
            "quickswap_v3",
            "quickswap",
            "ramses-v3-polygon", // RamsesX
            "fluid-polygon",
            "curve_polygon_pos",
            "uniswap-v2-polygon",
        ],
        "optimism" => &[
            "velodrome-finance-slipstream", // #1 CL
            "uniswap_v3_optimism",
            "uniswap-v4-optimism",
            "velodrome-finance-v2",
            "velodrome",
            "curve_optimism",
        ],
        // Ranked from DefiLlama Avalanche DEX daily volume (2026-09-16).
        // GeckoTerminal slug ids; unknown slugs 404 and are skipped.
        "avalanche" => &[
            "pharaoh-exchange-v3",      // #1 Pharaoh V3
            "pharaoh-dlmm",             // #2 Pharaoh DLMM
            "uniswap-v3-avalanche",     // #3 Uniswap V3
            "blackhole-v3",             // #4 Blackhole CLMM
            "traderjoe-v2-2-avalanche", // #6 Joe V2.2 LB
            "pangolin-v3",              // #9 Pangolin V3
            "uniswap-v4-avalanche",
            "traderjoe-v2-1-avalanche",
            "traderjoe", // Joe V1 / LFJ classic
            "pharaoh-exchange",
            "blackhole-v2",
            "curve_avalanche",
            "pangolin",
        ],
        _ => &[],
    }
}

/// Per-DEX ladder rung: enumerate the network's DEXes and query each one's
/// pool list until `max_pools` is reached. Best-effort — a failing DEX is skipped.
async fn supplement_via_per_dex(
    client: &geckoterminal::GeckoTerminalClient,
    chain: &str,
    mut pools: Vec<RemotePool>,
    max_pools: Option<usize>,
    min_tvl: Option<f64>,
) -> anyhow::Result<(Vec<RemotePool>, Vec<SourceError>)> {
    let cap = max_pools.unwrap_or(1000);
    if pools.len() >= cap {
        return Ok((pools, Vec::new()));
    }
    let dexes = client.fetch_network_dexes(chain).await?;
    // Curated priority list first (volume-ranked venues), then the enumerated
    // network DEXes as a best-effort tail — no slug queried twice.
    let curated = curated_dex_slugs(chain);
    let mut queued: std::collections::HashSet<&str> =
        std::collections::HashSet::with_capacity(curated.len());
    let mut queue: Vec<&str> = Vec::with_capacity(curated.len() + dexes.len());
    for slug in curated
        .iter()
        .copied()
        .chain(dexes.iter().map(|s| s.as_str()))
    {
        if queued.insert(slug) {
            queue.push(slug);
        }
    }
    let seen: std::collections::HashSet<Address> = pools.iter().map(|p| p.address).collect();
    let mut errors = Vec::new();
    for dex in queue {
        if pools.len() >= cap {
            break;
        }
        let per_dex_cap = (cap - pools.len()).min(200);
        match client
            .fetch_pools_for_dex(chain, dex, Some(per_dex_cap), min_tvl)
            .await
        {
            Ok(extra) => {
                let added = extra.len();
                for p in extra {
                    if !seen.contains(&p.address) {
                        pools.push(p);
                    }
                }
                if added > 0 {
                    tracing::debug!("Per-DEX '{dex}': +{added} pool(s)");
                }
            }
            Err(e) => {
                let message = format!("Per-DEX '{dex}' fetch failed, skipping: {e:#}");
                tracing::debug!("{message}");
                errors.push(SourceError::new(
                    FailureKind::from_message(&message),
                    message,
                ));
            }
        }
    }
    // Re-sort by TVL so the merged set keeps the explorer-like ordering.
    pools.sort_by(|a, b| {
        b.tvl_usd
            .partial_cmp(&a.tvl_usd)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    pools.truncate(cap);
    Ok((pools, errors))
}

/// Fetch pools from DexScreener (free, no key) — redundancy source.
pub async fn discover_via_dexscreener(
    chain: &str,
    max_pools: Option<usize>,
    min_tvl: Option<f64>,
) -> Vec<DiscoveredPool> {
    discover_via_dexscreener_result(chain, max_pools, min_tvl)
        .await
        .values
}

async fn discover_via_dexscreener_with_client(
    client: dexscreener::DexScreenerClient,
    chain: &str,
    max_pools: Option<usize>,
    min_tvl: Option<f64>,
) -> SourceResult<DiscoveredPool> {
    let mut result = SourceResult::new("dexscreener", RequestKind::Snapshot);
    match client.fetch_pools(chain, max_pools, min_tvl).await {
        Ok(pools) => {
            result.coverage = Coverage::Bounded;
            result.values = pools.into_iter().map(|r| r.into()).collect();
        }
        Err(e) => {
            let message = format!("DexScreener fetch failed: {e:#}");
            tracing::warn!("{message}");
            result.add_error(SourceError::new(
                FailureKind::from_message(&message),
                message,
            ));
        }
    }
    result
}

async fn discover_via_dexscreener_result(
    chain: &str,
    max_pools: Option<usize>,
    min_tvl: Option<f64>,
) -> SourceResult<DiscoveredPool> {
    discover_via_dexscreener_with_client(
        dexscreener::DexScreenerClient::new(),
        chain,
        max_pools,
        min_tvl,
    )
    .await
}

/// Fill market fields on already-identified pools from DexScreener token-pair
/// lookups. This never adds a pool and never changes identity fields.
pub async fn enrich_pools_via_dexscreener(
    client: &dexscreener::DexScreenerClient,
    chain: &str,
    pools: &mut [DiscoveredPool],
    token_budget: usize,
) -> SourceResult<()> {
    let mut result = SourceResult::new("dexscreener_enrich", RequestKind::Snapshot);
    if token_budget == 0 || pools.is_empty() {
        return result.with_coverage(Coverage::Unknown);
    }
    let mut tokens: Vec<Address> = Vec::new();
    for pool in pools.iter() {
        for token in [pool.token0, pool.token1] {
            if !token.is_zero() && !tokens.contains(&token) {
                tokens.push(token);
                if tokens.len() >= token_budget {
                    break;
                }
            }
        }
        if tokens.len() >= token_budget {
            break;
        }
    }

    let mut by_pair: HashMap<Address, RemotePool> = HashMap::new();
    let mut requests = 0u64;
    for token in tokens {
        requests += 1;
        match client.fetch_pairs_for_token(chain, token, None).await {
            Ok(rows) => {
                for row in rows {
                    by_pair.entry(row.address).or_insert(row);
                }
            }
            Err(error) => {
                let message = format!("DexScreener token-pair lookup failed: {error:#}");
                tracing::warn!("{message}");
                result.add_error(SourceError::new(
                    FailureKind::from_message(&message),
                    message,
                ));
            }
        }
    }

    let mut updated = 0usize;
    for pool in pools.iter_mut() {
        let Some(remote) = by_pair.get(&pool.address) else {
            continue;
        };
        // Symbols are positional only when the canonical token order matches.
        let positional = (pool.token0.is_zero() || pool.token0 == remote.token0)
            && (pool.token1.is_zero() || pool.token1 == remote.token1)
            && pool.token0 <= pool.token1;
        let mut touched = false;
        if pool.tvl_usd.is_none() && remote.tvl_usd.is_some() {
            pool.tvl_usd = remote.tvl_usd;
            touched = true;
        }
        if pool.volume_usd_24h.is_none() && remote.volume_usd_24h.is_some() {
            pool.volume_usd_24h = remote.volume_usd_24h;
            touched = true;
        }
        if positional {
            if pool.token0_symbol.is_none() {
                pool.token0_symbol = remote.token0_symbol.clone();
                touched |= remote.token0_symbol.is_some();
            }
            if pool.token1_symbol.is_none() {
                pool.token1_symbol = remote.token1_symbol.clone();
                touched |= remote.token1_symbol.is_some();
            }
        }
        if touched {
            updated += 1;
        }
    }
    result.cost.requests = Some(requests);
    result.cost.response_bytes = Some(updated as u64);
    result.with_coverage(Coverage::ProviderLimited)
}

/// DefiLlama yields enrichment. Market rows are never converted to pools.
pub async fn enrich_pools_via_defillama(
    client: &defillama::DefiLlamaClient,
    chain: &str,
    pools: &mut [DiscoveredPool],
) -> SourceResult<()> {
    let mut result = SourceResult::new("defillama_market", RequestKind::Snapshot);
    if pools.is_empty() {
        return result.with_coverage(Coverage::Unknown);
    }
    result.cost.requests = Some(1);
    match client.fetch_yield_pools().await {
        Ok(rows) => {
            let markets = defillama::parse_yields_response(&serde_json::json!({ "data": rows }));
            let updated = defillama::enrich_pools_from_yields(chain, pools, &markets);
            result.cost.response_bytes = Some(updated as u64);
        }
        Err(error) => {
            let message = format!("DefiLlama market enrichment failed: {error:#}");
            tracing::warn!("{message}");
            result.add_error(SourceError::new(
                FailureKind::from_message(&message),
                message,
            ));
        }
    }
    result.with_coverage(Coverage::ProviderLimited)
}

/// Explicit registry of bootstrap/enrichment adapters. `none()` is used by
/// continuous on-chain discovery so no path can wait on an external indexer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RemoteAdapterRegistry {
    pub geckoterminal: bool,
    pub dexscreener: bool,
    /// Market-only DexScreener enrichment; never adds a new pool.
    pub dexscreener_enrich: bool,
    /// Market-only DefiLlama enrichment; never adds a new pool.
    pub defillama_market: bool,
}

impl Default for RemoteAdapterRegistry {
    fn default() -> Self {
        Self {
            geckoterminal: true,
            dexscreener: true,
            dexscreener_enrich: false,
            defillama_market: false,
        }
    }
}

impl RemoteAdapterRegistry {
    /// No external adapters — continuous discovery must still complete.
    pub fn none() -> Self {
        Self {
            geckoterminal: false,
            dexscreener: false,
            dexscreener_enrich: false,
            defillama_market: false,
        }
    }

    /// Whether any pool-source adapter is enabled. Continuous on-chain mode
    /// uses `none()`, so this is `false` and no indexer is contacted.
    pub fn any_enabled(&self) -> bool {
        self.geckoterminal || self.dexscreener
    }

    /// Whether optional market-only enrichment is enabled.
    pub fn any_enrichment_enabled(&self) -> bool {
        self.dexscreener_enrich || self.defillama_market
    }

    /// Invoke every enabled adapter and merge by address. One adapter's error
    /// is recorded but never erases a sibling's successful rows.
    pub async fn discover(
        &self,
        chain: &str,
        max_pools: Option<usize>,
        min_tvl: Option<f64>,
    ) -> SourceResult<DiscoveredPool> {
        let mut combined = SourceResult::new("remote", RequestKind::Snapshot);
        if self.geckoterminal {
            combined.extend(discover_via_geckoterminal_result(chain, max_pools, min_tvl).await);
        }
        if self.dexscreener {
            combined.extend(discover_via_dexscreener_result(chain, max_pools, min_tvl).await);
        }
        // A listing API is never exhaustive. Report Unknown when nothing was
        // obtained, so an empty result cannot be confused with a complete scan.
        combined.coverage = if combined.values.is_empty() {
            Coverage::Unknown
        } else {
            Coverage::Bounded
        };
        combined
    }

    /// Enrich existing pools only. Enabled adapters are explicit; continuous
    /// on-chain discovery uses `none()` and cannot reach this path.
    pub async fn enrich_market_data(
        &self,
        chain: &str,
        pools: &mut [DiscoveredPool],
    ) -> SourceResult<()> {
        let mut combined = SourceResult::new("enrichment", RequestKind::Snapshot);
        let mut enabled = false;
        if self.dexscreener_enrich {
            enabled = true;
            combined.extend(
                enrich_pools_via_dexscreener(
                    &dexscreener::DexScreenerClient::new(),
                    chain,
                    pools,
                    8,
                )
                .await,
            );
        }
        if self.defillama_market {
            enabled = true;
            combined.extend(
                enrich_pools_via_defillama(&defillama::DefiLlamaClient::new(), chain, pools).await,
            );
        }
        combined.coverage = if combined.errors.is_empty() && enabled {
            Coverage::ProviderLimited
        } else if combined.errors.is_empty() {
            Coverage::Unknown
        } else {
            Coverage::ProviderLimited
        };
        combined
    }
}

impl DiscoveryAdapter for RemoteAdapterRegistry {
    fn name(&self) -> &'static str {
        "remote"
    }

    fn request_kind(&self) -> RequestKind {
        RequestKind::Snapshot
    }

    fn fetch<'a>(
        &'a self,
        chain: &'a str,
        max_pools: Option<usize>,
        min_tvl: Option<f64>,
    ) -> impl std::future::Future<Output = SourceResult<DiscoveredPool>> + Send + 'a {
        self.discover(chain, max_pools, min_tvl)
    }
}

/// Fetch pools from all free remote sources, unioned by address.
///
/// GeckoTerminal results take precedence per-field (`merge_from` fills only
/// missing fields); DexScreener adds unique addresses and backfills gaps, so a
/// single source going down degrades coverage instead of zeroing it out.
pub async fn discover_via_remote(
    chain: &str,
    max_pools: Option<usize>,
    min_tvl: Option<f64>,
) -> Vec<DiscoveredPool> {
    let result = RemoteAdapterRegistry::default()
        .discover(chain, max_pools, min_tvl)
        .await;
    if result.values.is_empty() {
        tracing::warn!("All remote pool sources returned 0 pools for chain '{chain}'");
    }
    result.values
}

/// Union helper: merge multiple `DiscoveredPool` vecs by address using
/// `merge_from`. HashMap-indexed — O(n) instead of the previous O(n²) scan.
pub fn merge_pools(
    mut base: Vec<DiscoveredPool>,
    extra: Vec<DiscoveredPool>,
) -> Vec<DiscoveredPool> {
    use std::collections::HashMap;
    let mut index: HashMap<Address, usize> = base
        .iter()
        .enumerate()
        .map(|(i, p)| (p.address, i))
        .collect();
    for p in extra {
        match index.get(&p.address) {
            Some(&i) => base[i].merge_from(&p),
            None => {
                index.insert(p.address, base.len());
                base.push(p);
            }
        }
    }
    base
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_merge_pools_dedup() {
        use alloy::primitives::address;
        let a = address!("1111111111111111111111111111111111111111");
        let b = address!("2222222222222222222222222222222222222222");
        let t0 = address!("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
        let t1 = address!("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb");
        let base =
            vec![DiscoveredPool::new(a, t0, t1, 3000, DexType::UniswapV3, 1)
                .with_tvl_usd(Some(100.0))];
        let extra = vec![
            DiscoveredPool::new(a, t0, t1, 3000, DexType::UniswapV3, 0)
                .with_volume_usd_24h(Some(50.0)),
            DiscoveredPool::new(b, t0, t1, 3000, DexType::UniswapV3, 2),
        ];
        let merged = merge_pools(base, extra);
        assert_eq!(merged.len(), 2);
        let first = merged.iter().find(|p| p.address == a).unwrap();
        assert_eq!(first.tvl_usd, Some(100.0));
        assert_eq!(first.volume_usd_24h, Some(50.0));
    }

    #[test]
    fn curated_slugs_rank_volume_leaders_per_chain() {
        let cases: &[(&str, &str)] = &[
            ("ethereum", "uniswap-v4-ethereum"),
            ("base", "aerodrome-slipstream"),
            ("bsc", "pancakeswap-v3-bsc"),
            ("optimism", "velodrome-finance-slipstream"),
            ("avalanche", "pharaoh-dlmm"),
            ("polygon", "uniswap-v4-polygon"),
            ("arbitrum", "camelot-v3"),
        ];
        for &(chain, leader) in cases {
            assert!(
                curated_dex_slugs(chain).contains(&leader),
                "{chain}: '{leader}' missing from curated list"
            );
        }
        // Matching is case-insensitive and unknown chains degrade to empty.
        assert_eq!(
            curated_dex_slugs("ETH").first(),
            Some(&"uniswap-v4-ethereum")
        );
        assert!(curated_dex_slugs("zksync").is_empty());
    }

    /// Guard: DefiLlama yields-shaped rows without a resolvable pool contract
    /// address must not be treated as discoverable pools.
    #[test]
    fn defillama_yields_rows_without_pool_address_are_undiscoverable() {
        let fixture = serde_json::json!({
            "data": [{
                "pool": "fc9f488e-8183-416f-a61e-4e5c571d4395",
                "chain": "Ethereum",
                "project": "uniswap-v3",
                "symbol": "WETH-USDT",
                "tvlUsd": 111035005.0,
                "poolMeta": "0.3%",
                "underlyingTokens": [
                    "0xc02aaa39b223fe8d0a0e5c4f27ead9083c756cc2",
                    "0xdac17f958d2ee523a2206206994597c13d831ec7"
                ]
            }]
        });
        let rows = fixture["data"].as_array().expect("data array");
        let mut discoverable = 0usize;
        for row in rows {
            let pool_id = row.get("pool").and_then(|v| v.as_str()).unwrap_or("");
            let pta = row
                .get("poolTokenAddress")
                .and_then(|v| v.as_str())
                .and_then(parse_addr);
            let id_addr = parse_addr(pool_id);
            if pta.is_some() || id_addr.is_some() {
                discoverable += 1;
            }
        }
        assert_eq!(
            discoverable, 0,
            "yields UUID rows must not resolve to a pool contract address"
        );
    }

    /// Strict inference must never fabricate a classic-AMM fallback: repairing
    /// a stored row with a name that does not round-trip would downgrade a
    /// correct LB/CL row to a V2 skim venue (the Pharaoh false positive).
    #[test]
    fn strict_inference_refuses_ambiguous_names() {
        // Positive identifications still resolve.
        assert_eq!(
            infer_dex_type_strict(Some("pharaoh"), &[]),
            Some(DexType::TraderJoeLB)
        );
        assert_eq!(
            infer_dex_type_strict(Some("pharaoh-dlmm"), &[]),
            Some(DexType::TraderJoeLB)
        );
        assert_eq!(
            infer_dex_type_strict(Some("uniswap-v3"), &[]),
            Some(DexType::UniswapV3)
        );
        assert_eq!(
            infer_dex_type_strict(Some("aerodrome-slipstream"), &[]),
            Some(DexType::UniswapV3)
        );
        assert_eq!(
            infer_dex_type_strict(Some("quickswap"), &[]),
            Some(DexType::UniswapV2)
        );
        assert_eq!(
            infer_dex_type_strict(Some("UniswapV2"), &[]),
            Some(DexType::UniswapV2)
        );

        // Names that only hit the lenient fallback are refused.
        assert_eq!(infer_dex_type_strict(Some("Trader Joe LB"), &[]), None);
        assert_eq!(infer_dex_type_strict(Some("unknown-amm"), &[]), None);
        assert_eq!(infer_dex_type_strict(Some(""), &[]), None);
        assert_eq!(infer_dex_type_strict(None, &[]), None);
        // Label-only sources are still enough when they name a family.
        assert_eq!(
            infer_dex_type_strict(None, &["v3"]),
            Some(DexType::UniswapV3)
        );

        // The lenient contract is unchanged for discovery.
        assert_eq!(infer_dex_type(Some("unknown-amm"), &[]), DexType::UniswapV2);
        assert_eq!(
            infer_dex_type(Some("Trader Joe LB"), &[]),
            DexType::UniswapV2
        );
    }

    #[tokio::test]
    async fn per_dex_failure_preserves_successful_rows_and_records_error() {
        use wiremock::matchers::{method, path, path_regex, query_param};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        let pool_row = |addr: &str, tvl: i64| {
            serde_json::json!({
                "id": format!("polygon_pos_{addr}"),
                "attributes": {
                    "address": addr,
                    "reserve_in_usd": tvl.to_string()
                },
                "relationships": {
                    "base_token": {"data": {"id": "polygon_pos_0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}},
                    "quote_token": {"data": {"id": "polygon_pos_0xbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"}}
                }
            })
        };

        Mock::given(method("GET"))
            .and(path("/api/v2/networks/polygon_pos/pools"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "data": [pool_row("0x1111111111111111111111111111111111111111", 9000)],
                "included": []
            })))
            .with_priority(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/v2/networks/polygon_pos/dexes"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "data": [
                    {"id": "good-dex", "type": "dex"},
                    {"id": "bad-dex", "type": "dex"}
                ]
            })))
            .with_priority(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/v2/networks/polygon_pos/dexes/good-dex/pools"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "data": [pool_row("0x2222222222222222222222222222222222222222", 8000)],
                "included": []
            })))
            .with_priority(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/v2/networks/polygon_pos/dexes/bad-dex/pools"))
            .respond_with(ResponseTemplate::new(500).set_body_string("forced per-DEX failure"))
            .with_priority(1)
            .mount(&server)
            .await;
        // Curated slugs queried before the enumerated DEXes are absent.
        Mock::given(method("GET"))
            .and(path_regex("/api/v2/networks/polygon_pos/dexes/.*/pools"))
            .respond_with(ResponseTemplate::new(404).set_body_string("unknown dex"))
            .with_priority(10)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(query_param("page", "1"))
            .respond_with(ResponseTemplate::new(404).set_body_string("unknown path"))
            .with_priority(10)
            .mount(&server)
            .await;

        let client = geckoterminal::GeckoTerminalClient::with_base(server.uri());
        let result = discover_via_geckoterminal_with_client(client, "polygon", Some(3), None).await;
        assert_eq!(
            result.values.len(),
            2,
            "the failed DEX must not erase siblings"
        );
        assert_eq!(result.coverage, Coverage::Bounded);
        assert!(
            result.errors.iter().any(|e| e.message.contains("bad-dex")),
            "the failed DEX must be reported as an error"
        );
    }

    #[tokio::test]
    async fn dexscreener_token_pairs_fill_market_fields_without_adding_pools() {
        use alloy::primitives::address;
        use wiremock::matchers::{method, path_regex};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        let pool_addr = "0x1111111111111111111111111111111111111111";
        let token0 = "0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let token1 = "0xbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
        Mock::given(method("GET"))
            .and(path_regex("/token-pairs/v1/avalanche/.*"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(serde_json::json!([{
                    "chainId": "avalanche",
                    "dexId": "uniswap",
                    "pairAddress": pool_addr,
                    "baseToken": {"address": token0, "symbol": "AAA"},
                    "quoteToken": {"address": token1, "symbol": "BBB"},
                    "liquidity": {"usd": 12_345.0},
                    "volume": {"h24": 678.0}
                }])),
            )
            .mount(&server)
            .await;

        let client = dexscreener::DexScreenerClient::with_base(server.uri());
        let mut pools = vec![DiscoveredPool::new(
            parse_addr(pool_addr).unwrap(),
            parse_addr(token0).unwrap(),
            parse_addr(token1).unwrap(),
            0,
            DexType::UniswapV2,
            0,
        )];
        let result = enrich_pools_via_dexscreener(&client, "avalanche", &mut pools, 2).await;
        assert!(result.errors.is_empty());
        assert_eq!(result.coverage, Coverage::ProviderLimited);
        assert_eq!(pools.len(), 1, "enrichment must never add a pool");
        assert_eq!(pools[0].tvl_usd, Some(12_345.0));
        assert_eq!(pools[0].volume_usd_24h, Some(678.0));
        assert_eq!(pools[0].token0_symbol.as_deref(), Some("AAA"));
        assert_eq!(pools[0].token1_symbol.as_deref(), Some("BBB"));
        assert_eq!(
            pools[0].address,
            address!("1111111111111111111111111111111111111111")
        );
    }

    #[tokio::test]
    async fn all_external_adapters_disabled_returns_an_empty_unknown_result() {
        let result = RemoteAdapterRegistry::none()
            .discover("polygon", Some(10), None)
            .await;
        assert!(result.values.is_empty());
        assert!(result.errors.is_empty());
        assert_eq!(result.coverage, Coverage::Unknown);
    }
}
