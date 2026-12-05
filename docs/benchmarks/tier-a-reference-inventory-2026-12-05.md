# Tier A Frozen Reference Inventory (local, 2026-12-05)

- **Date:** 2026-12-05
- **Manifest/index:** `bench/reference/tier-a-reference-manifest-2026-12-05.json`
- **Kind:** local frozen Tier A reference index (pool-level refs + evidence-only note)
- **Important:** This is **not** a full-universe inventory and **not** all-DEX/all-chain coverage. No new RPC scans were run to build it.

## What is included (pool-level Tier A refs present locally)

| Chain | Protocol/scope | Completeness | Pools | Snapshot/block | Artifact |
|---:|---|---|---:|---:|---|
| 8453 (Base) | Aerodrome V2 solidly factory (`allPools`) | canonical_factory_enumeration_snapshot | 30065 | 66291621 | `bench/reference/aerodrome-base-solidly-enumeration-2026-12-05.json` |
| 10 (Optimism) | Velodrome V2 solidly factory (`allPools`) | canonical_factory_enumeration_snapshot | 1397 | 160426391 | `bench/reference/velodrome-optimism-solidly-enumeration-2026-12-05.json` |
| 43114 (Avalanche) | Curve NG factory registry list | canonical_registry_list_snapshot | 55 | 101993299 | `bench/reference/curve-avalanche-ng-factory-2026-12-02.json` |
| 43114 (Avalanche) | Curve NG factory registry list (reprobe) | canonical_registry_list_snapshot_reprobe | 55 | 102074877 | `bench/reference/curve-avalanche-ng-factory-2026-12-03.json` |
| 43114 (Avalanche) | LFJ/Sushi/Pangolin creation windows | canonical_factory_enumeration_window_scoped | 6 | 101970051 (frozen head ref) | `bench/reference/avalanche-creation-windows-2026-12-02.json` |
| 43114 (Avalanche) | expanded LFJ/Pangolin creation windows | canonical_factory_events_window_scoped | 21 | 102083000 (frozen head ref) | `bench/reference/avalanche-creation-windows-expanded-2026-12-03.json` |
| 8453 (Base) | Aerodrome V2 creation-window events | canonical_factory_events_window_scoped | 5 | window-scoped | `bench/reference/aerodrome-base-creation-window-2026-12-04.json` |

**Totals (manifest):** 7 pool-reference files, 31,604 pool rows (sum across files; overlaps/scope differences intentionally not deduped).

## Evidence-only (not a pool reference)
- `bench/reference/sugar-onchain-evidence-2026-12-03.json` (`onchain_sugar_registry_enumeration`) — evidence artifact, not a canonical pool inventory.

## Existing measured coverage against this Tier A set (already recorded)

| Reference/scope | Inventory DB | Result | Evidence |
|---|---|---:|---|
| Curve NG Avalanche registry snapshot (reprobe) | production enumeration harness result | 55/55 matched, recall 1.0 (exhaustive) | `bench/reference/curve-ng-enumeration-coverage-2026-12-03.json` |
| Avalanche creation windows (LFJ/Sushi/Pangolin) | `bench/acquisition/creation-windows-publicnode.sqlite` | 6/6 matched, recall 1.0; event recall 6/6 by address+block | `bench/reference/avalanche-creation-windows-coverage-2026-12-03.json` |
| Aerodrome Base bounded creation window | `bench/acquisition/aerodrome-base-window-2026-12-04.sqlite` | 5/5 matched, recall 1.0; event recall 5/5 by address+block | `bench/reference/aerodrome-base-creation-window-coverage-2026-12-04.json` |
| Aerodrome Base solidly enumeration (full factory snapshot) | temp exhaustive run DB (`aerodrome-base-exhaustive.sqlite`) | 30065/30065 matched, recall 1.0 (exhaustive) | `bench/reference/aerodrome-base-solidly-enumeration-coverage-2026-12-05.json` |
| Velodrome Optimism solidly enumeration (full factory snapshot) | temp exhaustive run DB (`velodrome-op-exhaustive.sqlite`) | 1397/1397 matched, recall 1.0 (exhaustive) | `bench/reference/velodrome-optimism-solidly-enumeration-coverage-2026-12-05.json` |

## What this does / does not prove
- **Proves (scoped):** for the specific factories/windows above, the scanner/enumeration captured the frozen reference sets with 1.0 recall in recorded runs.
- **Does not prove:** full-universe chain coverage, all DEX families/protocols, all creation windows, or continuous/live missed-event completeness.
