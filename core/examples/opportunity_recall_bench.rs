use std::collections::{BTreeMap, BTreeSet};
use std::fs;

use alloy::primitives::{Address, U256};
use anyhow::{anyhow, Context, Result};
use mev_scout_core::dex_type::DexType;
use mev_scout_core::mev::detectors::{DetectCtx, MultiHopArbDetector, TwoHopArbDetector};
use mev_scout_core::pool::identity::PoolKey;
use mev_scout_core::pool::math::quote_exact_in;
use mev_scout_core::pool::state::{
    PoolInfo, PoolManager, PoolState, ScanScope, UniswapV2PoolState, UniswapV3PoolState,
};
use mev_scout_core::types::GasConfig;
use serde::{Deserialize, Serialize};

#[derive(Debug, Deserialize)]
struct Input {
    chain_id: u64,
    block_number: u64,
    ground_truth_tier: String,
    amount_in: u128,
    #[serde(default)]
    gas_cost_units: BTreeMap<String, u128>,
    pools: Vec<PoolInput>,
}

#[derive(Debug, Deserialize)]
struct PoolInput {
    pool_key: String,
    token0: Address,
    token1: Address,
    kind: String,
    fee_bps: u32,
    #[serde(default)]
    reserve0: u128,
    #[serde(default)]
    reserve1: u128,
    #[serde(default)]
    sqrt_price_x96: Option<U256>,
    #[serde(default)]
    tick: Option<i32>,
    #[serde(default)]
    liquidity: Option<u128>,
    #[serde(default)]
    tick_spacing: Option<u32>,
    #[serde(default)]
    ticks: BTreeMap<i32, i128>,
}

#[derive(Debug, Clone)]
struct Candidate {
    route_key: String,
    net_profit: u128,
    profitable: bool,
}

#[derive(Debug, Deserialize)]
struct DetectorOpportunity {
    pool_keys: Vec<String>,
    #[serde(default)]
    route_tokens: Option<Vec<Address>>,
}

#[derive(Debug, Serialize)]
struct Metrics {
    ground_truth_tier: String,
    attempted_routes: usize,
    quote_success_rate: f64,
    quoted_routes: usize,
    reference_candidates: usize,
    matched: usize,
    missing: usize,
    false_positives: usize,
    candidate_recall: f64,
    profitable_rate: f64,
    /// Sum of detector-quoted net profit at the frozen snapshot. This is a
    /// quote-time estimate, not an execution or fill simulation.
    quoted_net_profit_wei: String,
    /// Always false: this harness does not simulate execution, so it cannot
    /// report a fill/success rate.
    execution_simulated: bool,
}

#[derive(Debug, Serialize)]
struct Report {
    chain_id: u64,
    block_number: u64,
    metrics: Metrics,
    missing_routes: Vec<String>,
    false_positive_routes: Vec<String>,
    caveat: String,
}

fn build_state(chain_id: u64, block: u64, pool: &PoolInput) -> Result<PoolState> {
    let key = pool.pool_key.parse::<PoolKey>()?;
    if key.chain_id() != chain_id {
        return Err(anyhow!("pool key chain mismatch: {}", pool.pool_key));
    }
    let info = PoolInfo {
        address: key.legacy_address(),
        token0: pool.token0,
        token1: pool.token1,
        fee: pool.fee_bps,
        dex_type: match pool.kind.as_str() {
            "v2" => DexType::UniswapV2,
            "v3" => DexType::UniswapV3,
            other => return Err(anyhow!("unsupported reference pool kind: {other}")),
        },
        tick_spacing: pool.tick_spacing,
        creation_block: block,
        ..Default::default()
    };
    match pool.kind.as_str() {
        "v2" => Ok(PoolState::UniswapV2(UniswapV2PoolState {
            info,
            reserve0: pool.reserve0,
            reserve1: pool.reserve1,
        })),
        "v3" => Ok(PoolState::UniswapV3(UniswapV3PoolState {
            info,
            sqrt_price_x96: pool
                .sqrt_price_x96
                .context("v3 pool requires sqrt_price_x96")?,
            tick: pool.tick.context("v3 pool requires tick")?,
            liquidity: pool.liquidity.context("v3 pool requires liquidity")?,
            ticks: pool.ticks.clone(),
            fee_growth_global_0_x128: U256::ZERO,
            fee_growth_global_1_x128: U256::ZERO,
        })),
        _ => unreachable!(),
    }
}

