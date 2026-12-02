# Pool coverage — Avalanche W1 (Benchmark A)

- **Date:** 2026-12-02
- **Status:** measured, scope-limited; not a scanner-quality verdict
- **Harness:** `core/examples/pool_reference_bench.rs`
- **Inventory:** `bench/acquisition/w1-publicnode.sqlite` (gitignored)
- **Raw artifact:** `bench/reference/avalanche-w1-coverage-2026-12-02.json`
- **References:** `bench/reference/curve-avalanche-main-2026-11-29.json` (5 pools), `bench/reference/curve-avalanche-crypto-2026-11-29.json` (2 pools) — both Tier B, `official_registry_subset`

## Scope and provenance

W1 is one explicit frozen window, not a full-chain snapshot:

- Range `101879763..101880762` (1,000 blocks), canonical head
  `0x4ec7084a830d788e3d246822d1d17158fef8e2274173fa5ffc78adcda44e4d3c`.
- One `scan_window` in state `complete` with coverage `exhaustive`, one attempt,
  cursor `101880762`; source `receipts`; run
  `discover-43114-receipts-1796112191929062700`; elapsed 1,487 s.
- Config: PublicNode, 0.5 RPS, `receipt_batch_blocks = 2`, Stage 4 validation
  disabled (`validate_onchain = false`).
- Database: 75 `pool_identity` rows (all chain `43114`, all canonical), 75
  `pool_status`, 150 `pool_observation`, 0 `pool_capability`, 0
  `live_admission`; `PRAGMA integrity_check` = `ok`, `foreign_key_check` empty,
  `wal_checkpoint(TRUNCATE)` returned `(0, 0, 0)`.

### Important limitation: activity window, not a universe

The one-shot receipts scan absorbs both DEX activity logs and factory-creation
logs. In this window **no configured factory emitted `PairCreated` or
`PoolCreated`**:

- a creation-topic `eth_getLogs` check over the whole range (split into
  ≤10-address chunks) returned 0 logs, and
- the creation-only CA-8 backend harness decoded 0 pools over the same range
  (see `docs/benchmarks/discovery-backends-avalanche-2026-12-02.md`).

The 75 rows are therefore pools observed through **activity** in the window.
The persisted `creation_block` is the first block the scan saw them, not the
deployment block. W1 must not be read as "all Avalanche pools that existed at
block 101880762".

## Result

| Reference | Tier | Reference pools | Matched | Missing | Additional | Pool recall | TVL-weighted | Quoteable | Simulation-ready | Execution-ready |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| Curve main | B | 5 | 0 | 5 | 75 | 0.0 | 0.0 | 0.0 | 0.0 | 0.0 |
| Curve crypto | B | 2 | 0 | 2 | 75 | 0.0 | 0.0 | 0.0 | 0.0 | 0.0 |
| **Total** | B | **7** | **0** | **7** | **75** | **0.0** | **0.0** | **0.0** | **0.0** | **0.0** |

Pairwise Jaccard between the two Curve references is 0.0 (disjoint sets).
The "Additional" column counts every W1 pool once per reference and is not a
quality signal.

### Reference re-check (2026-12-02)

Both Curve Avalanche endpoints were re-probed live on 2026-12-02:

- `main`: HTTP 200, `generatedTimeMs` `2026-12-02T06:37:55Z`, 5 pools; the
  canonical address set is **identical** to the 2026-11-29 reference
  (0 missing, 0 new).
- `crypto`: HTTP 200, `generatedTimeMs` `2026-12-02T06:33:43Z`, 2 pools; also
  identical (0 missing, 0 new).

The 0/7 result is therefore not caused by stale or deleted reference pools.
The references remain Tier B `official_registry_subset` snapshots, not a
complete Avalanche universe.

## Interpretation

- **0/7 recall is expected in this scope.** Both Curve references describe
  pools that already existed before the 1,000-block window. A recent-window
  activity scan cannot recover pre-existing pools, so this result does **not**
  show that the scanner would miss Curve pools during a full-history scan.
- **The 75 "additional" pools are recent activity, not proven coverage.** They
  are Uniswap V2/V3 and other Avalanche venues seen trading in the window;
  most were likely deployed earlier. Counting them as coverage would overclaim.
- **Quoteable / simulation-ready / execution-ready are all 0 because Stage 4
  validation was disabled** for the acquisition run. These ratios are not
  evidence about pool quality in this artifact.
- **What the run does prove:** the pipeline works end to end — a populated
  Master Inventory, canonical identity, reference diff, and a machine-readable
  coverage artifact.

A meaningful Benchmark A needs one of:

1. a frozen **full-universe** inventory (Tier A) at a known block, or
2. references restricted to pools **created inside** the scanned window, or
3. the separately approved historical backfill that gives the inventory
   history before the reference snapshot.

A window-scoped follow-up using option 2 is recorded in
`docs/benchmarks/pool-coverage-avalanche-creation-windows-2026-12-02.md`
(LFJ/Sushi/Pangolin creation windows; 6/6 recall, still not full-universe).

## Reproduction

```powershell
target\debug\examples\pool_reference_bench.exe `
  --reference bench\reference\curve-avalanche-main-2026-11-29.json `
  --reference bench\reference\curve-avalanche-crypto-2026-11-29.json `
  --db bench\acquisition\w1-publicnode.sqlite `
  --chain-id 43114 `
  --out bench\reference\avalanche-w1-coverage-2026-12-02.json
```

## Appendix: cross-chain note — BSC bootstrap is not an inventory

The BSC remote bootstrap (`bench/acquisition/bsc-bootstrap-2026-12-01.sqlite`)
returned only 6 provisional pools with
`provider_limited, cursor_advanced=false`. Diffing it against the eight BSC
reference files (261 pools: Curve main/crypto, PancakeSwap v2/v3/stable/
Infinity Bin/CL/Stable) produced **0 matched, 261 missing, 6 additional**
(`bench/reference/bsc-bootstrap-coverage-2026-12-02.json`).

That 0/261 is an inventory limitation, not a PancakeSwap discovery result. BSC
needs a real frozen inventory before coverage can be measured. Avalanche has no
PancakeSwap references (PancakeSwap is not deployed there), so no PancakeSwap
coverage claim is possible for W1 either.

## Caveats

- Reference scope is two Curve registry subsets only; Avalanche has no other
  verified Tier A/B reference in `bench/reference/source-matrix-2026-12-01.json`.
- W1 is a 1,000-block activity window with Stage 4 disabled.
- The SQLite database is gitignored; only the JSON artifact is committed.
- Do not commit the adjacent `.sqlite-wal` / `.sqlite-shm` files.
