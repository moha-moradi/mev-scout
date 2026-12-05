# Pool Discovery Redesign — Audit & Implementation Plan

**Status:** Stage 1 acquisition measurements are complete and recorded in `docs/benchmarks/avalanche-backfill-pilot.md`; PublicNode batched `eth_getBlockReceipts` is the selected backend (30-day run deferred; one zero-byte aborted artifact is retained at `bench/stage1-30d/stage1-receipts_publicnode-30d.json`). Stages 2 and 3 are complete in the approved scope. Stage 4 runtime validation/readiness and the Phase 5 Live integration core are implemented: scoped quote probes, replay/TVL evidence, execution admission, read-only inventory refresh, singleton replay, canonical dedup and continuous local discovery. Phase 4/5 hardening has landed through `9cb8698` and the final Phase 5 hardening change, including Balancer ABI fail-closed reads, remaining-family validation fixtures, probe-backed capabilities, bootstrap-candidate validation, price freshness, multi-amount probes, manager generations, incremental refresh, durable deferral reasons, drained-verdict readiness suspension, canonical-head/reorg triggers, pre-RPC init budgets, explicit graph-truncation reporting, writer/reader separation and singleton-aware canonical IDs. Both phases are **core implemented and hardened, with narrower verified-evidence gaps outstanding** — see the per-phase status rows. Phase 6 benchmark harnesses are implemented with unit tests; some real artifacts exist (Curve and PancakeSwap Tier B references - 14 + 48 verified endpoints, re-probed 2026-12-03 as 14/14 and 48/48 with 559 first-page Pancake rows, a Curve NG Tier A 55/55 registry snapshot, a written 20k release memory report plus a 2026-12-03 real-venue-mix 20k run, a continuous-discovery latency run, a populated W1 PublicNode inventory, a window-scoped creation-windows inventory with 6/6 reference recall and 2026-12-03 event-level measurements of 6/6 and 21/21 (27/27 across 7 windows), a 2026-12-04 Aerodrome/Base bounded creation-window recall run (5/5 by address and block), and initial Benchmark A/C reports), Benchmark B now has a real Tier D/W1-scope artifact (not a Tier A/B result), and the coverage/backend/continuous reports are explicitly scope-limited. Last full run (current tree at `daae748`, 2026-12-04): `cargo test --workspace` passed all 38 test targets with 776 core unit tests passed and 2 ignored (778 total), plus integration suites (21 Stage 2, 9 Stage 3, 17 Stage 4 and 3 Stage 5 tests in the checked-in acceptance files). Remaining work: a full-universe coverage run (`pool_reference_bench` against a Tier A inventory; the W1 result is scope-limited), the remaining provider references (key-gated Uniswap/Balancer/LFJ/QuickSwap); Aerodrome/Velodrome now have sugar evidence, implemented `allPoolsLength`/`allPools` enumeration and `PoolCreated` decoding, and a 2026-12-04 bounded Base creation-window recall run (5/5 by address and block), but no exhaustive ~30k snapshot yet; full-universe Tier A inventories, a Tier A/B Benchmark B report (the current real run is Tier D/W1-scope), production-scale memory evidence with a real venue mix (a 2026-12-03 20k real-venue-mix run exists, but it replicates a 33-pool snapshot; a full-inventory run is still open), full-universe missed-event completeness (the window-scoped 2026-12-03 measurement is done), and the separately approved 30-day backfill.
**Repository baseline:** implementation commits `be68623`, `839b273`, `87322fc`, `32cece3`, `3e45010`, `775ea1c`, `a822ce8`, `7ed6637`, `0868947`, `314f697`, `9cb8698`, `31a4aed`, `2062ab4`, `9639631`, `578505b`, `9671503`, `51fce3e`, `957d978`, `37bd43e`, `182b14e`, `9fd5c9a`, `cc9ae2c`, `625acf5`; documentation-only commits `c696c58`, `7f69779`, `eee4fc0`, `ce9c133`, `407ce71`, `5c8704d`, `5183255`, and the 2026-12-02 evidence/plan update. Benchmark/evidence commits on 2026-12-03: `5868372` (two-provider continuous-discovery report, W1 snapshot export and harness fixes) and `2db9e5c` (real Tier D/W1 Benchmark B artifact/report, exact-integer snapshot export and plan/doc sync). Evidence/implementation commits on 2026-12-04: `f1799f5` (sugar evidence and verified `solidly_factories` addresses), `14b0f82` (Aerodrome/Velodrome V2 `PoolCreated` ingestion and family-aware `allPoolsLength`/`allPools` enumeration), `b263bf4` (doc sync) and `daae748` (bounded Base creation-window recall, 5/5). The 2026-12-01 code-audit follow-up is committed as `9671503`; the later benchmark/Stage 4 commits carry the CA-8 resource metrics, the inventory-lock fix and the V4 singleton health probe; `625acf5` adds the Curve NG registry-list enumeration, example harness and fetch script. Remaining work is evidence/operational (full-universe coverage, Benchmark B, provider references, optional 30-day backfill), not the CA-6/CA-8 runs themselves.
**Approved reduced-scope mapping:** Stage 1 = acquisition benchmark (Phase 1 subset); Stage 2 = canonical Master Inventory and safe v13→v14 migration (Phase 2 subset). The Stage 2 contract is `docs/POOL_DISCOVERY_STAGE2_DESIGN.md` §10. Stage 3, Stage 4 runtime, Phase 5 core and Phase 6 harnesses are implemented; operational benchmark/reference runs remain separate.
**Verification date:** 2026-11-29; status re-audited against `a822ce8` on 2026-11-30, against `314f697`/`9cb8698`/the final Phase 5 hardening commit on 2026-12-01; **code-level re-audit** of the current working tree on 2026-12-01, followed by the code pass committed as `9671503` (evidence and follow-up in §14). **Operational update 2026-12-02:** W1 inventory populated, window-scoped creation-windows Benchmark A added (6/6 on LFJ/Sushi/Pangolin references), initial Benchmark A/C artifacts recorded in §14, the full workspace test suite rerun at `625acf5` (776 unit tests: 774 passed, 2 ignored; 21 Stage 2), and Curve NG registry-list enumeration added in `625acf5`, plus the 2026-12-02 Curve NG 55/55 reference/report, the written 20k release memory report, and a continuous-discovery latency run (the tree is now ahead of the last plan-doc commit `5183255`). **Operational update 2026-12-03:** Benchmark B now has a real Tier D/W1-scope artifact/report (`bench/acquisition/opportunity-recall-avalanche-w1-2026-12-02.json`, `docs/benchmarks/opportunity-recall-avalanche-w1-2026-12-02.md`), `serde_json` `arbitrary_precision` is enabled so exported `u128` values stay exact, and the workspace tests were re-run green. **Source re-probe 2026-12-03:** all 14 Curve and 48 PancakeSwap endpoints re-verified (Pancake first-page rows 553→559), and Curve NG stayed 55/55 at head `102074877` (`bench/reference/source-matrix-2026-12-03.json`, `docs/benchmarks/pool-source-verification-2026-12-03.md`). **Expanded creation windows 2026-12-03:** four additional LFJ/Pangolin windows add 21 `PairCreated` events; the scanner matched **21/21 by address and `created_block`**, bringing the window-scoped total to **27/27 across 7 windows** (`bench/reference/avalanche-creation-windows-expanded-2026-12-03.json`, `docs/benchmarks/pool-coverage-avalanche-creation-windows-expanded-2026-12-03.md`). **Real-mix memory 2026-12-03:** `manager_memory_bench --from-snapshot` ran a 20k-pool release build over the committed W1 real-pool snapshot (33 pools replicated 607×, 57.6/42.4 V2/V3) with a 16 MiB guard (10,582 deferred, 9,418 kept; `bench/acquisition/manager-memory-real-mix-2026-12-03.json`, `docs/benchmarks/manager-memory-real-mix-2026-12-03.md`). **Sugar evidence 2026-12-03:** on-chain Aerodrome/Velodrome enumeration is now collected (`bench/reference/sugar-onchain-evidence-2026-12-03.json`, `docs/benchmarks/sugar-onchain-evidence-2026-12-03.md`); both scanner `solidly_factories` entries had no code and were corrected to the verified PoolFactory addresses. On 2026-12-04 the family-aware `allPoolsLength`/`allPools` enumeration and the V2 `PoolCreated` decoder landed (`14b0f82`), and a 2026-12-04 bounded Base creation-window run ingested 5/5 `PoolCreated` pools with exact address+block recall plus a live bounded `allPools` enumeration (`docs/benchmarks/pool-coverage-aerodrome-base-creation-window-2026-12-04.md`). **Workspace test re-run 2026-12-04:** at `daae748`, `cargo test --workspace` passed all 38 targets (776 core unit tests passed, 2 ignored; 21 Stage 2, 9 Stage 3, 17 Stage 4, 3 Stage 5). **Operational update 2026-12-05 (minimal/fast evidence):** Aerodrome Base solidly enumeration snapshot at frozen head `66291621` matched 30065/30065 (`pool_recall=1.0`); Velodrome Optimism solidly snapshot at frozen head `160426391` matched 1397/1397 (Optimism spot checks via `optimism.drpc.org`). Added real Avalanche V2/V3 snapshot export (90 pools, block `101880762`) + 90-pool non-replicated and 20k replicated memory runs, plus local Tier A frozen-ref index and UI-page sample evidence for key-gated providers (sanity-check only). No source code changed in this pass; workspace tests were not rerun. **Architecture preference addendum:** 2026-11-28. Important claims are cited to source files/tests or to recorded live probes. Unverified external sources and unmeasured acquisition backends are explicitly labelled. Where §14 corrects an earlier phase claim, §14 is authoritative until the next sync.

---

## خلاصه (فارسی)

این سند نتیجهٔ بررسی کامل ماژول `core/src/pool/discovery/`، مسیر `discover` → SQLite → `PoolManager`/Live و منابع خارجی است. هدف، ساخت مجموعهٔ بزرگی از «موجودی استخرهای فعال با TVL» برای تمام زنجیره‌های پشتیبانی‌شده است که همهٔ منابع را بدون وابستگی به یک منبع، با هویت canonical، سابقهٔ منبع (provenance) و جداسازی کامل «موجودی master» از سه سطح آمادگی Quoteable، Simulation-ready و Execution-ready ترکیب کند. DDL نهایی و تستهای آن با SQLite 3.45.0 بundleشدهٔ مخزن اعتبارسنجی شده است. یافتهٔ اصلی: مقدار پیشفرض `min_tvl = 25,000` و `max_pools = 1000` استخرهای با TVL ناشناخته را حذف میکند؛ هویت Uniswap V4 (poolId) ذخیره نمیشود؛ منابع رسمی DEX اصلاً متصل نیستند؛ و Live از تمام ردیفهای SQLite قدیمی بارگذاری میکند نه از نتیجهٔ رتبهبندی شده. طرح شامل فاز ۰ تا ۶، فایلهای دقیق، تستها، معیارهای پذیرش و هزینهٔ RPC است. اصل معماری اصلاحشده «اول زنجیره، کمکگرفتن از منابع خارجی» است: منابع خارجی صرفاً برای bootstrap، کشف پروتکلهای ناشناخته و غنیسازی TVL/حجم بهکار میروند و هیچگاه برای کارکرد مداوم لازم نیستند. کشف و نگهداری موجودی پس از راهاندازی مستقیماً از رویدادهای on-chain نود محلی (newHeads یا polling به همراه receipts) انجام میشود و هرگز منتظر انتشار استخر توسط indexer خارجی نمیماند. روشهای جایگزین `eth_getLogs` نیز اندازهگیری و مقایسه میشوند. **لطفاً قبل از اجرای فاز ۱ (پروتوتایپ/بنچمارک) یا فاز ۲ و بعدتر، تأیید دهید.**

---

## 0. Scope and verification method

### 0.1 What was inspected

- `core/src/pool/discovery/` — all 21 `.rs` files, including `remote/geckoterminal.rs` and `remote/dexscreener.rs`.
- `core/src/jobs/discover.rs`, `core/src/jobs/index.rs`, `core/src/jobs/live.rs`, `core/src/jobs/run.rs`.
- `core/src/pool/state/` (`manager.rs`, `factory.rs`, `pool_types.rs`, `quoting.rs`), `core/src/pipeline/runner.rs`.
- `core/src/cache/store/{pools,mod,blocks}.rs`, `core/src/fetch/fetcher.rs`.
- `cli/src/{cli,main,overrides}.rs`, `cli/src/commands/{discover,live}.rs`, `cli/src/commands/explorer/backfill.rs`.
- `core/examples/pool_discovery_bench.rs`, `core/data/chains.toml`, `core/src/types/chain.rs`, `core/src/config/settings.rs`, all root TOML profiles.
- `docs/POOL_DISCOVERY_RECEIPTS.md`, `docs/CLI.md`, `docs/CONFIG_PROFILES.md`, checked-in `bench/*.json`.
- Live HTTP probes against GeckoTerminal, DexScreener, Curve, DefiLlama and several official API/doc hosts.

### 0.2 What was **not** done (original audit only)

These constraints applied to the Phase 0 audit that produced this document. Later stages ran `cargo test --workspace`, the Stage 1 acquisition pilot and the synthetic Phase 6 harness runs; see the approval log and per-phase status for what has since been measured.

- No `cargo check`, `cargo test`, or benchmark run during the audit (they write build artifacts).
- No endpoint is claimed as an official source unless a live probe or documentation fetch succeeded. Where access was blocked, the source is marked **unverified** and deferred to Phase 1.
- No local-node capability probe and no acquisition-backend benchmark (§0.7, §9.5) was run at audit time. Backend comparisons remained design proposals until Phase 1 measured them on the target chains/node setup; the Stage 1 pilot has since measured the Avalanche backfill workload only.

### 0.3 Supported chains

`core/src/types/chain.rs:45-73`:

| Chain | ID | Public RPC note |
|---|---:|---|
| Ethereum | 1 | `chain.rs:79-142` |
| BSC | 56 | |
| Polygon | 137 | |
| Avalanche | 43114 | only `publicnode` listed, 1.0 RPS (`:106-111`) |
| Arbitrum | 42161 | |
| Base | 8453 | |
| Optimism | 10 | |

### 0.4 Final SQL and architecture validation

The revised schema was executed as one complete SQLite fixture, including tables, indexes, composite foreign keys, compatibility/readiness views, triggers, and representative records. Validation used the repository's `rusqlite 0.31.0` bundled SQLite **3.45.0**, not the system Node/Python SQLite stack.

Validated outcomes:

- full schema creation and `PRAGMA integrity_check=ok`;
- empty `PRAGMA foreign_key_check`;
- full singleton PoolIds with the required `0x` prefix;
- unresolved creation/remote/market observations with `pool_pk=NULL`;
- composite evidence-to-pool and source/chain/run/window consistency;
- scoped Live admission and scoped rank uniqueness;
- separate Quoteable, Simulation-ready, and Execution-ready views;
- route/amount/block-specific quote-probe invalidation;
- read-only compatibility views using `INSTEAD OF` triggers;
- cursor/page/snapshot scan windows without invented timestamps;
- intentional rejection of malformed identity, cross-pool evidence, capability dependency violations, duplicate admission/rank, invalid quote probes, and archive writes.

This was temporary design validation only. It did not migrate or modify any repository database.

### 0.5 Core principle — on-chain-first, external-assisted discovery

Our own local EVM nodes and on-chain data are the authoritative basis for pool discovery and continuous updates. On-chain evidence governs pool identity, deployment, contract state, and execution capability. External sources (GeckoTerminal, DexScreener, official APIs, subgraphs, third-party registries) are considered primarily to **avoid starting from zero**, and remain useful for:

- bootstrapping a large initial pool inventory quickly;
- discovering DEXes, factories, managers, vaults, registries, and pools absent from the current configuration;
- filling historical coverage gaps and cross-checking on-chain results;
- enriching market metadata such as reported TVL and volume.

External sources accelerate discovery; they must never be required for continuous operation. This does not discard them — they retain the roles above, but no external indexer is on the critical path for new-pool discovery after bootstrap.

### 0.6 Bootstrap / initial inventory vs continuous discovery

| Aspect | Bootstrap / Initial Inventory | Continuous Discovery |
|---|---|---|
| Inputs | External sources + protocol-native registries + on-chain factory enumeration | New blocks from the local node via WebSocket `newHeads` subscription or polling |
| Verification | Validate candidates against on-chain contracts and protocol-specific identity rules; unverified candidates remain **provisional** in Master | Decode pool creation / initialization / registration events directly from on-chain receipts and apply protocol identity rules |
| Timing | One-time or periodic backfill; external sources need not stay available afterward | Update Master Inventory as soon as the relevant block is available and processed |
| Authority | External evidence is candidate/enrichment evidence only | On-chain evidence is authoritative; **never wait** for GeckoTerminal, DexScreener, or any other external indexer to publish a newly created pool |

Both paths emit the same provenance-bearing `SourceResult` / observation model (§7.2, §8), so records from any acquisition method merge safely. Provisional external-only candidates never become authoritative without on-chain verification.

### 0.7 Local-node acquisition methods to prototype and benchmark

Reduce dependence on expensive or heavily rate-limited `eth_getLogs` calls, especially on our own node, by investigating, prototyping, and benchmarking all of the following. These are candidates, not decisions; historical backfill and continuous monitoring may use different backends.

| Method | Question to answer | Constraint / note |
|---|---|---|
| A. `eth_getBlockReceipts` | Can all receipts for a block be fetched in one request, with logs filtered and decoded locally (factory, manager, vault, singleton pool events)? Suitable for continuous per-block discovery? | Availability depends on the node client; detect at runtime. |
| B. Block-header / bloom pre-filtering | Can block `logsBloom` safely skip blocks before fetching all receipts? | Must be **no-false-negative**; false-positive candidate blocks are acceptable. |
| C. Protocol-native factory enumeration | Which DEXes expose complete enumerable registries via `eth_call` (`allPairsLength`/`allPairs`, `getPool`, registries, equivalents)? | Do not assume every protocol supports this; record per-protocol support. |
| D. Existing local `eth_getLogs` | What is its real local CPU, disk, latency, and throughput cost? | Keep as a candidate, especially for historical filtered backfills; do not treat as inherently undesirable or remove before measurement. |
| E. Fallback receipt retrieval | How do batched `eth_getTransactionReceipt` calls compare when block-level receipt retrieval is unavailable? | Explicit fallback only, not the default path. |

Every backend is gated by runtime capability detection on each chain/node client, including `eth_getBlockReceipts`; never assume uniform RPC method support. Measurement methodology is in §9.5, and prototypes belong to Phase 1. No backend is implemented by this documentation change.

---

## 1. Executive findings

