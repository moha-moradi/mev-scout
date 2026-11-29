//! Explicitly configured official API / subgraph adapters.
//!
//! No endpoint, query or field mapping is hardcoded here. A source exists only
//! when the operator supplies a [`RemoteSourceConfig`], so an unverified URL
//! can never silently become part of default discovery.

use std::collections::HashMap;

use serde_json::Value;

use crate::config::RemoteSourceConfig;
use crate::pool::discovery::source::{
    Coverage, FailureKind, RequestKind, SourceError, SourceResult,
};

use super::{infer_dex_type, parse_addr, RemotePool};

fn json_get<'a>(value: &'a Value, path: &str) -> Option<&'a Value> {
    let mut current = value;
    for segment in path.split('.') {
        if segment.is_empty() {
            return None;
        }
        current = match segment.parse::<usize>() {
            Ok(index) => current.get(index)?,
            Err(_) => current.get(segment)?,
        };
    }
    Some(current)
}

fn number(value: Option<&Value>) -> Option<f64> {
    value
        .and_then(Value::as_f64)
        .filter(|number| number.is_finite())
}

fn valid_spec(spec: &RemoteSourceConfig) -> bool {
    !spec.name.is_empty() && (spec.url.starts_with("http://") || spec.url.starts_with("https://"))
}

async fn fetch_json(client: &reqwest::Client, spec: &RemoteSourceConfig) -> anyhow::Result<Value> {
    let auth = spec
        .auth_env
        .as_deref()
        .and_then(|name| std::env::var(name).ok());
    if let Some(query) = spec.query.as_deref() {
        let mut request = client
            .post(&spec.url)
            .json(&serde_json::json!({ "query": query }));
        if let Some(token) = auth {
            request = request.bearer_auth(token);
        }
        let response = request.send().await?.error_for_status()?;
        return Ok(response.json().await?);
    }
    if let Some(token) = auth {
        let response = client
            .get(&spec.url)
            .bearer_auth(token)
            .send()
            .await?
            .error_for_status()?;
        return Ok(response.json().await?);
    }
    super::fetch_with_retry(client, &spec.name, &spec.url).await
}

/// One configured adapter's rows. Malformed rows are skipped; a malformed
/// envelope is an explicit `BadSchema` error rather than an empty success.
fn parse_rows(
    spec: &RemoteSourceConfig,
    json: &Value,
    min_tvl: Option<f64>,
) -> anyhow::Result<Vec<RemotePool>> {
    let rows = json_get(json, &spec.pools_path)
        .and_then(Value::as_array)
        .ok_or_else(|| anyhow::anyhow!("configured source has no array at {}", spec.pools_path))?;
    let mut by_pair: HashMap<String, RemotePool> = HashMap::new();
    for row in rows {
        let Some(address_text) = json_get(row, &spec.address_field).and_then(Value::as_str) else {
            continue;
        };
        let Some(address) = parse_addr(address_text) else {
            continue;
        };
        let (Some(base), Some(quote)) = (
            json_get(row, &spec.token0_field)
                .and_then(Value::as_str)
                .and_then(parse_addr),
            json_get(row, &spec.token1_field)
                .and_then(Value::as_str)
                .and_then(parse_addr),
        ) else {
            continue;
        };
        let tvl = spec
            .tvl_field
            .as_deref()
            .and_then(|path| number(json_get(row, path)));
        if let Some(min) = min_tvl {
            if tvl.unwrap_or(0.0) < min {
                continue;
            }
        }
        let (token0, token1) = if base <= quote {
            (base, quote)
        } else {
            (quote, base)
        };
        let key = address.to_string().to_lowercase();
        by_pair.entry(key).or_insert_with(|| RemotePool {
            address,
            token0,
            token1,
            fee: 0,
            tick_spacing: None,
            dex_type: infer_dex_type(spec.dex_hint.as_deref(), &[]),
            dex_name: spec.dex_hint.clone(),
            token0_symbol: None,
            token1_symbol: None,
            tvl_usd: tvl,
            volume_usd_24h: spec
                .volume_24h_field
                .as_deref()
                .and_then(|path| number(json_get(row, path))),
            volume_usd_30d: None,
            underlying_tokens: None,
            creation_block: 0,
        });
    }
    Ok(by_pair.into_values().collect())
}

