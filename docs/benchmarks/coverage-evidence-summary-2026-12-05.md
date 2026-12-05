# Coverage evidence summary (scope-limited) — 2026-12-05

This note packages **already-recorded** evidence into one explicit Benchmark-A-style view. It is **not** a full-universe Tier A coverage claim and it is **not** a replacement for the missing frozen full-inventory reference runs described in `docs/POOL_DISCOVERY_REDESIGN_PLAN.md`.

## What this is

- A consolidation of existing artifacts/reports produced on 2026-12-01..2026-12-05.
- Scope labels are per row; a `1.0` recall value applies only to the named reference/scope.
- No new RPC discovery/backfill was run to produce this summary.

## Consolidated coverage evidence

| Evidence | Chain / scope | Reference tier / completeness | Result | What it proves | What it does NOT prove |
|---|---|---|---:|---|---|
| Curve NG registry snapshot (`bench/reference/curve-avalanche-ng-factory-2026-12-02.json`, `bench/reference/curve-ng-enumeration-coverage-2026-12-03.json`, `docs/benchmarks/pool-coverage-curve-ng-2026-12-02.md`) | Avalanche, Curve NG factory `0x1764ee18...4585`, frozen head `101993299` (re-probe continuity at `102074877`) | Tier A / canonical registry list snapshot (`pool_count`+`pool_list`) | 55/55 matched, recall 1.0 | Scanner/enumeration matches the factory registry snapshot for that factory. | Not full-universe Avalanche coverage; not event-recall; `lookup_cl_pool` still out of scope. |
| Avalanche creation windows, base + expanded (`docs/benchmarks/pool-coverage-avalanche-creation-windows-2026-12-02.md`, `docs/benchmarks/pool-coverage-avalanche-creation-windows-expanded-2026-12-03.md`, `docs/benchmarks/missed-events-avalanche-creation-windows-2026-12-03.md`) | Avalanche, 7 selected V2 creation windows (LFJ V1, SushiSwap V2, Pangolin V2) | Tier A / canonical factory creation-event windows (window-scoped) | 27/27 events matched by address and `created_block`, pool recall 1.0 | Receipt/log pipeline recovered every independently derived `PairCreated` event in those windows. | Window-scoped, V2-only, density-selected (not random), not full-universe, not continuous/reorg recovery evidence. |
| Avalanche W1 activity window (`docs/benchmarks/pool-coverage-avalanche-w1-2026-12-02.md`, `bench/reference/avalanche-w1-coverage-2026-12-02.json`) | Avalanche, recent 1,000-block activity window | Tier B reference check over a W1 activity inventory (scope-limited) | 0/7 Curve reference pools matched (inventory 75 pools) | Shows W1 is an activity window, not a factory-universe inventory. | Explicitly **not** scanner-quality/full-universe coverage; the 0/7 is expected scope mismatch. |
| Aerodrome Base solidly enumeration (`docs/benchmarks/pool-coverage-aerodrome-base-solidly-enumeration-2026-12-05.md`, `bench/reference/aerodrome-base-solidly-enumeration-coverage-2026-12-05.json`) | Base, Aerodrome solidly factory, frozen head `66291621` | Tier A / canonical factory enumeration snapshot (`allPoolsLength`/`allPools`) | 30065/30065 matched, recall 1.0, +39 additional inventory rows | Exhaustive per-factory snapshot match at frozen head. | Not full-universe Base coverage (other factories/families not included); not missed-event/continuous evidence. |
| Velodrome Optimism solidly enumeration (`docs/benchmarks/pool-coverage-velodrome-optimism-solidly-enumeration-2026-12-05.md`, `bench/reference/velodrome-optimism-solidly-enumeration-coverage-2026-12-05.json`) | Optimism, Velodrome solidly factory, frozen head `160426391` | Tier A / canonical factory enumeration snapshot (`allPoolsLength`/`allPools`) | 1397/1397 matched, recall 1.0, +5 additional inventory rows | Exhaustive per-factory snapshot match at frozen head. | Not full-universe Optimism coverage; Optimism historical RPC/archive access was constrained (spot checks via `optimism.drpc.org` noted in report). |
| Aerodrome Base bounded creation window (`docs/benchmarks/pool-coverage-aerodrome-base-creation-window-2026-12-04.md`) | Base, Aerodrome, block window `64635000..64635200` (selected dense cluster) | Tier A window-scoped creation-event evidence | 5/5 matched by address and `created_block`; bounded `allPools` live enumeration also observed | Confirms V2 `PoolCreated` ingestion + factory enumeration path on a real Base window. | Window-scoped, Base-only; not exhaustive ~30k snapshot; not Optimism/Velodrome full recall. |
| Curve/PancakeSwap source re-probe (`docs/benchmarks/pool-source-verification-2026-12-03.md`, `bench/reference/source-matrix-2026-12-03.json`) | Multi-chain official HTTP references (Curve 14 endpoints; PancakeSwap 48 endpoints) | Tier B / official API/explorer subsets (verified responses) | Curve 14/14 (81 pools, unchanged); Pancake 48/48 (553→559 first-page rows) | Official endpoints were reachable and canonical IDs were exposed at probe time. | Pancake is TVL-ranked first-page/cached explorer subset (not complete inventory); Curve NG check is registry continuity only. |

