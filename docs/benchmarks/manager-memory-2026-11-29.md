# Manager memory benchmark — 2026-11-29

> **Release follow-up:** `docs/benchmarks/manager-memory-release-2026-12-01.md`
> records the same 20k-pool scenario on a release build with RSS/peak fields.
> The debug-only caveat below still applies to this file.

## Command

```bash
cargo run -j 2 -p mev-scout-core --example manager_memory_bench -- \
  --pools 20000 --budget-mb 16 \
  --out bench/acquisition/manager-memory-2026-11-29.json
```

## Result

| Metric | Value |
|---|---:|
| Synthetic pools requested/built | 20,000 / 20,000 |
| Build time | 5,031 ms |
| Manager structural estimate before guard | 28,451,968 bytes (27.13 MiB) |
| Tracked process heap before guard | 34,391,920 bytes (32.79 MiB) |
| Configured guard | 16 MiB |
| Deferred low-liquidity pools | 13,513 |
| Remaining pools | 6,487 |
| Manager structural estimate after guard | 7,536,640 bytes (7.19 MiB) |
| Tracked process heap after guard | 9,242,800 bytes (8.81 MiB) |

The guard removes pools in ascending liquidity order, rebuilds canonical/token indexes, shrinks the pool map and invalidates the pair cache. Live logs the deferred count; truncation is never silent.

## Caveats

- The historical run recorded only allocator-tracked heap; OS RSS/peak working-set fields were added to the harness afterwards and have not been measured in this artifact.
- The manager counter is the structural estimate used by `max_manager_memory_mb`.
- The run used a debug build and a deterministic 50/50 V2/V3 synthetic universe with 17 ticks per V3 pool.
- Production tuning should repeat the benchmark with release builds and the real chain/venue mix.