fn route_key(pools: &[String], tokens: &[Address]) -> String {
    let mut pools = pools.to_vec();
    let mut tokens = tokens.to_vec();
    if tokens.len() == pools.len() + 1 && tokens.first() == tokens.last() && !pools.is_empty() {
        let start = pools
            .iter()
            .enumerate()
            .min_by(|(_, left), (_, right)| left.cmp(right))
            .map(|(index, _)| index)
            .unwrap_or(0);
        pools.rotate_left(start);
        let mut rotated = tokens[start..].to_vec();
        rotated.extend_from_slice(&tokens[1..=start]);
        tokens = rotated;
    }
    format!(
        "{}:{}",
        pools.join(">"),
        tokens
            .iter()
            .map(|token| format!("{token:?}"))
            .collect::<Vec<_>>()
            .join(">")
    )
}

fn trades(state: &PoolState, token_in: Address, token_out: Address) -> bool {
    let info = state.info();
    (info.token0 == token_in && info.token1 == token_out)
        || (info.token1 == token_in && info.token0 == token_out)
}

fn enumerate(input: &Input) -> Result<(Vec<Candidate>, usize)> {
    let mut states = Vec::new();
    let mut keys = Vec::new();
    let mut adjacency: BTreeMap<Address, Vec<usize>> = BTreeMap::new();
    let mut seen = BTreeSet::new();
    for pool in &input.pools {
        if !seen.insert(pool.pool_key.clone()) {
            continue;
        }
        let state = build_state(input.chain_id, input.block_number, pool)?;
        let index = states.len();
        adjacency.entry(pool.token0).or_default().push(index);
        adjacency.entry(pool.token1).or_default().push(index);
        keys.push(pool.pool_key.clone());
        states.push(state);
    }

    let mut candidates = BTreeMap::new();
    let mut attempted = 0usize;
    for (start, first_pools) in &adjacency {
        for &first in first_pools {
            let first_state = &states[first];
            let middle = if first_state.info().token0 == *start {
                first_state.info().token1
            } else {
                first_state.info().token0
            };
            let Some(second_pools) = adjacency.get(&middle) else {
                continue;
            };
            for &second in second_pools {
                if first == second
                    || !trades(first_state, *start, middle)
                    || !trades(&states[second], middle, *start)
                {
                    continue;
                }
                attempted += 1;
                let Some(mid_amount) = quote_exact_in(first_state, *start, middle, input.amount_in)
                else {
                    continue;
                };
                let Some(amount_out) = quote_exact_in(&states[second], middle, *start, mid_amount)
                else {
                    continue;
                };
                let gas = input
                    .gas_cost_units
                    .get(&format!("{start:?}"))
                    .copied()
                    .unwrap_or(0);
                let net_profit = amount_out.saturating_sub(input.amount_in.saturating_add(gas));
                let key = route_key(
                    &[keys[first].clone(), keys[second].clone()],
                    &[*start, middle, *start],
                );
                candidates.insert(
                    key.clone(),
                    Candidate {
                        route_key: key,
                        net_profit,
                        profitable: net_profit > 0,
                    },
                );
            }
        }
    }
    Ok((candidates.into_values().collect(), attempted))
}

