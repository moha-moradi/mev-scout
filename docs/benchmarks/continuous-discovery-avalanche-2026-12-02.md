# Continuous discovery - Avalanche - 2026-12-02

- **Status:** measured on two keyless providers; latency/catch-up and scan-window
  completeness only, no independent missed-event ground truth
- **Harness:** `core/examples/continuous_discovery_bench.rs`
- **Raw artifacts:**
  - block-receipts provider (primary): `bench/acquisition/continuous-discovery-avalanche-publicnode-2026-12-02.json`
  - non-block-receipts provider (comparison): `bench/acquisition/continuous-discovery-avalanche-official-2026-12-02.json`
- **Chain:** Avalanche C-Chain (`43114`)
- **Poll interval:** 1,000 ms

## Result - block-receipts provider (primary)

- **RPC:** `https://avalanche-c-chain-rpc.publicnode.com`
- **Requested duration:** 120 s
- **Observed duration:** 123.4 s

| Metric | Value |
|---|---:|
| Ticks completed | 8 |
| Blocks scanned | 146 |
| Pools discovered | 55 |
| p50 tick latency | 8,561 ms |
| p99 tick latency | 29,131 ms |
| Head gaps detected | 8 |
| Observed gap blocks | 138 |
| Recovered gap blocks | 138 |
| Observed unrecovered gap rate | 0.0 |
| Incomplete scan windows at end | 0 |
| Max incomplete windows observed | 0 |
| Final scan-window states | `{complete: 8}` |
| Total CPU time | 2,641 ms |
| Peak heap delta | 679,822 bytes |

Every tick finalized its receipts window as `complete`; there were no partial,
failed, or pending windows at the end. The first tick scanned 2 blocks, and
later ticks caught up the blocks that arrived while the previous tick was still
running. The 55 discovered pools are real discoveries in this recent window.

## Result - non-block-receipts provider (comparison)

- **RPC:** `https://api.avax.network/ext/bc/C/rpc`
- **Requested duration:** 180 s
- **Observed duration:** 197.8 s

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
| Incomplete scan windows at end | 22 |
| Max incomplete windows observed | 22 |
| Final scan-window states | 22 non-complete (one per tick) |
| Total CPU time | 4,659 ms |
| Peak heap delta | 272,086 bytes |

This endpoint does **not** expose `eth_getBlockReceipts`, so the receipts scan
could not use the block-receipts backend. Every tick left one non-complete
window (22/22) and discovered no pools.

The raw artifact's top-level `incomplete_windows: 253` is **not** a count of
distinct incomplete windows: it summed a cumulative gauge (1+2+...+22). The
correct final count is 22. The harness now reports `incomplete_windows_final`,
`incomplete_windows_max`, and per-state counts instead of summing the gauge.

## Interpretation

- The block-receipts run completed all 8 scan windows and discovered 55 pools;
  the non-block-receipts run completed none of its 22 windows. Provider
  capability for `eth_getBlockReceipts` is therefore a first-order factor for
  continuous completeness, not a cosmetic backend choice.
- The 8 detected head gaps total 138 blocks and every one was re-scanned from
  the next observed head, so the **observed** unrecovered gap rate is 0. This is
  catch-up behaviour, not proof that no events were missed.
- p99 tick latency remains 29.1 s even on the better provider because a tick
  scans a catch-up range (2-40 blocks) at a 2 req/s budget. That is still a real
  continuous-monitoring latency limitation.
- Missed-event rate is **not** measured: there is no independent Tier A event
  reference for this window. These runs are latency/catch-up and scan-window
  completeness measurements, not a scanner-quality verdict.

## Caveat

A longer run, multiple providers, and a frozen Tier A reference are still needed
for the §9.5 completeness/missed-event claims. Do not describe the 55 pools as
coverage of the Avalanche universe; they are what this short recent window
exposed.
