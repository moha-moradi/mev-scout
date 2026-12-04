//! On-chain factory/registry enumeration adapter.
//!
//! Event/log discovery is authoritative, but some factories expose direct
//! enumeration. This adapter records what each protocol family actually
//! supports and offers explicit `eth_call` helpers for those methods. A
//! protocol without enumeration is reported as unsupported instead of
//! producing a partial result that could be mistaken for chain coverage.

use alloy::primitives::{keccak256, Address, Bytes, U256};
use anyhow::Context;

use super::source::{Coverage, FailureKind, SourceError, SourceResult};
use super::{DiscoveredPool, ResolvedFactories};
use crate::dex_type::DexType;
use crate::rpc::RpcClient;

/// Enumeration primitive offered by a protocol family.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnumerationSupport {
    /// `allPairsLength()` + `allPairs(uint256)` for pair-array factories.
    PairArray,
    /// `allPoolsLength()` + `allPools(uint256)` for Aerodrome/Velodrome V2
    /// pool-array factories.
    PoolArray,
    /// Deterministic pair lookup such as `getPool(token0, token1, fee)`;
    /// requires an external token/fee candidate list, so it is not exhaustive.
    PairLookup,
    /// Registry listing such as `pool_count()` + `pool_list(uint256)`.
    /// Curve NG exposes this instead of a pool-address-bearing creation event.
    RegistryList,
    /// No exhaustive on-chain enumeration (singleton or event-only pools).
    Unsupported,
}

/// One row of the explicit per-protocol support matrix used by the enumeration
/// adapter. `exhaustive` distinguishes an array/list from a lookup helper.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FactoryEnumerationSupport {
    pub protocol: &'static str,
    pub support: EnumerationSupport,
    pub exhaustive: bool,
}

/// Support matrix. This is deliberately conservative: `PairLookup` and
/// `Unsupported` never count as chain-level completion for another factory.
pub const SUPPORT_MATRIX: &[FactoryEnumerationSupport] = &[
    FactoryEnumerationSupport {
        protocol: "uniswap_v2",
        support: EnumerationSupport::PairArray,
        exhaustive: true,
    },
    FactoryEnumerationSupport {
        protocol: "solidly",
        support: EnumerationSupport::PoolArray,
        exhaustive: true,
    },
    FactoryEnumerationSupport {
        protocol: "camelot_v2",
        support: EnumerationSupport::PairArray,
        exhaustive: true,
    },
    FactoryEnumerationSupport {
        protocol: "uniswap_v3",
        support: EnumerationSupport::PairLookup,
        exhaustive: false,
    },
    FactoryEnumerationSupport {
        protocol: "algebra_v3",
        support: EnumerationSupport::PairLookup,
        exhaustive: false,
    },
    FactoryEnumerationSupport {
        protocol: "curve_ng",
        support: EnumerationSupport::RegistryList,
        // Implemented: `pool_count()` + `pool_list(uint256)` at the snapshot
        // block. Curve NG creation events do not carry the new pool address.
        exhaustive: true,
    },
    FactoryEnumerationSupport {
        protocol: "balancer_v2",
        support: EnumerationSupport::Unsupported,
        exhaustive: false,
    },
    FactoryEnumerationSupport {
        protocol: "uniswap_v4",
        support: EnumerationSupport::Unsupported,
        exhaustive: false,
    },
    FactoryEnumerationSupport {
        protocol: "pancake_infinity",
        support: EnumerationSupport::Unsupported,
        exhaustive: false,
    },
];

/// Look up a protocol's declared enumeration behavior. Unknown protocols are
/// unsupported: an unlabeled factory must never inherit another factory's
/// coverage claim.
pub fn support_for(protocol: &str) -> FactoryEnumerationSupport {
    SUPPORT_MATRIX
        .iter()
        .find(|row| row.protocol.eq_ignore_ascii_case(protocol))
        .copied()
        .unwrap_or(FactoryEnumerationSupport {
            protocol: "unknown",
            support: EnumerationSupport::Unsupported,
            exhaustive: false,
        })
}

fn selector(signature: &[u8]) -> [u8; 4] {
    let hash = keccak256(signature);
    [hash[0], hash[1], hash[2], hash[3]]
}