fn metrics(
    input: &Input,
    candidates: &[Candidate],
    attempted: usize,
    detector: Option<&[DetectorOpportunity]>,
) -> Metrics {
    let reference: BTreeSet<&str> = candidates
        .iter()
        .filter(|candidate| candidate.profitable)
        .map(|candidate| candidate.route_key.as_str())
        .collect();
    let reference_count = reference.len();
    let detected: BTreeSet<String> = detector
        .unwrap_or(&[])
        .iter()
        .filter_map(|opportunity| {
            if opportunity.pool_keys.len() < 2 {
                return None;
            }
            let tokens = opportunity.route_tokens.clone().unwrap_or_default();
            Some(route_key(&opportunity.pool_keys, &tokens))
        })
        .collect();
    let matched = reference
        .iter()
        .filter(|key| detected.contains(**key))
        .count();
    let false_positives = detected
        .iter()
        .filter(|key| !reference.contains(key.as_str()))
        .count();
    let profitable = candidates
        .iter()
        .filter(|candidate| candidate.profitable)
        .count();
    let net_pnl = candidates.iter().fold(U256::ZERO, |sum, candidate| {
        sum + U256::from(candidate.net_profit)
    });
    Metrics {
        ground_truth_tier: input.ground_truth_tier.clone(),
        attempted_routes: attempted,
        quote_success_rate: if attempted == 0 {
            0.0
        } else {
            candidates.len() as f64 / attempted as f64
        },
        quoted_routes: candidates.len(),
        reference_candidates: reference_count,
        matched,
        missing: reference_count - matched,
        false_positives,
        candidate_recall: if reference_count == 0 {
            0.0
        } else {
            matched as f64 / reference_count as f64
        },
        profitable_rate: if candidates.is_empty() {
            0.0
        } else {
            profitable as f64 / candidates.len() as f64
        },
        quoted_net_profit_wei: net_pnl.to_string(),
        execution_simulated: false,
    }
}

fn detector_opportunities(input: &Input) -> Result<Vec<DetectorOpportunity>> {
    let mut manager = PoolManager::new().with_chain_id(input.chain_id);
    for pool in &input.pools {
        manager.add_pool(build_state(input.chain_id, input.block_number, pool)?);
    }
    let scope = ScanScope::Full;
    let ctx = DetectCtx::new(&manager, 0, 0, 0, GasConfig::default(), &scope);
    let mut two_hop = TwoHopArbDetector::new(input.block_number);
    let mut multi_hop = MultiHopArbDetector::new(input.block_number);
    let mut opportunities = two_hop.detect(ctx);
    opportunities.extend(multi_hop.detect(ctx));
    let mut out = Vec::new();
    for opportunity in opportunities {
        let addresses = opportunity
            .path
            .clone()
            .unwrap_or_else(|| vec![opportunity.pool_a, opportunity.pool_b]);
        let pool_keys: Vec<String> = addresses
            .iter()
            .filter_map(|address| manager.pool_key(address))
            .map(|key| key.to_string())
            .collect();
        if pool_keys.len() < 2 {
            continue;
        }
        let route_tokens = opportunity.route_tokens.clone().unwrap_or_else(|| {
            let mut tokens = vec![opportunity.token_in];
            let mut token = opportunity.token_in;
            for address in &addresses {
                let Some(pool) = manager.get(address) else {
                    break;
                };
                token = if pool.info().token0 == token {
                    pool.info().token1
                } else {
                    pool.info().token0
                };
                tokens.push(token);
            }
            tokens
        });
        out.push(DetectorOpportunity {
            pool_keys,
            route_tokens: Some(route_tokens),
        });
    }
    Ok(out)
}

fn parse_args() -> Result<(
    std::path::PathBuf,
    Option<std::path::PathBuf>,
    Option<std::path::PathBuf>,
    bool,
)> {
    let mut input = None;
    let mut detector = None;
    let mut out = None;
    let mut run_detector = false;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--input" => {
                input = Some(std::path::PathBuf::from(
                    args.next().context("--input needs a path")?,
                ))
            }
            "--detector" => {
                detector = Some(std::path::PathBuf::from(
                    args.next().context("--detector needs a path")?,
                ))
            }
            "--run-detector" => run_detector = true,
            "--out" => {
                out = Some(std::path::PathBuf::from(
                    args.next().context("--out needs a path")?,
                ))
            }
            "--help" | "-h" => {
                println!("Usage: opportunity_recall_bench --input <json> [--detector <json>] [--run-detector] [--out <json>]");
                std::process::exit(0);
            }
            other => return Err(anyhow!("unknown argument: {other}")),
        }
    }
    Ok((
        input.context("--input is required")?,
        detector,
        out,
        run_detector,
    ))
}