## Key-gated / unverified official references (still open)

| Provider | Status (from recorded probes) | Practical next step |
|---|---|---|
| Uniswap | Key/auth-gated (gateway 403 / API key required) | Use official keyed access when available, or configured Goldsky/subgraph endpoint as **non-exhaustive** bootstrap/sanity snapshot with caveat. |
| Balancer | Official keyless endpoint timed out / unreachable from this egress in prior probe | Re-test from authorized network, or use configured subgraph endpoint as **non-exhaustive** snapshot with caveat. |
| LFJ | Endpoint reachable but requires `x-lfj-api-key`; on-chain POE factory is keyless alternative | Prefer on-chain factory/registry evidence; any subgraph snapshot must be labeled non-exhaustive. |
| QuickSwap | Graph gateway key required | Use keyed Graph/Goldsky endpoint as **non-exhaustive** snapshot with caveat until full on-chain enumeration exists. |

UI page samples are sanity-check only (`docs/benchmarks/ui-pool-page-samples-2026-12-05.md`), not official Tier A/B refs.

## Memory / Benchmark B evidence (already recorded)

| Evidence | Result | Caveat |
|---|---:|---|
| Release 20k synthetic memory (`docs/benchmarks/manager-memory-release-2026-12-01.md`) | 20k run recorded with RSS/peak fields | Synthetic universe. |
| Real-mix 20k replicated (`docs/benchmarks/manager-memory-real-mix-2026-12-03.md`) | 20k run (33 real pools replicated 607×), 16 MiB guard: 10,582 deferred / 9,418 kept | Replicated stress evidence, not full-inventory. |
| Real non-replicated small runs (`docs/benchmarks/manager-memory-creation-windows-real-mix-2026-12-05.md`, `docs/benchmarks/manager-memory-merged-real-mix-2026-12-05.md`, `docs/benchmarks/manager-memory-w1-nonreplicated-2026-12-05.md`) | 90 / 107 / 33 real-pool runs recorded | Small/non-replicated but not production-scale full inventory. |
| Opportunity recall Tier D/W1 (`docs/benchmarks/opportunity-recall-avalanche-w1-2026-12-02.md`) | 1/4 matched, 25% candidate recall, 35 false positives, `execution_simulated: false` | Tier D / W1-scope only; not Tier A/B and not landed-opportunity recall. |
| Opportunity recall creation-windows sample (`docs/benchmarks/opportunity-recall-creation-windows-2026-12-05.md`) | 0/13 matched, `execution_simulated: false` | Tier D scope only; small sample. |

## Bottom line

- **Strong scope-limited evidence exists** for: Curve NG Avalanche factory snapshot, Avalanche V2 creation-window event recovery (27/27 across 7 windows), Aerodrome Base solidly exhaustive factory snapshot (30065/30065), Velodrome Optimism solidly exhaustive factory snapshot (1397/1397), and keyless source re-probes for Curve/Pancake.
- **Still missing for plan completion:** full-universe Tier A frozen inventories, full-universe Benchmark A, Tier A/B Benchmark B, full-universe/continuous missed-event completeness, production-scale non-replicated memory evidence, and the separately approved 30-day Avalanche backfill.

## Next item (fastest after this)

**Item 2 — consolidate Aerodrome/Velodrome enumeration evidence as one explicit "exhaustive per-factory snapshot at frozen head" package** (report/manifest only): Base is complete; Optimism is complete but has provider/archive-access caveat for historical calls. Do not claim multi-chain full-universe or continuous missed-event completeness. 

After Item 2, the next fastest is Item 3: run/fixate `pool_reference_bench` outputs for existing frozen refs with strict Tier-A-local/scope-limited labeling.
