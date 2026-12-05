# Manager memory (merged real Avalanche snapshot, 2026-12-05)

- **Date:** 2026-12-05
- **Input:** `bench/reference/avalanche-merged-real-snapshot-2026-12-05.json` (union of two existing real Avalanche snapshots at block `101880762`; 107 unique pools: 77 V2 / 30 V3; NOT full-universe Tier A)
- **Runs (16 MB budget):**
  - Non-replicated (`--pools 107`, replicas=1): `bench/acquisition/manager-memory-merged-real-nonreplicated-2026-12-05.json`
  - Replicated stress (`--pools 200`, replicas=2): `bench/acquisition/manager-memory-merged-real-mix-2026-12-05.json`
- **Caveat:** real venue/fee/tick mix preserved from local snapshots, but this is still a small merged snapshot (107 pools), not a production full-inventory universe. Replicated run is stress-only.
