# Aerodrome / Velodrome solidly — exhaustive per-factory snapshots (scope-limited) — 2026-12-05

This package consolidates the two existing factory-enumeration snapshots into one explicit **exhaustive-per-factory snapshot at frozen head** record.

**Boundary (important):** each entry is exhaustive only for the named factory pool array at the frozen head. This is **not** a multi-chain full-universe pool inventory, not a cross-factory Base/Optimism coverage claim, and not missed-event/continuous-discovery completeness evidence.

Machine-readable manifest: `bench/reference/aerodrome-velodrome-solidly-exhaustive-snapshots-2026-12-05.json`.

## Entries

| Chain / protocol | Factory | Frozen head | On-chain `allPoolsLength()` | Enumerated | Match | Evidence |
|---|---|---:|---:|---:|---:|---|
| Base / Aerodrome V2 solidly | `0x420dd381b31aef6683db6b902084cb0ffece40da` | `66291621` (`0x8853...d5a2`) | 30065 | 30065 | 1.0 (count + spot checks) | snapshot `bench/reference/aerodrome-base-solidly-enumeration-2026-12-05.json`, coverage `bench/reference/aerodrome-base-solidly-enumeration-coverage-2026-12-05.json`, report `docs/benchmarks/pool-coverage-aerodrome-base-solidly-enumeration-2026-12-05.md` |
| Optimism / Velodrome V2 solidly | `0xf1046053aa5682b4f9a81b5481394da16be5ff5a` | `160426391` | 1397 | 1397 | 1.0 (count + spot checks) | snapshot `bench/reference/velodrome-optimism-solidly-enumeration-2026-12-05.json`, coverage `bench/reference/velodrome-optimism-solidly-enumeration-coverage-2026-12-05.json`, report `docs/benchmarks/pool-coverage-velodrome-optimism-solidly-enumeration-2026-12-05.md` |

## Integrity notes

- Both snapshots store addresses in `allPools` index order and include `address_list_sha256`.
- Base spot checks (indices 0 / 15032 / 30064) were verified against `eth_call` at block `66291621`.
- Optimism spot checks (indices 0 / 698 / 1396) were verified against `eth_call` at block `160426391` via `https://optimism.drpc.org`.
- Optimism snapshot JSON has no block hash field; the frozen head is identified by block number and the recorded spot-check block.

## Caveats

- **Per-factory only.** Other Base/Optimism factory families (and other DEXes/chains) are excluded.
- **Provisional enumeration evidence.** No token metadata or creation block comes from enumeration; not Quoteable/Simulation-ready/Execution-ready evidence.
- **Not missed-event evidence.** These are current-state factory-array snapshots at frozen heads, not creation-log/event-recall measurements.
- **Optimism provider caveat.** PublicNode served the discovery/enumeration run, but historical `eth_call` spot checks at this block required a token on PublicNode; independent spot checks used `optimism.drpc.org` at the same block.
- **Normal discover side effect.** Each run also performed a small receipts scan window; the snapshot claim is the factory enumeration result.

## Related context (not this claim)

- `docs/benchmarks/sugar-onchain-evidence-2026-12-03.md` — sugar/registry on-chain evidence (Base factory sum matched sugar count; Optimism had unresolved `-226` delta hypothesis). Context only.
- `docs/benchmarks/pool-coverage-aerodrome-base-creation-window-2026-12-04.md` — Base bounded creation-window recall (`5/5`) and bounded live enumeration proof. Window-scoped.

## Next item

Item 3 (next fastest): run/fixate `pool_reference_bench` outputs for existing frozen refs with strict Tier-A-local/scope-limited labeling (no full-universe claim).
