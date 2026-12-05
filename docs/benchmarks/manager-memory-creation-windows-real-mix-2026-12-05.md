# Manager memory — real Avalanche creation-windows snapshot mix (2026-12-05)

- **Date:** 2026-12-05
- **Source snapshot (real, exported):** `bench/reference/avalanche-creation-windows-snapshot-2026-12-05.json`
  - chain: Avalanche C-Chain (`43114`), block `101880762`
  - exported: **90 pools** (66 V2 / 24 V3), requested 108, skipped 18 (timeouts/refetch misses), zero-token rows skipped: 0
  - source DB: `bench/acquisition/creation-windows-publicnode.sqlite` (receipt/factory discovery output)

## Runs

### A) Non-replicated (real mix, replicas=1)
- Artifact: `bench/acquisition/manager-memory-creation-windows-real-mix-2026-12-05.json`
- Command:
  - `cargo run -q -p mev-scout-core --example manager_memory_bench -- --from-snapshot bench/reference/avalanche-creation-windows-snapshot-2026-12-05.json --pools 90 --out bench/acquisition/manager-memory-creation-windows-real-mix-2026-12-05.json`

| Metric | Value |
|---|---:|
| requested/built pools | 90 / 90 |
| universe source | `real_snapshot_replicated` (replicas=1) |
| snapshot pools / mix | 90 (66 V2, 24 V3) |
| manager estimated bytes | 93,496 |
| process heap allocated bytes | 136,960 |
| process RSS / peak RSS | 4,083,712 / 4,087,808 |

### B) Larger stress run using larger real snapshot source (replicated to 20k)
- Artifact: `bench/acquisition/manager-memory-creation-windows-real-mix-20k-2026-12-05.json`
- Command:
  - `cargo run -q -p mev-scout-core --example manager_memory_bench -- --from-snapshot bench/reference/avalanche-creation-windows-snapshot-2026-12-05.json --pools 20000 --budget-mb 16 --out bench/acquisition/manager-memory-creation-windows-real-mix-20k-2026-12-05.json`

| Metric | Value |
|---|---:|
| requested/built pools | 20,000 / 20,000 |
| universe source | `real_snapshot_replicated` (replicas=223) |
| snapshot mix | 14,667 V2 / 5,333 V3 |
| manager estimated bytes | 22,841,112 |
| process heap allocated bytes | 26,134,150 |
| RSS / peak RSS | 30,650,368 / 38,117,376 |
| budget / deferred / remaining | 16 MB / 10,196 / 9,804 |

## Caveat

- Run A is **real and non-replicated** but still **small (90 pools)**.
- Run B uses a **larger real venue-mix source snapshot** (90 pools) than the previous 33-pool W1 source, but it is still **replicated** to reach 20k and therefore is **not** a full-universe real inventory memory measurement.
- The plan gap remains open: a **production-scale / full-inventory real venue-mix memory run** (non-replicated real inventory at scale).