| # | Finding | Evidence |
|---|---|---|
| 1 | Seven chains, **12 on-chain decoder families**, only **2 remote aggregators** (GeckoTerminal, DexScreener). No official DEX API or subgraph source is wired. | `discovery/{v2,v3,v4,balancer,curve,solidly,camelot,trader_joe,pendle,infinity,fluid,metric}.rs`; `remote/{geckoterminal,dexscreener}.rs` |
| 2 | Default `min_tvl = $25,000` and `max_pools = 1000` are applied as a hard drop of unknown-TVL pools plus a global truncation when any remote/enrich path is active. | `jobs/discover.rs:51-52,144-162,583-596`; `config/settings.rs:409-414`; test `jobs/discover.rs:904-954` |
| 3 | GeckoTerminal is capped at 50 pages × 20 pools ≈ 1,000 chain-wide and 25 × 20 = 500 per DEX; pagination stops on a *post-filtered* empty page. | `remote/geckoterminal.rs:65,80-98,132,143-164` |
| 4 | DexScreener has no chain-wide/paginated endpoint; 3 hub symbols per chain. Live probe: 30 results per hub on Avalanche, 90 unique total. | `remote/dexscreener.rs:18-30,48-99`; live probe |
| 5 | No provenance model: one `tvl_usd`, first-wins `merge_from`, no observation log, no source timestamps. | `discovery/mod.rs:136-198,295-361` |
| 6 | Identity is pool address only. Uniswap V4 stores a synthetic address (last 20 bytes of poolId) and **drops `pool_id`**; health then probes a non-contract address. `pool_info` is keyed by `address BLOB PRIMARY KEY`, so singleton identities cannot be represented. | `v4.rs:17-23,60-73`; `health.rs:36-41`; `cache/store/mod.rs:149-160` |
| 7 | Unknown remote DEX labels fall back to `UniswapV2` (`fee=0`), undermining the fail-closed `DexType::Unknown` guard in the execution engine. | `remote/mod.rs:127-133`; `pipeline/runner.rs:1894-1901` |
| 8 | A GeckoTerminal per-DEX fallback error discards already-successful chain-wide results (`Vec::new()`). | `remote/mod.rs:305-311` |
| 9 | There are **two different universes**: on-chain/receipt pools are persisted before ranking, so SQLite can contain pools that the current ranked outcome dropped, health removed, or an older profile left behind. Live loads all cached rows. | `discovery/mod.rs:1719-1763`; `jobs/discover.rs:285-302,583-668`; `jobs/live.rs:576-581`; `pipeline/runner.rs:952-1013` |
| 10 | `getLogs` scans mark the discovery watermark unconditionally even though `scan_onchain()` swallows non-cancellation errors and returns empty results. | `jobs/discover.rs:247-253,549-557` |
| 11 | No canonical-hash reconciliation for scanner cache or Live; explorer reorg unwind is separate. | `cache/store/blocks.rs:7-23`; `fetch/fetcher.rs:153-175`; `jobs/live.rs:1870-1872,1920-1922`; `explorer/ingest.rs:310-327,588-597` |
| 12 | Production multi-hop detection does **not** use `max_pairs_per_token`; it uses Bellman-Ford negative cycles over all pools with separate caps. | `mev/detectors/multi_hop.rs:25-45,70-74,99-161,738-772` |

---

## 2. Current architecture and actual data flow

### 2.1 End-to-end path

```
cli discover                       cli/src/commands/discover.rs:10-48
  └─ DiscoverOpts::from_config     core/src/jobs/discover.rs:69-96
  └─ job_discover                  core/src/jobs/discover.rs:305-684
       ├─ mode/window validation             :316-459,686-778
       ├─ resolve factories                  :496-513 → discovery/factories.rs:32-106
       ├─ on-chain getLogs scan              :549-558 → discovery/mod.rs:945-1067
       │   or receipts scan                  :517-548 → discovery/mod.rs:1835-1987
       ├─ remote fetch (hybrid/remote/enrich):563-571 → remote/mod.rs:495-514
       ├─ dedup + merge                      :573-581
       ├─ TVL ranking + global cap           :583-596   ← destructive to outcome
       ├─ Multicall metadata repair          :599-643
       ├─ health check                       :645-662 → discovery/health.rs:24-147
       └─ persist_universe                   :664-668 → cache/store/pools.rs:22-49

live / explorer
  ├─ bootstrap only if cache empty           cli/src/commands/live.rs:80-105
  ├─ load_pool_registry / list_discovered_pools jobs/index.rs:127-184
  ├─ BacktestRunner::init_pools              pipeline/runner.rs:952-1013
  ├─ add_pool_to_manager (Unknown fail-closed) pipeline/runner.rs:1791-1902
  └─ PoolManager::init_from_rpc              pool/state/factory.rs:229-311
       ├─ repair_pool_metadata               :242-247
       ├─ fetch state per pool               :249-296
       └─ remove_unhealthy_pools + reindex   :298-302,748-769
```

### 2.2 Stage details

| Stage | What actually happens |
|---|---|
| Source modes | `onchain \| remote \| hybrid \| receipts` (`jobs/discover.rs:316-320`). CLI exposes only block-range flags and `--incremental` (`cli/src/cli.rs:199-210`); all budgets and `receipts` source are TOML-only. |
| Activity topics | 22 topics assembled once (`discovery/mod.rs:1565-1587`): V2, V3, four Curve variants, Balancer, two LFJ LB, five Pendle, V4, Infinity, Fluid, Metric. |
| Factory scanners | 12 scanners via `join_all` (`mod.rs:1640-1654`), first-wins merge (`ScanBatchResult::merge:714-728`). |
| Receipts | Shares `decode_factory_creation_log` (`mod.rs:791-854`); failed windows returned and watermark not advanced (`jobs/discover.rs:536-548`). |
| Multi-provider shards | Only final `Vec<DiscoveredPool>` is merged; `PoolHit`/factory metadata from a shard is reconstructed from `pool_id`/`creation_block` and otherwise lost (`mod.rs:1037-1051`). |
| Persistence | `INSERT OR REPLACE INTO pool_info` keyed by address (`cache/store/pools.rs:22-49`); schema version 13 (`cache/store/mod.rs:72-73`). |
| Current arbitrage graph | `max_pairs_per_token` default 50 (`pool/state/manager.rs:163`); per-token overrides `:244-254`; pairs sorted by liquidity estimate then truncated (`manager.rs:403-444`). `Metric`/`Fluid` liquidity estimate is hardcoded `0` (`manager.rs:398`), so they are pruned first. |
| Multi-hop | Bellman-Ford over all pools (`multi_hop.rs:738-772`), caps `MAX_NEGATIVE_CYCLES=16`, `MAX_CYCLE_ATTEMPTS=64`, depth 4 (`multi_hop.rs:25-40`). BFS is compatibility-only (`:163-167`). |
| Quote support | Exact-in math: V2, V3/V4/Infinity, Curve, Balancer, LB, Pendle; Metric/Fluid return `None` (`pool/math/core.rs:62-118`). Two-hop optimizer: LB/Pendle/Metric/Fluid are `Unsupported` (`pool/state/quoting.rs:41-53`). |

### 2.3 Confirmed code defects

| Defect | Location | Effect |
|---|---|---|
| `factory_pools.drain()` empties the map, then `underlying_tokens` is read from it | `mod.rs:1367` vs `1409-1411` | The post-drain lookup is always empty. Factory rows already inserted into `resolved_addrs` keep their existing underlying tokens; the defect primarily breaks later association for metadata-only results. |
| GT pagination evaluates “empty page” after `min_tvl` filter | `geckoterminal.rs:76,78,84-93,268-277` | A page of sub-threshold pools terminates discovery early. |
| GT per-DEX fallback error returns empty vector | `remote/mod.rs:305-311` | One source error destroys successful chain-wide results. |
| V4 `Initialize` decoder never sets `pool_id` | `v4.rs:60-73` | Singleton pool identity unrecoverable; health probes synthetic address. |
| Metric `bytes32 poolId` discarded; Fluid `dexId` ignored; LFJ `binStep` ignored | `metric.rs:18-30`, `fluid.rs:20-40`, `trader_joe.rs:22-49` | Protocol identity/parameters lost. |
| No topic-length guards in several `classify_activity` helpers | e.g. `v2.rs:10`, `v3.rs:11`, `curve.rs:15` | Malformed logs can panic on `topics()[0]`. |
| Solidly/Camelot have no activity classifier | `v2.rs:9-15`, `mod.rs:687-698` | Activity-only pools mislabelled `UniswapV2`, fee 30. |
| `getLogs` watermark advanced on failed scans | `jobs/discover.rs:247-253,549-557` | Failed ranges can be permanently skipped. |
| `pool_states` table exists but no writer found | `cache/store/mod.rs:162-167` | Ambiguous half-schema. |
| Migration SQL strings are enumerated as versions and `schema_version` is never seeded | `cache/store/mod.rs:223-229,238-303` | A fresh database may not reach the intended v13 columns; existing databases can have different structural shapes despite the same nominal version. |
| Balancer `pool_id` is omitted during metadata/runtime state construction | `pool/state/factory.rs:113-118`; `pipeline/runner.rs:1827-1840` | Balancer quote/execution code exists but is not reachable end-to-end. |
| V4 state initialization reads the synthetic address; singleton-emitted swaps are filtered by emitter address | `pool/state/factory.rs:845-860`; `pool/state/apply.rs:137-208` | V4/Infinity/Balancer manager or Vault events do not reliably update address-keyed pool state. |

### 2.4 Two universes — important nuance

Ranking and health filtering change `DiscoverOutcome.pools` and the final persist pass, but **do not delete earlier cached rows**. Therefore SQLite holds the union of everything ever persisted:

- pools found by earlier on-chain/receipt scans that current ranking dropped for low/unknown TVL;
- pools removed by health checks;
- stale rows from other config profiles;
- remote rows with `creation_block = 0`.

Live does not re-apply ranking; it loads all of them (`jobs/live.rs:576-581`, `pipeline/runner.rs:952-1013`), then shrinks the in-memory manager via future-`creation_block` skip, metadata repair drops (`factory.rs:428-479`), unhealthy removal (`factory.rs:748-759`) and `Unknown` fail-closed skip (`runner.rs:1894-1901`).

---

## 3. Existing source and DEX coverage

### 3.1 On-chain decoder families

| Family | Chains configured | Factory/event source |
|---|---|---|
| UniswapV2-style | ETH, BSC, Polygon, Avalanche, Base, Optimism | `chain.rs:150-185`; `chains.toml:14-20,48-53,169-174,387-391,424` |
| V3 / Algebra / Slipstream | all 7 | `chain.rs:187-227`; `chains.toml:9-13,42-47,164-168,316-320,350-355,383-386,419-423` |
| Balancer V2 | all 7 (vault) | `chains.toml:3,38,162,312,347,377,416` |
| Curve | all 7 (+ Ethereum legacy registry) | `chain.rs:265-281`; `chains.toml:32,66,190,337,367,401-403,435` |
| Solidly | Base, Optimism | `chain.rs:229-241` |
| Camelot | Arbitrum only | `chain.rs:283-291` |
| LFJ / Trader Joe LB | AVAX, Arbitrum, BSC, ETH | `chain.rs:243-263`; `chains.toml:69-78,189,333-336,406` |
| Uniswap V4 | all 7 | `chains.toml:31,64,185,331,365,404,436` |
| Pancake Infinity CL | **BSC only** | `chains.toml:187` |
| Pendle | BSC, Arbitrum, Base, ETH, Optimism (no AVAX/Polygon) | `chains.toml:191,338,368,407,437` |
| Fluid | ETH, Arbitrum, Base | `chains.toml:341,371,410` |
| Metric V2 | all 7 | `chains.toml:34,80,194,343,373,412,440` |

### 3.2 Remote sources

| Source | Endpoints used | Chains | Limits / notes |
|---|---|---|---|
| GeckoTerminal | `/networks/{n}/pools`, `/dexes`, `/dexes/{d}/pools` | all 7 via `network_slug` (`geckoterminal.rs:23-33`) | 20 rows/page; 50-page chain cap; 25-page per-DEX cap; 200 ms inter-page sleep; 15 s timeout; 3 retries with 600/1200 ms backoff (`remote/mod.rs:41-101`). |
| DexScreener | `/latest/dex/search?q={hub}` only | all 7, 3 hub symbols each | No pagination; 250 ms sleep; unknown TVL dropped (`dexscreener.rs:172-180`). |
| DefiLlama yields | **not wired** | — | Explicitly rejected (`remote/mod.rs:15-21`); live probe confirms 0/250 Avalanche rows have a `0x...` pool id. |
| Official DEX APIs / subgraphs | **none implemented** | — | `--source subgraph` flag removed (`cli/tests/cli_data_foundation.rs:79-91`). |
| Unsupported remote labels | `dodo`, `woofi`, `hashflow`, `maverick`, `ekubo` skipped; all others → `UniswapV2` | — | `remote/mod.rs:127-133,232-238` |

### 3.3 Per-chain / per-DEX source coverage matrix

✓ configured on-chain · ~ activity-topic only · — not configured · GT = GeckoTerminal · DS = DexScreener hub search · **Native** = official DEX-native reference (none wired; status in §4).

| Chain | DEX / family | Factory | Activity | GT chain | GT per-DEX (curated) | DS hubs | Native reference |
|---|---|:---:|:---:|:---:|---|---|---|
| Ethereum | Uniswap V2 / Sushi / ShibaSwap | ✓ | ✓ | ✓ | `uniswap_v2` | WETH/USDC/USDT | unverified |
| Ethereum | Uniswap V3 | ✓ | ✓ | ✓ | `uniswap_v3` | ✓ | unverified |
| Ethereum | Uniswap V4 | ✓ | ✓ | ✓ | `uniswap-v4-ethereum` | ✓ | unverified |
| Ethereum | Curve (registry + factories) | ✓ | ✓ | ✓ | `curve` | ✓ | **verified API** |
| Ethereum | Balancer V2 | ✓ | ✓ | ✓ | `balancer_ethereum` | ✓ | unverified |
| Ethereum | Pendle / Fluid / Metric / LFJ / Pancake V3 | ✓ | ✓ | ✓ | partial | ✓ | unverified |
| BSC | PancakeSwap V2 / V3 | ✓ | ✓ | ✓ | `pancakeswap_v2`, `pancakeswap-v3-bsc` | WBNB/USDC/USDT | **verified explorer API** (2026-12-01, Tier B) |
| BSC | Pancake Infinity CL | ✓ | ✓ | ✓ | — (not curated) | ✓ | **verified explorer API** (2026-12-01, Tier B; 32-byte PoolId) |
| BSC | Uni V3 / ListaV2/V3 / BiSwap / Sushi | ✓ | ✓ | ✓ | partial | ✓ | unverified |
| BSC | Curve / Pendle / LFJ V2.1 / Metric | ✓ | ✓ | ✓ | partial | ✓ | Curve API no rows |
| Polygon | QuickSwap V2 / V3 | ✓ | ✓ | ✓ | `quickswap`, `quickswap_v3` | WMATIC/USDC/USDT | unverified |
| Polygon | RamsesX / Uni V3 / Uni V4 | ✓ | ✓ | ✓ | ✓ | ✓ | unverified |
| Polygon | ApeSwap / DFYN / Meshswap / Sushi | ✓ | ✓ | ✓ | tail via DEX enumeration | ✓ | unverified |
| Polygon | Curve / Balancer / Metric | ✓ | ✓ | ✓ | `curve_polygon_pos` | ✓ | **verified API** |
| Avalanche | Pangolin V2/V3, LFJ V1, Blackhole V2/CLMM | ✓ | ✓ | ✓ | ✓ curated | WAVAX/USDC/USDT | unverified |
| Avalanche | Pharaoh V3 / DLMM | ✓ | ✓ | ✓ | ✓ curated | ✓ | unverified |
| Avalanche | Uni V3 / V4, LFJ V2.1/V2.2, Curve, Balancer, Metric | ✓ | ✓ | ✓ | ✓ | ✓ | Curve API 5/2 |
| Avalanche | Pendle | — | ~ | ✓ | — | ✓ | gap |
| Arbitrum | Uni V3 / V4, Pancake V3, Ramses | ✓ | ✓ | ✓ | ✓ curated | WETH/USDC/USDT | unverified |
| Arbitrum | Camelot (V2 + V3) | ✓ (only chain) | ~ V2 mislabelled | ✓ | `camelot-v3` | ✓ | unverified |
| Arbitrum | LFJ V2.1/V2.2, Curve, Balancer, Pendle, Fluid, Metric | ✓ | ✓ | ✓ | ✓ | ✓ | Curve API 5/2 |
| Base | Uni V3 / V2 / V4, Pancake V3 | ✓ | ✓ | ✓ | ✓ curated | WETH/USDC/USDT | unverified |
| Base | Aerodrome V2 + Slipstream CL | ✓ | ~ V2 mislabelled | ✓ | `aerodrome-base`, `aerodrome-slipstream` | ✓ | unverified |
| Base | Curve, Balancer, Pendle, Fluid, Metric | ✓ | ✓ | ✓ | ✓ | ✓ | Curve API no rows |
| Base | Pancake Infinity CL | **—** | ~ | ✓ | `pancakeswap-infinity-clmm-base` | ✓ | **verified explorer API** (2026-12-01, Tier B); on-chain config gap remains |
| Optimism | Uni V3 / V4, Velodrome V2 + Slipstream | ✓ | ~ V2 mislabelled | ✓ | ✓ curated | WETH/USDC/USDT | unverified |
| Optimism | Curve, Balancer, Pendle, Metric, Sushi V2 | ✓ | ✓ | ✓ | partial | ✓ | Curve API 4/− |

---

## 4. DEX-native and external reference sources

### 4.1 Verified live probes (2026-11-27)

| Source / URL pattern | Observed result | Implication |
|---|---|---|
| `GET api.geckoterminal.com/api/v2/networks/{slug}/pools?page=N` | 20 rows/page; top-level JSON contained only `data` (no `meta`/`links`); `eth`, `avax`, `base` valid, `avalanche` → 404 (code correctly maps to `avax`); **HTTP 429 after ~7 rapid requests** | Complete pagination must be driven by “empty page”; no server-side total page count; shared rate limiter required. |
| `GET .../networks/avax/dexes?page=1` → 56 dexes; `page=2` → 1 | Code enumerates only pages 1–3 and breaks when a page has <20 (`geckoterminal.rs:189,204-209`) | DEX enumeration incomplete; curated slug list is de facto universe. |
| `GET .../networks/base/dexes/aerodrome-base/pools?page=1` | 20 rows, includes `pool_created_at` | Per-DEX endpoint works and supplies creation time; usable for incremental reference. |
| `GET api.dexscreener.com/latest/dex/search?q={WAVAX\|USDC\|USDT}` | 30 results per query, 90 unique pairs on Avalanche | ≤90 pools/chain from this adapter in practice; long tail structurally missed. |
| `GET api.dexscreener.com/token-pairs/v1/avalanche/0xB31f…66c7` | 30 pairs; docs do not document pagination for this endpoint | Useful for per-token validation/enrichment, not exhaustive enumeration. DexScreener API terms apply (`docs.dexscreener.com/api/api-terms-and-conditions.md`). |
| `GET api.curve.finance/api/getPools/{chain}/{registry}` | ETH main 49 / crypto 8; AVAX 5/2; Polygon 2/4; Arbitrum 5/2; Optimism 4/−; BSC, Base: no rows | Official Curve reference usable but small; label per registry, not “all Curve pools”. |
| `GET yields.llama.fi/pools` | 16,037 rows; Avalanche 250; **0 of 250** with `0x…` pool id | Not a valid identity source; possible TVL/volume enrichment only via explicit `(chain, project, symbol)` key. |