fn word(data: &[u8], index: usize) -> anyhow::Result<[u8; 32]> {
    let start = index.checked_mul(32).context("ABI word index overflow")?;
    let slice = data
        .get(start..start.saturating_add(32))
        .context("short eth_call return data")?;
    let mut out = [0u8; 32];
    out.copy_from_slice(slice);
    Ok(out)
}

fn decode_address(data: &[u8], index: usize) -> anyhow::Result<Address> {
    let word = word(data, index)?;
    Ok(Address::from_slice(&word[12..]))
}

fn decode_u256(data: &[u8], index: usize) -> anyhow::Result<U256> {
    Ok(U256::from_be_slice(&word(data, index)?))
}

/// `allPairsLength()` for pair-array factories.
pub async fn pair_count(rpc: &RpcClient, factory: Address, block: u64) -> anyhow::Result<u64> {
    let data = rpc
        .call(
            factory,
            Bytes::from(selector(b"allPairsLength()").to_vec()),
            block,
        )
        .await?;
    let count = decode_u256(&data, 0)?;
    Ok(count.try_into().unwrap_or(u64::MAX))
}

/// `allPairs(uint256)` for pair-array factories.
pub async fn pair_at(
    rpc: &RpcClient,
    factory: Address,
    index: u64,
    block: u64,
) -> anyhow::Result<Address> {
    let mut call_data = selector(b"allPairs(uint256)").to_vec();
    call_data.extend_from_slice(&U256::from(index).to_be_bytes::<32>());
    let data = rpc.call(factory, Bytes::from(call_data), block).await?;
    decode_address(&data, 0)
}

/// `allPoolsLength()` for Aerodrome/Velodrome V2 pool-array factories.
pub async fn pool_count(rpc: &RpcClient, factory: Address, block: u64) -> anyhow::Result<u64> {
    let data = rpc
        .call(
            factory,
            Bytes::from(selector(b"allPoolsLength()").to_vec()),
            block,
        )
        .await?;
    let count = decode_u256(&data, 0)?;
    Ok(count.try_into().unwrap_or(u64::MAX))
}

/// `allPools(uint256)` for Aerodrome/Velodrome V2 pool-array factories.
pub async fn pool_at(
    rpc: &RpcClient,
    factory: Address,
    index: u64,
    block: u64,
) -> anyhow::Result<Address> {
    let mut call_data = selector(b"allPools(uint256)").to_vec();
    call_data.extend_from_slice(&U256::from(index).to_be_bytes::<32>());
    let data = rpc.call(factory, Bytes::from(call_data), block).await?;
    decode_address(&data, 0)
}

/// `pool_count()` for registry-list factories (Curve NG).
pub async fn registry_count(rpc: &RpcClient, factory: Address, block: u64) -> anyhow::Result<u64> {
    let data = rpc
        .call(
            factory,
            Bytes::from(selector(b"pool_count()").to_vec()),
            block,
        )
        .await?;
    let count = decode_u256(&data, 0)?;
    Ok(count.try_into().unwrap_or(u64::MAX))
}

/// `pool_list(uint256)` for registry-list factories (Curve NG).
pub async fn registry_at(
    rpc: &RpcClient,
    factory: Address,
    index: u64,
    block: u64,
) -> anyhow::Result<Address> {
    let mut call_data = selector(b"pool_list(uint256)").to_vec();
    call_data.extend_from_slice(&U256::from(index).to_be_bytes::<32>());
    let data = rpc.call(factory, Bytes::from(call_data), block).await?;
    decode_address(&data, 0)
}

/// Enumerate pair-array factories with a hard budget. Returns fewer than
/// `pair_count` when `max_pairs` is smaller; callers must mark such windows
/// `bounded`, never `exhaustive`.
pub async fn enumerate_pair_array(
    rpc: &RpcClient,
    factory: Address,
    block: u64,
    max_pairs: usize,
) -> anyhow::Result<(Vec<Address>, bool)> {
    let declared = pair_count(rpc, factory, block).await?;
    let declared_usize = usize::try_from(declared).unwrap_or(usize::MAX);
    let budgeted = declared_usize.min(max_pairs);
    let truncated = budgeted < declared_usize;
    let mut pairs = Vec::with_capacity(budgeted);
    for index in 0..budgeted {
        pairs.push(pair_at(rpc, factory, index as u64, block).await?);
    }
    Ok((pairs, truncated))
}

