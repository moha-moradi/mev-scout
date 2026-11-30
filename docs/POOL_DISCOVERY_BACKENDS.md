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

The report records runtime capabilities, elapsed time, blocks/s, canonical pools/s, RPC attempts, response bytes, retries, failed windows, p50/p99 latency and a completeness caveat. Unsupported backends are reported as `unsupported`, never as zero-throughput successful runs.

Continuous block-to-Master latency can be measured separately without external adapters:

```bash
cargo run -j 2 -p mev-scout-core --example continuous_discovery_bench -- \
  --rpc "$AVALANCHE_RPC" --chain avalanche --seconds 30 --poll-ms 2000 \
  --out bench/acquisition/avalanche-continuous-w1.json
```

## Interpreting results

- A zero failed-window count is an acquisition-health signal, not independent recall.
- Canonical pool counts cover only factories/managers decoded by the supplied chain configuration.
- Backfill and continuous workloads must be measured separately.
- External sources are never on the continuous critical path.
- No 30-day scan should run without explicit approval and a recorded RPC budget.

See `docs/benchmarks/avalanche-backfill-pilot.md` for the measured baseline, `docs/benchmarks/manager-memory-2026-11-29.md` for the Live memory guard, and `docs/POOL_SOURCE_MATRIX.md` for reference-tier definitions.
