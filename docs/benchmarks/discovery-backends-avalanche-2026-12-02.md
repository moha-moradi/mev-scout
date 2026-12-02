# Discovery backends — Avalanche (Benchmark C)

- **Date:** 2026-12-02
- **Status:** measured timings on one public provider; **no independent ground truth**, so missed-event recall is not claimed
- **Harness:** `core/examples/discovery_backend_bench.rs`
- **Provider:** `https://avalanche-c-chain-rpc.publicnode.com` (PublicNode)
- **Config:** `bench/acquisition/w1-publicnode.toml` (chain `avalanche`, 10 RPS for these runs, batch 64)

## Raw artifacts

| Artifact | Range | Notes |
|---|---|---|
| `bench/acquisition/discovery-backends-avalanche-2026-12-01.json` | `99833048..99833397` (350) | first run; block-receipts capability probed `unsupported` |
| `bench/acquisition/discovery-backends-avalanche-w1-10.json` | `99833048..99833057` (10) | short warm-up |
| `bench/acquisition/discovery-backends-avalanche-w1-2026-12-02.json` | `101879763..101880762` (1,000) | W1 window; all three backends measured |
| `bench/acquisition/discovery-backends-avalanche-2026-12-02.json` | `99833048..99833397` (350) | rerun after the W1 run; shows provider-cooldown behaviour |

## Method

Each run freezes an explicit `from_block`/`to_block` pair and measures three
paths against the same configured factory set:

1. batched `eth_getBlockReceipts` (block + receipts in one batch), and
2. `eth_getBlockByNumber` + batched `eth_getTransactionReceipts`, and
3. address-filtered `eth_getLogs`.

`matched_creation_logs` / `canonical_pools` count **factory-creation decodes
only**. DEX activity logs (`Swap`/`Mint`/`Burn`) are deliberately not counted
here; the production receipts scan considers both. No reference files were
supplied, so the harness records no reference-scoped missed events.

## Capability and harness notes

- **The block-receipts capability probe is not stable evidence.** It returned
  `unsupported` on 2026-12-01 and `true` on 2026-12-02, where a full 1,000-block
  window then measured cleanly. Treat a measured window as authoritative and a
  probe-only `false` as inconclusive.
- **PublicNode caps `eth_getLogs` filters at 10 addresses** (`-32602`). The
  Avalanche config has 12 factory addresses, so the first W1 `getLogs` run
  failed all 16 windows while the recursive split kept re-sending 12 addresses.
  The harness now chunks the factory set into groups of 10
  (`core/examples/discovery_backend_bench.rs`); the 2026-12-02 artifacts use
  the fix. The old failure was a provider filter cap, not a node outage.
- **`canonical_pools` is 0 in every run, and that is a true zero creation
  observation.** A direct creation-topic `eth_getLogs` sweep over the W1 range
  (≤10-address chunks) also returned 0 `PairCreated`/`PoolCreated` logs. The
  75-pool W1 inventory came from activity logs, which this creation-only
  harness does not count.

## Results

Throughput is `blocks / elapsed`; `failed` counts incomplete windows (for the
transaction-receipt path, one count per failed block).

| Run | Backend | Blocks | Elapsed | Blocks/s | RPC attempts | Failed | p50 / p99 (ms) | Response bytes | CPU (ms) | Peak heap Δ |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 12-01 350 | block receipts | 0 | — | — | 0 | 0 | — | 0 | — | 0 |
| 12-01 350 | tx receipts | 191 | 112.4 s | 1.70 | 382 | 160 | 187 / 1,026 | 2.39 MB | 4,157 | 593 KB |
| 12-01 350 | `getLogs` | 350 | 4.6 s | 75.8 | 6 | 0 | 186 / 3,665 | 0 | 93 | 41 KB |
| 12-01 10 | tx receipts | 10 | 12.5 s | 0.80 | 20 | 0 | 217 / 3,813 | 275 KB | 375 | 332 KB |
| 12-01 10 | `getLogs` | 10 | 1.7 s | 5.81 | 3 | 0 | 214 / 1,316 | 0 | 16 | 0.7 KB |
| **12-02 W1 1,000** | **block receipts** | **1,000** | **6.9 s** | **145.5** | **16** | **0** | **382 / 1,146** | **12.63 MB** | **1,610** | **2.44 MB** |
| **12-02 W1 1,000** | tx receipts | 1,000 | 254.4 s | 3.93 | 1,999 | 0 | 103 / 932 | 7.19 MB | 2,140 | 466 KB |
| **12-02 W1 1,000** | `getLogs` | 1,000 | 9.4 s | 106.8 | 32 | 0 | 117 / 4,844 | 0 | 47 | 18 KB |
| 12-02 350 | block receipts | 350 | 8.6 s | 40.7 | 6 | 0 | 668 / 5,873 | 7.41 MB | 625 | 3.43 MB |
| 12-02 350 | tx receipts | 1 | 5.1 s | 0.19 | 2 | 350 | 4,987 / 4,987 | 0 | 0 | 14 KB |
| 12-02 350 | `getLogs` | 350 | 12.7 s | 27.6 | 12 | 0 | 186 / 10,438 | 0 | 16 | 125 KB |

`response_bytes = 0` on the `getLogs` rows is a metrics gap in the harness, not
proof that the responses were empty.

## Observations

1. **Batched `eth_getBlockReceipts` is the best bulk path.** On the 1,000-block
   W1 window it completed every window at 145.5 blocks/s and 12.63 MB, roughly
   37× the transaction-receipt throughput. It is the right primary backend for
   the historical backfill.
2. **`eth_getLogs` is competitive but provider-constrained.** It is cheap in
   CPU/heap and reached 106.8 blocks/s on 1,000 blocks, but it needs the
   ≤10-address chunking, has a long p99 tail (4.8–10.4 s), and a failed address
   group marks the whole window incomplete. Use it as a complementary path, not
   a replacement.
3. **Per-transaction receipt fetching is not viable for bulk.** It was
   0.80–3.93 blocks/s in the successful runs, and the 12-02 350-block rerun
   collapsed to 1 block before the provider put the endpoint into cooldown
   (350 failed windows). The failure is provider throttling, not decoding.
4. **Run variance is dominated by provider state.** The same 350-block range
   measured 75.8 blocks/s for `getLogs` on 12-01 and 27.6 blocks/s on 12-02;
   transaction receipts were complete in one run and unusable in the next.
   These are spot measurements, not SLAs.
5. **The harness measures creation events only.** Any statement about
   "discovery completeness" here is scoped to factory creation. A like-for-like
   activity comparison is follow-up work.
6. **Debug build.** Heap/CPU numbers are useful for relative comparison only;
   they are not production release-build memory evidence.

## Recommendation

- Primary: **PublicNode batched `eth_getBlockReceipts`**.
- Secondary: **address-filtered `eth_getLogs`**, chunked to ≤10 addresses.
- Fallback: Dwellir, only when PublicNode is unavailable; the 2026-11-28 pilot
  already showed Dwellir receipts runs are incomplete under load.
- `eth_getTransactionReceipts` only for small windows where block receipts are
  genuinely unsupported.
- The 30-day backfill remains **not approved**. Extrapolating the W1 145.5
  blocks/s gives ~2.5 h for 1,296,000 blocks, but provider throttling makes
  4–6 h the realistic planning range; run it only after explicit approval.

## Gaps

- No independent Tier A/B reference set, so no missed-event recall or true
  completeness claim.
- Creation-only decoding; activity-based discovery is not timed here.
- One provider, one region, one run per range, debug build.
- The capability probe for block receipts is inconsistent across days and
  should not be used as standalone evidence.
