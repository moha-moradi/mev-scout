# MEV Explorer Narrowing Refactor — State & Remaining Work

Branch: `main` (HEAD `3ad8b62`), all changes uncommitted.
Goal: narrow the realized-MEV explorer to `ArbAtomic` + `Liquidation` only
(remove Jit / Skim / Utility / reward / liquidity-action paths).

## ✅ Done (safe stopping point — everything below compiles & is green)

### Types / classify
- `MevKind` reduced to `ArbAtomic` + `Liquidation`; `has_backrun_tag()` kept;
  `is_forensic_action()` / `utility_subkind()` removed.
- Classify pipeline keeps only `classify_liquidations`, `classify_arbs`,
  `classify_backruns`, `TxClaims` (liq/arb precedence), `normalize_confidence()`.
- Deleted: `classify/jit.rs`, `classify/skim.rs`, `classify/actions.rs`,
  `classify/claims.rs` (orphaned), `jit_accounting.rs`, `skim_evidence.rs`.
- `strategy_tags.rs`: `claim_and_sell_token()` + its tests removed.
- `classify/mod.rs`: dead `RouteProvenance` removed; `BlockContext.v2_like_pools`
  field removed (also removed from `ingest.rs` wiring and `test_fixtures.rs`,
  incl. unused `jit()` fixture and `block_with_v2()` helper).
- `classify/gas.rs`: **fixed broken `has_gas()`** — it read `details.gas_cost_usd`
  which nothing ever wrote, so it always returned `false` and silently downgraded
  paired liquidations from `Exact` to `Inferred`. Now reads the real
  `MevEvent.gas_cost_wei` field (filled by `tx_gas_cost_wei` at classify time).

### Decode
- LB/V2-pair/keeper/epoch decode+collect paths removed from the live pipeline;
  oracle / reserve / rate-cache / Gmx / liquidation / buycollateral / flashloan /
  swap / transfer decoders kept. Legacy `decode/jit.rs` + `decode/actions.rs`
  masked under `#![allow(dead_code)]` (see "Remaining" — delete later).

### Store
- `store/jit_positions.rs` deleted; JIT APIs removed.
- `store/pnl.rs` fully rewritten with restored HEAD pricing semantics
  (route_json, profit_tokens details, `(total > 0).then_some(total)`,
  `note_pricing_issue` always sets `usd_approximate = true`); FOT block inserts
  `approximate_reason` directly for `dashboard/evidence.rs`.
- Old-DB kinds are read-only compatible; dashboard forensic filter restored in
  `load_ops_window` (string-based retain, no MevKind dependency).

### Tests removed (as planned)
- `baseline_skim`, `baseline_jit`, `p1_5_keeper_execution`, `p3_1_lb_bin_jit`,
  `p3_13_claim_and_sell`. Flash-arb (`p0_4`), liquidation / buycollateral /
  backrun / arb tests kept.

### Verified status
- `cargo test -p mev-scout-core --lib explorer` → **218 passed / 0 failed / 1 ignored**
- `cargo test -p mev-scout-core --test explorer_golden` → 2 passed
- `cargo check -p mev-scout-cli` → clean
- `core/tests/causal_fp_corpus.rs` → **1 failed: FP gate only** (see below)

## ⚠️ The one failing test — `causal_fp_corpus::causal_classifier_offline_fp_gate`

**Not a classifier regression.** Root cause = stale seed data:

- The test header cites hand-hunted cache windows `95681722..=95682322` and
  `98415954..=98416254`, but `cache/explorer-avalanche.sqlite` was regenerated
  2026-12-7 and now covers blocks `99833048..102440022` (old windows gone;
  cache is gitignored).
- The single flagged "FP" (block `102244489` tx 5, searcher
  `0xAC13...694e`, ~0.136 WAVAX profit, closed DAI_E→WAVAX→DAI_E cycle across
  two pools, flash-swap-style transfer logs, backrun tag) looks like a **real**
  atomic arb, not a hallucination. Neighbour txs 4/6 also swap the same pools,
  consistent with a causal backrun.
- Arb/backrun logic was audited via diff: unchanged by the refactor (only API
  renames `input.txs`→`input.facts.txs`, `input.block`→`input.block_number`).

**Decision needed** (pick one):
1. Regenerate/re-hunt the seed cache so ground truth is verified zero-FP for the
   new block range, keep gate = 0.
2. Update the test header + gate for the current cache, documenting the one
   flagged event as a confirmed-real arb (gate = 1 with justification).
3. Confirm with data owner which seed is authoritative.

Do **not** touch classifier logic to force the gate green — classification is correct.

## 🔲 Remaining work (deferred cleanup — larger store/dashboard surgery)

### 1. JIT/skim leftovers in store & dashboard
- `dashboard/mod.rs`: `JitOpenRow` (~L365), `load_jit_open` (~L1089), skim
  filter (~L657); file still has `#![allow(dead_code)]` (same in `dashboard/csv.rs`).
- `store/query.rs`: skim/jit/utility filters + columns.
- `dashboard/reduce.rs`: jit/utility slices.
- `store/schema.rs`: JIT tables (keep read-compat for old DBs!).
- `store/reprice.rs`: `reprice_jit` stub (~L105).
- `reject.rs`: `SkimPoolNotV2Like` / `Skim*` reject reasons (~L124).

### 2. Dead facts/decoders
- `types.rs` (~L482–563): `JitFact`, LB batch/accumulator, V2-pair-op,
  reward-claim, keeper, epoch-reward facts — remove once no decoder writes them.
- `decode/jit.rs`, `decode/actions.rs`: delete + drop `#![allow(dead_code)]`
  from `decode/mod.rs` header.
- Epoch-reward decode + `ArbTagOpts::epoch_*` fields — decide keep/remove.

### 3. `PoolViews` trimming (needs caller updates)
- `ingest.rs` `PoolViews.v2_like` / `.epoch_venue` / `.fee_bps` are no longer
  read anywhere in ingest. Struct is `pub` and constructed in:
  - `core/tests/explorer_corpus.rs` (L843, 1236, 1308, 1394, 1543)
  - `core/tests/explorer_tag_coverage.rs` (L114)
  - `cli/src/commands/explorer/backfill.rs` (L119)
  Remove fields + update all call sites together.

### 4. Final gate
- `cargo test -p mev-scout-core` fully green (incl. resolving the FP gate item).
- `cargo check --workspace`.
- Then commit (currently 48 changed/deleted files uncommitted).

## Useful commands

```powershell
cargo test -p mev-scout-core --lib explorer
cargo test -p mev-scout-core --test explorer_golden
cargo test -p mev-scout-core --test causal_fp_corpus
cargo check -p mev-scout-cli
```

Note: `cargo test` accepts only one filter arg; PowerShell shows NativeCommandError
noise on stderr but "test result: ok" = success.