### 4.2 Candidates requiring Phase 1 verification (not claimed as working)

| Protocol category | Source class to verify | Status from this environment |
|---|---|---|
| Uniswap V2/V3/V4 | Official Uniswap API / official subgraphs | 2026-11-29: `api.uniswap.org/v2/...` → 409 `ACCESS_DENIED`; docs 403. 2026-12-01: `interface.gateway.uniswap.org/v1/graphql` with `Origin: https://app.uniswap.org` → 403 `Missing Authentication Token` (ExploreStats connect endpoint also 403/500); trade API requires `x-api-key`. **Unverified — key or browser token required.** |
| Balancer | Official Balancer GraphQL/API + subgraphs | 2026-11-29: `api-v3.balancer.fi/graphql` → 403/empty; docs 404. 2026-12-01: POST to the documented keyless `api-v3.balancer.fi/graphql` timed out twice from this network (0 bytes in 20 s and 40 s); legacy `api.balancer.fi`/`data.balancer.fi` no longer resolve. **Unverified from this egress — official keyless API exists, retest elsewhere.** |
| PancakeSwap V2/V3/Infinity | Official pool-list API / subgraph / website data source | **Verified 2026-12-01:** `explorer.pancakeswap.com/api/cached/pools/list?protocols={p}&chains={c}` keyless → HTTP 200 on all 8 chains × 6 protocols; canonical `id`, `feeTier`, tokens, `tvlUSD`; Infinity CL/Bin ids are the 32-byte PoolId. Tier B official ranked subset (page cap 50, cursor pagination, no freshness field). 48 normalized references in `bench/reference/pancakeswap-*-2026-12-01.json`; see `docs/benchmarks/pool-source-verification-2026-12-01.md`. |
| SushiSwap, QuickSwap, Camelot, Aerodrome, Velodrome, LFJ, Pharaoh, Blackhole, Pangolin, Ramses | Official subgraph / protocol indexer / website API | The Graph hosted-service paths returned 301; gateway needs API key. 2026-12-01 refinements: QuickSwap — documented subgraph queries require the Graph gateway API key. LFJ — `api.lfj.dev/v1/pools/{chain}` reachable but 401 without `x-lfj-api-key`; official on-chain POE Factory registry (same address on all chains) is the keyless alternative. Aerodrome/Velodrome — on-chain by design: official sugar helper contracts enumerate pools over RPC; official indexer is self-hosted with no published hosted URL. **Unverified as HTTP sources; on-chain sugar evidence now collected (2026-12-03: Base `count()=41,958` exactly matches the registry factory sum, Optimism `count()=1,565` differs by -226, recorded as an unresolved launcher difference) — see `docs/benchmarks/sugar-onchain-evidence-2026-12-03.md`.** |
| DefiLlama | `yields.llama.fi` (verified) as TVL/volume enrichment only | Verified; identity unusable. |

**Phase 1 rule:** an endpoint enters the reference matrix only after recording chain coverage, response shape, page size, hard limits, freshness field and canonical identity availability. Anything less is labelled *incomplete reference*.

---

## 5. Missing pools, protocol families and likely gaps

| Gap | Consequence |
|---|---|
| No official DEX-native source; only aggregator rankings | Ranked/volume-sorted views can never be treated as complete inventories. |
| GT chain-wide cap 1,000 and per-DEX cap 200/500 | Tail venues underrepresented; global cap favours large DEXes. |
| GT DEX enumeration pages 1–3 + `<20` break | Tail venues may never be queried; curated slug list is the real driver. |
| DexScreener 3 hub tokens × 30 observed results | Pools without WETH/WAVAX/USDC/USDT invisible to that adapter. |
| Uniswap V4 `pool_id` dropped, synthetic address used as identity | Cannot dedupe/verify V4; health probes non-contract; multi-shard hit reconstruction breaks. |
| Metric/Fluid/Infinity identity fields discarded | Protocol-specific pools cannot be canonically represented. |
| Unknown remote DEX → `UniswapV2, fee=0` | Wrong quotes; blocks fail-closed `Unknown` path in `add_pool_to_manager`. |
| Infinity on Base visible in GT curated slugs but no on-chain manager in `chains.toml` | Remote-only rows with no executable venue support, indistinguishable from supported pools. |
| Pendle configured on 5 chains, none on AVAX/Polygon; Camelot only Arbitrum | Venue coverage depends on hand-maintained TOML edits. |
| Ranking applied after merge, but SQLite retains pre-rank rows | Ranked outcome, SQLite registry and Live universe diverge. |
| Master inventory and the current runtime pool set share one `pool_info` table | Unsupported/unverified pools have nowhere to live; silently dropped or mislabelled. |
| getLogs watermark advanced on failed scans | Permanent coverage gaps. |
| No reorg reconciliation | Discovery observations can outlive the blocks that produced them. |

---

## 6. Filtering, ranking, pagination and deduplication problems

| Problem | Code | Required correction |
|---|---|---|
| Unknown TVL ⇒ dropped when `min_tvl` set | `jobs/discover.rs:150-152` | Tiered ranking; unknown-TVL retained in Master and excluded from readiness/admission only by explicit configurable policy. |
| Global `max_pools` truncation after TVL sort | `jobs/discover.rs:158-160` | Remove default cap; per-source/per-DEX budgets plus explicit resource caps. |
| `$25k` default has no documented rationale in code | `settings.rs:409-411`, `jobs/discover.rs:51` | Make policy configurable and report its effect in output/benchmark. |
| GT stops on post-filter empty page | `geckoterminal.rs:76-93` | Paginate on raw rows; filter after full page collection; record raw vs retained counts. |
| GT per-DEX error discards chain-wide success | `remote/mod.rs:305-311` | Per-adapter result objects; failures recorded as observations, never zero out other results. |
| Dedup key is address only | `jobs/discover.rs:129-142`, `remote/mod.rs:518-538` | Canonical identity `(chain_id, identity_namespace, canonical_identifier)`; family/version remain mutable classification and are never part of the unique identity. |
| `merge_from` first-wins with no provenance | `mod.rs:295-361` | Multiple observations with source, timestamp, confidence and deterministic conflict rules. |
| Remote-only unknown DEX fallback to V2 | `remote/mod.rs:127-133` | Keep `Unknown` + raw label; never assign quoting family without evidence. |
| Health treats zero liquidity as `Dead` and removes | `mod.rs:2074-2097`, `factory.rs:748-759` | Separate inventory health from tradability; zero reserves ≠ delete from Master. |
| `creation_block = 0` for all remote pools | `remote/mod.rs:260-261` | Mark unknown rather than genesis; fill by incremental verification. |
| `getLogs` watermark advanced on swallowed error | `jobs/discover.rs:247-253,549-557` | Advance only on verified full-window success (mirror receipts guard). |
| `INSERT OR REPLACE` + first-wins merge | `cache/store/pools.rs:22-49` | Observation-based upsert instead of row replacement. |

---

## 7. Target architecture

```
Discovery Sources
  ├─ Continuous on-chain (authoritative; local nodes)
  │    ├─ LocalBlockReceiptAdapter (newHeads/polling + eth_getBlockReceipts;
  │    │                           receipt fallback; local log decoding)
  │    ├─ LocalEventLogAdapter     (eth_getLogs; historical filtered backfill)
  │    ├─ FactoryEnumerationAdapter(allPairs/allPairsLength/getPool/registries)
  │    └─ BloomPreFilter           (no-false-negative block pre-selection)
  └─ Bootstrap / enrichment (non-authoritative; never required for continuous operation)
       ├─ GeckoTerminalAdapter    (chain-wide + per-DEX + dex enumeration)
       ├─ DexScreenerAdapter      (hub + per-token + pair lookup)
       ├─ OfficialApiAdapter      (per-protocol REST/GraphQL)
       ├─ SubgraphAdapter         (per-protocol GraphQL, key/budget config)
       └─ ProtocolRegistryAdapter (external protocol-native registries)
             ↓ each returns SourceResult { observations[], completeness, errors[], cost }
       Normalization → CanonicalIdentity → Dedup + provenance
             ↓
       Master Pool Inventory → on-chain verification / external enrichment
             ├─ Quoteable scopes → candidate discovery / dashboards
             ├─ Simulation-ready scopes → replay / backtest / paper
             └─ Execution-ready scopes → Live planner / executor
```

External adapters may seed candidates and enrich metadata, but only on-chain evidence resolves canonical identity, deployment, state, and readiness.

### 7.0 Workload separation and backend selection

- Historical backfill and continuous monitoring are separate workloads with independently selectable backends (§0.7, §9.5); neither backend is mandated by this plan.
- Runtime capability detection per chain/node client decides which local-node backends are available, including `eth_getBlockReceipts`; fallback order is explicit and observable.
- Continuous discovery consumes canonical new-head blocks, decodes receipts locally, and commits verified observations without consulting external APIs.
- External sources remain for bootstrap, enrichment, discovering previously unknown protocol deployments, and cross-checks. Their outage degrades metadata/coverage reporting, never continuous discovery.
- All backends emit the same provenance-bearing `SourceResult`, preserving canonical identity, provenance, source coverage, cursor safety, and reorg correctness.
- Unknown or externally reported pools remain provisional until on-chain verification; on-chain state is authoritative for identity, deployment, contract state, and execution capabilities.

### 7.1 Inventory and readiness datasets

| Dataset | Contents | Deletion/suspension policy |
|---|---|---|
| **Master Pool Inventory** | Every unique discovered pool, including unresolved/provisional identities, partial metadata, unsupported families, zero liquidity, and unknown TVL | Never deleted for unknown TVL, unsupported family, or zero reserves. Orphaned evidence is invalidated, not the entity. |
| **Quoteable Registry** | Verified pools with at least one valid route/amount/slippage/state-block quote probe and verified exact-quote capability | A route leaves only when its probe becomes stale/orphaned/failed or its capability is withdrawn. |
| **Simulation-ready Registry** | Quoteable scopes plus verified state initialization and swap replay | Used for replay/backtest/paper simulation; does not imply execution support. |
| **Execution-ready Registry** | Simulation-ready scopes plus verified execution capability and a current scoped Live admission | Used only by the Live execution planner. Suspension never removes the Master entity. |

These are read-only projections over one authoritative inventory, not independently mutable registries.

### 7.2 Schema v14 contract and repository integration

#### Authoritative tables

| Group | Tables |
|---|---|
| Identity/metadata | `pool_identity`, `pool_legacy`, `pool_address_role`, `pool_token`, `pool_parameter`, `pool_classification` |
| Evidence/status | `pool_observation`, `observation_metric`, `pool_quote_probe`, `pool_status` |
| Capability/admission | `pool_capability`, `live_admission`, `live_admission_reason` |
| Source/scan/reorg | `discovery_source`, `source_run`, `scan_window`, `scan_attempt`, `scan_segment`, `scan_cursor`, `reorg_event` |
| Revisioning | `registry_revision` |

Required constraints:

- Canonical identity is `(chain_id, identity_namespace, canonical_identifier)`; family/version are not identity.
- Singleton canonical identifiers include `0x` before both deployment address and full 32-byte PoolId.
- Evidence references use composite foreign keys so an observation cannot be attached to another pool or chain.
- Source, run, scan-window, and scan-attempt chain/source relationships are composite-FK enforced.
- Unresolved observations may have `pool_pk=NULL`; `identity_match_state='exact'` may not.
- `live_admission` uses `(pool_pk, policy_version, scope_key)`; rank uniqueness is `(policy_version, scope_key, rank)`.
- Capability dependencies are trigger-enforced: exact quote requires quote math; execution requires same-scope exact quote plus state init and replay.
- `scan_window.request_kind` supports `block_range`, `time_range`, `cursor`, and `snapshot`; cursor/snapshot requests do not require invented timestamps.

#### Compatibility objects

- `pool_info` becomes a **read-only, verified-only, nullable compatibility view**.
- `pool_info_legacy_complete` exposes the old 22-column shape only when address, tokens, fee, DEX type, and creation block are all known.
- Unknown tokens, DEX family, fee, creation block, TVL, volume, and factory remain `NULL`; manager/vault addresses are never substituted as factory.
- View writes are rejected with `INSTEAD OF` triggers.
- `pool_info_v13`, `pool_states_v13_archive`, and `discovery_scan_watermark_v13_archive` are immutable migration archives.
- `pool_states` has no current reader or writer and is retired rather than revived.

#### Existing Rust and SQL integration

| Current integration point | Required v14 behavior |
|---|---|
| `cache/store/pools.rs::put_discovered_pool` | Retain the public signature as a compatibility adapter, but write identity/observation/projection transactions instead of `INSERT OR REPLACE`. Partial/zero-token input is retained as unresolved/provisional, not silently discarded. |
| `get_discovered_pool` / `list_discovered_pools` | Continue returning legacy `PoolInfo` only from `pool_info_legacy_complete`. Add `get_pool_record` / `list_master_inventory` for full canonical records. |
| `row_to_pool_info` | Keep positional mapping only for the complete compatibility view; do not read nullable `pool_info` directly. |
| `persist_discovered_pools` | Use the new repository API and retain unresolved identities. Zero-token rows remain in Master with missing-metadata status. |
| `jobs/discover.rs::persist_universe` | Replace fill-only cache merge plus REPLACE with observation-based upsert and deterministic conflict rules. |
| `jobs/index.rs::load_pool_registry` | Read Master/classification records. Keep its existing address-based `PoolRegistry` projection for address pools; singleton support is added in Phase 5. |
| `jobs/index.rs` derivation repair | Update classification/evidence through the repository API; never write the compatibility view. |
| `jobs/live.rs` and `jobs/run.rs` | Stop loading raw `list_discovered_pools`. Live consumes readiness views; run/backtest consumes Simulation-ready records. |
| `pipeline/runner.rs::init_pools` | Accept canonical records/scopes and initialize by `PoolKey`, not synthetic address. |
| `pool_count` / `cli/src/commands/discover.rs::cache_is_populated` | Count Master entities for reporting only. Incremental/bootstrap decisions use per-source coverage and readiness, never a non-zero row count. |
| `earliest_creation_block_by_factory` / `max_creation_block` | Derive from canonical creation observations and verified factory roles. |
| `discovery_watermark` / `note_discovery_scan` | Replace with per-source/range APIs. Legacy read may return a span only when every required source/type proves contiguous coverage; legacy write fails closed. |
| `list_pool_dex_names` / `pool_dex` | Keep the optional dashboard enrichment table and reader for address pools. It is not authoritative identity; singleton labels live in classification/observations. |
| `cli/examples/cacheq.rs` | Read `pool_info_legacy_complete` for old counts or Master views for full inventory; never write `pool_info`. |
| Test seed helpers/direct SQL fixtures using `put_discovered_pool` or `INSERT INTO pool_info` | Retain compatibility writes through the adapter, but move direct SQL fixtures to the new repository API or archive setup. Assert unresolved records through the Master API; seed verified tokens/status explicitly where hydration is required. |

#### Migration safety

Phase 2 must repair migration versioning before adding v14:

1. Inspect actual columns with `PRAGMA table_info`; do not trust `MAX(schema_version.version)`.
2. Add missing intended v13 columns without broadly swallowing duplicate-column errors.
3. Seed `schema_version` with `INSERT OR IGNORE`, not `UPDATE` against an empty table.
4. Run v14 DDL, archive renames, data import, view creation, and version stamping in one `BEGIN IMMEDIATE` transaction.
5. Keep every legacy row linked through `pool_legacy`; ambiguous records remain unresolved/provisional.
6. Never convert the old chain watermark into completed per-source scan windows.

Migration/rollback tests must use sanitized temporary copies of real v13 databases and cover:

- full 22-column v13, sparse/older structural variants, and empty `schema_version`;
- V4/Balancer rows with full PoolIds and rows with only synthetic addresses;
- zero-token, remote `creation_block=0`, unknown-DEX, and conflicting legacy records;
- existing `pool_states` and watermark rows preserved in archives;
- row-count/hash preservation, `foreign_key_check`, `integrity_check`, and old-reader smoke tests;
- crash before commit, crash after commit, reopen/idempotency, and backup-restore rollback;
- proof that no legacy row is auto-admitted to Live without fresh verification.

Use the existing `VACUUM INTO` snapshot pattern in `core/tests/live_tag_parity.rs:134-149`; never test against a production database.

### 7.3 Canonical identity rules

| Architecture | Canonical identity | Status |
|---|---|---|
| V2 / V3 / Algebra / Slipstream / Solidly / Camelot / Curve / LFJ LB / Pendle | `chain_id:evm_pool_address:0x<pool>` | **Confirmed.** Actual per-pool contract address is authoritative. |
| Uniswap V4 | `chain_id:evm_singleton_pool:0x<manager>:0x<full_pool_id>` | **Confirmed.** No synthetic pool address is stored as identity. |
| Balancer V2 | `chain_id:evm_singleton_pool:0x<vault>:0x<full_pool_id>` | **Confirmed.** Actual pool contract address may be stored separately when supplied by `PoolRegistered`. |
| Pancake Infinity | `chain_id:evm_singleton_typed_pool:0x<deployment>:<pool_type>:0x<full_pool_id>` | **Confirmed structure.** Exact pool-type tags and manager/vault role per type require Phase 1 protocol verification. |
| Metric | Default `chain_id:evm_pool_address:0x<pool>` provisionally; retain full `poolId` as a protocol parameter | **Unresolved whether singleton.** Do not change namespace until protocol evidence proves deployment+PoolId uniqueness. |
| Fluid | Default `chain_id:evm_pool_address:0x<pool>` provisionally; retain full `dexId` as a protocol parameter | **Unresolved whether singleton.** Same rule as Metric. |
| Balancer V3 | No v14 identity rule enabled | **Out of current scope.** V2 Vault+PoolId semantics must not be silently generalized. Add only with explicit V3 support and tests. |
| Other singleton architectures | `chain_id:evm_singleton_pool:0x<deployment>:0x<native_id>` or typed form | Use only after the protocol's deployment and native identifier are verified. |

Factory, manager, vault, registry, hook, router, and execution target are separate address roles. Family/version live in `pool_classification`; correcting family updates classification, parameters, capabilities, and status without changing canonical identity.

Never merge different pools merely because they share a token pair; never split one pool because two sources found it.

### 7.4 Capabilities and readiness scopes