/// Enumerate Aerodrome/Velodrome V2 pool-array factories with the same hard
/// budget semantics as pair arrays.
pub async fn enumerate_pool_array(
    rpc: &RpcClient,
    factory: Address,
    block: u64,
    max_pools: usize,
) -> anyhow::Result<(Vec<Address>, bool)> {
    let declared = pool_count(rpc, factory, block).await?;
    let declared_usize = usize::try_from(declared).unwrap_or(usize::MAX);
    let budgeted = declared_usize.min(max_pools);
    let truncated = budgeted < declared_usize;
    let mut pools = Vec::with_capacity(budgeted);
    for index in 0..budgeted {
        pools.push(pool_at(rpc, factory, index as u64, block).await?);
    }
    Ok((pools, truncated))
}

/// Enumerate registry-list factories (`pool_count()` + `pool_list(uint256)`)
/// with the same hard budget semantics as pair arrays.
pub async fn enumerate_registry_list(
    rpc: &RpcClient,
    factory: Address,
    block: u64,
    max_pools: usize,
) -> anyhow::Result<(Vec<Address>, bool)> {
    let declared = registry_count(rpc, factory, block).await?;
    let declared_usize = usize::try_from(declared).unwrap_or(usize::MAX);
    let budgeted = declared_usize.min(max_pools);
    let truncated = budgeted < declared_usize;
    let mut pools = Vec::with_capacity(budgeted);
    for index in 0..budgeted {
        pools.push(registry_at(rpc, factory, index as u64, block).await?);
    }
    Ok((pools, truncated))
}

/// `getPool(address,address,uint24)` for deterministic CL factories.
pub async fn lookup_cl_pool(
    rpc: &RpcClient,
    factory: Address,
    token0: Address,
    token1: Address,
    fee: u32,
    block: u64,
) -> anyhow::Result<Option<Address>> {
    let mut call_data = selector(b"getPool(address,address,uint24)").to_vec();
    let mut token0_word = [0u8; 32];
    token0_word[12..].copy_from_slice(token0.as_slice());
    let mut token1_word = [0u8; 32];
    token1_word[12..].copy_from_slice(token1.as_slice());
    let mut fee_word = [0u8; 32];
    fee_word[28..].copy_from_slice(&fee.to_be_bytes());
    call_data.extend_from_slice(&token0_word);
    call_data.extend_from_slice(&token1_word);
    call_data.extend_from_slice(&fee_word);

    let data = rpc.call(factory, Bytes::from(call_data), block).await?;
    let address = decode_address(&data, 0)?;
    Ok((!address.is_zero()).then_some(address))
}

/// Hard budget applied by production factory enumeration. A truncated window
/// is `bounded` and can never advance an exhaustive cursor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EnumerationBudget {
    pub max_pairs_per_factory: usize,
}

/// One configured factory plus its explicitly declared support row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FactoryEnumerationCall {
    pub factory: Address,
    pub protocol: &'static str,
    pub support: FactoryEnumerationSupport,
}

fn dex_type_for(protocol: &str) -> DexType {
    match protocol {
        "uniswap_v2" => DexType::UniswapV2,
        "solidly" => DexType::Solidly,
        "camelot_v2" => DexType::Camelot,
        "uniswap_v3" => DexType::UniswapV3,
        "curve_ng" => DexType::Curve,
        _ => DexType::Unknown,
    }
}

/// Map resolved factory lists to only the protocols that have a usable
/// exhaustive on-chain enumeration method (pair array, pool array, or registry
/// list). Lookup-only and unsupported families are deliberately absent instead
/// of producing an empty success that could be mistaken for coverage.
pub fn enumeration_calls(factories: &ResolvedFactories) -> Vec<FactoryEnumerationCall> {
    let mut calls = Vec::new();
    let mut push = |protocol: &'static str, addresses: &[Address]| {
        let support = support_for(protocol);
        if support.exhaustive
            && matches!(
                support.support,
                EnumerationSupport::PairArray
                    | EnumerationSupport::PoolArray
                    | EnumerationSupport::RegistryList
            )
        {
            for &factory in addresses {
                calls.push(FactoryEnumerationCall {
                    factory,
                    protocol,
                    support,
                });
            }
        }
    };
    push("uniswap_v2", &factories.v2_factories);
    push("solidly", &factories.solidly_factories);
    push("camelot_v2", &factories.camelot_factories);
    push("curve_ng", &factories.curve_factories);
    calls
}

