# Continuous discovery - Avalanche - 2026-12-02

- **Status:** measured on one public provider; latency and catch-up only, no independent missed-event ground truth
- **Harness:** `core/examples/continuous_discovery_bench.rs`
- **Raw artifact:** `bench/acquisition/continuous-discovery-avalanche-2026-12-02.json`
- **Chain:** Avalanche C-Chain (`43114`)
- **RPC:** `https://api.avax.network/ext/bc/C/rpc`
- **Poll interval:** 1,000 ms
- **Requested duration:** 180 s
- **Observed duration:** 197.8 s

## Result

| Metric | Value |
|---|---:|
| Ticks completed | 22 |
| Blocks scanned | 200 |
| Pools discovered | 0 |
| p50 tick latency | 4,861 ms |
| p99 tick latency | 34,882 ms |
| Head gaps detected | 20 |
| Observed gap blocks | 178 |
| Recovered gap blocks | 178 |
| Observed unrecovered gap rate | 0.0 |
| Incomplete scan windows | 253 |
| Total CPU time | 4,659 ms |
| Peak heap delta | 272,086 bytes |

The first tick scanned one block; subsequent ticks scanned the blocks that had
arrived while the previous tick was still running (average 9.1 blocks/tick).
Avalanche produces roughly one block per second, so the scanner ran at about
the same average rate as the head but with multi-second per-tick latency and
long tail stalls.

## Interpretation

- The 20 detected head gaps total 178 blocks. The harness re-scanned every one
  of them from the next observed head, so the **observed** unrecovered gap rate
  is 0. This is catch-up behaviour, not proof that no events were missed.
- The p99 tick latency of 34.9 s is long enough to hide many blocks behind a
  single slow receipt/state batch. That is a real continuous-monitoring
  limitation on this provider and configuration.
- No pools were discovered in this recent window. That is expected for a short
  activity window and is not a coverage result.
- `incomplete_windows = 253` is higher than the tick count. The harness counts
  every `scan_window` row whose state is not `complete`; this needs a follow-up
  before claiming continuous completeness. It is not treated as a coverage
  success here.

## Caveat

Missed-event rate is **not** measured: there is no independent Tier A event
reference for this window. The result is a latency/catch-up measurement on one
keyless provider, not a scanner-quality verdict. A longer run, multiple
providers, and a frozen Tier A reference are still needed for the §9.5
completeness/missed-event claims.