Capabilities are stored per pool, capability, and scope. A math arm alone is not executable support.

| Family | Effective current limitation | Readiness policy |
|---|---|---|
| V2 / V3 / Curve / Solidly / Camelot | Existing state/quote paths | Eligible after state, replay, quote, and execution tests pass. |
| Trader Joe LB | Two-hop optimizer unsupported; versioned router required | May be Simulation-ready and multi-hop capable; Execution-ready only for a verified router scope. |
| Pendle | Two-hop unsupported; underlying wrap/unwrap route not modeled | PT/SY scope only unless the route is explicitly implemented and tested. |
| Balancer V2 | `pool_id` is lost in metadata/runtime state; Vault-emitted replay is not routed | Inventory/quote-math only until Phase 4/5 fixes prove state, replay, quote, and execution. |
| Uniswap V4 | State read uses synthetic address; singleton replay/execution unsupported | Inventory/quote-math only until manager+PoolId hydration, replay, and execution are verified. |
| Pancake Infinity | Manager state exists, but tick map/replay/execution are incomplete | May become Quoteable after a valid probe; not Simulation-ready or Execution-ready until replay/execution pass. |
| Metric / Fluid | Event-only; no state init, exact quote, health probe, or execution | Master only. |
| Unknown | Fail closed | Master only. |

Readiness views:

- `quoteable_pool_scope`: one row per successful valid probe, including pool, scope, token direction, amount, slippage, block number, and block hash.
- `quoteable_pool_registry`: distinct pools with at least one quoteable scope.
- `simulation_ready_pool_scope`: quoteable scopes with verified `state_init` and `swap_replay`.
- `simulation_ready_pool_registry`: distinct simulation-ready pools.
- `execution_ready_pool_scope`: simulation-ready scopes with same-scope execution capability and a current admitted `live_admission` row referencing that exact probe.
- `execution_ready_pool_registry`: distinct execution-ready pools.

Consumers:

| Consumer | Dataset |
|---|---|
| Offline candidate discovery, two-hop/multi-hop path enumeration, dashboards | Quoteable |
| Backtest, replay, paper trading, opportunity validation | Simulation-ready |
| Live transaction builder and executor | Execution-ready |

A pool can be Quoteable without being Simulation-ready, or Simulation-ready without being Execution-ready.

### 7.5 Status revision, quote freshness, and reorg invalidation

- `pool_status` holds one current status row per pool and a monotonically increasing `status_revision`.
- `live_admission` stores the exact `status_revision` and `quote_probe_id` used for the decision.
- Any identity, token, parameter, liquidity, health, capability, or canonical-head change increments `status_revision` and marks prior admissions non-current/suspended in the same transaction.
- A quote probe is valid only when its observation is canonical/valid, its capability remains verified, and its age is within configurable block/time freshness limits.
- Live normally requires the probe at the current canonical head or within `quote_max_lag_blocks`; backtest requires the exact benchmark block.
- A new direction, amount, slippage, scope, or block creates a new probe. It never overwrites the old evidence.
- `active`, `liquidity available`, `recently traded`, `TVL verified`, `Quoteable`, `Simulation-ready`, and `Execution-ready` remain independent predicates.

Reorg handling:

1. Detect the hash mismatch and discover the common ancestor using network calls **outside** any SQLite write transaction.
2. In one short local transaction, re-check stored hashes, insert `reorg_event`, orphan affected observations/segments, rewind affected cursors, recompute status/admission, and bump `registry_revision`.
3. Commit, then rescan affected ranges in separate transactions.
4. Readiness views automatically exclude orphaned quote probes. Pool entities and historical evidence remain retained.

### 7.6 Inventory writer and Live reader runtime

| Role | Responsibilities |
|---|---|
| **Inventory writer** | Discovery, verification, classification, status recomputation, admission evaluation, archive/retention jobs, and dashboard enrichment that writes SQLite. Owns all authoritative writes. |
| **Live reader** | Read-only SQLite connection. Polls `registry_revision`, loads changed records/readiness scopes, stages RPC initialization outside the manager lock, and applies atomic manager generations. Does not write inventory tables. |

Live refresh:

- Poll every `live_poll_ms` (existing default 2 seconds) and immediately after a new canonical head.
- Read `registry_revision > last_applied_revision` in a consistent snapshot.
- Deduplicate by canonical `PoolKey`, not synthetic address.
- Reinitialize only when identity, tokens, parameters, capability scope, or state block changed.
- Stage state fetches outside the manager lock; apply adds/removals/reinitializations as one generation.
- Rebuild token indexes and pair graph once per generation; invalidate detector caches from older generations.
- On DB failure, keep the last good manager marked stale. On cursor gap/restart, reconcile from the current admission snapshot.
- A non-empty cache never suppresses discovery or refresh. Discovery cadence is independently configurable.

The existing per-connection `Arc<Mutex<Connection>>` remains; WAL and short transactions handle cross-process reads. Concurrent dashboard/discovery writers must serialize through the same repository/busy-timeout policy rather than maintaining a second registry.

### 7.7 Configurable policy values

Tunable values must not block implementation once their semantics are fixed.

| Setting | Proposed home | Default policy direction |
|---|---|---|
| `discover.min_tvl` | `[discover]` | Ranking/display only; never a Master deletion rule. Default `0` for persistence. |
| `discover.max_pools` | `[discover]` | `0` means unlimited Master inventory. Per-source page/time budgets remain configurable. |
| Source page/request/time budgets | `[discover]` | Conservative existing limits, reported whenever reached. |
| `live.registry_refresh_ms` | `[live]` | Reuse `live_poll_ms` default 2000. |
| Discovery cadence | `[live]` or scheduler config | Configurable; initial conservative value may be tuned after measurement. |
| `quote_max_age_ms`, `quote_max_lag_blocks` | `[live]` / `[backtest]` | Separate Live and exact-block backtest policies. |
| `max_live_pools`, `max_graph_edges`, `max_pools_per_token` | `[live]` | Explicit budgets; `0` may mean unlimited only where safe. |
| `max_rpc_calls_per_refresh`, `max_refresh_ms`, `max_pending_inits` | `[live]` | Observable backpressure limits. |
| `max_manager_memory_mb` | `[live]` | Measured guard with explicit deferral reasons. |
| Admission weights and coverage reserves | `[live]` | Versioned policy; start simple and tune from benchmark data. |
| Observation/archive retention | `[discover]` or cache policy | Configurable; archival precedes purge. |
| Reorg confirmation depth | `[live]` / chain policy | Reuse existing confirmation policy where practical. |

Numeric thresholds, weights, retention periods, and cadence are **configurable defaults**, not architectural blockers.

---

## 8. Recommended source-adapter architecture

| Rule | Implementation detail |
|---|---|
| Result isolation | `SourceResult` returned even on partial failure; orchestrator merges successes and records failures. No `Vec::new()` on a sibling error. |
| Completion key | `chain + adapter/factory/manager/vault/registry + scan_type + requested range`. No chain-level watermark is authoritative. |
| Window states | `pending`, `running`, `complete`, `partial`, `failed`; `running` is transient. A window is complete only when every requested subrange/page succeeds without detected truncation. |
| Coverage class | `exhaustive`, `bounded`, `provider_limited`, or `unknown`. A documented top-N request may be complete but still not prove chain-wide completeness. |
| Remote request shape | `request_kind` is `block_range`, `time_range`, `cursor`, or `snapshot`. Cursor/page and snapshot requests do not require fabricated start/end timestamps. |
| Budgets | Per-adapter request/page/time caps configurable; page loops driven by raw response length, not post-filter length. |
| Provenance | Adapter name + endpoint + fetch time + block/timestamp + raw fields stored per observation. |
| Identity resolution | Adapter emits canonical identity + raw identifiers; ambiguous label ⇒ `Unknown` in Master, never V2. |
| Incremental / reorg-aware | Store per-source cursor and canonical block hash; re-fetch overlapping windows; invalidate observations whose block is no longer canonical. |
| Failure taxonomy | `rate_limit`, `timeout`, `range_limit`, `auth`, `bad_schema`, `provider_error`, `cancelled`; 429 must degrade gracefully (observed live). |
| Truncation | Explicit provider flags/errors are recorded. A silent successful `getLogs` truncation is `unknown` unless split-window or independent factory/receipt evidence corroborates completeness. |
| Reorg boundary | Common-ancestor discovery uses network calls outside SQLite transactions. Local invalidation/cursor/status changes commit atomically; rescanning happens separately. |
| Testability | Every adapter has wiremock tests for page 1, empty page, 429, malformed row, duplicate identity, unknown TVL, cursor continuation, snapshot requests, and partial failure isolation. |

---

## 9. Benchmark methodology

### 9.1 Ground Truth tiers and practical benchmark matrix

Ground Truth must be independent of the detector being measured. Use the strongest obtainable source and label its completeness explicitly.

| Tier | Reference construction | Permitted claim |
|---|---|---|
| A | Canonical factory/registry/Vault/manager enumeration for the configured scope and frozen block range | Complete for the configured factories/registries only |
| B | Verified official API/subgraph with recorded pagination, caps, freshness, and identity fields | Conditional on the provider's documented subset |
| C | GeckoTerminal/DexScreener or other ranked aggregator | Candidate overlap only; never “true recall” |
| D | Landed historical transactions/receipts | Realism/precision validation; not exhaustive missed-opportunity recall |

Practical chain/DEX matrix:

| Chain | Primary Ground Truth | Secondary cross-check | Expected completeness |
|---|---|---|---|
| Ethereum | Configured V2/V3/V4 factories, Curve registry/factories, Balancer V2 Vault | Verified native API/subgraph where available | A for configured on-chain scope; B/C elsewhere |
| BSC | Pancake V2/V3 factories, Infinity CL manager, Metric factory | GeckoTerminal per-DEX | A for configured scope; Infinity type semantics verified in Phase 1 |
| Polygon | QuickSwap V2/V3, Uniswap V3/V4, Balancer V2 Vault | Curve API where available | A for configured scope |
| Avalanche | Pangolin/LFJ/Blackhole factories, Uniswap V3/V4, Balancer V2 Vault, Metric | Frozen existing benchmark range plus per-DEX aggregators | A for configured scope |
| Arbitrum | Camelot/LFJ factories, Uniswap V3/V4, Curve, Balancer V2, Pendle, Fluid, Metric | GeckoTerminal per-DEX | A for configured scope |
| Base | Aerodrome/Slipstream, Uniswap V2/V3/V4, Pancake V3 | GeckoTerminal per-DEX | A for configured scope; Infinity Base remains C until a manager is configured |
| Optimism | Velodrome V2/Slipstream, Uniswap V3/V4, Curve, Balancer V2, Metric | GeckoTerminal per-DEX | A for configured scope |

Benchmark windows:

- default `W1`: 1,000 canonical blocks per chain;
- Avalanche frozen regression: `99833048..99836394` with the existing 47/47 recall invariant where applicable;
- optional `W2`: 7 days, only when the reference source can prove its coverage;
- no 30-day run without explicit approval.

Each reference artifact records chain, DEX/family, source, snapshot block/time, pagination/caps, eligibility rules, canonical identity fields, and completeness tier.

### 9.2 Benchmark A — pool-universe coverage

For each matrix row, compare canonical identities rather than `(chain, project, symbol)`.

| Chain | DEX/family | Reference tier | Reference pools | Matched | Missing | Additional | TVL-weighted coverage | Complete for scope? |
|---|---|---|---:|---:|---:|---:|---:|---|

Metrics:

- **Pool recall** = matched eligible reference pools / all eligible reference pools.
- **TVL-weighted coverage** = TVL(matched reference pools) / TVL(all eligible reference pools).
- **Quoteable / Simulation-ready / Execution-ready coverage** are reported separately.
- **Unique incremental yield** = new unique verified pools contributed by source *i* after sources 1..i−1.
- **Source overlap** = pairwise Jaccard of canonical identities, per chain and family.
- **Completeness** is never inferred from raw candidate count or aggregator rank.

### 9.3 Benchmark B — opportunity recall and quality

Freeze identical block ranges, state snapshots, capital assumptions, token prices, gas costs, protocol fees, slippage, detector versions, and RPC budgets for every compared version.

Construct the reference opportunity set with an independent path enumerator and simulator over the Tier A/B inventory. Do not define Ground Truth as the union of candidates emitted by the two detectors under test.

Report separately:

- pool recall;
- candidate/path recall;
- quote success rate;
- simulation success rate;
- profitable opportunity rate;
- simulated net PnL and realized landed PnL;
- false-positive rate;
- RPC calls, bytes, retries, runtime, and peak memory;
- Quoteable, Simulation-ready, and Execution-ready scope counts;
- per-chain/family misses and provider-limit caveats.

If only Tier C/D evidence exists, label the result “candidate overlap” or “landed-opportunity precision,” not true recall.

### 9.4 Existing baseline

`docs/POOL_DISCOVERY_RECEIPTS.md:106-133` and checked-in `bench/pool-discovery-M{0..5}-W1.json`:

| Method | Pools (3 runs) | Median time | RPC calls/run |
|---|---:|---:|---:|
| M0 hybrid | 27/27/27 | 85.0 s | 71 |
| M1 receipts | 100/100/101 | 14.0 s | 488–566 |
| M2 receipts (Dwellir) | 100/68/97 | 515.0 s | 478–553 |
| M3 mixed | 110/108/51 | 171.5 s | 452–627 |
| M4 factory_state | skipped | — | — |
| M5 remote | 27/27/27 | 5.6 s | 1 |

This measures *method cost*, not reference coverage or opportunity recall; it cannot be used as a coverage claim. Bench settings intentionally neutralize filters: `min_tvl = 0`, `max_pools = 100_000`, `health_check = false`, `resolve_remote_metadata = false`, `factory_batch_size = 10000` (`core/examples/pool_discovery_bench.rs:207-296`).

### 9.5 Benchmark C — discovery backend / acquisition method

Run on the actual target chains and local node setup, comparing methods A–E from §0.7 for **historical backfill** and **continuous monitoring** as separate workloads. Record runtime RPC capability support per run (especially `eth_getBlockReceipts`); an unavailable method is reported as unsupported, not as a zero-throughput failure. Do not assume one method is best for every workload.

| Backend | Workload | Blocks/s | Pools/s | RPC calls/block | Response bytes | Local CPU / disk I/O | Discovery latency (p50/p99) | Peak memory | Missed-event rate | Notes |
|---|---|---:|---:|---:|---:|---|---|---:|---:|---|

Measurements required:

- blocks processed per second and pools discovered per second;
- RPC calls per block, response bytes, and local CPU/disk I/O;
- end-to-end discovery latency from canonical block availability to committed Master observation;
- memory usage (peak and steady state);
- completeness and missed-event rate against Tier A Ground Truth for the configured factories/registries (§9.1);
- recovery after downtime and reorg handling, including cursor rewind and rescan cost;
- historical backfill throughput versus continuous monitoring throughput.

Backend selection is then configurable per workload using measured evidence; `eth_getLogs` is retained until alternatives prove superior for the given workload.

---

## 10. Phase-by-phase implementation plan

### Phase 0 — Repository and discovery audit

| Item | Detail |
|---|---|
| Files affected | None (this document only). |
| Design | Read-only verification of source, docs, tests, live endpoints. |
| Tasks | Map data flow; enumerate sources/factories; probe official APIs; record defects and stale docs; execute the complete proposed SQLite schema and fixture/rejection tests against bundled SQLite 3.45.0. |
| Tests | Temporary complete-schema fixture, compatibility/readiness views, composite-FK checks, scoped admission, quote invalidation, and intentional constraint rejections. |
| Expected output | This document with cited findings, coverage matrix, validated schema contract, and corrected implementation phases. |
| Acceptance criteria | Every important claim cited; unverified sources labelled; complete DDL executes with `integrity_check=ok` and empty `foreign_key_check`; no repository database is migrated. |
| Performance / RPC cost | Live HTTP probes and local in-memory SQLite only; no production chain RPC or database writes. |
| Status | **Complete.** |

---

### Phase 1 — DEX/source coverage, local-node capabilities, and acquisition benchmark

| Item | Detail |
|---|---|
| Files affected | New `docs/POOL_SOURCE_MATRIX.md`; new `docs/POOL_DISCOVERY_BACKENDS.md`; new `core/examples/pool_reference_bench.rs`; new `core/examples/discovery_backend_bench.rs`; new `bench/reference/*.json`, `bench/acquisition/*.json`; `core/src/pool/discovery/remote/mod.rs` (source metadata struct). |
| Design | `SourceDescriptor { provider, chain, endpoint, pagination, completeness, limits, freshness_field, identity_field }` plus `BackendCapability` / backend benchmark records. Reference inventories are versioned by snapshot block/time and eligibility rules. Local-node capability detection is runtime-based, including `eth_getBlockReceipts`. |
| Tasks | 1) Verify official API/subgraph/pool-list endpoints per chain/DEX. 2) Record rate limits, page sizes, hard caps, missing-field frequency, freshness. 3) Verify Metric/Fluid native-ID semantics, Infinity pool-type tags/manager-vault roles, and explicitly decide whether Balancer V3 remains out of scope. 4) Build the §9.1 chain/DEX Ground Truth matrix. 5) Implement coverage metrics from §9.2. 6) Label every reference with Tier A/B/C/D completeness. 7) Detect local-node RPC capabilities per chain/client at runtime (`eth_getBlockReceipts`, receipt batching, `eth_getLogs` range limits). 8) Prototype methods A–E from §0.7 and run Benchmark C (§9.5) for both backfill and continuous workloads. 9) Record which factory/registry protocols expose enumerable on-chain pools. |
| Tests | Wiremock fixtures per reference source; pagination-limit tests; fixture-based coverage calculation tests; identity-resolution fixtures for Metric/Fluid/Infinity/Balancer; local-node/backend fixtures for receipts, bloom pre-filtering, factory enumeration, `getLogs`, and receipt fallback; no-false-negative bloom test; capability-absence tests. |
| Expected output | Per-chain/DEX table: reference tier, reference pools, matched/missing/additional, TVL coverage, readiness coverage, completeness label; incremental-yield and overlap tables; backend capability matrix and Benchmark C results with separate backfill/continuous recommendations. |
| Acceptance criteria | Every obtainable major DEX has a labelled reference; no endpoint or count is asserted without evidence; unresolved identity semantics remain provisional rather than guessed; every backend comparison is measured on the target node setup with completeness and missed-event rates reported; no `eth_getLogs` removal before measurement. |
| Performance / RPC cost | HTTP probes 1–3 req/s per provider (GeckoTerminal observed 429 at ~7 rapid requests); local-node benchmark budgets recorded per backend and workload. |
| Status | **Partial, evidence-only remaining.** Runtime capabilities, the acquisition pilot and Phase 6 harnesses exist. Live verification produced 14 working Curve registry references and 48 PancakeSwap explorer references, re-probed on 2026-12-03 as 14/14 and 48/48 (Pancake first-page rows 553→559); Uniswap, Balancer, LFJ and QuickSwap remain explicitly unverified because official docs/endpoints were blocked, timed out, or require keys. Aerodrome/Velodrome have no hosted API; their on-chain sugar-contract evidence path was collected on 2026-12-03 (`bench/reference/sugar-onchain-evidence-2026-12-03.json`, `docs/benchmarks/sugar-onchain-evidence-2026-12-03.md`), and the scanner's two `solidly_factories` entries (which had no code) were corrected to the verified PoolFactory addresses, family-aware `allPoolsLength`/`allPools` enumeration plus the V2 `PoolCreated` decoder are now implemented (`14b0f82`), and a 2026-12-04 bounded Base creation-window run ingested 5/5 pools with exact address+block recall and a live 25-pool `allPools` enumeration (`docs/benchmarks/pool-coverage-aerodrome-base-creation-window-2026-12-04.md`). Curve NG now has production `pool_count()`/`pool_list(uint256)` enumeration, an example harness/fetch script (`625acf5`), and a Tier A 55/55 registry-snapshot reference/report (`bench/reference/curve-avalanche-ng-factory-2026-12-02.json`, `docs/benchmarks/pool-coverage-curve-ng-2026-12-02.md`); a 2026-12-03 registry-continuity re-probe kept 55/55 at head `102074877` and the production harness reported 55/55 exhaustive (`bench/reference/curve-avalanche-ng-reprobe-2026-12-03.json`, `bench/reference/curve-ng-enumeration-coverage-2026-12-03.json`). Continuous-vs-backfill latency is now measured (`docs/benchmarks/continuous-discovery-avalanche-2026-12-02.md`), and window-scoped missed-event runs now match all 27 independently derived `PairCreated` events by address and block across seven windows (`docs/benchmarks/missed-events-avalanche-creation-windows-2026-12-03.md`, `docs/benchmarks/pool-coverage-avalanche-creation-windows-expanded-2026-12-03.md`), but full-universe missed-event completeness and the 30-day run remain evidence-collection work. |

