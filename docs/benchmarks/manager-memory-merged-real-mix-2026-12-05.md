# Manager memory (merged real Avalanche snapshot, 2026-12-05)

- **Date:** 2026-12-05
- **Input:** `bench/reference/avalanche-merged-real-snapshot-2026-12-05.json` (union of two existing real Avalanche snapshots at block `101880762`; 107 unique pools: 77 V2 / 30 V3; NOT full-universe Tier A)
- **Runs (16 MB budget):**
  - Non-replicated (`--pools 107`, replicas=1): `bench/acquisition/manager-memory-merged-real-nonreplicated-2026-12-05.json`
  - Replicated stress (`--pools 200`, replicas=2): `bench/acquisition/manager-memory-merged-real-mix-2026-12-05.json`
- **Caveat:** real venue/fee/tick mix preserved from local snapshots, but this is still a small merged snapshot (107 pools), not a production full-inventory universe. Replicated run is stress-only.

## Acceptance (2026-12-05): current best real non-replicated evidence

- **Accepted as-is for now.** The 107-pool non-replicated run is the largest
  *real, non-replicated* memory artifact that exists locally, so it is adopted
  as the current scope-limited evidence instead of chasing a larger synthetic
  or replicated number.
- **Recorded result (non-replicated, 16 MB budget):** requested/built `107/107`,
  manager structural estimate `96,568 B`, allocator-tracked heap `143,090 B`,
  process RSS `4,112,384 B`, peak RSS `4,116,480 B`, `deferred_pools=0`.
- **Explicitly still open:** production-scale real full-inventory memory
  evidence (thousands+ real pools across the configured venue mix). The
  replicated `--pools 200` run remains stress-only and is not a substitute.
- **Dependency:** a larger real run needs a larger real V2/V3 state snapshot,
  which in turn depends on the full-universe Tier A frozen inventory plan
  (`docs/POOL_DISCOVERY_FULL_UNIVERSE_TIER_A_PLAN.md`). Memory evidence should
  be regenerated *after* that inventory exists rather than scaling replication
  now.
