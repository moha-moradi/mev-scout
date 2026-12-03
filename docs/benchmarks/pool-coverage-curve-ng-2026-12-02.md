# Pool coverage - Curve NG registry (Benchmark A) - 2026-12-02

- **Status:** measured on one frozen registry snapshot; snapshot-completeness, not event recall
- **Harness:** `core/examples/curve_ng_enumeration_bench.rs`
- **Reference:** `bench/reference/curve-avalanche-ng-factory-2026-12-02.json` (Tier A)
- **Raw artifact:** `bench/reference/curve-ng-enumeration-coverage-2026-12-02.json`
- **Chain:** Avalanche C-Chain (`43114`)
- **Factory:** `0x1764ee18e8B3ccA4787249Ceb249356192594585`
- **Frozen head:** `101993299`
- **2026-12-03 re-probe:** registry continuity 55/55 at head `102074877`; the production harness remained `exhaustive` with 0 errors (`bench/reference/curve-avalanche-ng-reprobe-2026-12-03.json`, `bench/reference/curve-ng-enumeration-coverage-2026-12-03.json`). This re-probe did not rescan creation logs or `coins()`.

## Result

| Metric | Value |
|---|---:|
| Reference tier / completeness | A / `canonical_registry_list_snapshot` |
| Reference pools | 55 |
| Scanner coverage | `exhaustive` |
| Scanner pools | 55 |
| Matched | 55 |
| Missing | 0 |
| Additional | 0 |
| Recall | 1.0 (55/55) |
| Scanner errors | 0 |

## Method and provenance

1. `pool_count()` and `pool_list(uint256)` were read at the frozen head to
   build the reference address list.
2. `PlainPoolDeployed` / `MetaPoolDeployed` creation logs were fetched from
   block `38,813,389` through the frozen head. The log count is **55**, exactly
   matching `pool_count()`.
3. Registry insertion order was checked against creation-log order: for every
   pool, `coins(uint256)` at the frozen head equals the coin array in the
   corresponding creation event. All 55 pools passed.
4. The production enumeration path (`enumerate_factories` with
   `RegistryList`) was run at the same frozen head. It returned 55 pools with
   `exhaustive` coverage and no errors, and the address set is identical to the
   reference.

The Curve NG deployment events do not contain the new pool address, so the
address list must come from the registry. This report therefore measures
snapshot completeness of the registry enumeration, not creation-event recall.

## Caveat

The reference and scanner both read the same registry. The independent checks
are the creation-log count and the per-pool `coins()` order verification, not a
second address source. A future cross-check could compare against a separate
indexer or a full event-derived inventory, but the deployment ABI does not
expose the address in the events themselves.