---

### Phase 2 — Inventory and ranking architecture corrections

| Item | Detail |
|---|---|
| Files affected | `core/src/cache/store/{mod,pools}.rs`; `core/src/pool/discovery/mod.rs`; `core/src/jobs/{discover,index,run}.rs`; `core/src/pipeline/runner.rs`; `core/src/config/settings.rs`; `cli/examples/cacheq.rs`; discovery/cache/e2e tests. |
| Design | One authoritative Master Inventory with canonical identity, append-only evidence, current projections, scoped capabilities/admission, and read-only compatibility/readiness views. No default global Master cap. The inventory and provenance model is source-independent: on-chain events, factory enumeration, external bootstrap sources, and enrichment all merge through the same observation path. |
| Tasks | 1) Repair migration versioning and structural preflight. 2) Add the §7.2 v14 tables, composite FKs, indexes, triggers, views, and archives. 3) Implement canonical `PoolKey`/`PoolRecord` and family-independent identity resolution. 4) Replace `INSERT OR REPLACE` and first-wins cache merge with observation-based transactions. 5) Retain unresolved/zero-token records instead of dropping them. 6) Implement `put_discovered_pool` as a compatibility adapter and add full Master APIs. 7) Migrate discovery/index/run readers and writers; keep `pool_dex` as optional enrichment. 8) Make `pool_info`/`pool_info_legacy_complete` read-only with `INSTEAD OF` triggers. 9) Remove default Master `max_pools` truncation; make `min_tvl` ranking-only. 10) Fix decoder identity/guard defects and the corrected `factory_pools.drain()` association bug. 11) Add configurable policy fields with conservative defaults. 12) Define the source-independent `SourceResult`/observation and provenance fields so records from every acquisition method merge safely; mark unverified external-only candidates provisional. |
| Tests | Complete-schema fixture/rejection suite; real v13 copy upgrades and rollback; unknown-TVL retention; singleton/full-PoolId round-trip; unresolved observation storage; cross-pool evidence rejection; compatibility view write rejection; old reader/writer smoke tests; `foreign_key_check`/`integrity_check`; crash/reopen/idempotency. |
| Expected output | Legacy databases upgrade without data loss; every discovered entity is retained; singleton identities survive; existing address-based callers continue through compatibility APIs; Master and readiness datasets are distinct. |
| Acceptance criteria | No Master deletion for unknown TVL, unsupported family, or zero reserves; no direct writes to compatibility views; every legacy row is archived and linked; all required identity fields round-trip; migration/rollback tests pass on sanitized v13 copies; records from every acquisition method merge safely and external-only candidates remain provisional until on-chain verification. |
| Performance / RPC cost | No extra chain RPC. Batch observation writes; index `(chain_id, identity_namespace, canonical_identifier)`, `(source_id, dedup_key)`, evidence composite keys, and `registry_revision`. |
| Status | **Complete in the approved scope.** Canonical Master Inventory, safe migration, provenance, retention and compatibility APIs are implemented and covered by the Stage 2 suite. |

---

### Phase 3 — Local stream / factory-enumeration adapters and external bootstrap sources

| Item | Detail |
|---|---|
| Files affected | New local on-chain adapter modules under `core/src/pool/discovery/` (block/receipt stream, factory enumeration, bloom pre-filter, backend capability detection); `core/src/pool/discovery/remote/mod.rs` (trait/registry), `remote/geckoterminal.rs`, `remote/dexscreener.rs`, new `remote/official_api.rs`, `remote/subgraph.rs`, `remote/registry.rs`; `core/src/jobs/discover.rs` (watermark fix). |
| Design | Per-adapter `SourceResult` with request kind, completeness, errors, and cost; shared rate limiter; raw-page pagination; per-source/type/range cursors; no cross-source result loss. Continuous on-chain discovery is authoritative; external sources are retained for bootstrap and enrichment only. Historical backfill and continuous monitoring have independently selectable backends chosen from Phase 1 measurements. |
| Tasks | 1) Introduce adapter trait/registry and `discovery_source`/`source_run` records. 2) Implement `scan_window`/`scan_attempt`/`scan_segment`/`scan_cursor` for block, time-range, cursor/page, and snapshot requests. 3) Add the local block/receipt-stream adapter: `newHeads` or polling, `eth_getBlockReceipts` with local log decoding, no-false-negative bloom pre-filter, and batched `eth_getTransactionReceipt` fallback; select backend by runtime capability and §9.5 results. 4) Add the factory-enumeration adapter (`allPairsLength`/`allPairs`, `getPool`, registry enumeration) with an explicit per-protocol support matrix. 5) Fix GT raw-page pagination and per-DEX fallback result loss; expand DEX enumeration with explicit budgets; add DexScreener per-token/pair enrichment; add verified official API/subgraph adapters. 6) Add DefiLlama only as market enrichment, never identity. 7) Keep external sources strictly bootstrap/enrichment: no continuous path may wait for them. 8) Replace global watermark advancement with per-source contiguous complete segments. 9) Implement reorg detection with network ancestor discovery outside SQLite and short local invalidation transactions. |
| Tests | Wiremock: low-TVL page continuation, 429/backoff, partial failure isolation, duplicate identity, malformed row, cursor resume, snapshot request, silent-truncation `unknown`, watermark not advanced on failure, reorg transaction boundaries; local-node tests for receipts/bloom/`getLogs`/receipt-fallback/event equivalence, enumeration completeness, capability absence, and continuous discovery with all external adapters disabled. |
| Expected output | Union ≥ any single source; every requested window has a status and coverage class; one adapter failure cannot zero others; failed ranges remain retryable; new pools enter Master from local on-chain events without external indexer publication. |
| Acceptance criteria | No failed/partial window is marked complete; no chain-level completion is inferred from another factory; every cursor advancement is backed by contiguous complete segments; continuous discovery completes with every external adapter disabled. |
| Performance / RPC cost | Shared provider limiter; per-adapter budgets are configurable and reported. Backfill and continuous backends are measured separately (§9.5). Avoid 30-day scans without explicit approval. |
| Status | **Complete in the user-approved scope.** Polling replaces unavailable WebSocket `newHeads`; continuous discovery runs with external adapters disabled. |

---

### Phase 4 — On-chain validation of all discovered pools, liquidity, and TVL

| Item | Detail |
|---|---|
| Files affected | `core/src/pool/discovery/{health,validation,metadata}.rs`; `core/src/pool/state/{factory,pool_types}.rs`; `core/src/cache/store/{mod,pools}.rs`; protocol math/selector modules as needed. |
| Design | Independent, evidence-backed status predicates; protocol-aware liquidity/TVL; route-specific quote probes; scoped capabilities; current `pool_status.status_revision`. Every discovered pool is validated against on-chain contracts and protocol-specific identity rules; externally reported pools stay provisional until validated. |
| Tasks | 1) Validate every discovered pool against on-chain contracts and protocol identity rules, including bootstrap candidates from external sources. 2) Implement protocol-correct state/liquidity probes for V2, V3/V4, Curve, Balancer, LB, Infinity, Pendle; Metric/Fluid remain unsupported until verified. 3) Fix Balancer `pool_id` hydration and V4 manager+PoolId state reads. 4) Separate third-party reported TVL from on-chain calculated TVL with token price provenance/freshness. 5) Add recent-activity evidence. 6) Implement `pool_quote_probe` and quote freshness rules. 7) Compute Quoteable and Simulation-ready views; do not require execution support for either. 8) Increment status revision and suspend stale admissions atomically. 9) Keep zero-liquidity/unknown-TVL entities in Master. |
| Tests | Per-family state/liquidity fixtures; zero-liquidity retention; TVL source/timestamp/price freshness; Balancer/V4 singleton hydration; multiple quote directions/amounts/blocks; stale/orphaned probe invalidation; status-revision admission invalidation; capability dependency tests. |
| Expected output | Every status/TVL/quote claim has anchored evidence; Quoteable and Simulation-ready scopes are measurable independently of execution. |
| Acceptance criteria | No generic non-zero-reserve test; no ambiguous external TVL match; no reported TVL without provenance; no global quoteability claim across unsupported routes; no externally sourced pool is treated as verified without on-chain evidence. |
| Performance / RPC cost | Batch `eth_call` through Multicall3 where possible; bound concurrency; reuse canonical state observations; quote cadence/freshness are configurable. |
| Status | **Core implemented; hardening landed, verified references outstanding.** Validation, scoped quote probes, freshness/reorg invalidation, replay capability, reported-vs-on-chain TVL provenance and Master retention are wired into discovery. Hardening on top of `a822ce8`: Balancer reads now use the real Vault ABI (`getPool(bytes32)` address binding + standard-ABI `getPoolTokens` decode) and fail closed on any malformed response (validation, discovery PoolId resolver, state init and health probe); remote-only bootstrap candidates are validated against the canonical head automatically; on-chain TVL enforces a configurable token-price max age (`tvl_price_max_age_secs`, default 3600); recent-activity evidence (`last_activity_block`, `recent_activity`) is recorded from scanned swap/activity logs; quote probes cover configurable multiple amounts (`quote_probe_amounts`) with multi-amount/multi-block acceptance tests. Remaining-family fixtures landed in `9cb8698` for V4/Pancake Infinity manager reads and Curve/LB/Pendle malformed responses, and `quote_math`/`swap_replay` now start `Unknown` and are upgraded only by per-pool quote/replay success rather than a family whitelist. The remaining gap is verified official-reference evidence, not validation plumbing. |

---

### Phase 5 — Live and PoolManager integration with continuous on-chain updates

| Item | Detail |
|---|---|
| Files affected | `core/src/pipeline/runner.rs`; `core/src/pool/state/{manager,factory,pool_types,apply}.rs`; `core/src/jobs/{index,live,run}.rs`; `cli/src/commands/live.rs`; `core/src/mev/detectors/{two_hop,multi_hop}.rs`; `core/src/types/opportunity.rs`. |
| Design | One inventory writer and a read-only Live reader. Live refreshes from `registry_revision`, initializes canonical `PoolKey` records incrementally, and consumes Execution-ready scopes only for order building. Continuous on-chain findings flow into this existing refresh architecture as soon as their block is processed; no external indexer is involved. |
| Tasks | 1) Replace address-only manager/pair/opportunity keys with canonical pool references while preserving legacy address serialization. 2) Route V4/Balancer/Infinity singleton-emitted logs by full PoolId. 3) Implement scoped capability and admission evaluation with explicit deferral reasons. 4) Add Live registry polling on `live_poll_ms` and canonical-head triggers. 5) Stage RPC initialization outside the manager lock; apply atomic manager generations and graph rebuilds. 6) Deduplicate initialized pools by canonical key/state revision. 7) Suspend drained/invalid/orphaned scopes and automatically re-admit after fresh verification. 8) Remove the non-empty-cache bootstrap guard; discovery cadence is configurable. 9) Separate two-hop pool limits from multi-hop graph/cycle budgets and report all pruning. 10) Enforce configurable RPC, memory, graph, and refresh budgets without silent truncation. 11) Wire the local block/receipt stream to the inventory writer so newly created pools are committed as soon as the relevant block is processed; Live observes them through `registry_revision` with no external-source wait. |
| Tests | Live refresh with a non-empty stale cache; incremental add/update/remove; restart/cursor-gap recovery; singleton replay; scoped admission changes; quote/status/reorg invalidation; manager generation/cache invalidation; budget/deferral reporting; large-universe pair graph tests. |
| Expected output | Newly verified pools enter a running Live process without restart; unsupported pools remain in Master but never execute; every deferred scope has a reason. |
| Acceptance criteria | Quoteable/Simulation-ready/Execution-ready counts are reported separately; no unsupported pool reaches the executor; Live performs no authoritative SQLite writes; refresh survives partial failures; a new on-chain pool is reflected in a running Live process without waiting for any external indexer. |
| Performance / RPC cost | State initialization is bounded by admitted scopes and configurable concurrency. Reuse canonical state observations and avoid reinitializing unchanged pools. |
| Status | **Core implemented and hardened; remaining work is operational evidence.** Read-only inventory, canonical dedup/pair references, singleton replay, execution-scoped admission, revision polling, staged manager swaps, continuous local discovery, multi-hop graph/cycle budgets, and pool/graph/RPC/time/structural-memory guards are implemented. The 20k-pool memory benchmark is recorded in `docs/benchmarks/manager-memory-2026-11-29.md` (debug build, allocator-tracked heap; no OS RSS) and `docs/benchmarks/manager-memory-release-2026-12-01.md` (release build with RSS/peak, still a synthetic universe). Hardening on top of `a822ce8`: explicit monotone manager generation with cache invalidation on every atomic apply; status-revision/probe-aware incremental refresh (unchanged pools carry over with zero RPC, changed/new pools reinitialize, removed pools drop, restart reinitializes conservatively); durable deferral reasons — writer-side `pool_budget`/`not_selected_by_policy` admission reasons and a Live-owned v17 `live_refresh_deferral` table for pool/memory/RPC/timeout budgets; drained/paused health verdicts flow into Stage 4 validation and recompute readiness while retaining Master evidence (`314f697`). Final Phase 5 hardening: Live links each new tip to the block it claims to extend — a same-height hash change, a parent hash that is not the head already processed, a backwards tip, or (when a poll skipped heights) a re-verified previous head that is no longer canonical all classify as a reorg — and rewinds replay to the highest trusted block rather than a single block, forces discovery to rescan from there, and applies the next registry generation with every applied fingerprint dropped, while ordinary new heads keep revision polling instead of forcing a refresh; `max_pending_inits` and `max_rpc_calls_per_refresh` are enforced before RPC both at startup and per refresh, with durable deferrals labelled by the cap that actually bound, and a changed scope the budget defers leaves that generation instead of staying initialized on its old state; per-token and global graph pruning is surfaced per generation in the Live progress log via `PairTruncation` (`pair_truncations`) instead of only a tracing warning; `--read-only-inventory` and `[live].in_process_discovery = false` skip both bootstrap and in-loop discovery so a separate process can own all inventory writes; singleton-aware canonical opportunity IDs use the full `PoolKey` legs when present and preserve legacy address IDs for ordinary pools, and the two-hop/multi-hop/backrun emission dedup uses the same rule. Decisions/documentation: backrun supersession still compares address tuples because it runs before manager-stamped keys, and JIT remains V3-only and therefore address-keyed. Acceptance tests cover unchanged-scope RPC-free refresh, incremental add/update/remove, restart recovery, generation invalidation, drained-verdict suspension/retention/revival, a 300-pool budgeted pair graph, explicit truncation records, pre-RPC pending-init deferral plus budget-eviction/retry coverage, canonical-head reorg classification and rewind targets (same-height, backwards tip, parent-linkage and skipped-block ancestor checks) and singleton canonical IDs. |

---

### Phase 6 — Bootstrap coverage, continuous-discovery benchmark, and regression testing

