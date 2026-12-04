# Pool coverage — Aerodrome (Base) bounded creation window — 2026-12-04

- **Status:** measured, window-scoped scanner-ingestion + creation-event recall.
  Not a full-universe or continuous verdict.
- **Chain:** Base (`chain_id` 8453), Aerodrome V2 `PoolFactory`
  `0x420DD381b31aEf6683db6B902084cB0FFECe40Da`.
- **Harness:** `core/examples/pool_reference_bench.rs` (`--reference` + `--events`)
- **Reference pools:** `bench/reference/aerodrome-base-creation-window-2026-12-04.json`
  (Tier A, `canonical_factory_events_window_scoped`)
- **Ground-truth events:** `bench/reference/aerodrome-base-creation-events-2026-12-04.json`
- **Coverage artifact:** `bench/reference/aerodrome-base-creation-window-coverage-2026-12-04.json`
- **Bounded enumeration artifact:** `bench/reference/aerodrome-base-enumeration-2026-12-04.json`
- **Inventory:** `bench/acquisition/aerodrome-base-window-2026-12-04.sqlite`
  (gitignored; receipts window `64,635,000..64,635,200`)
- **Acquisition config:** `bench/acquisition/aerodrome-base-window-2026-12-04.toml`
- **Collector:** `bench/reference/fetch_aerodrome_events_2026_12_04.mjs`

## Why this run exists

The 2026-12-03 sugar evidence corrected the scanner's `solidly_factories`
addresses and described Aerodrome's `AllPoolsLength`/`PoolCreated` shapes, but
left two integration questions open: does the scanner actually **ingest**
Aerodrome creation events, and does the family-aware `allPools` enumeration path
work live? Commit `14b0f82` implemented both paths with unit tests. This run
exercises them on real Base data.

## Method

1. From a 50k-block exploratory scan of the Aerodrome V2 factory over
   `63,000,000..65,900,000` (12 `PoolCreated` events total), the densest cluster
   was selected: **5 events in 21 blocks** at `64,635,123..64,635,143`. The
   window `64,635,000..64,635,200` (201 blocks) was used. Like the Avalanche
   creation-windows runs, this is a dense selected window, not a random sample;
   within-window recall is unaffected.
2. `bench/reference/fetch_aerodrome_events_2026_12_04.mjs` re-derives the
   ground truth independently from `PoolCreated` logs and emits both the
   reference-pool file and the windowed event file.
3. `mev-scout ... discover --from-block 64635000 --to-block 64635200` runs the
   production **receipts** pipeline (`source = "receipts"`) with the corrected
   `solidly_factories` default. It found **215 pools in 200 active blocks, 0
   failed windows**; 5 of those are the Aerodrome factory pools.
4. `pool_reference_bench` joins the inventory against the reference by canonical
   `evm_pool_address` key and against the events by address and `created_block`.

## Event-shape confirmation

The verified `PoolCreated(address indexed token0, address indexed token1, bool
indexed stable, address pool, uint256 allPoolsLength)` layout decodes correctly
on the deployed factory. The non-indexed `allPoolsLength` word is strictly
monotonic across the cluster, and the final value equals the on-chain
`allPoolsLength()` at the window end (`30,058`):

| Block | Pool | `stable` | `allPoolsLength` |
|---:|---|---:|---:|
| 64,635,123 | `0xf616c3d3…d58e` | false | 30,054 |
| 64,635,126 | `0xb788ce9f…be6b` | false | 30,055 |
| 64,635,130 | `0x45a54772…eaa9` | false | 30,056 |
| 64,635,134 | `0x886d5cb0…f3c4` | false | 30,057 |
| 64,635,143 | `0xb9d24b99…e53d` | false | 30,058 |

This resolves the earlier "event shape unconfirmed" caveat in the sugar
evidence report: the deployed event **does** use the four-topic
`PoolCreated` ABI, and the decoder reads `stable` from `topics[3]` and the pool
from data word 0.

## Results — creation-event recall

