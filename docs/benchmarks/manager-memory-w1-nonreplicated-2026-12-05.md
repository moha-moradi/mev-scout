# Manager memory — real Avalanche W1 snapshot, non-replicated (2026-12-05)

- **Date:** 2026-12-05
- **Artifact:** `bench/acquisition/manager-memory-w1-nonreplicated-2026-12-05.json`
- **Snapshot source:** `bench/reference/avalanche-w1-snapshot-2026-12-02.json` (real exported on-chain state, Avalanche C-Chain, block `101880762`, 33 pools: 19 V2 / 14 V3)
- **Command:** `cargo run -q -p mev-scout-core --example manager_memory_bench -- --from-snapshot bench/reference/avalanche-w1-snapshot-2026-12-02.json --pools 33 --out ...`

## Result (run as recorded)

| Metric | Value |
|---|---:|
| requested/built pools | 33 / 33 |
| universe source | `real_snapshot_replicated` (replicas=1) |
| snapshot pools / mix | 33 (19 V2, 14 V3) |
| manager estimated bytes | 47,080 |
| process heap allocated bytes | 71,982 |
| process RSS / peak RSS | 3,989,504 / 3,993,600 |
| budget / deferred | 0 / 0 |

## Caveat

This is a **real venue-mix, non-replicated** run (replicas=1) but it is **small (33 pools)** because the source is the existing W1 Tier-D snapshot. It does **not** satisfy the plan’s remaining gap for a **production-scale / full-inventory (large) real venue-mix memory run**. A larger real exported inventory snapshot is still needed.

An attempted export from `bench/acquisition/creation-windows-publicnode.sqlite` at block `101344800` returned `0` exportable pools (`108` requested, `108` skipped, `172` zero-token inventory rows skipped) because that inventory’s rows are not exportable as V2/V3 state snapshots in the same way; see the failed export metadata captured during the attempt.