| Item | Detail |
|---|---|
| Files affected | `core/examples/pool_discovery_bench.rs`, `core/examples/discovery_backend_bench.rs`, `core/examples/opportunity_recall_bench.rs`, `core/examples/pool_reference_bench.rs`, `core/examples/pool_snapshot_export.rs`, `core/examples/continuous_discovery_bench.rs`, `core/examples/manager_memory_bench.rs`, `core/examples/curve_ng_enumeration_bench.rs`, new `docs/benchmarks/pool-coverage-*.md`, new `docs/benchmarks/opportunity-recall-*.md`, new `docs/benchmarks/discovery-backends-*.md`. |
| Design | Benchmark A (pool universe/readiness coverage), Benchmark B (opportunity recall/quality), and Benchmark C (discovery backend cost/latency/completeness from §9.5), using identical frozen snapshots and independent Ground Truth. Bootstrap coverage and continuous discovery latency/completeness are reported separately. |
| Tasks | 1) Ingest Tier A/B/C/D reference inventories and diff by canonical identity. 2) Compute pool, TVL-weighted, Quoteable, Simulation-ready, and Execution-ready coverage. 3) Compute incremental yield and source overlap. 4) Add independent reference path enumeration/simulation for opportunity recall. 5) Record quote/simulation success, profitable rate, net PnL, false positives, RPC calls/bytes/retries, runtime, and memory. 6) Benchmark bootstrap coverage (external + registries + on-chain enumeration) and continuous on-chain discovery (block-to-Master latency, completeness, missed events, downtime/reorg recovery), comparing backfill vs continuous backends. 7) Add regressions for CLI→SQLite→Live, migration/rollback, scanner/Live reorg, failed-getLogs coverage, singleton identity, compatibility APIs, Master retention versus readiness removal, and continuous discovery with external sources disabled. |
| Tests | Full discovery/job/state test suite; frozen AVAX regression; before/after JSON artifacts; reference completeness and metric-denominator tests; backend equivalence, missed-event, and downtime/reorg recovery tests. |
| Expected output | Before/after tables for all three benchmarks, with reference tier and provider-limit caveats, plus separate backfill/continuous backend recommendations. |
| Acceptance criteria | Coverage meets each obtainable reference scope or explains the gap; opportunity recall is non-decreasing within the declared Ground Truth; false positives and resource regressions are explained; continuous discovery completeness and latency are measured with external sources disabled. |
| Performance / RPC cost | Document exact budgets. Default W1 is 1,000 blocks; no 30-day receipt scan without explicit approval. |
| Status | **Harnesses complete; evidence partial.** Canonical coverage, independent V2/V3 opportunity recall and backend benchmark examples exist with unit tests. Collected artifacts: Stage 1 AVAX pilot; 14 verified Curve Tier B registry references (81 pools; BSC/Base empty, Optimism crypto empty) from `bench/reference/source-matrix-2026-11-29.json`, re-probed unchanged on 2026-12-03; 48 verified PancakeSwap explorer references across 8 chains × 6 protocols (553 canonical pools on 2026-12-01; 559 first-page rows on 2026-12-03, Infinity singletons by full PoolId) from `bench/reference/source-matrix-2026-12-01.json`/`source-matrix-2026-12-03.json` and `docs/benchmarks/pool-source-verification-2026-12-01.md`/`pool-source-verification-2026-12-03.md` — Uniswap/Balancer/LFJ/QuickSwap remain key-gated or unreachable from this egress, Aerodrome/Velodrome have no hosted API (on-chain sugar evidence collected 2026-12-03: `docs/benchmarks/sugar-onchain-evidence-2026-12-03.md`); the V2 `PoolCreated` decoder and family-aware `allPoolsLength`/`allPools` enumeration landed in `14b0f82`, and the 2026-12-04 bounded Base run matched 5/5 pools by address and block (`docs/benchmarks/pool-coverage-aerodrome-base-creation-window-2026-12-04.md`); Curve NG `pool_count()`/`pool_list(uint256)` enumeration is implemented with an example harness and fetch script (`625acf5`) and has a Tier A 55/55 registry-snapshot reference/report (`bench/reference/curve-avalanche-ng-factory-2026-12-02.json`, `docs/benchmarks/pool-coverage-curve-ng-2026-12-02.md`); a 20k synthetic-pool memory run pair (debug `bench/acquisition/manager-memory-2026-11-29.json`; release-with-RSS `bench/acquisition/manager-memory-release-2026-12-01.json` and a written report `docs/benchmarks/manager-memory-release-2026-12-01.md`, though still a synthetic universe); a real Tier D/W1 opportunity-recall artifact (`bench/acquisition/opportunity-recall-avalanche-w1-2026-12-02.json`) and report (`docs/benchmarks/opportunity-recall-avalanche-w1-2026-12-02.md`) with 1/4 candidate recall (25%) at block `101880762` plus the earlier synthetic smoke artifact; a populated W1 PublicNode inventory (`bench/acquisition/w1-publicnode.sqlite`: 75 canonical Avalanche pools from a complete 1,000-block receipts window); and a creation-windows inventory (`bench/acquisition/creation-windows-publicnode.sqlite`, gitignored: 128 canonical pools across 3 exhaustive receipts windows). Real reports: `docs/benchmarks/pool-coverage-avalanche-w1-2026-12-02.md` (0/7 Curve recall, explicitly scope-limited because W1 is a recent activity window), `docs/benchmarks/pool-coverage-avalanche-creation-windows-2026-12-02.md` (6/6 recall on independently enumerated LFJ/Sushi/Pangolin creation windows; window-scoped, not full-universe), `docs/benchmarks/missed-events-avalanche-creation-windows-2026-12-03.md` (6/6 events matched by address and `created_block` against independently derived `PairCreated` logs; window-scoped), `docs/benchmarks/pool-coverage-avalanche-creation-windows-expanded-2026-12-03.md` (21/21 additional events across four windows; 27/27 total; still V2-only and window-scoped), and `docs/benchmarks/discovery-backends-avalanche-2026-12-02.md` (PublicNode backend comparison, no independent ground truth). The BSC remote bootstrap (`bench/acquisition/bsc-bootstrap-2026-12-01.sqlite`) is provider-limited (6 pools) and is not a usable coverage input. Missing: full-universe Tier A inventories at frozen snapshots; a Tier A/B Benchmark B report over an independent Tier A/B inventory (the existing `docs/benchmarks/opportunity-recall-avalanche-w1-2026-12-02.md` is explicitly Tier D/W1-scope); a full-universe Benchmark A inventory; an exhaustive Aerodrome/Velodrome enumeration snapshot (scanner ingestion is implemented in `14b0f82`: family-aware `allPoolsLength`/`allPools` plus the V2 `PoolCreated` decoder, with 5/5 bounded Base recall on 2026-12-04; the ~30k-pool exhaustive snapshot and Optimism/Velodrome live recall remain open); full-universe missed-event measurements from an independent source (a window-scoped 2026-12-03 creation-event measurement now exists: `docs/benchmarks/missed-events-avalanche-creation-windows-2026-12-03.md`; continuous-discovery latency is measured in `docs/benchmarks/continuous-discovery-avalanche-2026-12-02.md`); a production-scale memory report on a real venue mix (a 2026-12-03 20k real-venue-mix run exists: `docs/benchmarks/manager-memory-real-mix-2026-12-03.md`; a full-inventory non-replicated run is still open); and the 30-day run (one zero-byte aborted attempt at `bench/stage1-30d/stage1-receipts_publicnode-30d.json`). |

---

## 11. Documentation and test corrections to fold into the plan

### 11.1 Documentation mismatches

| Claim | Actual |
|---|---|
| `docs/CLI.md:305` and `settings.rs:101` list only `hybrid \| remote \| onchain` | Job accepts `receipts` too (`jobs/discover.rs:316-320`). |
| `docs/CLI.md:92-95,322`: no-range resumes from newest cached `creation_block` | With `lookback_days`, watermark gap logic is used; remote/hybrid can skip on-chain scan (`jobs/discover.rs:390-427`). |
| `README.md:135-137`, `docs/CLI.md:287-291` describe hybrid ranking generally | Ranking applies only when `should_fetch_remote` (`discover.rs:333,583-596`); pure onchain/receipts are unranked/uncapped. |
| `docs/CLI.md:329`: “never clobber richer rows” | `merge_from` fills only `None`, but current non-`None` values win and `INSERT OR REPLACE` is used (`discover.rs:197-202`; `pools.rs:22-49`); the test covers only sparse case (`discover.rs:876-901`). |
| `POOL_DISCOVERY_RECEIPTS.md:3` and `core/examples/pool_discovery_bench.rs:1-2` reference `docs/pool-discovery-benchmark-plan.md` | File was deleted in `a18f3e5` along with `docs/ARCHITECTURE.md`. |
| Bench header says “combined summary” (`bench.rs:5-6`) | Only per-invocation JSON written (`bench.rs:479-490`). |
| `pipeline/runner.rs:940-951`: `init_pools` verifies via `eth_getCode` | `init_pools` does not call `filter_existing_pools` (`runner.rs:952-1013`; `factory.rs:772-779`). |
| `pipeline/runner.rs:1039`: multi-hop BFS depth 4 | Production uses Bellman-Ford negative cycles; BFS compatibility-only (`multi_hop.rs:163-167`). |
| `pool/state/pool_types.rs:76-79`: `PoolInfo` from `eth_getLogs` only | Also remote, receipts, hybrid merge, cache-first merge. |
| `pool/state/pool_types.rs:455`: “DODO pools” above `TraderJoeLB` | Copy/paste error; variant is Trader Joe LB. |
| `cache/store/mod.rs` migration comments imply 13 logical versions | SQL strings are enumerated individually and `schema_version` is never seeded; structural preflight is required. |
| `cli/examples/cacheq.rs` reads `pool_info` directly | v14 must read `pool_info_legacy_complete` or Master views; `pool_info` may contain NULLs. |
| `pool/state/factory.rs:936-975` implies Balancer/V4 state init is generally available | Balancer loses `pool_id`; V4 reads a synthetic address. Effective capability remains false until fixed. |

### 11.2 Existing tests that pin current behaviour

- `jobs/discover.rs:781-955`: watermark gaps, cache-first persistence, **ranking drops unknown TVL** (must be updated in Phase 2).
- `discovery/mod.rs:2145-2492`: V4/Infinity decoding, LFJ selectors, Pendle override, `merge_from` conflicts, receipt decoder coverage.
- `remote/mod.rs:545-676`: merge dedup, curated slugs, DefiLlama rejection, strict inference.
- `remote/geckoterminal.rs:440-763`: parse, min-TVL, network slug, token order, sort param, TVL sort, unknown-TVL retention, dex classification.
- `remote/dexscreener.rs:250-342`: hub profile, filter/canonicalize, label precedence, Infinity mapping, wiremock fetch.
- `core/tests/receipts_batch.rs:65-167`: batched receipts, provider pinning, `failed_windows`.
- `core/src/cache/store/pools.rs:274-332`: positional pool round-trip and sparse merge expectations.
- `core/tests/e2e.rs`: `put_discovered_pool`/`list_discovered_pools` persistence and per-chain DB isolation.
- `core/tests/live_tag_parity.rs:134-197`: `VACUUM INTO` snapshot and registry seeding through compatibility APIs.
- `cli/examples/cacheq.rs`: direct SQL counts over `pool_info`.

### 11.3 Test gaps to close in Phases 2–6

- No v13-copy migration/rollback suite covering structural variants, data preservation, crash recovery, and archive integrity.
- No compatibility-view/API suite proving old address-based readers still work without writing `pool_info`.
- No end-to-end CLI `discover` → SQLite → readiness views → Live `PoolManager` test.
- No scanner/Live reorg integration test with network/local transaction separation.
- No test that a failed `getLogs` window leaves per-source coverage unchanged.
- No identity-keyed V4/Balancer/Infinity survival test through dedup, persistence, replay, and Live init.
- No test distinguishing Master retention from Quoteable, Simulation-ready, and Execution-ready removal.
- No scoped admission/rank/status-revision/quote-probe invalidation suite.
- No resource-budget/deferral observability test.

---

## 12. Definition of success

The final system provides the broadest practically obtainable inventory of unique, verified, active, TVL-bearing pools across all supported chains and DEXes:

- matches or exceeds the eligible pools exposed by DEX-native reference sources (or explicitly documents provider-imposed limits);
- expands beyond them through independent sources;
- discovers and maintains new pools from local-node on-chain events without depending on any external indexer; external sources remain bounded to bootstrap, enrichment, and unknown-protocol discovery;
- selects backfill and continuous discovery backends from measured Benchmark C results, with runtime RPC capability detection and no `eth_getLogs` removal before measurement;
- preserves canonical identity, multiple source observations, TVL source/timestamp and explicit provenance;
- never deletes a discovered pool from the Master Inventory because TVL is unknown or execution is unsupported;
- migrates existing v13 databases without data loss and keeps legacy readers working through explicit compatibility APIs;
- reports Quoteable, Simulation-ready, and Execution-ready scopes separately and aligns each with actual evidence/capabilities;
- refreshes a running Live process incrementally without treating a non-empty cache as complete;
- makes admission, retention, cadence, freshness, and resource budgets configurable and observable;
- demonstrably increases genuine arbitrage opportunity recall in Benchmark B, not just theoretical pair counts.

### 12.1 Approval gates versus configurable defaults

**Structural decisions requiring explicit approval:**

1. Approve read-only `pool_info` plus `pool_info_legacy_complete` as the compatibility contract, with all writers migrated in the same change.
2. Approve one authoritative inventory writer and a read-only Live process; concurrent dashboard enrichment must serialize through the same writer policy.
3. Confirm Balancer V3 remains out of scope until separately designed and tested.
4. Approve the default Ground Truth matrix and any provider/API-key access needed for Tier B references.
5. Approve the on-chain-first boundary: external sources are bootstrap/enrichment only, and continuous discovery must work with all external adapters disabled; backfill and continuous backends remain independently selectable.

**Safe defaults that do not block implementation:**

- Metric/Fluid remain provisional address identities with native IDs retained until Phase 1 proves singleton semantics.
- Admission weights/thresholds, discovery cadence, quote freshness, retention, page budgets, RPC limits, graph limits, and memory budgets are configurable and tunable after measurement.
- Infinity uses the typed singleton structure now; exact pool-type tags are filled after Phase 1 verification.
- Historical backfill starts from the configured lookback; the legacy watermark is never treated as proof of completeness.
- Acquisition backend choice per workload is configurable after Benchmark C; no backend is mandated by this plan, and `eth_getLogs` is retained until alternatives are measured.

**Recommendation:** the plan is ready for Phase 1 prototypes/benchmarks and Phase 2 implementation once the five structural choices above are approved. Tunable policy values should not delay the schema/identity/migration work.

---

## 13. Approval log

| Date | Event |
|---|---|
| 2026-11-27 | Audit and plan delivered in chat; no files changed. |
| 2026-11-27 | Addendum delivered after jobs/integration audit; no files changed. |
| 2026-11-27 | This document created at user request. **Implementation of Phase 2+ still awaits approval.** |
| 2026-11-27 | Final SQL/architecture consistency review incorporated: complete DDL validated on bundled SQLite 3.45.0; compatibility, migration, scoped readiness, runtime, Ground Truth, and configuration corrections folded into the existing phases. Documentation only; no application/schema/database changes or commits. |
| 2026-11-28 | On-chain-first / external-assisted discovery addendum incorporated: bootstrap vs continuous split (§0.6), acquisition methods A–E (§0.7), backend separation (§7.0), Benchmark C (§9.5), and revised Phase 1–6 plan. Documentation only; no application/schema/dependency/database changes or commits. |

| 2026-11-28 | Stage 1 acquisition benchmark executed (1,000 and 10,000 blocks); PublicNode batched `eth_getBlockReceipts` selected. Report: `docs/benchmarks/avalanche-backfill-pilot.md`. The 30-day run was not executed. |
| 2026-11-28 | User selected "only Stage 2". The five Stage 2 decisions in `docs/POOL_DISCOVERY_STAGE2_DESIGN.md` §10 were approved, including the §7 correctness fixes. |
| 2026-11-28 | Stage 2 implemented: canonical `PoolKey`, v14 Master Inventory, atomic v13 import with read-only legacy views, observation/window/reorg APIs, source-aware adapters, revision bumps on reorg and status upgrades, and targeted decoder/retention/cap fixes. Acceptance suite: `core/tests/stage2_inventory.rs` (20 tests after the two hardening commits). Committed in `be68623`, `839b273`, `87322fc` and pushed to `origin/main`. |
| 2026-11-29 | User approved "sync docs + Stage 3". Stale status/baseline lines in this plan, `docs/POOL_DISCOVERY_STAGE2_DESIGN.md` and the Stage 1 report were corrected; Stage 3 implementation started. |
| 2026-11-29 | Stage 3 core slice implemented: additive v15 `discovery_source`, `source_run`, `scan_attempt`, `scan_segment` and `scan_cursor` tables; contiguous-complete cursor advancement with no rewind; runtime receipt backend detection with batched transaction-receipt fallback and explicit failure when no local backend exists; conservative bloom prefilter; factory-enumeration support matrix; `DiscoveryAdapter` trait plus a `RemoteAdapterRegistry` that selects `none()` for pure on-chain mode and preserves successful sibling results; GT raw-page continuation and per-DEX failure isolation. Acceptance suites: `core/tests/stage3_scan_windows.rs` (7) and the focused discovery/receipt suites; full `cargo test --workspace` passes. Pushed as `40f1bb7` (docs sync) and `32cece3` (Stage 3 core). |
| 2026-11-29 | The remaining Phase 3 items chosen by the user were implemented: config-only official/subgraph REST/GraphQL adapter (`RemoteSourceConfig`; no hardcoded endpoint or query), DexScreener per-token pair enrichment, DefiLlama market-only enrichment (never identity), local head-polling continuous discovery (WebSocket unavailable in this `transport-http` workspace), production bounded factory enumeration with conservative coverage, and separate time-range/cursor/page runtime paths with CLI flags. Cursor tokens persist only when a contiguous exhaustive window actually advances the cursor; configured/market sources never add or re-key pools; continuous local discovery runs with every external adapter disabled. Acceptance suites: `core/tests/stage3_scan_windows.rs` (9), focused factory/remote/job wiremock tests, CLI help gate, and full `cargo test --workspace` (all passing). Stage 4 and the 30-day backfill remain unchanged. |
| 2026-11-29 | User requested completion of the remaining plan. Stage 4 runtime was connected end-to-end (validation → state → scoped quote probes → freshness/reorg → readiness/admission), including replay capability, reported/on-chain TVL provenance and singleton state fixes. Phase 5 core added canonical manager dedup, full-PoolId singleton replay routing, read-only inventory connections, execution-scoped admission, registry-revision polling, staged manager generations, continuous local discovery inside Live and pool/graph/RPC/time budgets. Phase 6 added `pool_reference_bench`, `opportunity_recall_bench` and `discovery_backend_bench` plus source/backend documentation. Migration and acceptance regressions were fixed; `cargo test -j 2 --workspace` and all three new example suites pass. Real reference/benchmark artifacts, large-universe memory evidence and the 30-day run remain deferred operational work. Committed as `a822ce8`. |
| 2026-11-30 | Status re-audit against `a822ce8`: header/baseline synced (Stage 4/5/6 work is committed, not uncommitted); Phase 4 and Phase 5 statuses softened from "Complete" to "core implemented, hardening/evidence outstanding" with explicit open-item lists; Phase 6 status updated to reflect collected vs missing artifacts; §0.2 scoped to the original audit. User approved work steps 1–4 (doc sync, Phase 4 hardening, Phase 5 generation/refresh/deferral work, Live acceptance tests) with per-stage commits; reference verification, Benchmarks A/B/C and the 30-day backfill remain deferred. |
| 2026-11-30 | Phase 4 hardening implemented: Balancer validation/resolver/state-init/health decode corrected to the documented Vault ABI (`getPool(bytes32)`, `getPoolId()`, standard-ABI `getPoolTokens`) and made fail-closed; remote-only runs now validate bootstrap candidates against the canonical head; `tvl_price_max_age_secs` price-freshness rule; `last_activity_block`/`recent_activity` evidence from scanned activity logs; multi-amount quote probes (`quote_probe_amounts`). New tests: Balancer wiremock RPC fixtures (binding, malformed balances, address mismatch), resolver fixture, external-candidate validation, multi-amount/multi-block probe acceptance, price-freshness units. `cargo test -p mev-scout-core --lib --tests` (754 unit + integration suites) and CLI tests pass; examples compile-check. |
| 2026-11-30 | Phase 5 hardening implemented: monotone `PoolManager` generation stamped once per atomic `replace_pool_manager` apply (pair-graph/dirty caches invalidated); `stage_incremental_refresh` partitions scopes by `(status_revision, probe_id)` and carries unchanged pools over without RPC; durable deferral reasons on both sides — `admit_execution_scopes` persists `pool_budget` deferred admissions and `not_selected_by_policy` suspension reasons, and additive v17 `live_refresh_deferral` records Live pool/memory/RPC/timeout deferrals through the writable session handle (inventory stays read-only). Acceptance tests: RPC-free unchanged refresh, incremental add/update/remove, restart reinitialization, generation invalidation, 300-pool budgeted pair graph, v17 migration/deferral round-trip, admission-reason persistence. `cargo test -p mev-scout-core --lib --tests` (759 unit + integration suites) and CLI tests pass; examples compile-check. User confirmed ordering: finish incomplete hardening items before the 30-day backfill. |

