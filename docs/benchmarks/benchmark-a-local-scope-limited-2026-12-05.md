# Benchmark A — local frozen-reference coverage (scope-limited) — 2026-12-05

This is a **local, scope-limited Benchmark A consolidation** over frozen references already present in this repo. It is **not** a full-universe Tier A coverage run.

## Boundary

- **Claim allowed:** for the named reference artifact + named local inventory/snapshot scope, the recorded coverage is as shown.
- **Claim NOT allowed:** full-universe pool coverage, all-chain/all-DEX completeness, continuous missed-event completeness, or production readiness.
- No new RPC discovery/backfill was run. Only local `pool_reference_bench` reruns were executed where a matching local DB existed.

## Rerun-verified now (local DB + `pool_reference_bench`)

Commands were run on 2026-12-05 against local DBs in `bench/acquisition/` using `target/debug/examples/pool_reference_bench.exe`; outputs matched the recorded coverage artifacts.

| Scope | Reference (tier / completeness) | Inventory DB (local) | Result | Artifact |
|---|---|---|---:|---|
| Avalanche creation windows (base) | `bench/reference/avalanche-creation-windows-2026-12-02.json` (A / canonical_factory_enumeration_window_scoped) | `bench/acquisition/creation-windows-publicnode.sqlite` | 6/6 matched, recall 1.0 | `bench/reference/avalanche-creation-windows-coverage-2026-12-02.json` |
| Avalanche creation windows (expanded) | `bench/reference/avalanche-creation-windows-expanded-2026-12-03.json` (A / canonical_factory_events_window_scoped) + events | `bench/acquisition/creation-windows-expanded-2026-12-03.sqlite` | 21/21 matched, recall 1.0; events 21/21 by address and block | `bench/reference/avalanche-creation-windows-expanded-coverage-2026-12-03.json` |
| Aerodrome Base bounded creation window | `bench/reference/aerodrome-base-creation-window-2026-12-04.json` (A / canonical_factory_events_window_scoped) + events | `bench/acquisition/aerodrome-base-window-2026-12-04.sqlite` | 5/5 matched, recall 1.0; events 5/5 by address and block | `bench/reference/aerodrome-base-creation-window-coverage-2026-12-04.json` |
| Avalanche W1 activity window (scope mismatch check) | `bench/reference/curve-avalanche-main-2026-11-29.json` + `bench/reference/curve-avalanche-crypto-2026-11-29.json` (B / official_registry_subset) | `bench/acquisition/w1-publicnode.sqlite` | 0/5 and 0/2 matched (0/7 total), recall 0.0 | `bench/reference/avalanche-w1-coverage-2026-12-02.json` |

## Recorded evidence (existing artifact, not rerun now)

These have recorded coverage/snapshot artifacts but a matching local rerun DB was not used in this pass (DB absent/mismatched locally, or different harness).

| Scope | Reference (tier / completeness) | Result | Evidence | Rerun note |
|---|---|---:|---|---|
| Curve NG Avalanche registry snapshot | `bench/reference/curve-avalanche-ng-factory-2026-12-02.json` (A / canonical_registry_list_snapshot); reprobe `...2026-12-03.json` | 55/55 matched, recall 1.0 (exhaustive for factory snapshot); reprobe continuity 55/55 at head 102074877 | `bench/reference/curve-ng-enumeration-coverage-2026-12-02.json`, `bench/reference/curve-ng-enumeration-coverage-2026-12-03.json`, `docs/benchmarks/pool-coverage-curve-ng-2026-12-02.md` | Curve NG uses `curve_ng_enumeration_bench`/registry harness, not `pool_reference_bench`. |
| Aerodrome Base solidly factory snapshot | `bench/reference/aerodrome-base-solidly-enumeration-2026-12-05.json` (A / canonical_factory_enumeration_snapshot, head 66291621) | 30065/30065 matched, recall 1.0 (+39 additional) | `bench/reference/aerodrome-base-solidly-enumeration-coverage-2026-12-05.json`, `docs/benchmarks/pool-coverage-aerodrome-base-solidly-enumeration-2026-12-05.md` | Local `aerodrome-base-enumeration-exhaustive-2026-12-04.sqlite` name was tested but does not contain this snapshot (0/30065); recorded coverage JSON retained. |
| Velodrome Optimism solidly factory snapshot | `bench/reference/velodrome-optimism-solidly-enumeration-2026-12-05.json` (A / canonical_factory_enumeration_snapshot, head 160426391) | 1397/1397 matched, recall 1.0 (+5 additional) | `bench/reference/velodrome-optimism-solidly-enumeration-coverage-2026-12-05.json`, `docs/benchmarks/pool-coverage-velodrome-optimism-solidly-enumeration-2026-12-05.md` | No matching local Optimism snapshot DB available for rerun in this pass. |

## Not usable / explicitly non-positive evidence

| Scope | Evidence | Result | Why not counted as positive coverage |
|---|---|---:|---|
| Avalanche W1 recent-activity window vs Curve refs | `bench/reference/avalanche-w1-coverage-2026-12-02.json` | 0/7 | W1 is a 1,000-block activity window, not a factory-universe inventory. Scope mismatch by design. |
| BSC remote bootstrap vs Pancake/Curve refs | `bench/reference/bsc-bootstrap-coverage-2026-12-02.json` | 0/261 reference matches (6 inventory pools) | Provider-limited bootstrap; not a usable coverage input. |

## Source-verification context (Tier B, not inventory recall)

- Curve 14/14 endpoints and PancakeSwap 48/48 endpoints re-probed on 2026-12-03 (`docs/benchmarks/pool-source-verification-2026-12-03.md`).
- Pancake counts are TVL-ranked first-page/cached explorer subsets, not complete chain inventories.

## Gaps remaining after this consolidation

- Full-universe Tier A frozen inventories per chain/factory scope are still missing.
- Full-universe Benchmark A is still missing.
- Key-gated official refs still missing: Uniswap, Balancer, LFJ, QuickSwap.
- Benchmark B is only Tier D/W1-scope (`docs/benchmarks/opportunity-recall-avalanche-w1-2026-12-02.md`), not Tier A/B.
- Missed-event completeness is window-scoped only (27/27 Avalanche creation-window events; 5/5 Aerodrome Base window), not full-universe/continuous.
- Production-scale non-replicated memory evidence is still missing (largest real non-replicated recorded runs: 90/107 pools).
- 30-day Avalanche backfill remains deferred and needs separate approval.

## Next item (fastest after item 3)

**Item 4 (practical, access-dependent):** obtain/fixate key-gated refs for Uniswap/Balancer/LFJ/QuickSwap via official keyed APIs where available, or configured Goldsky/subgraph endpoints as **non-exhaustive bootstrap/sanity snapshots** with explicit caveats. If no keys/endpoints are available, skip to item 5 planning (full-universe Tier A frozen inventory) because item 4 is blocked.