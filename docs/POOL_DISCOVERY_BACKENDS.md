# Pool Discovery Backends

**Status:** runtime capability detection and the Benchmark C harness are implemented. The measured 1,000/10,000-block Avalanche pilot selected PublicNode batched `eth_getBlockReceipts`; the 30-day run remains deferred.

## Runtime selection

Every chain/node client is probed at runtime. Uniform method support is never assumed.

| Backend | Use | Current behavior |
|---|---|---|
| `eth_getBlockReceipts` | Preferred continuous/backfill receipt path when supported | Batched by block range; logs decoded locally |
| Batched `eth_getTransactionReceipt` | Explicit fallback when block receipts are unavailable | Block transaction hashes are fetched, then receipts are batch-requested |
| Conservative bloom prefilter | Skip receipt retrieval only when no configured creation topic can match | No false negatives allowed; false positives are acceptable |
| `eth_getLogs` | Historical filtered backfill and fallback | Retained; failed/partial windows never advance completeness |
| Factory enumeration | Bootstrap for protocols with proven array/list registries | Lookup-only and unsupported protocols never claim exhaustive coverage |
| Head polling | Continuous discovery in this workspace | WebSocket `newHeads` is unavailable with `transport-http` |

## Benchmark harness

```bash
cargo run -j 2 -p mev-scout-core --example discovery_backend_bench -- \
  --rpc "$AVALANCHE_RPC" \
  --chain avalanche \
  --from 99833048 \
  --to 99836394 \
  --batch 64 \
  --rps 1 \
  --out bench/acquisition/avalanche-w1.json
```

The report records runtime capabilities, elapsed time, per-backend process CPU time and allocator-tracked peak heap delta (native OS RSS/peak working-set fields are exposed by the shared process-metrics module but not emitted by this backend report), blocks/s, canonical pools/s, RPC attempts, response bytes, retries, failed windows, p50/p99 latency and a completeness caveat. Unsupported backends are reported as `unsupported`, never as zero-throughput successful runs.

An optional independent reference can be supplied to compute reference-scoped missed events:

```bash
cargo run -j 2 -p mev-scout-core --example discovery_backend_bench -- \
  --rpc "$AVALANCHE_RPC" --chain avalanche \
  --from 99833048 --to 99836394 --batch 64 --rps 1 \
  --reference bench/reference/curve-avalanche-main-2026-11-29.json \
  --out bench/acquisition/avalanche-w1.json
```

`--reference` may be repeated. Each file uses the canonical reference format in `docs/POOL_SOURCE_MATRIX.md`; `matched_reference_events`, `missed_reference_events`, `additional_reference_events` and `missed_event_rate` are measured against the union of those files. The tier/completeness labels are carried into the report. A provider-limited Tier B reference cannot prove chain-wide completeness, and no missed-event rate is emitted when no reference is supplied.

Continuous block-to-Master latency can be measured separately without external adapters:

```bash
cargo run -j 2 -p mev-scout-core --example continuous_discovery_bench -- \
  --rpc "$AVALANCHE_RPC" --chain avalanche --seconds 30 --poll-ms 2000 \
  --out bench/acquisition/avalanche-continuous-w1.json
```

The continuous report adds per-tick CPU/allocator-tracked peak heap, observed head gaps, the range re-scanned from the next head after a gap, and an observed unrecovered-gap rate. These are polling-gap measurements, not replayed reorgs or true missed-event recall; an actual chain reorg still needs the separate scanner/Live acceptance coverage.

## Interpreting results

- A zero failed-window count is an acquisition-health signal, not independent recall.
- Canonical pool counts cover only factories/managers decoded by the supplied chain configuration.
- Backfill and continuous workloads must be measured separately.
- External sources are never on the continuous critical path.
- No 30-day scan should run without explicit approval and a recorded RPC budget.

See `docs/benchmarks/avalanche-backfill-pilot.md` for the 1,000/10,000-block baseline, `docs/benchmarks/discovery-backends-avalanche-2026-12-02.md` for the current backend comparison and provider caveats, `docs/benchmarks/manager-memory-2026-11-29.md` for the Live memory guard, and `docs/POOL_SOURCE_MATRIX.md` for reference-tier definitions.
