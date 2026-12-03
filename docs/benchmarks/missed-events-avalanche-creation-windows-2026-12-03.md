# Missed-event completeness — Avalanche creation windows — 2026-12-03

- **Status:** measured, window-scoped; real event-level recall on three independent
  `PairCreated` clusters. Not a full-universe or continuous-workload verdict.
- **Ground truth:** `bench/reference/avalanche-creation-events-2026-12-03.json`
  (derived independently from `PairCreated` logs)
- **Reference:** `bench/reference/avalanche-creation-windows-2026-12-02.json`
  (Tier A, derived from factory `allPairs` enumeration)
- **Inventory:** `bench/acquisition/creation-windows-publicnode.sqlite`
  (gitignored; regenerated 2026-12-03 with `source=receipts`)
- **Coverage / event artifact:** `bench/reference/avalanche-creation-windows-coverage-2026-12-03.json`
- **Harnesses:** `bench/reference/fetch_creation_events_2026_12_03.mjs`,
  `core/examples/pool_reference_bench.rs --events`

## Why this run exists

The 2026-12-02 creation-windows result reported **6/6 pool recall**, but the
reference itself was derived from factory `allPairs(last_index)` enumeration.
That measures whether the scanner found the reference pools, not whether the
reference contained every creation *event*. This run closes that gap in two
steps:

1. Re-derive the same three windows from the emitted
   `PairCreated(address,address,address,uint256)` logs (topic0
   `0x0d3648bd0f6ba80134a33ba9275ac585d9d315f0ad8355cddefde31afa28d0e9`)
   and compare the event address set with the 2026-12-02 reference.
2. Re-acquire the three windows and compare each event with the inventory's
   recorded pool address and `pool_identity.created_block`.

## Scope

| Window | Factory | Range | `PairCreated` events |
|---|---|---|---:|
| LFJ V1 | `0x9Ad6C38BE94206cA50bb0d90783181662f0Cfa10` | `101344655..101344755` (101 blocks) | 1 |
| SushiSwap | `0xc35DADB65012eC5796536bD9864eD8773aBc74C4` | `97468113..97468936` (824 blocks) | 4 |
| Pangolin V2 | `0xefa94DE7a4656D787667C749f7E1223D71E9FD88` | `99983326..99983426` (101 blocks) | 1 |

Acquisition: `bench/acquisition/creation-windows-publicnode.toml` (PublicNode,
`source=receipts`, `rps_limit=0.5`, `receipt_batch_blocks=10`,
`rpc_concurrency=1`, Stage 4 validation disabled). All three runs reported
`0 failed windows`; the regenerated inventory contains 128 canonical pools,
matching the 2026-12-02 run.

## Reference vs independent events

| Metric | Value |
|---|---:|
| Reference pools | 6 |
| Independently derived event addresses | 6 |
| Matched | 6 |
| Reference events missing from the log derivation | 0 |
| Event addresses absent from the reference | 0 |
| Event-set recall | 1.0 |

The independent log derivation reproduces the reference exactly, so the
2026-12-02 reference was not missing a creation event in these windows.

## Scanner missed-event completeness

| Window | Events | Matched address | Matched address + block | Missing address | Block mismatch |
|---|---:|---:|---:|---:|---:|
| LFJ V1 | 1 | 1 | 1 | 0 | 0 |
| SushiSwap | 4 | 4 | 4 | 0 | 0 |
| Pangolin V2 | 1 | 1 | 1 | 0 | 0 |
| **Total** | **6** | **6** | **6** | **0** | **0** |

- `event_recall_by_address = 1.0`
- `event_recall_by_address_and_block = 1.0`

Every independently observed creation event produced a canonical inventory
row, and the recorded `created_block` equals the event block for all six.

## Interpretation

- **This is real missed-event evidence for the scanned windows.** It is
  stronger than the 2026-12-02 pool-recall result because the ground truth is
  derived from logs rather than from the same `allPairs` path used to seed the
  reference.
- **Still window-scoped.** Three small, known creation clusters do not measure
  recall for the full Avalanche universe, older pools, other factories, or
  other chains.
- **Not a continuous-workload measurement.** This is a backfill/receipts run;
  it does not cover downtime, reorg recovery, or block-to-Master latency.

## Caveats

- The inventory's `pool_observation` rows from the receipts path do not carry
  `tx_hash`/`log_index`, so event identity is matched on pool address plus
  `created_block`, not on the full `(tx_hash, log_index)` tuple.
- `pool_identity.created_block` may record first-seen for pools found only via
  activity. In this run all six were factory-event pools, so the address+block
  match is exact; the harness reports `block_mismatch` separately when it is
  not.
- The SQLite DB is gitignored; only the JSON/TOML artifacts are committed.
- Curve NG / Curve registry references remain separate and are not covered
  here; see `docs/benchmarks/pool-coverage-curve-ng-2026-12-02.md`.

## Reproduction

```powershell
# 1. Independently derive creation events from PairCreated logs
node bench\reference\fetch_creation_events_2026_12_03.mjs 2026-12-03

# 2. Re-acquire the three windows (fresh or existing DB)
target\debug\mev-scout.exe --config bench\acquisition\creation-windows-publicnode.toml discover --from-block 101344655 --to-block 101344755
target\debug\mev-scout.exe --config bench\acquisition\creation-windows-publicnode.toml discover --from-block 97468113 --to-block 97468936
target\debug\mev-scout.exe --config bench\acquisition\creation-windows-publicnode.toml discover --from-block 99983326 --to-block 99983426

# 3. Pool + event completeness
target\debug\examples\pool_reference_bench.exe `
  --reference bench\reference\avalanche-creation-windows-2026-12-02.json `
  --db bench\acquisition\creation-windows-publicnode.sqlite `
  --chain-id 43114 `
  --events bench\reference\avalanche-creation-events-2026-12-03.json `
  --out bench\reference\avalanche-creation-windows-coverage-2026-12-03.json
```
