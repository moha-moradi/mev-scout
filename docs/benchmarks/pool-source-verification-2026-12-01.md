# Pool source verification — 2026-12-01

> Re-probed on 2026-12-03: see `pool-source-verification-2026-12-03.md`. The
> 14 Curve endpoints stayed at 81 pools; the 48 PancakeSwap endpoints returned
> 559 first-page rows (up from 553), and Curve NG stayed 55/55.

Update to `pool-source-verification-2026-11-29.md`. Same method: official
endpoints probed keyless at no more than 2.5 requests/second; an endpoint is
**verified** only when the live response succeeded and exposed canonical pool
identity. Machine-readable evidence: `bench/reference/source-matrix-2026-12-01.json`.

## Result summary

- **48 verified PancakeSwap explorer endpoints** across eight chains and six
  protocols — one new provider upgraded from the 2026-11-29 unverified list
- **14 verified Curve registry endpoints** carried over from 2026-11-29
- **6 providers remain not usable as keyless Tier A/B sources**, with sharper
  reasons than before: Uniswap and QuickSwap (API key required), Balancer
  (official API unreachable from this network), LFJ (endpoint reachable,
  `x-lfj-api-key` required), Aerodrome and Velodrome (on-chain by design; no
  hosted public API)

## Verified PancakeSwap explorer subsets

Endpoint pattern: `https://explorer.pancakeswap.com/api/cached/pools/list?protocols={protocol}&chains={chain}&limit=100`.
The server caps one page at 50 rows; pagination is cursor-based
(`startCursor`/`endCursor`/`hasNextPage`). Responses carry `id`, `chainId`,
`protocol`, `feeTier`, `token0`/`token1`, `tvlUSD`, and for Infinity CL pools a
`hookAddress`. The response has no freshness timestamp — it is a cached
explorer snapshot, so the tier is **B: official ranked subset ordered by TVL**.

Canonical identity normalization (recorded per pool in
`bench/reference/pancakeswap-{chain}-{protocol}-2026-12-01.json`):

- `v2`, `v3`, `stable`, `infinityStable` → `id` is a 20-byte pool address →
  `evm_pool_address:0x<address>`
- `infinityBin`, `infinityCl` → `id` is the 32-byte Infinity PoolId →
  `evm_singleton_pool:0x<last 20 bytes>:0x<full PoolId>`

Live counts observed 2026-12-01 (rows per first page, chains sharing the
Pancake deployment set: bsc, ethereum, base, arbitrum, zksync, opbnb, linea,
monad; avalanche is not a Pancake chain):

| Chain | v2 | v3 | stable | infinityBin | infinityCl | infinityStable |
|---|---:|---:|---:|---:|---:|---:|
| BSC | 50 | 50 | 11 | 50 | 50 | 50 |
| Ethereum | 6 | 27 | 0 | 0 | 0 | 0 |
| Base | 3 | 50 | 0 | 50 | 50 | 0 |
| Arbitrum | 7 | 42 | 1 | 0 | 0 | 0 |
| zkSync | 0 | 16 | 0 | 0 | 0 | 0 |
| opBNB | 0 | 3 | 0 | 0 | 0 | 0 |
| Linea | 0 | 10 | 0 | 0 | 0 | 0 |
| Monad | 0 | 27 | 0 | 0 | 0 | 0 |

Zero-row responses are successful empty subsets, not evidence that no pools of
that kind exist. All 48 fetches are recorded in
`bench/reference/pancakeswap-fetch-summary-2026-12-01.json`; the raw collector
is `bench/reference/fetch_pancakeswap_2026_12_01.py`.

## Status updates for the remaining providers

| Provider | Probe on 2026-12-01 | Result | Consequence |
|---|---|---|---|
| Uniswap | `interface.gateway.uniswap.org/v1/graphql` with `Origin: https://app.uniswap.org` | HTTP 403 `Missing Authentication Token`; the ExploreStats connect endpoint also 403 (and 500 without an auth message body). Official trade API requires `x-api-key`. | Still unverified: no keyless endpoint with canonical pool identity |
| Balancer | `api-v3.balancer.fi/graphql` (official keyless GraphQL per docs) | POST timed out twice from this network (0 bytes in 20 s and 40 s); legacy hosts `api.balancer.fi`/`data.balancer.fi` no longer resolve | Still unverified from this network; official API exists and is keyless — retest from a different egress |
| LFJ | `api.lfj.dev/v1/pools/avalanche` keyless | HTTP 401 without key; full API contract documented at `developers.lfj.gg` (`x-lfj-api-key` header) | Upgrade: endpoint verified reachable and documented, but key-gated; officially documented on-chain alternative is the POE Factory registry (same factory address on every chain, enumerable over RPC) |
| Aerodrome | docs pages, indexer repo | No hosted public API; protocol is on-chain by design — official sugar helper contracts (`velodrome-finance/sugar`) enumerate pools over RPC, and the official indexer is self-hosted Hasura GraphQL without a published URL | On-chain sugar contracts are the integration path, verifiable via RPC evidence, not via HTTP probing |
| Velodrome | same codebase as Aerodrome | Same result | Same consequence |
| QuickSwap | `docs.quickswap.exchange` subgraph queries | The Graph Foundation gateway requires an API key; legacy hosted endpoints are retired | Still unverified without a key |

## Consequence for the acquisition plan

The "no non-Curve provider is claimed as a working Tier A/B source in this
checkout" statement is superseded: **PancakeSwap is now a verified Tier B
source** whose normalized references feed `pool_reference_bench` exactly like
the Curve files. For Uniswap, Balancer, LFJ, QuickSwap an access key or a
reachable egress is the only missing piece — their official APIs are
documented and identified. Aerodrome/Velodrome need on-chain (RPC) acquisition
evidence instead of HTTP probing.