| Metric | Value |
|---|---:|
| Reference pools | 5 |
| Matched | 5 |
| Missing | 0 |
| Additional (activity) pools | 210 |
| Pool recall | **1.0** |
| Event recall by address | **1.0** (5/5) |
| Event recall by address + `created_block` | **1.0** (5/5) |

All five pools were ingested as `Solidly` with real token symbols
(`pToast/WETH`, `WETH/pMIGGLES`, `WETH/pFUEGOx`, `peaCHAOS/WETH`, `WETH/p3BC`).
The recorded `created_block` equals the event block for all five.

## Results — bounded enumeration

A separate run with `enumerate_factories = true` and
`factory_enumeration_max_pairs = 25` exercised the new `PoolArray` path:

| Signal | Value |
|---|---:|
| `allPoolsLength()` at head `64,635,200` | 30,058 |
| Enumerated `solidly` pools | 25 |
| Enumerated `curve_ng` pools | 25 |
| Enumerated `uniswap_v2` pools | 24 |
| Provisional pools (all families) | 75 |
| Enumeration window coverage | `complete`, `bounded` |

`solidly` is the Aerodrome `allPoolsLength()`/`allPools(uint256)` path; it
returned 25 real pools within the budget. Coverage is `bounded` by design
(25 ≪ 30,058), so this is **not** an exhaustive Aerodrome snapshot.

## Interpretation

- **Aerodrome is now scanner-ingested, not just enumerable.** The production
  receipts pipeline decoded every reference `PoolCreated` event and wrote the
  correct address and creation block.
- **Both halves of `14b0f82` are live-verified:** the V2 `PoolCreated` decoder
  and the family-aware `allPools` enumeration.
- **Still narrow.** Five events in one 201-block window, plus a 25-per-factory
  enumeration budget. This is not full-universe coverage, not continuous
  ingestion, and not an Optimism/Velodrome live recall run (the Optimism
  historical probe was blocked by the provider's archive policy).

## Caveats

- The window was chosen for event density after a broad scan; the event mix is
  not representative of all Base creations. The reported metric is within-window
  recall, which the selection does not bias.
- The 210 `additional` pools are activity-discovered Uniswap V2/V3 pools in the
  same blocks, not false positives from the reference.
- 215 inventory pools are reported, but only 5 are reference pools.
- Quoteable / simulation-ready / execution-ready coverage is 0 in this artifact
  because the bench does not price these pools; that is unrelated to pool recall.
- PublicNode RPC only; no independent node cross-check.
- The SQLite DBs and run logs are gitignored; only the JSON/TOML artifacts are
  committed.

## Reproduction

```powershell
# 1. Independently derive the reference pools + ground-truth events
node bench\reference\fetch_aerodrome_events_2026_12_04.mjs

# 2. Ingest the bounded window through the production receipts pipeline
target\debug\mev-scout.exe -f bench\acquisition\aerodrome-base-window-2026-12-04.toml `
  discover --from-block 64635000 --to-block 64635200

# 3. Pool + event recall
cargo run -p mev-scout-core --example pool_reference_bench -- `
  --reference bench\reference\aerodrome-base-creation-window-2026-12-04.json `
  --db bench\acquisition\aerodrome-base-window-2026-12-04.sqlite `
  --chain-id 8453 `
  --events bench\reference\aerodrome-base-creation-events-2026-12-04.json `
  --out bench\reference\aerodrome-base-creation-window-coverage-2026-12-04.json

# 4. Bounded family-aware enumeration (separate DB)
target\debug\mev-scout.exe -f bench\acquisition\aerodrome-base-enumeration-2026-12-04.toml `
  discover --from-block 64635000 --to-block 64635200
```

## Follow-ups

- Run the same bounded event-recall method on **Optimism/Velodrome** where the
  provider serves the required history (publicnode archive policy blocked it on
  2026-12-04).
- A larger, randomly sampled Base window and/or a full-universe run remains open.
- Exhaustive Aerodrome enumeration (~30k pools) is still out of scope; the
  family-aware selector is proven, not the full snapshot.
