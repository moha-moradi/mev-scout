# Manager memory benchmark — real venue mix — 2026-12-03

- **Status:** measured on a release build; **real venue mix replicated** from a
  committed receipt-scope snapshot. Still not a full-universe inventory.
- **Harness:** `core/examples/manager_memory_bench.rs` (`--from-snapshot`)
- **Input snapshot:** `bench/reference/avalanche-w1-snapshot-2026-12-02.json`
  (33 real Avalanche pools from the W1 receipts window, Tier D snapshot)
- **Raw artifact:** `bench/acquisition/manager-memory-real-mix-2026-12-03.json`
- **Earlier synthetic run:** `docs/benchmarks/manager-memory-release-2026-12-01.md`

## What changed

The earlier release report used a deterministic 50/50 V2/V3 synthetic universe
with a fixed 17-tick V3 layout and a single 3000 fee tier. That was enough to
exercise the guard but not to represent a real venue mix.

The harness now accepts `--from-snapshot <pool_snapshot_export.json>`. It rebuilds
each exported pool (kind, fee, reserves, `sqrt_price_x96`, tick, liquidity, tick
map, tokens) and replicates the snapshot cyclically to the requested pool count,
rewriting only the pool address so every manager entry stays unique. The real
venue, fee and tick-layout distribution is therefore preserved.

## Input mix

| Dimension | Value |
|---|---|
| Snapshot pools | 33 (19 V2, 14 V3) |
| Snapshot tier | `D_receipt_scope_snapshot` (W1 receipts window) |
| Fee tiers present | 10, 30, 100, 300, 350, 500, 2500, 3000, 7000 |
| V3 tick counts | 0 (28 pools), 1, 4, 13, 15 |
| Replication factor | 607× (20,000 / 33) |
| Replicated mix | 11,515 V2 (57.6%) / 8,485 V3 (42.4%) |

## Command

```bash
cargo run --release -p mev-scout-core --example manager_memory_bench -- \
  --pools 20000 --budget-mb 16 \
  --from-snapshot bench/reference/avalanche-w1-snapshot-2026-12-02.json \
  --out bench/acquisition/manager-memory-real-mix-2026-12-03.json
```

## Result

| Metric | Value |
|---|---:|
| Requested / built pools | 20,000 / 20,000 |
| Build time | 623 ms |
| Manager structural estimate before guard | 23,524,728 bytes (22.43 MiB) |
| Allocator-tracked process heap before guard | 27,503,172 bytes (26.23 MiB) |
| Process RSS before guard | 36,630,528 bytes (34.93 MiB) |
| Process peak RSS | 39,776,256 bytes (37.93 MiB) |
| Configured manager guard | 16 MiB |
| Deferred low-liquidity pools | 10,582 |
| Remaining pools | 9,418 |
| Manager structural estimate after guard | 11,527,608 bytes (10.99 MiB) |
| Allocator-tracked process heap after guard | 13,378,860 bytes (12.76 MiB) |
| Process RSS after guard | 23,400,448 bytes (22.32 MiB) |
| Process peak RSS after guard | 46,358,528 bytes (44.21 MiB) |

## Comparison with the synthetic release run

| Metric | Synthetic (2026-12-01) | Real mix (2026-12-03) |
|---|---:|---:|
| Universe | 50/50 V2/V3, fixed 3000 fee, 17 ticks | W1 snapshot, 57.6/42.4 V2/V3, 9 fee tiers, real tick maps |
| Build time | 694 ms | 623 ms |
| Manager estimate before guard | 27.13 MiB | 22.43 MiB |
| Tracked heap before guard | 32.79 MiB | 26.23 MiB |
| RSS before guard | 42.47 MiB | 34.93 MiB |
| Deferred / remaining | 13,513 / 6,487 | 10,582 / 9,418 |
| Manager estimate after guard | 7.19 MiB | 10.99 MiB |

The real-mix universe is **smaller per pool before the guard** (real V3 pools in
this snapshot carry few ticks vs the synthetic 17) but **retains more pools
after the same 16 MiB guard** (9,418 vs 6,487), because fewer pools sit above the
low-liquidity cutoff. Peak RSS again shows the allocator high-water mark is not
returned to the OS after trimming.

## Caveats

- **Replicated, not full-universe.** 33 real pools are cycled to 20,000; the mix
  is real, but the universe is not an independent full-inventory sample. The
  deferred count is driven by the low-liquidity truncation order, which
  replication can bias (every 33-pool template recurs 607 times).
- The snapshot is Tier D / W1 receipts scope and contains only V2 and V3 pools;
  Trader Joe LB, Curve NG, Blackhole, Balancer and V4 families are excluded by
  the snapshot exporter and by the manager's V2/V3 only memory estimate.
- `manager_estimated_bytes` is the structural estimate used by the Live guard,
  not allocator overhead.
- RSS/peak fields are native OS counters where the platform provides them.
- This does not replace a full-inventory Tier A memory run.

## Reproduction

```powershell
# The snapshot is committed; regenerate it with pool_snapshot_export against the
# W1 inventory if needed, then:
cargo run --release -p mev-scout-core --example manager_memory_bench -- `
  --pools 20000 --budget-mb 16 `
  --from-snapshot bench\reference\avalanche-w1-snapshot-2026-12-02.json `
  --out bench\acquisition\manager-memory-real-mix-2026-12-03.json
```

## Remaining work

A true full-inventory Tier A memory run still needs a large, non-replicated
inventory. The `--from-snapshot` path is the input mechanism; feeding it a
full-universe snapshot is the remaining step.