| 2026-12-01 | Status synced to `314f697`/`7f69779`: header/baseline/test counts updated; drained-verdict readiness suspension moved from the Phase 5 open list to landed hardening; Phase 6 artifact wording corrected to the single zero-byte 30-day attempt actually checked in. |
| 2026-12-01 | Phase 4/5 hardening completed. Phase 4 (`9cb8698`): remaining-family validation fixtures for V4/Pancake Infinity manager reads and Curve/LB/Pendle malformed responses; `quote_math`/`swap_replay` capabilities now start `Unknown` and are upgraded per pool by real quote/replay success instead of a family whitelist. Phase 5: Live links each tip to its parent, classifies same-height hash changes, backwards tips, parent mismatches and (for skipped heights) a non-canonical previous head as reorgs, and rewinds replay to the highest trusted block, forces discovery and drops applied fingerprints only on a reorg while ordinary heads stay revision-polled; `max_pending_inits` and `max_rpc_calls_per_refresh` are enforced before RPC at startup and per refresh with deferrals labelled by the binding cap, and a deferred changed scope leaves that generation; per-token/global graph pruning is surfaced in the Live progress log via `PairTruncation`; `--read-only-inventory` and `[live].in_process_discovery = false` provide strict writer/reader separation; singleton-aware canonical IDs and emission dedup use full `PoolKey` legs while ordinary pools keep legacy address IDs, with backrun supersession (pre-stamping) and V3-only JIT documented as address-keyed. `cargo test -j 2 --workspace` passes with 768 unit tests plus the integration suites (20 Stage 2, 9 Stage 3, 17 Stage 4); `cargo check --workspace` is clean. |

| 2026-12-01 | Tier A/B reference matrix populated for PancakeSwap (`9639631`): the keyless official explorer API `explorer.pancakeswap.com/api/cached/pools/list` was verified live across 8 chains × 6 protocols (48 endpoints, 553 canonical pools; Infinity CL/Bin normalized to full-`PoolId` singleton keys), recorded in `bench/reference/pancakeswap-*-2026-12-01.json` + `source-matrix-2026-12-01.json` with the method and zero-row caveats in `docs/benchmarks/pool-source-verification-2026-12-01.md`. Remaining providers re-probed with sharper statuses: Uniswap (interface gateway still auth-token gated), Balancer (official keyless GraphQL unreachable from this egress), LFJ (endpoint reachable, `x-lfj-api-key` required; documented on-chain POE Factory registry alternative), Aerodrome/Velodrome (no hosted API — official on-chain sugar contracts are the evidence path), QuickSwap (Graph gateway key required). |

| 2026-12-02 | W1 Master Inventory populated (75 canonical Avalanche pools) and first real Benchmark A/C runs recorded. Benchmark A is 0/7 Curve recall because W1 is a 1,000-block activity window, not a full universe; Benchmark C shows PublicNode block receipts at 145.5 blocks/s and `getLogs` at 106.8 blocks/s on 1,000 blocks, with no independent ground truth. Reports: `docs/benchmarks/pool-coverage-avalanche-w1-2026-12-02.md`, `docs/benchmarks/discovery-backends-avalanche-2026-12-02.md`. The BSC remote bootstrap stayed provider-limited (6 pools). |
| 2026-12-02 | Window-scoped Benchmark A added: independent `allPairs` factories + creation-log confirmation for LFJ V1 (`101344655..101344755`), SushiSwap (`97468113..97468936`) and Pangolin V2 (`99983326..99983426`); 3 complete/exhaustive receipts windows, 128 canonical inventory pools, **6/6 reference pools matched, recall 1.0**. Reference/TOML/coverage artifacts committed; SQLite is gitignored. Report: `docs/benchmarks/pool-coverage-avalanche-creation-windows-2026-12-02.md`. Still window-scoped, not a full-universe claim. |
| 2026-12-02 | Curve NG registry-list enumeration landed (`625acf5`): production `pool_count()` + `pool_list(uint256)` for `RegistryList`, `curve_ng` marked exhaustive at the snapshot block, plus `core/examples/curve_ng_enumeration_bench.rs`, `bench/reference/fetch_curve_ng_2026_12_02.py` and `bench/acquisition/curve-ng-enumeration-publicnode.toml`. No Curve NG reference artifact/coverage report was generated in that commit. |
| 2026-12-02 | Plan sync: remaining-work checklist corrected to show Curve NG code landed but its reference run/report pending, the 20k release memory artifact (with RSS) recorded but a written production-scale/real-venue-mix report still missing, and Phase 1/§14 open items reworded accordingly. Documentation only. |
| 2026-12-03 | Real Tier D/W1 Benchmark B artifact added (`2db9e5c`): exact-integer W1 snapshot (33 pools) and `opportunity_recall_bench --run-detector` result (1/4 matched, 25% candidate recall, 35 false positives, `execution_simulated: false`); report `docs/benchmarks/opportunity-recall-avalanche-w1-2026-12-02.md`. Not Tier A/B and not landed-opportunity recall. |
| 2026-12-03 | Keyless source re-probe: all 14 Curve endpoints and 48 PancakeSwap explorer endpoints re-verified; Curve total stayed 81, Pancake first-page rows went 553→559, and Curve NG stayed 55/55 at head `102074877` with the production harness reporting 55/55 exhaustive. Evidence: `bench/reference/source-matrix-2026-12-03.json`, `bench/reference/curve-avalanche-ng-reprobe-2026-12-03.json`, `docs/benchmarks/pool-source-verification-2026-12-03.md`. Key-gated/unreachable providers unchanged. |
| 2026-12-03 | Window-scoped missed-event measurement: re-derived the LFJ/Sushi/Pangolin windows from `PairCreated` logs (1+4+1 events), which reproduced the 2026-12-02 reference exactly (0 missing, 0 extra), then re-acquired the windows and matched all **6/6 events by address and `created_block`**. Evidence: `bench/reference/avalanche-creation-events-2026-12-03.json`, `bench/reference/avalanche-creation-windows-coverage-2026-12-03.json`, report `docs/benchmarks/missed-events-avalanche-creation-windows-2026-12-03.md`. Still window-scoped, not full-universe/continuous. |
| 2026-12-03 | Expanded creation-window coverage: added 4 LFJ/Pangolin windows (21 `PairCreated` events) selected from a 50k-block scan over blocks `90,000,000..102,083,000`. The scanner matched **21/21 by address and `created_block`**; combined with the base windows the sample is **27/27 across 7 windows**. Evidence: `bench/reference/avalanche-creation-windows-expanded-2026-12-03.json`, `bench/reference/avalanche-creation-events-expanded-2026-12-03.json`, `bench/reference/avalanche-creation-windows-expanded-coverage-2026-12-03.json`, report `docs/benchmarks/pool-coverage-avalanche-creation-windows-expanded-2026-12-03.md`. Still V2-only, window-scoped, and the windows were selected for event density rather than randomly. |
| 2026-12-03 | Real venue-mix manager-memory run: added `--from-snapshot` to `manager_memory_bench` and ran a release build over the committed W1 snapshot (33 real V2/V3 pools, 9 fee tiers, real tick maps) replicated 607× to 20,000 pools. With a 16 MiB guard the run deferred 10,582 and kept 9,418 pools (manager estimate 22.43→10.99 MiB). Evidence: `bench/acquisition/manager-memory-real-mix-2026-12-03.json`, report `docs/benchmarks/manager-memory-real-mix-2026-12-03.md`. Still replicated, not a full-universe inventory. |
| 2026-12-03 | On-chain Aerodrome/Velodrome sugar evidence collected: Base `sugar.count() = 41,958` exactly equals the FactoryRegistry factory sum (30,062 + 3,703 + 2,318 + 5,875); Optimism `sugar.count() = 1,565` vs a factory sum of 1,791 (delta -226, recorded with a launcher hypothesis, not reconciled). The probe found both scanner `solidly_factories` entries had **no code** and corrected them to `0x420DD381…` (Aerodrome) and `0xF1046053…` (Velodrome) in `core/data/chains.toml` and `ChainName::default_solidly_factories`. At the time of this probe, enumeration (`allPoolsLength`/`allPools`) and the creation-event ABI were still scanner follow-ups (superseded on 2026-12-04 by `14b0f82` and the bounded Base run recorded below). Evidence: `bench/reference/sugar-onchain-evidence-2026-12-03.json`, `bench/reference/fetch_sugar_evidence_2026_12_03.mjs`, report `docs/benchmarks/sugar-onchain-evidence-2026-12-03.md`. |
| 2026-12-04 | Aerodrome Base bounded creation-window ingestion/recall: after `14b0f82` added the V2 `PoolCreated` decoder and family-aware `allPoolsLength`/`allPools` enumeration, a 50k-block Base scan (`63.0M..65.9M`, 12 events) selected the densest cluster and the production receipts pipeline ingested the `64,635,000..64,635,200` window. **5/5 reference pools matched by address and `created_block`**; the deployed four-topic event layout and monotonic `allPoolsLength` word were confirmed (final value 30,058 = on-chain `allPoolsLength()` at window end). A separate bounded enumeration run (`factory_enumeration_max_pairs = 25`) returned 25 `solidly` pools with `complete`/`bounded` coverage, proving the array selector live without claiming an exhaustive ~30k snapshot. Evidence: `bench/reference/aerodrome-base-creation-window-2026-12-04.json`, `bench/reference/aerodrome-base-creation-events-2026-12-04.json`, `bench/reference/aerodrome-base-creation-window-coverage-2026-12-04.json`, `bench/reference/aerodrome-base-enumeration-2026-12-04.json`, report `docs/benchmarks/pool-coverage-aerodrome-base-creation-window-2026-12-04.md`. Window-scoped, Base-only; Optimism/Velodrome live recall remains blocked by the provider's archive policy on 2026-12-04. |
| 2026-12-05 | Minimal evidence pass (fast path): Aerodrome Base solidly factory exhaustive snapshot at frozen head `66291621` matched **30065/30065** by on-chain `allPoolsLength`/index spot checks and `pool_reference_bench` (`pool_recall=1.0`, `additional=39`) (`bench/reference/aerodrome-base-solidly-enumeration-2026-12-05.json`, `...-coverage-...json`, `docs/benchmarks/pool-coverage-aerodrome-base-solidly-enumeration-2026-12-05.md`). Velodrome Optimism solidly factory exhaustive snapshot at frozen head `160426391` matched **1397/1397** (spot checks via `optimism.drpc.org`; PublicNode historical `eth_call` blocked by token/`-32602`) (`bench/reference/velodrome-optimism-solidly-enumeration-2026-12-05.json`, `...-coverage-...json`, `docs/benchmarks/pool-coverage-velodrome-optimism-solidly-enumeration-2026-12-05.md`). Real Avalanche V2/V3 snapshot export (`101880762`) yielded **90 exported / 108 requested / 18 skipped** (`bench/reference/avalanche-creation-windows-snapshot-2026-12-05.json`); memory runs recorded for 90-pool non-replicated and 20k replicated stress (`docs/benchmarks/manager-memory-creation-windows-real-mix-2026-12-05.md`), plus a non-replicated 33-pool W1 run (`docs/benchmarks/manager-memory-w1-nonreplicated-2026-12-05.md`) — still not full-inventory production-scale proof. Built local Tier A frozen-ref index (`bench/reference/tier-a-reference-manifest-2026-12-05.json`, `docs/benchmarks/tier-a-reference-inventory-2026-12-05.md`). UI pages checked for key-gated providers: Uniswap explore links expose pool IDs (sampleable) but are ranked/non-exhaustive; QuickSwap shows visible pools but no obvious pool-list JSON/IDs in sampled DOM capture (`docs/benchmarks/ui-pool-page-samples-2026-12-05.md`) — UI samples are sanity-check only, not Tier A/B/full-universe refs. Opportunity-recall rerun on the 90-pool creation-windows snapshot was recorded but is **Tier D scope only** (`0/13` matched, `execution_simulated=false`; `docs/benchmarks/opportunity-recall-creation-windows-2026-12-05.md`). Key-gated official API refs, full-universe Tier A inventory, Tier A/B Benchmark B, full-universe/continuous missed-event completeness, and 30-day backfill remain open. |

**Next action (updated 2026-12-05, minimal/pragmatic):** keep claims scoped to recorded evidence. (1) Use the local Tier A frozen-ref index (`bench/reference/tier-a-reference-manifest-2026-12-05.json`, `docs/benchmarks/tier-a-reference-inventory-2026-12-05.md`) as the current Tier A baseline; do **not** call it full-universe. (2) For key-gated providers (Uniswap/Balancer/LFJ/QuickSwap), prefer a **Goldsky subgraph** (or other operator-configured endpoint) via `[discover].remote_sources` / `RemoteSourceConfig` for fast bootstrap/sanity checks when API keys/egress are unavailable; label outputs as **non-exhaustive subgraph snapshots** (not Tier A/full-universe) and cross-check against on-chain evidence when possible. UI-derived samples are fallback-only sanity checks (URL/date/method/caveat). Tier A/B official refs still need credentials/authorized access or canonical on-chain enumeration. (3) Only if needed for confidence, run one more small real (non-replicated) V2/V3 snapshot memory check using existing exportable inventory; treat replicated 20k runs as stress evidence, not full-inventory proof. (4) Run Benchmark B only on explicitly-labeled Tier A/B-scope inputs when available (current result remains Tier D/W1-scope). (5) Defer full-universe frozen inventories, continuous/full-universe missed-event completeness, and the 30-day Avalanche backfill unless separately prioritized/approved. Status summary: `docs/benchmarks/status-2026-12-05.md`.

---

## 14. Code-audit follow-up (2026-12-01, operational update 2026-12-02)

This section records a **code-level** re-audit of the working tree rather than a restatement of the phase prose. It supersedes overly optimistic wording in the header/phase status rows where they conflict. The first audit estimated **~75% (±5)** to Definition of Success (core implementation ~85–90%, collected evidence ~35–45%). The follow-up code pass below closes the P0/P1 code items, so the honest post-pass estimate is **~80% (±5)** — core implementation ~90–95%, benchmark/evidence ~45–50%. The 2026-12-02 operational runs (CA-6/CA-8) now exist, and the follow-up evidence pass adds a Curve NG Tier A 55/55 reference/report, a written 20k release memory report, and continuous-discovery latency measurements. The coverage results remain scope-limited, Benchmark B now has a real Tier D/W1-scope run but no Tier A/B result, the memory run is synthetic, and missed-event completeness is measured only on window-scoped clusters (6/6 and 21/21 Avalanche events on 2026-12-03, plus 5/5 Aerodrome/Base pools on 2026-12-04), so the overall evidence estimate stays **~50–55%** (the newer runs add real but narrow evidence) and the overall estimate stays **~81–82% (±5)**.

Verification performed for this pass (code commit `9671503`): `cargo check -p mev-scout-core --lib`, `cargo check -p mev-scout-cli`, core unit tests (771 passed, 2 ignored), `stage2_inventory` (20), `stage3_scan_windows` (9), `stage4_validation` (17), `stage5_live_acceptance` (3), and `cargo test --workspace` (all 38 test targets reported `test result: ok`). Tree at `625acf5` (2026-12-02): `cargo test --workspace` passes all 38 targets with 776 unit tests (774 passed, 2 ignored) and integration suites (21 Stage 2, 9 Stage 3, 17 Stage 4, 3 Stage 5); the run exited 0. The +3 passed-unit/+1-Stage-2 delta since `9671503` comes from `9fd5c9a`, `37bd43e` and the `625acf5` registry-enumeration tests. Re-run on the 2026-12-03 tree after `5868372` plus the `serde_json` `arbitrary_precision` fix, the regenerated W1 snapshot and the Benchmark B artifact: the same `cargo test --workspace` counts passed (38 targets, 776 unit tests: 774 passed, 2 ignored; 21 Stage 2, 9 Stage 3, 17 Stage 4, 3 Stage 5), exit 0. Re-run on the current tree at `daae748` (2026-12-04, after the Aerodrome/Velodrome ingestion and bounded Base recall): all 38 targets green (776 core unit tests passed, 2 ignored; 21 Stage 2, 9 Stage 3, 17 Stage 4, 3 Stage 5), exit 0. `cargo clippy -D warnings --all-targets` still reports pre-existing diagnostics in untouched code (for example `too_many_arguments`, test-only `field_reassign_with_default`); the new code introduces no clippy diagnostic after the `is_none_or` fix in `live.rs`.

### 14.1 Tracker

