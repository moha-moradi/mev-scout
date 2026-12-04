# Pool Source Matrix and Reference Format

**Status:** Phase 6 reference harness implemented. Live verification on 2026-11-29 found 14 working Curve registry endpoints and 7 unverified provider entries (`docs/benchmarks/pool-source-verification-2026-11-29.md`, `bench/reference/source-matrix-2026-11-29.json`). Re-probed on 2026-12-03: 14/14 Curve and 48/48 PancakeSwap endpoints (559 first-page Pancake rows, `docs/benchmarks/pool-source-verification-2026-12-03.md`, `bench/reference/source-matrix-2026-12-03.json`), plus a Curve NG Tier A 55/55 registry snapshot (`docs/benchmarks/pool-coverage-curve-ng-2026-12-02.md`). Aerodrome/Velodrome have no hosted API; scanner ingestion of V2 `PoolCreated` and family-aware `allPoolsLength`/`allPools` landed in `14b0f82`, with 5/5 bounded Base creation-window recall on 2026-12-04 (`docs/benchmarks/pool-coverage-aerodrome-base-creation-window-2026-12-04.md`). Still open: exhaustive ~30k Aerodrome snapshot, full-universe Tier A/B inventories, and Uniswap/Balancer/LFJ/QuickSwap references (key-gated or unreachable from this egress). No endpoint is labelled verified unless its coverage and identity fields have been recorded.

## Source classes

| Source class | Identity use | Completeness claim | Current integration |
|---|---|---|---|
| Configured factories / registries / Vault / manager events | Canonical on-chain identity | Exhaustive only for the configured scope and frozen range | Local getLogs, receipts, polling, bounded enumeration |
| Factory enumeration | Canonical on-chain identity | Exhaustive only for factories whose array/list registry is proven complete | `SUPPORT_MATRIX` in `core/src/pool/discovery/factory_enumeration.rs` |
| Official API / subgraph | Candidate plus enrichment | Provider-defined subset | Config-only adapter; endpoints/queries are not hardcoded or assumed verified |
| GeckoTerminal / DexScreener | Candidate plus market enrichment | Bounded / provider-limited | Bootstrap and enrichment only |
| DefiLlama yields / token prices | Market enrichment only | Never pool identity | Optional reported TVL and token-price provenance |

## Ground Truth tiers

- **Tier A:** canonical factory/registry/Vault/manager enumeration for a frozen configured scope.
- **Tier B:** verified official API/subgraph with recorded pagination, caps, freshness and identity fields.
- **Tier C:** ranked aggregator inventory; candidate overlap only.
- **Tier D:** landed transactions/receipts; realism/precision validation, not exhaustive recall.

A source count, empty page, or zero failed RPC windows is not by itself proof of chain-wide completeness.

## Reference JSON

`core/examples/pool_reference_bench.rs` accepts one or more files with this shape:

```json
{
  "tier": "A",
  "completeness": "exhaustive_for_configured_scope",
  "pools": [
    {
      "chain_id": 43114,
      "identity_namespace": "evm_pool_address",
      "canonical_identifier": "0x1111111111111111111111111111111111111111",
      "tvl_usd": 123456.0,
      "family": "uniswap_v2"
    }
  ]
}
```

Supported namespaces are the canonical `PoolKey` namespaces:

- `evm_pool_address`
- `evm_singleton_pool`
- `evm_singleton_typed_pool`

Singleton identifiers must contain the deployment and full 32-byte PoolId in the canonical text form. Symbols, project labels and token pairs are never join keys.

## Run

```bash
cargo run -j 2 -p mev-scout-core --example pool_reference_bench -- \
  --reference bench/reference/avalanche-a.json \
  --reference bench/reference/avalanche-b.json \
  --db cache/avalanche-mev-scout.sqlite \
  --chain-id 43114 \
  --out bench/reference/avalanche-coverage.json
```

The report includes pool recall, TVL-weighted coverage when reference TVL exists, Quoteable/Simulation-ready/Execution-ready coverage, incremental yield, and pairwise canonical Jaccard overlap. Missing TVL is excluded from the TVL denominator rather than treated as zero.