/// Enumerate configured pair/pool-array factories into provisional inventory
/// rows. Failures are isolated per factory and preserve successful sibling
/// results. Coverage is exhaustive only when every configured factory completed
/// within its budget; any truncation or provider error downgrades the result.
pub async fn enumerate_factories(
    rpc: &RpcClient,
    calls: &[FactoryEnumerationCall],
    block: u64,
    budget: EnumerationBudget,
) -> SourceResult<DiscoveredPool> {
    let mut result = SourceResult::new("factory_enumeration", super::source::RequestKind::Snapshot);
    let mut truncated = false;
    let mut failures = 0usize;
    let mut requests = 0u64;

    if calls.is_empty() {
        result.add_error(SourceError::new(
            FailureKind::BadSchema,
            "no configured factory supports exhaustive on-chain enumeration",
        ));
        return result.with_coverage(Coverage::Unknown);
    }

    for call in calls {
        let enumerated = match call.support.support {
            EnumerationSupport::PairArray if call.support.exhaustive => {
                enumerate_pair_array(rpc, call.factory, block, budget.max_pairs_per_factory).await
            }
            EnumerationSupport::PoolArray if call.support.exhaustive => {
                enumerate_pool_array(rpc, call.factory, block, budget.max_pairs_per_factory).await
            }
            EnumerationSupport::RegistryList if call.support.exhaustive => {
                enumerate_registry_list(rpc, call.factory, block, budget.max_pairs_per_factory)
                    .await
            }
            _ => {
                result.add_error(SourceError::new(
                    FailureKind::BadSchema,
                    format!(
                        "{} declares {:?}; no exhaustive enumeration is available",
                        call.protocol, call.support.support
                    ),
                ));
                failures += 1;
                continue;
            }
        };
        match enumerated {
            Ok((pools, was_truncated)) => {
                requests += 1 + pools.len() as u64;
                truncated |= was_truncated;
                for pool in pools {
                    result.values.push(
                        DiscoveredPool::new(
                            pool,
                            Address::ZERO,
                            Address::ZERO,
                            0,
                            dex_type_for(call.protocol),
                            0,
                        )
                        .with_factory(Some(call.factory))
                        .with_dex_name(Some(call.protocol.to_string())),
                    );
                }
            }
            Err(error) => {
                let message = format!(
                    "factory enumeration failed for {} at {}: {error:#}",
                    call.protocol, call.factory
                );
                tracing::warn!("{message}");
                result.add_error(SourceError::new(
                    FailureKind::from_message(&message),
                    message,
                ));
                failures += 1;
            }
        }
    }

    result.cost.requests = Some(requests);
    let coverage = if failures > 0 {
        Coverage::ProviderLimited
    } else if truncated {
        Coverage::Bounded
    } else {
        Coverage::Exhaustive
    };
    result.with_coverage(coverage)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_factories_do_not_inherit_enumeration_support() {
        let unknown = support_for("mystery-factory");
        assert_eq!(unknown.support, EnumerationSupport::Unsupported);
        assert!(!unknown.exhaustive);
        assert!(support_for("UNISWAP_V2").exhaustive);
        assert!(!support_for("uniswap_v3").exhaustive);
        let curve = support_for("curve_ng");
        assert_eq!(curve.support, EnumerationSupport::RegistryList);
        assert!(
            curve.exhaustive,
            "implemented registry listing may claim exhaustive snapshot coverage"
        );
        let solidly = support_for("solidly");
        assert_eq!(solidly.support, EnumerationSupport::PoolArray);
        assert!(solidly.exhaustive);
    }

    #[test]
    fn enumeration_calls_include_implemented_pair_array_and_registry_factories() {
        let v2 = Address::repeat_byte(0x11);
        let solidly = Address::repeat_byte(0x22);
        let v3 = Address::repeat_byte(0x33);
        let curve = Address::repeat_byte(0x44);
        let factories = ResolvedFactories {
            v2_factories: vec![v2],
            solidly_factories: vec![solidly],
            v3_factories: vec![v3],
            curve_factories: vec![curve],
            ..ResolvedFactories::default()
        };
        let calls = enumeration_calls(&factories);
        assert_eq!(calls.len(), 3);
        assert!(calls.iter().all(|c| c.support.exhaustive));
        assert!(calls.iter().all(|c| c.factory != v3));
        assert!(calls
            .iter()
            .any(|c| c.factory == curve && c.protocol == "curve_ng"));
        assert_eq!(dex_type_for("camelot_v2"), DexType::Camelot);
    }

    #[tokio::test]
    async fn production_enumeration_budget_downgrades_coverage_without_fabricating_pairs() {
        use serde_json::Value;
        use wiremock::matchers::method;
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(move |request: &wiremock::Request| {
                let call: Value = serde_json::from_slice(&request.body).unwrap();
                let id = call["id"].clone();
                let method = call["method"].as_str().unwrap_or_default();
                let result = if method == "eth_call" {
                    let data = call["params"][0]["data"]
                        .as_str()
                        .or_else(|| call["params"][0]["input"].as_str())
                        .unwrap_or_default();
                    if data.starts_with("0x574f2ba3") {
                        // allPairsLength() == 3
                        serde_json::json!(format!("0x{:064x}", 3))
                    } else {
                        // allPairs(uint256) -> one deterministic address word.
                        let address = hex::encode(Address::repeat_byte(0x11).as_slice());
                        serde_json::json!(format!("0x{}{}", "0".repeat(24), address))
                    }
                } else if method == "eth_chainId" {
                    serde_json::json!("0xa86a")
                } else {
                    serde_json::json!("0x100")
                };
                ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": result,
                }))
            })
            .mount(&server)
            .await;

        let uri = server.uri();
        let rpc = crate::rpc::RpcClient::from_urls(&[uri.as_str()], 43114).unwrap();
        rpc.with_provider_archive(&[true]).await;
        let calls = vec![FactoryEnumerationCall {
            factory: Address::repeat_byte(0x22),
            protocol: "uniswap_v2",
            support: support_for("uniswap_v2"),
        }];

        let bounded = enumerate_factories(
            &rpc,
            &calls,
            100,
            EnumerationBudget {
                max_pairs_per_factory: 2,
            },
        )
        .await;
        assert_eq!(bounded.coverage, Coverage::Bounded, "{:?}", bounded.errors);
        assert_eq!(bounded.values.len(), 2);
        assert!(bounded.errors.is_empty(), "{:?}", bounded.errors);

        let complete = enumerate_factories(
            &rpc,
            &calls,
            100,
            EnumerationBudget {
                max_pairs_per_factory: 3,
            },
        )
        .await;
        assert_eq!(complete.coverage, Coverage::Exhaustive);
        assert_eq!(complete.values.len(), 3);
        assert!(complete.errors.is_empty());
    }

    #[tokio::test]
    async fn pool_array_enumeration_uses_all_pools_selectors() {
        use serde_json::Value;
        use wiremock::matchers::method;
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(move |request: &wiremock::Request| {
                let call: Value = serde_json::from_slice(&request.body).unwrap();
                let id = call["id"].clone();
                let method = call["method"].as_str().unwrap_or_default();
                let result = if method == "eth_call" {
                    let data = call["params"][0]["data"]
                        .as_str()
                        .or_else(|| call["params"][0]["input"].as_str())
                        .unwrap_or_default();
                    if data.starts_with("0xefde4e64") {
                        // allPoolsLength() == 2
                        serde_json::json!(format!("0x{:064x}", 2))
                    } else {
                        // allPools(uint256) -> 0x11 or 0x22 by index.
                        let index = u64::from_str_radix(
                            data.trim_start_matches("0x").get(8..).unwrap(),
                            16,
                        )
                        .unwrap_or(0);
                        let byte = if index == 0 { 0x11 } else { 0x22 };
                        let address = hex::encode(Address::repeat_byte(byte).as_slice());
                        serde_json::json!(format!("0x{}{}", "0".repeat(24), address))
                    }
                } else if method == "eth_chainId" {
                    serde_json::json!("0x2105")
                } else {
                    serde_json::json!("0x100")
                };
                ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": result,
                }))
            })
            .mount(&server)
            .await;

        let uri = server.uri();
        let rpc = crate::rpc::RpcClient::from_urls(&[uri.as_str()], 8453).unwrap();
        rpc.with_provider_archive(&[true]).await;
        let calls = vec![FactoryEnumerationCall {
            factory: Address::repeat_byte(0x22),
            protocol: "solidly",
            support: support_for("solidly"),
        }];

        let result = enumerate_factories(
            &rpc,
            &calls,
            100,
            EnumerationBudget {
                max_pairs_per_factory: 2,
            },
        )
        .await;
        assert_eq!(result.coverage, Coverage::Exhaustive, "{:?}", result.errors);
        assert_eq!(result.values.len(), 2);
        assert_eq!(result.values[0].address, Address::repeat_byte(0x11));
        assert_eq!(result.values[1].address, Address::repeat_byte(0x22));
        assert!(result.errors.is_empty(), "{:?}", result.errors);
    }

    #[tokio::test]
    async fn registry_list_enumeration_is_budgeted_and_snapshot_complete() {
        use serde_json::Value;
        use wiremock::matchers::method;
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(move |request: &wiremock::Request| {
                let call: Value = serde_json::from_slice(&request.body).unwrap();
                let id = call["id"].clone();
                let method = call["method"].as_str().unwrap_or_default();
                let result = if method == "eth_call" {
                    let data = call["params"][0]["data"]
                        .as_str()
                        .or_else(|| call["params"][0]["input"].as_str())
                        .unwrap_or_default();
                    if data.starts_with("0x956aae3a") {
                        // pool_count() == 2
                        serde_json::json!(format!("0x{:064x}", 2))
                    } else {
                        // pool_list(uint256) -> 0x11 or 0x22 by index.
                        let index = u64::from_str_radix(
                            data.trim_start_matches("0x").get(8..).unwrap(),
                            16,
                        )
                        .unwrap_or(0);
                        let byte = if index == 0 { 0x11 } else { 0x22 };
                        let address = hex::encode(Address::repeat_byte(byte).as_slice());
                        serde_json::json!(format!("0x{}{}", "0".repeat(24), address))
                    }
                } else if method == "eth_chainId" {
                    serde_json::json!("0xa86a")
                } else {
                    serde_json::json!("0x100")
                };
                ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": result,
                }))
            })
            .mount(&server)
            .await;

        let uri = server.uri();
        let rpc = crate::rpc::RpcClient::from_urls(&[uri.as_str()], 43114).unwrap();
        rpc.with_provider_archive(&[true]).await;
        let calls = vec![FactoryEnumerationCall {
            factory: Address::repeat_byte(0x44),
            protocol: "curve_ng",
            support: support_for("curve_ng"),
        }];

        let bounded = enumerate_factories(
            &rpc,
            &calls,
            100,
            EnumerationBudget {
                max_pairs_per_factory: 1,
            },
        )
        .await;
        assert_eq!(bounded.coverage, Coverage::Bounded, "{:?}", bounded.errors);
        assert_eq!(bounded.values.len(), 1);
        assert_eq!(bounded.values[0].dex_type, DexType::Curve);

        let complete = enumerate_factories(
            &rpc,
            &calls,
            100,
            EnumerationBudget {
                max_pairs_per_factory: 2,
            },
        )
        .await;
        assert_eq!(complete.coverage, Coverage::Exhaustive);
        assert_eq!(complete.values.len(), 2);
        assert!(complete.errors.is_empty());
    }

    #[test]
    fn abi_words_decode_addresses_and_counts() {
        let mut data = vec![0u8; 64];
        data[31] = 3;
        data[63] = 0x11;
        assert_eq!(decode_u256(&data, 0).unwrap(), U256::from(3));
        assert_eq!(
            decode_address(&data, 1).unwrap(),
            Address::from_slice(&[0u8; 19].iter().copied().chain([0x11]).collect::<Vec<_>>())
        );
        assert!(word(&data, 2).is_err());
    }
}
