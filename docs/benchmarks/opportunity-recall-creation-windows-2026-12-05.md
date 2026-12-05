# Opportunity recall (Avalanche creation-windows snapshot, Tier D scope) — 2026-12-05

- **Date:** 2026-12-05
- **Input snapshot:** `bench/reference/avalanche-creation-windows-snapshot-2026-12-05.json` (chain 43114, block `101880762`, 90 exported pools / 108 requested / 18 skipped)
- **Artifact:** `bench/acquisition/opportunity-recall-creation-windows-2026-12-05.json`
- **Command:** `cargo run -q -p mev-scout-core --example opportunity_recall_bench -- --snapshot bench/reference/avalanche-creation-windows-snapshot-2026-12-05.json --run-detector --max-routes 20000 --out ...`

## Result (scope-limited)
- `ground_truth_tier`: `D_receipt_scope_snapshot` (NOT Tier A/B)
- `attempted_routes`: 256
- `quoted_routes`: 84 (`quote_success_rate` 0.328)
- `reference_candidates`: 13
- `matched`: 0 (`candidate_recall` 0.0), `missing`: 13
- `false_positives`: 232
- `profitable_rate`: 0.1548 (quoted)
- `quoted_net_profit_wei`: `21622794088142081314`
- `execution_simulated`: `false`

## Interpretation / caveats
- This is a **small Tier D/snapshot-scope** run on a 90-pool exported real snapshot (not a full-universe or Tier A/B reference inventory).
- The harness reports quote-time/reference-candidate recall signals, **not landed/simulated execution** (`execution_simulated=false`).
- Zero matched candidates here is evidence of limited scope/coverage for this snapshot, not a full detector-quality claim.
