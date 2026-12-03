# Pool coverage — Avalanche creation windows (Benchmark A)

- **Date:** 2026-12-02
- **Status:** measured, window-scoped; real 6/6 recall on independent creation-window references. Not a full-universe/scanner-quality verdict.
- **Harness:** `core/examples/pool_reference_bench.rs`
- **Inventory:** `bench/acquisition/creation-windows-publicnode.sqlite` (gitignored)
- **Coverage artifact:** `bench/reference/avalanche-creation-windows-coverage-2026-12-02.json`
- **Reference:** `bench/reference/avalanche-creation-windows-2026-12-02.json` (Tier A, `canonical_factory_enumeration_window_scoped`)
- **2026-12-03 missed-event follow-up:** independent `PairCreated` logs reproduce the 6 reference pools exactly and the regenerated inventory matches all 6 events by address and `created_block` (`docs/benchmarks/missed-events-avalanche-creation-windows-2026-12-03.md`, `bench/reference/avalanche-creation-events-2026-12-03.json`, `bench/reference/avalanche-creation-windows-coverage-2026-12-03.json`).

## Scope and provenance

Three explicit, small windows around known factory creation events on Avalanche C-Chain (chain 43114). The reference pools were derived independently from configured V2 factory enumeration (`allPairs(last_index)` at the frozen head) and confirmed by `PairCreated` logs in the listed windows:

| Window | Factory | Range | Reference pools |
|---|---|---:|---:|
| LFJ V1 | `0x9Ad6C38BE94206cA50bb0d90783181662f0Cfa10` | `101344655..101344755` (101 blocks) | 1 (`0x63292ec8fe619ed6db4f4349945bdaa5aa25cab3`) |
| SushiSwap | `0xc35DADB65012eC5796536bD9864eD8773aBc74C4` | `97468113..97468936` (824 blocks) | 4 (indices 551–554 / counts 552–555) |
| Pangolin V2 | `0xefa94DE7a4656D787667C749f7E1223D71E9FD88` | `99983326..99983426` (101 blocks) | 1 (`0x22cdb1e29825ba5e3e9765725f1486abc0489ba2`) |

Acquisition config: `bench/acquisition/creation-windows-publicnode.toml` (PublicNode, `source=receipts`, `rps_limit=0.5`, `receipt_batch_blocks=10`, `rpc_concurrency=1`, Stage 4 validation disabled).

Inventory DB checks (2026-12-02):

- 3 `scan_window` rows, all `state=complete`, `coverage=exhaustive`, `source=receipts`, `attempts=1`.
- 128 `pool_identity` rows (all `identity_state=canonical`), 128 `pool_status`, 340 `pool_observation`, 0 `pool_capability`.
- Families: UniswapV2 66, UniswapV3 42, TraderJoeLB 18, Curve 1, Balancer 1. Namespaces: `evm_pool_address` 127, `evm_singleton_pool` 1.
- `PRAGMA integrity_check=ok`, `foreign_key_check` empty, `wal_checkpoint(TRUNCATE)=(0,0,0)`.

## Result

| Reference | Tier | Reference pools | Matched | Missing | Additional | Pool recall | TVL-weighted | Quoteable | Simulation-ready | Execution-ready |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| Creation windows (LFJ/Sushi/Pangolin) | A | 6 | 6 | 0 | 122 | 1.0 | n/a | 0.0 | 0.0 | 0.0 |

`incremental_yield=6` (all reference pools were new to the inventory).

## Interpretation

- **This is real, window-scoped Benchmark A evidence.** The scanner recovered every independently enumerated factory-created pool in the scanned creation windows (6/6). It complements the earlier W1 activity-window result (0/7 Curve, expected given scope).
- **Not a full-universe claim.** The inventory contains only pools observed in these three small windows plus normal activity in those ranges; it is not a Tier A full Avalanche inventory at a frozen block. The 122 "additional" pools are activity/other pools seen in those windows, not a coverage denominator.
- **Readiness is 0 because Stage 4 validation was disabled** for acquisition. Do not interpret readiness columns as pool quality.
- **Reference independence:** pools were identified via factory `allPairs` enumeration and confirmed by `PairCreated` logs; the coverage harness compared them against the discovery inventory. This avoids the circular "same reference used for seeding and scoring" pitfall for these windows.

## Caveats

- Window-scoped to three known creation clusters; does not measure recall for pools created outside these windows, older pools, or other factories/protocols.
- Curve NG / Curve registry references remain separate: the 7 Avalanche Curve registry pools are not in the configured NG factory `pool_list` (55 pools), so they require the correct legacy factory/registry or full-history discovery; this report does not cover them.
- PublicNode `eth_getLogs` max address cap is 10; acquisition used receipts mode in this run. The SQLite DB is gitignored; only JSON/TOML artifacts are committed.

## Reproduction

```powershell
# Acquire (three windows, receipts mode)
target\debug\mev-scout.exe --config bench\acquisition\creation-windows-publicnode.toml discover --from-block 101344655 --to-block 101344755
target\debug\mev-scout.exe --config bench\acquisition\creation-windows-publicnode.toml discover --from-block 97468113 --to-block 97468936
target\debug\mev-scout.exe --config bench\acquisition\creation-windows-publicnode.toml discover --from-block 99983326 --to-block 99983426

# Benchmark
target\debug\examples\pool_reference_bench.exe `
  --reference bench\reference\avalanche-creation-windows-2026-12-02.json `
  --db bench\acquisition\creation-windows-publicnode.sqlite `
  --chain-id 43114 `
  --out bench\reference\avalanche-creation-windows-coverage-2026-12-02.json
```
