# Manager memory benchmark - release build - 2026-12-01

- **Status:** measured on a release build; synthetic 20k-pool universe, not a real venue mix
- **Harness:** `core/examples/manager_memory_bench.rs`
- **Raw artifact:** `bench/acquisition/manager-memory-release-2026-12-01.json`
- **Earlier debug run:** `docs/benchmarks/manager-memory-2026-11-29.md`

## Command

```bash
cargo run -j 2 --release -p mev-scout-core --example manager_memory_bench -- \
  --pools 20000 --budget-mb 16 \
  --out bench/acquisition/manager-memory-release-2026-12-01.json
```

## Result

| Metric | Value |
|---|---:|
| Synthetic pools requested / built | 20,000 / 20,000 |
| Build time | 694 ms |
| Manager structural estimate before guard | 28,452,008 bytes (27.13 MiB) |
| Allocator-tracked process heap before guard | 34,391,928 bytes (32.79 MiB) |
| Process RSS before guard | 44,531,712 bytes (42.47 MiB) |
| Process peak RSS | 45,228,032 bytes (43.13 MiB) |
| Configured manager guard | 16 MiB |
| Deferred low-liquidity pools | 13,513 |
| Remaining pools | 6,487 |
| Manager structural estimate after guard | 7,536,680 bytes (7.19 MiB) |
| Allocator-tracked process heap after guard | 9,242,808 bytes (8.81 MiB) |
| Process RSS after guard | 19,558,400 bytes (18.65 MiB) |
| Process peak RSS after guard | 45,330,432 bytes (43.23 MiB) |

The guard removes pools in ascending liquidity order, rebuilds the canonical
and token indexes, shrinks the pool map, and invalidates the pair cache. The
Live path logs the deferred count; truncation is never silent.

## Comparison with the debug run

| Metric | Debug (2026-11-29) | Release (2026-12-01) |
|---|---:|---:|
| Build time | 5,031 ms | 694 ms |
| Manager estimate before guard | 27.13 MiB | 27.13 MiB |
| Tracked heap before guard | 32.79 MiB | 32.79 MiB |
| RSS before guard | not recorded | 42.47 MiB |
| Peak RSS | not recorded | 43.13 MiB |
| Deferred / remaining | 13,513 / 6,487 | 13,513 / 6,487 |

The release run keeps the same structural result and adds the OS working-set
fields. The peak RSS values show that the process does not return the
pre-guard allocation high-water mark to the OS after the guard trims the
manager; the remaining RSS is an allocator/high-water artifact, not retained
pool state.

## Caveats

- The universe is deterministic and synthetic: 50/50 V2/V3 pools with 17 ticks
  per V3 pool. It is **not** a real Avalanche venue mix.
- `manager_estimated_bytes` is the structural estimate used by
  `max_manager_memory_mb`; it is not a measurement of allocator overhead.
- RSS/peak fields are native OS counters where the platform provides them.
- The run does not prove memory behaviour for a full-inventory Tier A universe;
  that requires a real inventory large enough to exercise the guard with the
  production mix.

## Remaining work

A real venue-mix run now exists:
`docs/benchmarks/manager-memory-real-mix-2026-12-03.md` uses the committed W1
snapshot via the new `--from-snapshot` mode (a 607× replication of 33 real
pools). A true full-inventory Tier A run (large, non-replicated inventory) is
still open; feeding a full-universe snapshot to `--from-snapshot` is the
remaining step.
