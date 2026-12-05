# Full-Universe Tier A Frozen Inventory — Plan (proposed, 2026-12-05)

- **Status:** **proposal only.** Nothing in this document has been executed.
  Every heavy phase requires explicit approval before running.
- **Purpose:** define how to produce a *full-universe, frozen-head* Tier A pool
  inventory, so that later coverage/memory/benchmark evidence is no longer
  scoped to a handful of factories or windows.
- **Related:** `docs/POOL_DISCOVERY_REDESIGN_PLAN.md` (remaining work),
  `docs/benchmarks/tier-a-reference-inventory-2026-12-05.md` (what exists
  today), `docs/benchmarks/status-2026-12-05.md`.
- **Guardrails:** keep all claims scope-limited; a family is only "Tier A" when
  its own enumeration method is exhaustive *for that family*. Never let one
  family's enumeration count as coverage for another.

## 1. What "Tier A frozen inventory" means here

A pool list is Tier A only if, at a single frozen head block, it is provably
complete for the declared `(chain, factory/protocol, method)` scope.

Minimum artifact fields per scope:

- `chain_id`, `protocol`, `factory`/registry address
- `snapshot_block`, `snapshot_head_hash`
- `method` (e.g. `allPairs`, `allPools`, `pool_list`, event window)
- `pool_count` + on-chain expected count (where the method exposes one)
- address list + `address_list_sha256`
- match block: count match, first/mid/last spot checks
- explicit `caveat` listing what is **not** covered

A "full-universe" manifest is a union of these per-scope artifacts at the same
frozen head, deduped by `(chain, pool address)`, with per-scope provenance kept.
It is **not** a single number claiming all-DEX/all-chain coverage.

## 2. Current state (honest baseline)

Already recorded locally (see `tier-a-reference-inventory-2026-12-05.md`):

| Chain | Scope | Method | Pools |
|---|---|---:|---:|
| Base 8453 | Aerodrome V2 solidly | `allPoolsLength/allPools` | 30,065 |
| Optimism 10 | Velodrome V2 solidly | `allPoolsLength/allPools` | 1,397 |
| Avalanche 43114 | Curve NG | `pool_count/pool_list` | 55 |
| Avalanche 43114 | LFJ/Sushi/Pangolin windows | creation events (window) | 6 → 21 |
| Base 8453 | Aerodrome window | creation events (window) | 5 |

Gaps: no exhaustive snapshot for Uniswap V2/V3, LFJ LB, Camelot, Balancer,
Uniswap V4, PancakeSwap Infinity, and Curve on the other chains; no single
frozen head across chains; no state (reserves/ticks) export for the large sets.

## 3. Enumeration capability by family (from code)

`core/src/pool/discovery/factory_enumeration.rs` `SUPPORT_MATRIX`:

| Protocol | Primitive | Exhaustive? |
|---|---|---|
| `uniswap_v2` | `allPairsLength`/`allPairs` | yes |
| `solidly` (Aerodrome/Velodrome V2) | `allPoolsLength`/`allPools` | yes |
| `camelot_v2` | `allPairsLength`/`allPairs` | yes |
| `curve_ng` | `pool_count`/`pool_list` | yes |
| `uniswap_v3` | deterministic `getPool` lookup | **no** (needs candidates) |
| `algebra_v3` | deterministic lookup | **no** |
| `balancer_v2` | — | no |
| `uniswap_v4` | — | no (singleton `poolId`) |
| `pancake_infinity` | — | no |

Configured factories per chain live in `core/data/chains.toml`
(`uniswap_v2_factories`, `uniswap_v3_factories`, `curve_factories`,
`solidly_factories`, `camelot_factories`, `trader_joe_factories`,
`v4_pool_manager`, `pancake_*`).

**Consequence:** "full-universe" cannot be achieved by enumeration alone. It
needs two acquisition paths:

1. **Exhaustive frozen-head enumeration** where the family supports it
   (V2 pairs, solidly pools, Camelot pairs, Curve NG).
2. **Creation-event reconstruction from deployment block** for families with
   no enumerable array (V3, Algebra, LB, Balancer, V4, Infinity). This is a
   log/receipt backfill and is the expensive part.