/// Fetch every configured source. One provider's error is recorded and never
/// erases a sibling provider's successful rows.
pub async fn discover_via_config(
    client: &reqwest::Client,
    specs: &[RemoteSourceConfig],
    max_pools: Option<usize>,
    min_tvl: Option<f64>,
) -> SourceResult<crate::pool::discovery::DiscoveredPool> {
    let mut result = SourceResult::new("configured", RequestKind::Snapshot);
    let cap = max_pools.unwrap_or(1000);
    for spec in specs {
        if !valid_spec(spec) {
            result.add_error(SourceError::new(
                FailureKind::BadSchema,
                format!(
                    "configured source '{}' has an empty name or non-http URL",
                    spec.name
                ),
            ));
            continue;
        }
        result.cost.requests = Some(result.cost.requests.unwrap_or(0).saturating_add(1));
        match fetch_json(client, spec).await {
            Ok(json) => match parse_rows(spec, &json, min_tvl) {
                Ok(rows) => {
                    let mut rows: Vec<_> = rows.into_iter().take(cap).collect();
                    rows.sort_by(|a, b| {
                        b.tvl_usd
                            .partial_cmp(&a.tvl_usd)
                            .unwrap_or(std::cmp::Ordering::Equal)
                    });
                    result.values.extend(rows.into_iter().map(Into::into));
                }
                Err(error) => {
                    let message =
                        format!("configured source '{}' schema error: {error:#}", spec.name);
                    result.add_error(SourceError::new(FailureKind::BadSchema, message));
                }
            },
            Err(error) => {
                let message = format!("configured source '{}' fetch failed: {error:#}", spec.name);
                tracing::warn!("{message}");
                result.add_error(SourceError::new(
                    FailureKind::from_message(&message),
                    message,
                ));
            }
        }
    }
    result.coverage = if result.values.is_empty() {
        Coverage::Unknown
    } else {
        Coverage::ProviderLimited
    };
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dex_type::DexType;
    use serde_json::json;

    #[test]
    fn json_get_supports_nested_and_index_paths() {
        let value = json!({"data": {"pools": [{"address": "0x1"}]}});
        assert_eq!(
            json_get(&value, "data.pools.0.address").and_then(Value::as_str),
            Some("0x1")
        );
        assert!(json_get(&value, "data.missing").is_none());
    }

    #[tokio::test]
    async fn configured_source_uses_only_the_explicit_url_and_field_paths() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/custom-official"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "result": {"rows": [{
                    "pool_address": "0x1111111111111111111111111111111111111111",
                    "left": "0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                    "right": "0xbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
                    "tvl": 250.0
                }]}
            })))
            .mount(&server)
            .await;

        let spec = RemoteSourceConfig {
            name: "operator-configured".to_string(),
            url: format!("{}/custom-official", server.uri()),
            pools_path: "result.rows".to_string(),
            address_field: "pool_address".to_string(),
            token0_field: "left".to_string(),
            token1_field: "right".to_string(),
            query: None,
            dex_hint: Some("uniswap_v3".to_string()),
            tvl_field: Some("tvl".to_string()),
            volume_24h_field: None,
            auth_env: None,
        };
        let client = crate::utils::http_client(std::time::Duration::from_secs(5));
        let result = discover_via_config(&client, &[spec], Some(10), None).await;
        assert_eq!(result.values.len(), 1);
        assert_eq!(result.coverage, Coverage::ProviderLimited);
        assert!(result.errors.is_empty());
    }

    #[tokio::test]
    async fn configured_graphql_query_is_supplied_entirely_by_config() {
        use wiremock::matchers::{body_json, method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        let query = "query { pools { address token0 token1 } }";
        Mock::given(method("POST"))
            .and(path("/subgraph"))
            .and(body_json(json!({ "query": query })))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "data": {"pools": [{
                    "address": "0x1111111111111111111111111111111111111111",
                    "token0": "0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                    "token1": "0xbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"
                }]}
            })))
            .mount(&server)
            .await;

        let spec = RemoteSourceConfig {
            name: "operator-subgraph".to_string(),
            url: format!("{}/subgraph", server.uri()),
            pools_path: "data.pools".to_string(),
            address_field: "address".to_string(),
            token0_field: "token0".to_string(),
            token1_field: "token1".to_string(),
            query: Some(query.to_string()),
            dex_hint: None,
            tvl_field: None,
            volume_24h_field: None,
            auth_env: None,
        };
        let client = crate::utils::http_client(std::time::Duration::from_secs(5));
        let result = discover_via_config(&client, &[spec], Some(10), None).await;
        assert_eq!(result.values.len(), 1);
        assert!(result.errors.is_empty(), "{:?}", result.errors);
        assert_eq!(result.coverage, Coverage::ProviderLimited);
    }

    #[tokio::test]
    async fn configured_rows_are_bounded_never_exhaustive() {
        let spec = RemoteSourceConfig {
            name: "official".to_string(),
            url: "https://example.invalid".to_string(),
            pools_path: "data.pools".to_string(),
            address_field: "address".to_string(),
            token0_field: "token0".to_string(),
            token1_field: "token1".to_string(),
            query: None,
            dex_hint: Some("uniswap_v3".to_string()),
            tvl_field: Some("tvl".to_string()),
            volume_24h_field: None,
            auth_env: None,
        };
        let json = json!({"data": {"pools": [{
            "address": "0x1111111111111111111111111111111111111111",
            "token0": "0xbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
            "token1": "0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "tvl": 100.0
        }]}});
        let rows = parse_rows(&spec, &json, None).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].dex_type, DexType::UniswapV3);
        assert!(rows[0].token0 < rows[0].token1);
    }
}
