//! DefiLlama yields as **market data only**.
//!
//! This module deliberately has no pool-identity path. DefiLlama yield rows are
//! keyed by UUID and frequently omit `poolTokenAddress`, so this adapter never
//! converts a row into a `DiscoveredPool`. It only fills TVL/volume fields on
//! pools whose identity was already established on-chain.

use std::collections::{hash_map::Entry, HashMap};
use std::time::Duration;

use serde_json::Value;

use crate::pool::discovery::DiscoveredPool;

/// DefiLlama yields client. Only the already-verified yields endpoint is used
/// by `new()`; tests inject a local base via [`Self::with_base`].
pub struct DefiLlamaClient {
    client: reqwest::Client,
    base_url: String,
}

impl DefiLlamaClient {
    pub fn new() -> Self {
        Self::with_base("https://yields.llama.fi".to_string())
    }

    pub fn with_base(base_url: String) -> Self {
        Self {
            client: crate::utils::http_client(Duration::from_secs(15)),
            base_url,
        }
    }

    pub async fn fetch_yield_pools(&self) -> anyhow::Result<Vec<Value>> {
        let url = format!("{}/pools", self.base_url);
        let response = super::fetch_with_retry(&self.client, "DefiLlama", &url).await?;
        let rows = response
            .get("data")
            .and_then(Value::as_array)
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("DefiLlama yields response has no data array"))?;
        Ok(rows)
    }
}

impl Default for DefiLlamaClient {
    fn default() -> Self {
        Self::new()
    }
}

/// Market-only key. The yield row's UUID is intentionally absent.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct YieldMarketKey {
    pub chain: String,
    pub project: String,
    pub symbol: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct YieldMarket {
    pub tvl_usd: Option<f64>,
    pub volume_usd_24h: Option<f64>,
    pub apy: Option<f64>,
}

fn normalize_chain(chain: &str) -> String {
    match chain.trim().to_ascii_lowercase().as_str() {
        "avax" | "avalanche" | "avalanchec" => "avalanche",
        "eth" | "ethereum" | "mainnet" => "ethereum",
        "polygon" | "polygon_pos" | "matic" => "polygon",
        "bsc" | "binance" => "bsc",
        "arb" | "arbitrum" => "arbitrum",
        "optimism" | "opt" => "optimism",
        other => other,
    }
    .to_string()
}

fn normalize_project(project: &str) -> String {
    project
        .trim()
        .to_ascii_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect::<String>()
        .split('-')
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("-")
}

/// Order-insensitive token-pair key. Components are sorted so `WETH-USDC` and
/// `USDC-WETH` collapse to the same market row.
pub fn normalize_pair_symbol(symbol: &str) -> String {
    let mut parts: Vec<String> = symbol
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|part| !part.is_empty())
        .map(|part| part.to_ascii_uppercase())
        .collect();
    parts.sort_unstable();
    parts.join("-")
}

fn finite_number(value: Option<&Value>) -> Option<f64> {
    value
        .and_then(Value::as_f64)
        .filter(|number| number.is_finite())
}

/// Parse yield rows into market data keyed by chain/project/symbol. Duplicate
/// keys with conflicting values are dropped instead of guessing a winner.
pub fn parse_yields_response(json: &Value) -> HashMap<YieldMarketKey, YieldMarket> {
    let mut markets: HashMap<YieldMarketKey, YieldMarket> = HashMap::new();
    let Some(rows) = json.get("data").and_then(Value::as_array) else {
        return markets;
    };
    for row in rows {
        let Some(chain) = row.get("chain").and_then(Value::as_str) else {
            continue;
        };
        let Some(project) = row.get("project").and_then(Value::as_str) else {
            continue;
        };
        let Some(symbol) = row.get("symbol").and_then(Value::as_str) else {
            continue;
        };
        let market = YieldMarket {
            tvl_usd: finite_number(row.get("tvlUsd")),
            volume_usd_24h: finite_number(row.get("volumeUsd1d")),
            apy: finite_number(row.get("apy")),
        };
        if market.tvl_usd.is_none() && market.volume_usd_24h.is_none() && market.apy.is_none() {
            continue;
        }
        let key = YieldMarketKey {
            chain: normalize_chain(chain),
            project: normalize_project(project),
            symbol: normalize_pair_symbol(symbol),
        };
        match markets.entry(key) {
            Entry::Occupied(occupied) => {
                if *occupied.get() != market {
                    occupied.remove();
                }
            }
            Entry::Vacant(vacant) => {
                vacant.insert(market);
            }
        }
    }
    markets
}

