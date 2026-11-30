# Pool source verification — 2026-11-29

## Method

Official documentation and public API endpoints were probed on 2026-11-29 at no more than 2.5 requests/second. No API keys were used. An endpoint is marked **verified** only when the live response succeeded and exposed canonical pool identity. Blocked, timed-out, key-required, or undocumented endpoints remain **unverified**.

Machine-readable evidence: `bench/reference/source-matrix-2026-11-29.json`.

## Result summary

- **21 source/chain/registry entries recorded**
- **14 verified Curve registry endpoints** across seven chains and two registry labels
- **7 unverified provider entries**: Uniswap, Balancer, PancakeSwap, Aerodrome, Velodrome, LFJ and QuickSwap
- No non-Curve provider is claimed as a working Tier A/B source in this checkout

## Verified Curve registry subsets

| Chain | Chain ID | `main` pools | `crypto` pools | Identity | Freshness |
|---|---:|---:|---:|---|---|
| Ethereum | 1 | 49 | 8 | pool `address` | `generatedTimeMs` |
| BSC | 56 | 0 | 0 | pool `address` | `generatedTimeMs` |
| Polygon | 137 | 2 | 4 | pool `address` | `generatedTimeMs` |
| Avalanche | 43114 | 5 | 2 | pool `address` | `generatedTimeMs` |
| Arbitrum | 42161 | 5 | 2 | pool `address` | `generatedTimeMs` |
| Base | 8453 | 0 | 0 | pool `address` | `generatedTimeMs` |
| Optimism | 10 | 4 | 0 | pool `address` | `generatedTimeMs` |

Endpoint pattern: `https://api.curve.finance/api/getPools/{chain}/{registry}`.

Each successful response is a single registry snapshot; no pagination was observed. These are **Tier B official registry subsets**, not proof of all Curve deployments. Zero-row BSC/Base responses are successful empty subsets, not evidence that no Curve pools exist.

Normalized reference files are stored as `bench/reference/curve-{chain}-{registry}-2026-11-29.json` and can be passed directly to `pool_reference_bench`.

## Unverified providers

| Provider | Official URL probed | Observed result | Consequence |
|---|---|---|---|
| Uniswap | `https://developers.uniswap.org/docs/ecosystem/subgraphs/overview` | HTTP 403 | No endpoint or query contract verified |
| Balancer | `https://docs.balancer.fi/data-and-analytics/data-and-analytics/subgraph.html` | connection timeout | No endpoint or query contract verified |
| PancakeSwap | `https://developer.pancake.xyz/contracts/infinity/overview` | HTTP 403 after redirect | Infinity identity/endpoint remains unverified |
| Aerodrome | `https://aerodrome.finance/docs` | HTTP 403 | No endpoint verified |
| Velodrome | `https://velodrome.finance/docs` | HTTP 403 | No endpoint verified |
| LFJ | `https://docs.lfj.gg/` | HTTP 403 | No endpoint verified |
| QuickSwap | The Graph Explorer listing | query access not probed with credentials | Tier remains unknown |

The config-only official/subgraph adapter remains the integration point for these providers once an endpoint, schema, access policy and freshness contract are verified.

## Sources

- [Curve integration docs](https://docs.curve.finance/developer/integration/overview)
- [Curve Ethereum main registry](https://api.curve.finance/api/getPools/ethereum/main)
- [Curve Avalanche main registry](https://api.curve.finance/api/getPools/avalanche/main)
- [Uniswap subgraph overview](https://developers.uniswap.org/docs/ecosystem/subgraphs/overview)
- [Balancer subgraph docs](https://docs.balancer.fi/data-and-analytics/data-and-analytics/subgraph.html)
- [PancakeSwap Infinity docs](https://developer.pancake.xyz/contracts/infinity/overview)
- [Aerodrome docs](https://aerodrome.finance/docs)
- [Velodrome docs](https://velodrome.finance/docs)
- [LFJ docs](https://docs.lfj.gg/)
