# Pool source verification — 2026-12-03 re-probe

Keyless re-probe of the previously verified Curve and PancakeSwap references,
plus a registry-continuity check for the Avalanche Curve NG factory. Method is
the same as `pool-source-verification-2026-12-01.md`: official HTTP endpoints
were called without credentials at no more than 2.5 requests/second; a source
is **verified** only when the live response succeeded and exposed canonical
pool identity. Observed at `2026-12-03T09:59:34Z`.

Machine-readable evidence:

- `bench/reference/source-matrix-2026-12-03.json` — 68 source rows: 62 verified
  (14 Curve + 48 PancakeSwap) and the same 6 unverified/key-gated providers.
- `bench/reference/curve-fetch-summary-2026-12-03.json`
- `bench/reference/pancakeswap-fetch-summary-2026-12-03.json`
- `bench/reference/curve-avalanche-ng-reprobe-2026-12-03.json`
- `bench/reference/curve-ng-enumeration-coverage-2026-12-03.json`

## Result

| Source | Verified | Pools / rows | Change since 2026-12-01 |
|---|---:|---:|---|
| Curve registry endpoints | 14/14 | 81 | unchanged |
| PancakeSwap explorer endpoints | 48/48 | 559 | 553 → 559 (+6 net) |
| Curve NG Avalanche factory | 1/1 | 55 | unchanged (55/55 matched) |

All 14 Curve endpoints returned HTTP 200 with the same counts as the previous
run. The PancakeSwap explorer still returns HTTP 200 for all 48
chain×protocol combinations; zero-row responses remain successful empty
subsets, not evidence that no pools exist.

## PancakeSwap first-page counts

The server still caps one page at 50 rows and pagination remains cursor-based
(`startCursor`/`endCursor`/`hasNextPage`). These are **Tier B ranked subsets**,
not complete chain inventories. Values in parentheses are the 2026-12-01 counts
where they changed.

| Chain | v2 | v3 | stable | infinityBin | infinityCl | infinityStable |
|---|---:|---:|---:|---:|---:|---:|
| BSC | 50 | 50 | 9 (11) | 50 | 50 | 50 |
| Ethereum | 5 (6) | 33 (27) | 0 | 0 | 0 | 0 |
| Base | 4 (3) | 50 | 0 | 50 | 50 | 0 |
| Arbitrum | 6 (7) | 41 (42) | 0 (1) | 0 | 0 | 0 |
| zkSync | 1 (0) | 14 (16) | 0 | 0 | 0 | 0 |
| opBNB | 0 | 3 | 0 | 0 | 0 | 0 |
| Linea | 0 | 12 (10) | 0 | 0 | 0 | 0 |
| Monad | 0 | 31 (27) | 0 | 0 | 0 | 0 |

The 559 total is the sum of first-page rows across all 48 responses. Because
the explorer is TVL-ranked, rows can move in and out of the first page even
when the underlying deployment grows; do not read a lower count as pools being
removed from the chain.

## Curve NG registry continuity

The 2026-12-02 reference was frozen at head `101993299` with `pool_count() =
55`. The 2026-12-03 check reads the same factory at head `102074877`:

| Metric | Value |
|---|---:|
| Previous head | 101,993,299 |
| Re-probe head | 102,074,877 |
| `pool_count()` at both heads | 55 |
| Matched addresses | 55 |
| Missing | 0 |
| Additional | 0 |
| Address-set recall | 1.0 |

`curve_ng_enumeration_bench` then ran the production enumeration adapter
against the new reference: scanner `exhaustive`, 55/55 matched, 0 scanner
errors, recall 1.0. This is a **registry-continuity** check: it does not rescan
`PlainPoolDeployed` / `MetaPoolDeployed` creation logs or re-run the `coins()`
order verification. The 2026-12-02 artifact remains the creation-log/coins()-
verified snapshot; see `docs/benchmarks/pool-coverage-curve-ng-2026-12-02.md`.

## Provider status after the re-probe

The six non-verified providers are unchanged: Uniswap and QuickSwap require an
API key, Balancer's official endpoint is unreachable from this egress, LFJ is
reachable but requires `x-lfj-api-key`, and Aerodrome/Velodrome are on-chain by
design (sugar contracts, no hosted public API). Re-probing Curve and
PancakeSwap does not change those access constraints.

## Aerodrome / Velodrome sugar addendum (2026-12-03)

The on-chain sugar path is now **collected**, not just documented:
`bench/reference/sugar-onchain-evidence-2026-12-03.json` records Base/Aerodrome
`sugar.count() = 41,958` and Optimism/Velodrome `sugar.count() = 1,565`, with
decoded `all(3,0,0)` pool samples and per-factory `allPoolsLength()` values. On
Base the registry factory sum (30,062 + 3,703 + 2,318 + 5,875) equals the sugar
count exactly; on Optimism the −226 delta is recorded as an unresolved
launcher/root-placeholder difference. The probe also found that the scanner's
`solidly_factories` entries pointed at addresses with **no code**, and corrected
them to `0x420DD381…` (Aerodrome) and `0xF1046053…` (Velodrome). Enumeration ABI
(`allPoolsLength` vs `allPairsLength`) and creation-event ABI remain code
follow-ups, so these venues are **verified-enumerable but not scanner-ingested**.
Full detail: `docs/benchmarks/sugar-onchain-evidence-2026-12-03.md`.

## Caveats

- These are official explorer/registry subsets, not independent full-universe
  inventories.
- The PancakeSwap API exposes no freshness timestamp; the response is a cached
  explorer snapshot.
- The Curve NG re-probe has no independent event-recall ground truth and does
  not repeat creation-log verification.
- The new 2026-12-03 reference files preserve the 2026-11-29/2026-12-01 files
  for provenance; do not treat the two dates as independent sources.
