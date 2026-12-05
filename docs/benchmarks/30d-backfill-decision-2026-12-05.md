# Decision: 30-day Avalanche backfill remains deferred (2026-12-05)

- **Status:** deliberately **not run**.
- **Decision:** keep the 30-day Avalanche Stage 1 backfill deferred until a
  concrete question requires it and a separate approval is given.
- **Authority:** `docs/POOL_DISCOVERY_REDESIGN_PLAN.md` (status line) and
  `docs/benchmarks/avalanche-backfill-pilot.md` (A Gate).
- **Existing artifact:** only the zero-byte aborted
  `bench/stage1-30d/stage1-receipts_publicnode-30d.json` is retained.

## Why defer (not a skipped prerequisite)

- Stage 1 is already complete for the decision it was measuring (PublicNode
  batched `eth_getBlockReceipts` selected as the backend); the 30-day run is a
  separately approved benchmark, not a Stage 2 prerequisite.
- A 30-day factory-creation scan only finds pools created in that window. It
  does not by itself produce a full-universe inventory; that still needs the
  bootstrap mix + longer targeted scans described in the plan.
- There is currently no open evidence question whose answer depends on the
  30-day window. Spending the run now would produce an artifact without a
  consumer.

## Pre-flight checklist (only when approval is given)

1. Explicit user approval for the 30-day run.
2. Confirm RPC/env: the harness defaults to PublicNode
   (`https://avalanche-c-chain.publicnode.com`) and accepts a config via
   `--config mev-scout.local.toml`; confirm the intended provider/quota tier.
3. Confirm free disk space for `bench/stage1-30d` (SQLite cache + receipt
   artifacts across ~30 days of Avalanche C-Chain blocks).
4. Confirm expected wall-clock (target 4-6 h) and whether the run may continue
   unattended/resumable.
5. Record `--credits-used <dashboard-value>` from the provider dashboard so
   quota accounting is captured.

## Command (unchanged, for reference only)

```bash
cargo run -p mev-scout-core --example stage1_avalanche_bench -- \
  receipts_publicnode 30d --out bench/stage1-30d \
  --config mev-scout.local.toml --repeat 1 --credits-used <dashboard-value>
```

If the full run exceeds the 4-6 h target, record the measured bottleneck and
take the least complex fallback from the plan instead of adding deferred
infrastructure.

## Out of scope for this decision

- No code changes.
- No RPC calls.
- No new artifacts beyond this decision record.
