# Opportunity recall: Avalanche W1 receipt-scope snapshot (2026-12-02)

- Artifact: `bench/acquisition/opportunity-recall-avalanche-w1-2026-12-02.json`
- Input snapshot: `bench/reference/avalanche-w1-snapshot-2026-12-02.json`
- Command:
  ```powershell
  target\debug\examples\pool_snapshot_export.exe --db bench\acquisition\w1-publicnode.sqlite --rpc https://avalanche-c-chain-rpc.publicnode.com --chain-id 43114 --block 101880762 --max-pools 500 --tier D_receipt_scope_snapshot --amount-in 1000000 --concurrency 2 --rps 2 --pool-timeout-secs 180 --out bench\reference\avalanche-w1-snapshot-2026-12-02.json
  target\debug\examples\opportunity_recall_bench.exe --input bench\reference\avalanche-w1-snapshot-2026-12-02.json --run-detector --out bench\acquisition\opportunity-recall-avalanche-w1-2026-12-02.json
  ```

## Result

| Metric | Value |
|---|---:|
| Ground-truth tier | `D_receipt_scope_snapshot` |
| Pools in snapshot | 33 (19 V2, 14 V3) |
| Attempted routes | 68 |
| Quoted routes | 14 |
| Quote success rate | 20.59% |
| Reference candidates | 4 |
| Matched | 1 |
| Missing | 3 |
| False positives | 35 |
| Candidate recall | 25.00% |
| Profitable rate among quoted | 28.57% |
| Quoted net profit | 96,154,044,108 wei |
| Execution simulated | false |

## Interpretation and limitations

This is the first **non-synthetic** Benchmark B artifact in the repository: it uses real on-chain state at block `101880762`, exported from the independently acquired W1 PublicNode receipt inventory. It replaces the previous situation where the only opportunity-recall artifact was `opportunity-recall-synthetic-2026-11-30.json`.

It is **not** a full Benchmark B result. The ground truth is Tier D / receipt-scope, not an independent Tier A/B universe, so the 25% candidate recall must not be generalized. The 33-pool snapshot is also smaller than the earlier 45-pool version because the corrected export skipped pools whose W1 inventory rows had zero token metadata and skipped 12 pools that timed out during refetch; the export metadata records `requested_pools: 45`, `exported_pools: 33`, `skipped_pools: 12` and `zero_token_pools_skipped: 172` (zero-token inventory rows). It is therefore not the full 75-pool W1 inventory. The detector's recall is measured against a brute-force V2/V3 quote enumerator over the same frozen snapshot; it is not landed-opportunity recall, and quoted profit is not an execution/fill simulation. Stage 4 validation and execution simulation remain disabled in this harness.

The benchmark also exposes a concrete precision lesson: the earlier snapshot was invalid because `serde_json` serialized large `u128` values as scientific-notation floats. `Cargo.toml` now enables `serde_json`'s `arbitrary_precision` feature so the exported JSON retains exact integer strings; the artifact must still be checked for `e+` exponents before use.