/// Fill only market fields on already-identified pools. This function cannot
/// add, delete or re-key a pool, and ignores `underlyingTokens`/UUID identity.
pub fn enrich_pools_from_yields(
    chain: &str,
    pools: &mut [DiscoveredPool],
    markets: &HashMap<YieldMarketKey, YieldMarket>,
) -> usize {
    let chain_key = normalize_chain(chain);
    let mut updated = 0usize;
    for pool in pools.iter_mut() {
        let (Some(base), Some(quote)) =
            (pool.token0_symbol.as_deref(), pool.token1_symbol.as_deref())
        else {
            continue;
        };
        let key = YieldMarketKey {
            chain: chain_key.clone(),
            project: normalize_project(pool.dex_name.as_deref().unwrap_or("")),
            symbol: normalize_pair_symbol(&format!("{base}-{quote}")),
        };
        let Some(market) = markets.get(&key) else {
            continue;
        };
        let mut touched = false;
        if pool.tvl_usd.is_none() {
            pool.tvl_usd = market.tvl_usd;
            touched |= market.tvl_usd.is_some();
        }
        if pool.volume_usd_24h.is_none() {
            pool.volume_usd_24h = market.volume_usd_24h;
            touched |= market.volume_usd_24h.is_some();
        }
        if touched {
            updated += 1;
        }
    }
    updated
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloy::primitives::Address;

    fn pool(symbol0: &str, symbol1: &str) -> DiscoveredPool {
        DiscoveredPool::new(
            Address::repeat_byte(0x11),
            Address::repeat_byte(0x22),
            Address::repeat_byte(0x33),
            0,
            crate::dex_type::DexType::UniswapV3,
            0,
        )
        .with_dex_name(Some("uniswap-v3".to_string()))
        .with_token0_symbol(Some(symbol0.to_string()))
        .with_token1_symbol(Some(symbol1.to_string()))
    }

    #[test]
    fn yields_rows_are_market_keys_not_pool_identity() {
        let json = serde_json::json!({
            "data": [{
                "pool": "fc9f488e-8183-416f-a61e-4e5c571d4395",
                "chain": "Avalanche",
                "project": "uniswap-v3",
                "symbol": "WAVAX-USDC",
                "tvlUsd": 1_000.0,
                "volumeUsd1d": 50.0,
                "poolTokenAddress": null,
                "underlyingTokens": []
            }]
        });
        let markets = parse_yields_response(&json);
        assert_eq!(markets.len(), 1);
        let mut pools = vec![pool("USDC", "WAVAX")];
        let original_address = pools[0].address;
        assert_eq!(enrich_pools_from_yields("avax", &mut pools, &markets), 1);
        assert_eq!(pools.len(), 1, "market rows must never create a pool");
        assert_eq!(
            pools[0].address, original_address,
            "market rows must never re-key a pool"
        );
        assert_eq!(pools[0].tvl_usd, Some(1_000.0));
        assert_eq!(pools[0].volume_usd_24h, Some(50.0));
    }

    #[test]
    fn ambiguous_market_rows_are_skipped() {
        let json = serde_json::json!({
            "data": [
                {"chain": "Ethereum", "project": "uniswap-v3", "symbol": "WETH-USDC", "tvlUsd": 1.0},
                {"chain": "Ethereum", "project": "uniswap-v3", "symbol": "USDC-WETH", "tvlUsd": 2.0}
            ]
        });
        assert!(parse_yields_response(&json).is_empty());
    }
}