## 4. Phased execution (approval-gated)

### Phase A — Scope freeze + candidate manifest (cheap, no chain scan)
- Pick the exact `(chain, family, factory)` list from `chains.toml` to include.
- Freeze one head block per chain (record hash).
- Write the scope manifest with per-family method and expected-count source.
- **Output:** `bench/reference/full-universe-scope-<date>.json`.
- **Cost:** minutes, RPC only for head hashes/`*Length` reads.

### Phase B — Exhaustive enumeration families (moderate)
- Run `allPairsLength`/`allPairs`, `allPoolsLength`/`allPools`,
  `pool_count`/`pool_list` at the frozen head for every configured factory in
  those families (V2, solidly, Camelot, Curve NG) on all target chains.
- Verify `pool_count == enumerated`, sha256 the list, spot-check first/mid/last.
- **Output:** one artifact per `(chain, family, factory)`.
- **Cost:** one `eth_call` per pool per factory; bounded by the largest arrays
  (Aerodrome ~30k already done). Days of work only for very large sets; can be
  sharded by index ranges.

### Phase C — Event-reconstruction families (expensive, opt-in)
- For V3/Algebra/LB/Balancer/V4/Infinity, reconstruct pools from creation logs
  from deployment block to the frozen head (or from a defensible bootstrap
  start block), then validate on-chain.
- This is the phase that overlaps with the deferred 30-day backfill methodology;
  it must be approved separately and scoped per chain to control cost.
- **Output:** artifact per `(chain, family)` with `method=creation_events`,
  block range, and a completeness caveat ("from deployment/start block to head;
  not independently re-proven beyond the log window").
- **Cost:** high (RPC log/receipt volume). Explicitly out of scope until
  approved.

### Phase D — State export for a chosen frozen inventory
- Once Phase B (and optionally C) exists, export real pool state
  (reserves/`sqrt_price_x96`/liquidity/ticks) at the frozen head via
  `core/examples/pool_snapshot_export.rs`.
- **Output:** a large real snapshot JSON.
- **Cost:** one state read per pool; only for the families the memory/quote
  benchmarks actually need (V2/V3 today).

### Phase E — Benchmarks on the frozen inventory
- `pool_reference_bench` (Benchmark A) against the full manifest.
- `manager_memory_bench --from-snapshot` non-replicated at real scale.
- Benchmark B only where a true Tier A/B reference exists.
- **Output:** Benchmark A/memory reports with the frozen manifest as input and
  explicit completeness caveats.

## 5. Acceptance criteria

A Phase B artifact is accepted only if:
- `enumerated_count == on-chain expected count` at the frozen head,
- `address_list_sha256` recorded,
- first/mid/last spot checks match `eth_call`,
- `caveat` names the exact family/scope (no cross-family coverage claim).

The full-universe manifest is accepted only if:
- every included scope has its own accepted artifact,
- per-chain frozen heads are recorded,
- the manifest states how many configured factories/families are still
  **uncovered** (Phase C pending) — i.e. it must not claim completeness beyond
  what Phase B executed.

## 6. Non-goals / explicit caveats

- Not a continuous/live completeness proof (needs separate restart/reorg runs).
- Not all-chain: only chains/factories selected in Phase A.
- Event-reconstruction families are not "exhaustive enumeration" even if they
  match their own windows; they are window/deployment-scoped until proven.
- No claim that memory/quote readiness follows from pool-list completeness.

## 7. Open decisions for you before any run

1. **Scope:** which chains + families to include in the first manifest
   (recommended: start with Phase B on Avalanche + Base + Optimism, since most
   factories there are enumerable).
2. **Head policy:** one shared timestamp vs per-chain frozen head. (Recommended:
   per-chain frozen head + recorded hash, union labelled by head.)
3. **Phase C:** approve only later, separately, with a per-chain budget.
4. **State export (Phase D):** only after Phase B is accepted; confirm target
   families (V2/V3) and the memory budget to benchmark.

## 8. Recommended first step

Approve **Phase A only**: produce the scope manifest + frozen heads + expected
counts (no pool enumeration yet). It is cheap, reversible, and makes the cost of
Phase B/C concrete before committing to them.