fn run() -> Result<()> {
    let (input_path, detector_path, out_path, run_detector) = parse_args()?;
    let input: Input = serde_json::from_slice(&fs::read(&input_path)?)
        .with_context(|| format!("parse {}", input_path.display()))?;
    anyhow::ensure!(
        !run_detector || detector_path.is_none(),
        "--run-detector cannot be combined with --detector"
    );
    let detector = if run_detector {
        Some(detector_opportunities(&input)?)
    } else {
        detector_path
            .as_ref()
            .map(|path| {
                serde_json::from_slice(&fs::read(path)?)
                    .with_context(|| format!("parse {}", path.display()))
            })
            .transpose()?
    };
    let (candidates, attempted) = enumerate(&input)?;
    let result = metrics(&input, &candidates, attempted, detector.as_deref());
    let reference: BTreeSet<&str> = candidates
        .iter()
        .filter(|candidate| candidate.profitable)
        .map(|candidate| candidate.route_key.as_str())
        .collect();
    let detected: BTreeSet<String> = detector
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .filter_map(|opportunity| {
            if opportunity.pool_keys.len() < 2 {
                return None;
            }
            let tokens = opportunity.route_tokens.clone().unwrap_or_default();
            Some(route_key(&opportunity.pool_keys, &tokens))
        })
        .collect();
    let report = Report {
        chain_id: input.chain_id,
        block_number: input.block_number,
        metrics: result,
        missing_routes: reference
            .iter()
            .filter(|key| !detected.contains(**key))
            .map(|key| key.to_string())
            .collect(),
        false_positive_routes: detected
            .iter()
            .filter(|key| !reference.contains(key.as_str()))
            .cloned()
            .collect(),
        caveat: "Reference is an independent brute-force V2/V3 quote enumerator over the supplied frozen snapshot; it is not landed-opportunity recall, and quoted profit is not an execution/fill simulation.".to_string(),
    };
    let json = serde_json::to_string_pretty(&report)?;
    if let Some(out) = out_path {
        fs::write(out, format!("{json}\n"))?;
    } else {
        println!("{json}");
    }
    Ok(())
}

fn main() -> Result<()> {
    run()
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloy::primitives::address;

    fn pool(key: &str, token0: Address, token1: Address) -> PoolInput {
        PoolInput {
            pool_key: key.to_string(),
            token0,
            token1,
            kind: "v2".to_string(),
            fee_bps: 30,
            reserve0: 1_000_000,
            reserve1: 1_000_000,
            sqrt_price_x96: None,
            tick: None,
            liquidity: None,
            tick_spacing: None,
            ticks: BTreeMap::new(),
        }
    }

    #[test]
    fn route_key_normalizes_cycle_rotation() {
        let a = address!("7777777777777777777777777777777777777777");
        let b = address!("8888888888888888888888888888888888888888");
        let left = route_key(&["b".to_string(), "a".to_string()], &[b, a, b]);
        let right = route_key(&["a".to_string(), "b".to_string()], &[a, b, a]);
        assert_eq!(left, right);
    }

    #[test]
    fn brute_force_reference_is_independent_of_detector_output() {
        let a = address!("1111111111111111111111111111111111111111");
        let b = address!("2222222222222222222222222222222222222222");
        let input = Input {
            chain_id: 43114,
            block_number: 500,
            ground_truth_tier: "A".to_string(),
            amount_in: 1_000,
            gas_cost_units: BTreeMap::new(),
            pools: vec![
                pool(
                    "43114:evm_pool_address:0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                    a,
                    b,
                ),
                pool(
                    "43114:evm_pool_address:0xbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
                    a,
                    b,
                ),
            ],
        };
        let (candidates, attempted) = enumerate(&input).unwrap();
        assert!(attempted > 0);
        assert_eq!(candidates.len(), 2);
        let result = metrics(&input, &candidates, attempted, None);
        assert_eq!(result.quoted_routes, 2);
        assert_eq!(result.reference_candidates, 0);
        assert_eq!(result.candidate_recall, 0.0);
        assert_eq!(result.missing, 0);
    }
}