| ID | Item | Evidence in code (post-pass) | Status | Owner note / resume pointer |
|---|---|---|---|---|
| CA-1 | Benchmark A canonicalization returns raw key instead of `PoolKey::Display` | `core/examples/pool_reference_bench.rs`; lowercase display at `core/src/pool/identity.rs:90-117,165-170` | **Done (code, `578505b`)** | Mixed-case canonicalization test added; verified with the benchmark example check. |
| CA-2 | Pancake Infinity reference namespace mismatch | benchmark alias in `core/examples/pool_reference_bench.rs`; production typed `unknown` at `core/src/pool/identity.rs:70-75` | **Done (code, `578505b`)** | Aliases only verified Pancake Infinity refs; ordinary pool identity untouched. |
| CA-3 | Singleton opportunity identity is not emitted | `canonical_route_identity` + `pool_manager` field at `core/src/mev/detectors/arb_common.rs:225-290`; both call sites pass `Some(pm)` (`two_hop.rs:149-168`, `multi_hop.rs:444-461`); regression test `arb_common.rs` `singleton_route_identity_uses_full_pool_ids` | **Done (code)** | Emits full singleton `PoolKey`s only when every leg resolves; ordinary pooled IDs stay on the legacy address component. |
| CA-4 | Stage 3 public write APIs dead + `metrics_json` never persisted | dead `finish_scan_attempt`/`upsert_scan_segment`/`advance_scan_cursor` deleted from `core/src/cache/store/stage3.rs`; `WindowFinalize.metrics_json` at `stage3.rs:49`; persisted by `finish_attempt_on` at `stage3.rs:139` | **Done (code)** | `finalize_scan_window` is now the only close path; metrics persist through the same attempt update. |
| CA-5 | Remote fetch has no `scan_window`/`scan_attempt`/`scan_segment` bookkeeping | `REMOTE_BOOTSTRAP_SCAN_TYPE` + `record_remote_bootstrap_window` at `core/src/jobs/discover.rs:248-330`; called at the remote fetch block; run metadata carries `cursor_key`/`snapshot_hash`/`cost` | **Done (code)** | Coverage is `bounded` or `provider_limited`, never `exhaustive`; `cursor_advanced=false` regression in `stage5_live_acceptance.rs:207`. |
| CA-6 | W1 Master Inventory was empty/in-flight at the 2026-12-01 audit, not a usable coverage input | `bench/acquisition/w1-publicnode.sqlite`: 75 `pool_identity` (all `43114` canonical), 75 `pool_status`, 150 `pool_observation`, 0 stuck rows; one complete/exhaustive receipts `scan_window` `101879763..101880762` (run `discover-43114-receipts-1796112191929062700`); `integrity_check=ok`, `foreign_key_check` empty, WAL truncated | **Done (operational, 2026-12-02)** | W1 is populated but is a 1,000-block activity window, not a full universe; Benchmark A result is 0/7 and scope-limited (`docs/benchmarks/pool-coverage-avalanche-w1-2026-12-02.md`). Do not commit the WAL/SHM. |
| CA-7 | Benchmark B `simulation_success_rate` is a stub | `core/examples/opportunity_recall_bench.rs:78-81,297-298` | **Done (code)** | Removed the stub; replaced with honest `quoted_net_profit_wei` + `execution_simulated: false` and an explicit caveat. |
| CA-8 | Benchmark C/continuous artifacts absent; harnesses lack memory/CPU/missed-event/downtime metrics | `core/examples/discovery_backend_bench.rs`, `core/examples/continuous_discovery_bench.rs`, shared `core/examples/common/{bench_process_metrics,bench_reference}.rs`; artifacts `bench/acquisition/discovery-backends-avalanche-{2026-12-01,w1-10,w1-2026-12-02,2026-12-02}.json`; report `docs/benchmarks/discovery-backends-avalanche-2026-12-02.md` | **Partially done (backend run, 2026-12-02)** | Block-receipts 145.5 blocks/s and `getLogs` 106.8 blocks/s on the W1 1,000-block window (0 failed windows); transaction receipts unstable under provider cooldown. Harness now chunks `getLogs` addresses to 10 to match PublicNode's cap. An independent creation-event reference now measures missed-event recall on three windows (6/6 by address and block, `docs/benchmarks/missed-events-avalanche-creation-windows-2026-12-03.md`); full-universe/continuous missed-event recall is still not claimed. Continuous discovery is now measured on two providers: PublicNode block receipts (146 blocks, 55 pools, 8/8 windows complete, p50 8,561 ms, p99 29,131 ms, 138 gap blocks re-scanned) and the official endpoint without `eth_getBlockReceipts` (200 blocks, 0 pools, 22/22 windows non-complete, p50 4,861 ms, p99 34,882 ms); see `docs/benchmarks/continuous-discovery-avalanche-2026-12-02.md`. |
| CA-9 | Cursor-page path is annotation, not real provider pagination | `cli/src/cli.rs:265-276`; CLI early validation `cli/src/commands/discover.rs:53-64`; `ScanCursorState` docs in `stage3.rs` | **Done (decision + docs)** | The explicit block range is authoritative; the token is cursor metadata only. True adapter pagination is intentionally unimplemented rather than faked. |
| CA-10 | Factory enumeration declares `RegistryList`/`lookup_cl_pool` but production uses only `PairArray` | `core/src/pool/discovery/factory_enumeration.rs` (`registry_count`, `registry_at`, `enumerate_registry_list`); test at `:404` | **Done (code, `625acf5`; supersedes earlier decision)** | Curve NG now enumerates `pool_count()` + `pool_list(uint256)` and is marked `exhaustive`; the `lookup_cl_pool` mode remains unimplemented and non-exhaustive. |
| CA-11 | Production Pancake Infinity `pool_type` stays `"unknown"` | `core/src/pool/identity.rs:56-75`; production-path assertion at `identity.rs:281-292` | **Done (decision)** | Kept `unknown` as an explicitly provisional typed namespace (no verifiable ABI word decode yet); references and production rows now agree and are tested. Real decode remains future work only if an authoritative encoding is found. |
| CA-12 | No Phase 5 acceptance suite by name | new `core/tests/stage5_live_acceptance.rs` (3 tests) | **Done (code)** | Covers admission gating, drain→suspend→revive, and remote bounded-window metrics on temp SQLite; no network. |
| CA-13 | Reorg leaves legacy compatibility rows readable | docs at `core/src/cache/store/pools.rs:24-41`; assertion in `core/tests/stage4_validation.rs:377` | **Done (decision + test)** | Legacy reads are explicitly orphan-agnostic for replay/backtest; readiness remains suspended. Do not infer admission from `get_discovered_pool`/`list_discovered_pools`. |
| CA-14 | Legacy watermark and health path remain parallel/test-only | `core/src/cache/store/pools.rs:132-160`; `core/src/pool/discovery/mod.rs:1953-1955,2130-2140` | **Done (cleanup)** | Both are documented non-authoritative; Stage 3 windows/cursors and Stage 4 probes own coverage/admission. |
| CA-15 | Live runtime has no drained/failed-quote feedback to readiness | `unhealthy_scope_keys` at `core/src/jobs/live.rs:219-233`; suspension + `drained_at_init` at `live.rs:1288-1322` | **Done (code)** | Writer-owned admission documented: Live marks probes stale and records a durable deferral, then removes the pool from the current generation. Stage 4 remains the only admission writer. |
| CA-16 | CLI accepts discovery mode combinations the job rejects/ignores | `cli/src/cli.rs:208-226,265-276`; early bails at `cli/src/commands/discover.rs:53-64` | **Done (code)** | Clap conflicts cover continuous×incremental/enrichment/enumeration and cursor×incremental; config-implied modes are rejected before claiming a window. |
| CA-17 | Git hygiene: untracked BSC TOML + W1 WAL/SHM; unused `ruzstd` dependency | `git status`; `core/Cargo.toml` | **Done (`578505b`, `409eda9`)** | `ruzstd` removed; BSC TOML tracked; `bench/cache/` ignored. W1 SQLite WAL was checkpointed/truncated on 2026-12-02; WAL/SHM are still not committed. |
| CA-18 | W1's 0/7 Curve result left no scanner-quality Benchmark A evidence | `bench/reference/avalanche-creation-windows-2026-12-02.json`, `bench/reference/avalanche-creation-windows-coverage-2026-12-02.json`, `bench/acquisition/creation-windows-publicnode.toml`; report `docs/benchmarks/pool-coverage-avalanche-creation-windows-2026-12-02.md` | **Done (operational, 2026-12-02)** | Independent `allPairs` + `PairCreated` references for LFJ/Sushi/Pangolin; 3 exhaustive receipts windows; 128 canonical pools; **6/6 matched, recall 1.0**. Window-scoped only; SQLite gitignored. |
| CA-19 | Benchmark B had no real artifact | `bench/reference/avalanche-w1-snapshot-2026-12-02.json` (33 pools: 19 V2, 14 V3, exact `u128` values), `bench/acquisition/opportunity-recall-avalanche-w1-2026-12-02.json`; report `docs/benchmarks/opportunity-recall-avalanche-w1-2026-12-02.md`; `Cargo.toml` `serde_json` `arbitrary_precision` | **Done (operational, Tier D scope, 2026-12-03)** | Real on-chain state at block `101880762`: 68 attempted routes, 14 quoted (20.59%), 4 reference candidates, **1 matched / 3 missing (candidate recall 25%)**, 35 false positives, profitable rate 28.57%, quoted net profit 96,154,044,108 wei; `execution_simulated: false`. Requested 45 pools, exported 33, 12 skipped on RPC timeout, 172 zero-token inventory rows skipped. Not Tier A/B and not landed-opportunity recall. |
| CA-20 | Keyless Curve/PancakeSwap references had no 2026-12-03 re-probe | `bench/reference/source-matrix-2026-12-03.json`, `bench/reference/curve-fetch-summary-2026-12-03.json`, `bench/reference/pancakeswap-fetch-summary-2026-12-03.json`, `bench/reference/reprobe_sources_2026_12_03.mjs`; report `docs/benchmarks/pool-source-verification-2026-12-03.md` | **Done (operational, 2026-12-03)** | 14/14 Curve endpoints (81 pools, unchanged) and 48/48 PancakeSwap endpoints (553→559 first-page rows) re-verified. Six key-gated/unreachable providers unchanged. Curve NG: 55/55 at head `102074877` (previous head `101993299`), production harness `exhaustive`, 0 errors; this is registry continuity, not a repeated creation-log/coins() verification. |
| CA-21 | Missed-event completeness had no independent measurement | `bench/reference/fetch_creation_events_2026_12_03.mjs`, `bench/reference/avalanche-creation-events-2026-12-03.json`, `bench/reference/avalanche-creation-windows-coverage-2026-12-03.json`; `pool_reference_bench --events`; report `docs/benchmarks/missed-events-avalanche-creation-windows-2026-12-03.md` | **Done (window-scoped, 2026-12-03)** | `PairCreated` logs independently reproduce the 6-pool reference (0 missing/extra). Re-acquisition matched **6/6 events by address and `created_block`** (LFJ 1, Sushi 4, Pangolin 1). Not a full-universe or continuous-workload measurement; inventory receipts rows carry no tx hash/log index, so identity is address+block. |

### 14.2 Verification and resume order after this pass

1. Code-only follow-up `9671503` (`CA-3`…`CA-16`) is separate from evidence/artifacts; this docs update is committed separately.
2. Targeted suites at `9671503`: `cargo test -p mev-scout-core --lib` (771 passed, 2 ignored), `--test stage2_inventory` (20), `--test stage3_scan_windows` (9), `--test stage4_validation` (17), `--test stage5_live_acceptance` (3).
3. `cargo test --workspace` at `9671503`: all 38 test targets reported `test result: ok` (no failures). Re-run for the tree at `625acf5` (2026-12-02, including the `getLogs` chunking change and the registry-enumeration tests): all 38 targets pass (776 unit tests: 774 passed, 2 ignored; 21 Stage 2, 9 Stage 3, 17 Stage 4, 3 Stage 5), exit 0. Re-run again on the 2026-12-03 tree (Benchmark B snapshot, `arbitrary_precision` and doc changes): the same counts and exit 0. Re-run on the current tree at `daae748` (2026-12-04): all 38 targets green (776 core unit tests passed, 2 ignored; 21 Stage 2, 9 Stage 3, 17 Stage 4, 3 Stage 5), exit 0.
4. **Resume here for the remaining work:** CA-6, the window-scoped creation-windows Benchmark A (6/6), the first CA-8 runs, the Curve NG 55/55 reference/report, the written 20k release memory report and the 2026-12-03 real-mix run and the continuous-discovery latency run are complete (2026-12-02). A full-universe Benchmark A still needs a Tier A inventory; the 2026-12-03 Curve/PancakeSwap re-probe is complete (14/14, 48/48, Curve NG 55/55). Next are the key-gated Uniswap/Balancer/LFJ/QuickSwap references, the exhaustive ~30k Aerodrome/Velodrome enumeration snapshot (scanner ingestion is complete in `14b0f82` with V2 `PoolCreated` decoding and family-aware `allPoolsLength`/`allPools`; the 2026-12-04 Base bounded run matched 5/5, and Optimism/Velodrome live recall is blocked by the provider's archive policy), a Tier A/B Benchmark B inventory (the Tier D/W1 Benchmark B run is complete), a full-inventory real venue-mix memory run (the 20k replicated run is complete), full-universe missed-event coverage (the window-scoped 2026-12-03 measurement is complete) and, only after separate explicit approval, the 30-day backfill. CA-11 real decode is optional future work, not a blocker.
5. **Resume pointers if interrupted mid-item:**
   - CA-3 identity: `core/src/mev/detectors/arb_common.rs` (`canonical_route_identity`, builder) and the two detector call sites; test name `singleton_route_identity_uses_full_pool_ids`.
   - CA-4/CA-5 provenance: `core/src/cache/store/stage3.rs` (`WindowFinalize`, `finish_attempt_on`), `core/src/jobs/discover.rs` (`record_remote_bootstrap_window`); tests `stage3_scan_windows.rs`, `stage5_live_acceptance.rs::stage5_remote_bootstrap_window_is_bounded_and_keeps_metrics`.
   - CA-15 live feedback: `core/src/jobs/live.rs` (`unhealthy_scope_keys`, refresh apply block); test `stage5_live_acceptance.rs::stage5_drained_verdict_suspends_then_revives_deterministically`.
   - CA-6/CA-8 benchmark: `bench/acquisition/w1-publicnode.sqlite`, `bench/acquisition/discovery-backends-avalanche-*.json`, `docs/benchmarks/pool-coverage-avalanche-w1-2026-12-02.md`, `docs/benchmarks/discovery-backends-avalanche-2026-12-02.md`; do not commit the SQLite WAL/SHM.
   - CA-18 creation-windows benchmark: `bench/reference/avalanche-creation-windows-2026-12-02.json`, `bench/reference/avalanche-creation-windows-coverage-2026-12-02.json`, `bench/acquisition/creation-windows-publicnode.toml`, `docs/benchmarks/pool-coverage-avalanche-creation-windows-2026-12-02.md`; DB is gitignored.
   - Curve NG enumeration: `core/src/pool/discovery/factory_enumeration.rs` (`registry_count`, `registry_at`, `enumerate_registry_list`, `SUPPORT_MATRIX`), `core/examples/curve_ng_enumeration_bench.rs`, `bench/reference/fetch_curve_ng_2026_12_02.py`, `bench/acquisition/curve-ng-enumeration-publicnode.toml`; reference `bench/reference/curve-avalanche-ng-factory-2026-12-02.json`, coverage `bench/reference/curve-ng-enumeration-coverage-2026-12-02.json`, report `docs/benchmarks/pool-coverage-curve-ng-2026-12-02.md` (55/55, frozen head `101993299`).
   - Release memory: `bench/acquisition/manager-memory-release-2026-12-01.json` and report `docs/benchmarks/manager-memory-release-2026-12-01.md`; a real venue-mix/larger-universe run is still needed.
   - Benchmark B: `bench/acquisition/opportunity-recall-avalanche-w1-2026-12-02.json` and report `docs/benchmarks/opportunity-recall-avalanche-w1-2026-12-02.md`; input `bench/reference/avalanche-w1-snapshot-2026-12-02.json` (33 pools, exact integers via `serde_json` `arbitrary_precision`). Tier D/W1-scope only; a Tier A/B inventory is still needed.
   - Source re-probe: `bench/reference/reprobe_sources_2026_12_03.mjs`, `bench/reference/source-matrix-2026-12-03.json`, `bench/reference/curve-avalanche-ng-reprobe-2026-12-03.json`, `bench/reference/curve-ng-enumeration-coverage-2026-12-03.json`; report `docs/benchmarks/pool-source-verification-2026-12-03.md`.
   - Missed events: `bench/reference/fetch_creation_events_2026_12_03.mjs`, `bench/reference/avalanche-creation-events-2026-12-03.json`, `bench/reference/avalanche-creation-windows-coverage-2026-12-03.json` (6/6 events by address and `created_block`); report `docs/benchmarks/missed-events-avalanche-creation-windows-2026-12-03.md`.
   - Continuous discovery: `bench/acquisition/continuous-discovery-avalanche-publicnode-2026-12-02.json` (primary, block receipts: 146 blocks, 55 pools, 8/8 windows complete) and `bench/acquisition/continuous-discovery-avalanche-official-2026-12-02.json` (comparison, no `eth_getBlockReceipts`: 22/22 windows non-complete); report `docs/benchmarks/continuous-discovery-avalanche-2026-12-02.md`. Full-universe/continuous missed-event completeness still needs an independent reference.

### 14.3 Known remaining gaps (do not overclaim)

- Benchmark A now has three real but scope-limited reports: W1's 0/7 Curve recall on a recent activity window, the creation-windows 6/6 recall on independent LFJ/Sushi/Pangolin references, and the Curve NG registry snapshot 55/55. None is a full-universe result; Benchmark C has real backend timings and continuous latency measurements but no independent ground truth; Benchmark B has a real Tier D/W1-scope run (`docs/benchmarks/opportunity-recall-avalanche-w1-2026-12-02.md`, 1/4 matched, 25% candidate recall, 35 false positives) but still no Tier A/B result.
- W1 is populated and checkpointed, but it is a 1,000-block activity window, not a full-universe inventory; do not treat its 0/7 Curve recall as a scanner-quality result.
- The W1 snapshot used for Benchmark B is not the full 75-pool W1 inventory: `export_meta` records `requested_pools: 45`, `exported_pools: 33`, `skipped_pools: 12` (RPC refetch timeouts) and `zero_token_pools_skipped: 172`; do not treat its 25% recall as a scanner-quality result.
- Source re-probe 2026-12-03: 14/14 Curve endpoints (81 pools, unchanged) and 48/48 PancakeSwap explorer endpoints (553→559 first-page rows) were verified; Curve NG stayed 55/55 at head `102074877`. Pancake counts are TVL-ranked first pages, not complete chain inventories, and the Curve NG check is registry continuity only.
- Missed-event 2026-12-03: independently derived `PairCreated` logs reproduce the 6-pool creation-window reference exactly, and the regenerated inventory matches all 6 events by address and `created_block`. This is window-scoped (1+4+1 events), not a full-universe or continuous-workload result; the receipts inventory records no tx hash/log index, so event identity is address+block.
- Curve NG: `625acf5` implements production `pool_count()`/`pool_list(uint256)` enumeration (marked exhaustive at the snapshot block); the 2026-12-02 reference run produced a Tier A 55/55 snapshot at frozen head `101993299` (`bench/reference/curve-avalanche-ng-factory-2026-12-02.json`, `docs/benchmarks/pool-coverage-curve-ng-2026-12-02.md`). The creation-log count (55) and per-pool `coins()` order match the registry, so the snapshot is complete for that factory. This is a snapshot-completeness check, not event recall; the deployment events do not carry the new pool address, and `lookup_cl_pool` remains unimplemented.
- Release-build memory: `bench/acquisition/manager-memory-release-2026-12-01.json` records a 20k-pool release run with RSS/peak fields and `docs/benchmarks/manager-memory-release-2026-12-01.md` documents it; a real venue-mix/larger-universe run is still needed. `docs/benchmarks/manager-memory-2026-11-29.md` covers the earlier debug artifact without RSS.
- PublicNode rejects `eth_getLogs` filters with more than 10 addresses; the CA-8 harness now chunks addresses, but other harnesses/references should assume the same cap.
- The BSC remote bootstrap returned 6 provider-limited pools and 0 matches against 261 PancakeSwap/Curve reference pools; it is not a usable coverage input.
- True provider cursor pagination is not implemented; only an annotated block window is.
- Pancake Infinity `pool_type` is still the provisional `unknown` namespace.
- Full clippy `-D warnings --all-targets` is not green workspace-wide due to pre-existing diagnostics in untouched code.

