# MEV Explorer Narrowing Refactor — State & Remaining Work

Branch: `main` (HEAD after cleanup commit `a1b20e1`), working tree may contain doc/cleanup edits.
Goal: narrow the realized-MEV explorer to `ArbAtomic` + `Liquidation` only
(remove Jit / Skim / Utility / reward / liquidity-action paths where safe).

## ✅ Done

### Types / classify
- `MevKind` reduced to `ArbAtomic` + `Liquidation`; `has_backrun_tag()` kept.
- `is_forensic_action()` / `utility_subkind()` removed.
- Classify pipeline keeps only `classify_liquidations`, `classify_arbs`,
  `classify_backruns`, `TxClaims` (liq/arb precedence), `normalize_confidence()`.
- Deleted: `classify/jit.rs`, `classify/skim.rs`, `classify/actions.rs`,
  `classify/claims.rs` (orphaned), `jit_accounting.rs`, `skim_evidence.rs`.
- `strategy_tags.rs`: `claim_and_sell_token()` + its tests removed.
- `classify/mod.rs`: dead `RouteProvenance` removed; `BlockContext.v2_like_pools`
  removed (also from `ingest.rs` wiring / fixtures; unused `jit()` fixture and
  `block_with_v2()` helper removed).
- `classify/gas.rs`: fixed broken `has_gas()` to read `MevEvent.gas_cost_wei`
  (real field set by `tx_gas_cost_wei`) instead of stale `details.gas_cost_usd`.

### Decode
- LB/V2-pair/keeper legacy decode/action paths removed from the live pipeline;
  oracle / reserve / rate-cache / GMX / liquidation / buycollateral / flashloan /
  swap / transfer decoders remain.
- Legacy `decode/jit.rs` and `decode/actions.rs` files are gone.
- `decode/mod.rs` header was cleaned up to match the narrowed scope.

### Store / dashboard
- `store/jit_positions.rs` deleted; JIT APIs removed.
- `store/pnl.rs` rewritten with restored HEAD pricing semantics
  (route_json, profit_tokens details, `(total > 0).then_some(total)`,
  `note_pricing_issue` always sets `usd_approximate = true`); FOT block inserts
  `approximate_reason` directly for `dashboard/evidence.rs`.
- Old-DB kinds are read-only compatible; dashboard forensic filter restored in
  `load_ops_window` (string-based retain, no `MevKind` dependency).
- Dashboard/store cleanup done: removed `JitOpenRow`/`load_jit_open` from
  `dashboard/mod.rs`, removed skim-only report filters from `store/query.rs`,
  removed dead `reprice_jit` stub from `store/reprice.rs`, removed dead
  `Skim*`/`JitPairingUnmatched` reject reasons and reducer ladder entries.
- Dead fact types removed from `types.rs` (`JitFact`, V2-pair/LB batch/accumulator
  reward-claim leftovers no longer referenced).

### Tests removed (as planned)
- `baseline_skim`, `baseline_jit`, `p1_5_keeper_execution`, `p3_1_lb_bin_jit`,
  `p3_13_claim_and_sell` removed. Flash-arb (`p0_4`), liquidation/buycollateral/
  backrun/arb tests kept.

### Verified status (current workspace)
- `cargo test -p mev-scout-core --lib explorer` ✅ passes
- `cargo test -p mev-scout-core --test explorer_golden` ✅ passes
- `cargo test -p mev-scout-core --test causal_fp_corpus` ✅ passes
- `cargo test -p mev-scout-core` ✅ passes
- `cargo check --workspace` ✅ passes

## ⚠️ Notes / intentionally deferred

### `causal_fp_corpus` note (historical)
The previous version of this document reported `causal_classifier_offline_fp_gate`
as failing due stale cache/seed data. On the current workspace it passes.
Do **not** change classifier logic to force this test; if it fails again, treat
as seed/cache-ground-truth drift first and verify with data.

### Epoch-reward / GMX-ADL tag path (decision: intentionally kept for now)
`EpochRewardFact` / `decode_epoch_reward` / `epoch_reward_tokens` and GMX ADL
signal plumbing are still used by arb strategy tagging (`strategy_tags`,
`classify/arb.rs`, `classify/mod.rs`, `decode/signals.rs`, `types.rs`).
Removing them is behavior-changing (drops `epoch_transition`/related tag evidence),
not dead-code cleanup. Keep for now unless product scope explicitly says to remove
reward-tag evidence too; if removed later, do it in a dedicated behavior-change pass
with tests updated.

### Schema read-compat (intentional)
`core/src/explorer/store/schema.rs` still contains legacy JIT tables/migrations and
legacy kind strings for old-DB read compatibility. Do not remove unless there is a
planned migration/compatibility decision.

### Minor non-blocking cleanup (optional)
- `core/src/explorer/dashboard/reduce.rs` still contains some legacy `jit`/`utility`
  labels in unit-test fixtures/examples. They do not affect runtime behavior; rename
  to `arb_atomic`/`liquidation` when convenient.

## Useful commands

```powershell
cargo test -p mev-scout-core --lib explorer
cargo test -p mev-scout-core --test explorer_golden
cargo test -p mev-scout-core --test causal_fp_corpus
cargo test -p mev-scout-core
cargo check --workspace
```

Note: `cargo test` accepts only one filter arg; PowerShell may show
`NativeCommandError` noise on stderr, but `test result: ok` means success.
