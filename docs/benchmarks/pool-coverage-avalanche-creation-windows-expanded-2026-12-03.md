# Pool coverage — Avalanche expanded creation windows (Benchmark A) — 2026-12-03

- **Status:** measured, window-scoped, same-family expansion (Uniswap-V2-style
  forks only). Not a full-universe or scanner-quality verdict.
- **Harness:** `core/examples/pool_reference_bench.rs` (`--events`)
- **Reference:** `bench/reference/avalanche-creation-windows-expanded-2026-12-03.json`
  (Tier A, `canonical_factory_events_window_scoped`)
- **Ground truth events:** `bench/reference/avalanche-creation-events-expanded-2026-12-03.json`
- **Inventory:** `bench/acquisition/creation-windows-expanded-2026-12-03.sqlite`
  (gitignored; regenerated 2026-12-03)
- **Coverage artifact:** `bench/reference/avalanche-creation-windows-expanded-coverage-2026-12-03.json`
- **Acquisition config:** `bench/acquisition/creation-windows-expanded-2026-12-03.toml`
- **Collector:** `bench/reference/fetch_creation_events_2026_12_03.mjs`
  (`--reference` / `--out`)

## Why this run exists

The 2026-12-02 creation-windows reference and the 2026-12-03 missed-event run
covered only **6 events in 3 small windows** (LFJ 1, Sushi 4, Pangolin 1). That
is enough to prove the method, but too small to be more than anecdotal.

This run adds **4 more windows with 21 events**, raising the window-scoped
creation-event sample from 6 to **27**. The windows were selected from a
50,000-block exploratory scan of the three configured V2 factories over blocks
`90,000,000..102,083,000`, which found 157 `PairCreated` events. Dense,
non-overlapping windows were chosen to maximise events per RPC budget; this is
**not a random sample**, but it does not bias the within-window recall metric.

## Scope

| Window | Factory | Range | Blocks | `PairCreated` events |
|---|---|---:|---:|---:|
| `lfj-v1-100992500` | LFJ V1 `0x9Ad6C38BE94206cA50bb0d90783181662f0Cfa10` | `100992500..100992900` | 401 | 9 |
| `pangolin-v2-96349349` | Pangolin V2 `0xefa94DE7a4656D787667C749f7E1223D71E9FD88` | `96349349..96349351` | 3 | 6 |
| `lfj-v1-100957390` | LFJ V1 `0x9Ad6C38BE94206cA50bb0d90783181662f0Cfa10` | `100957390..100957430` | 41 | 3 |
| `lfj-v1-92476640` | LFJ V1 `0x9Ad6C38BE94206cA50bb0d90783181662f0Cfa10` | `92476640..92476880` | 241 | 3 |

All four acquisition runs reported `0 failed windows`. The runs found
101 + 10 + 33 + 53 pool rows respectively; after de-duplication the inventory
holds **158 unique canonical pools**.

The reference is derived from the factories' own `PairCreated` logs: each
factory emits exactly one such event per pair, and the selected ranges contain
no other creation events. It is therefore canonical for these windows, but it
is **event-derived**, not a full `allPairs(i)` enumeration.

## Results

| Metric | Value |
|---|---:|
| Reference pools | 21 |
| Matched | 21 |
| Missing | 0 |
| Additional (activity) pools | 137 |
| Pool recall | **1.0** |
| Event recall by address | **1.0** (21/21) |
| Event recall by address + `created_block` | **1.0** (21/21) |

Per window:

| Window | Events | Matched address | Matched address + block | Missing | Block mismatch |
|---|---:|---:|---:|---:|---:|
| `lfj-v1-100992500` | 9 | 9 | 9 | 0 | 0 |
| `pangolin-v2-96349349` | 6 | 6 | 6 | 0 | 0 |
| `lfj-v1-100957390` | 3 | 3 | 3 | 0 | 0 |
| `lfj-v1-92476640` | 3 | 3 | 3 | 0 | 0 |
| **Total** | **21** | **21** | **21** | **0** | **0** |

## Combined window-scoped result

| Set | Windows | Events | Matched address | Matched address + block |
|---|---:|---:|---:|---:|
| 2026-12-03 base (LFJ/Sushi/Pangolin) | 3 | 6 | 6 | 6 |
| 2026-12-03 expanded (this run) | 4 | 21 | 21 | 21 |
| **Total** | **7** | **27** | **27** | **27** |

Every independently observed creation event in the seven windows produced a
canonical inventory row, and the recorded `created_block` equals the event
block for all 27.

## Interpretation

- **Real event-level evidence, now with a larger sample.** The scanner's receipt
  pipeline (activity logs + factory creation logs + metadata resolution) found
  every reference pool and recorded the correct creation block in all seven
  windows.
- **Still narrow.** The expansion adds events, not families: it is still
  Uniswap-V2-style pools (LFJ and Pangolin). V3, Trader Joe LB, Blackhole and
  Curve creation windows remain uncovered.
- **Not full-universe or continuous.** These are backfill/receipts runs over
  known creation clusters. They do not measure recall for the full Avalanche
  universe, older/other factories, downtime, reorg recovery, or
  block-to-Master latency.
- **Selection caveat.** The windows were chosen for event density after a broad
  scan, not sampled randomly. The reported metric is within-window recall, which
  the selection does not bias; the event mix is not representative of all
  Avalanche creations.

## Caveats

- The inventory's receipts rows do not carry `tx_hash`/`log_index`, so event
  identity is matched on pool address plus `created_block`, not the full
  `(tx_hash, log_index)` tuple.
- `pool_identity.created_block` may record first-seen for pools found only via
  activity. The 21 reference pools here were all factory-event pools, so the
  address+block match is exact; the harness reports `block_mismatch` separately
  for activity pools.
- 158 inventory pools are returned, but only 21 are reference pools; the other
  137 are activity-discovered pools in the same blocks and are expected extras.
- Quoteable / simulation-ready / execution-ready coverage is 0 in this artifact
  because the bench does not price these pools; that is unrelated to pool
  recall and must not be read as a readiness result.
- The SQLite DB is gitignored; only the JSON/TOML artifacts are committed.

## Reproduction

```powershell
# 1. Independently derive creation events for the expanded windows
node bench\reference\fetch_creation_events_2026_12_03.mjs 2026-12-03 `
  --reference bench\reference\avalanche-creation-windows-expanded-2026-12-03.json `
  --out bench\reference\avalanche-creation-events-expanded-2026-12-03.json

# 2. Re-acquire the four windows
target\debug\mev-scout.exe --config bench\acquisition\creation-windows-expanded-2026-12-03.toml discover --from-block 100992500 --to-block 100992900
target\debug\mev-scout.exe --config bench\acquisition\creation-windows-expanded-2026-12-03.toml discover --from-block 96349349 --to-block 96349351
target\debug\mev-scout.exe --config bench\acquisition\creation-windows-expanded-2026-12-03.toml discover --from-block 100957390 --to-block 100957430
target\debug\mev-scout.exe --config bench\acquisition\creation-windows-expanded-2026-12-03.toml discover --from-block 92476640 --to-block 92476880

# 3. Pool + event completeness
target\debug\examples\pool_reference_bench.exe `
  --reference bench\reference\avalanche-creation-windows-expanded-2026-12-03.json `
  --db bench\acquisition\creation-windows-expanded-2026-12-03.sqlite `
  --chain-id 43114 `
  --events bench\reference\avalanche-creation-events-expanded-2026-12-03.json `
  --out bench\reference\avalanche-creation-windows-expanded-coverage-2026-12-03.json
```
