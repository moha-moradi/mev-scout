# Aerodrome Base V2 — exhaustive solidly enumeration snapshot (2026-12-05)

- **Date:** 2026-12-05
- **Chain:** Base (`chain_id=8453`)
- **Protocol/family:** Aerodrome V2 `PoolFactory` (`solidly`)
- **Factory:** `0x420DD381b31aEf6683db6B902084cB0FFECe40Da`
- **Frozen snapshot block (head):** `66291621` (`0x3f387a5`)
- **On-chain `allPoolsLength()` at snapshot block:** `30065`
- **Enumerated pools (scanner):** `30065` (complete, exhaustive)
- **Artifact:** `bench/reference/aerodrome-base-solidly-enumeration-2026-12-05.json`
- **Method:** production discovery enumeration path (`allPoolsLength()` + `allPools(uint256)` via Multicall3 batching), scoped with `factory_enumeration_protocols = ["solidly"]`.

## Result

The scoped enumeration completed with:

- `Factory enumeration: 30065 provisional pool(s), coverage exhaustive, window complete`
- `count_matches_onchain_length: true` (`30065 == 30065`)
- `unique_addresses: 30065`

Independent on-chain spot checks (`eth_call` against `https://base-rpc.publicnode.com` at block `66291621`) matched the exported snapshot addresses:

| `allPools` index | On-chain address | Snapshot address | Match |
|---:|---|---|:---:|
| 0 | `0x723aef6543aece026a15662be4d3fb3424d502a9` | same | yes |
| 15032 | `0xc9f871a6f371e02d1d8fee18af7b097b5574d6b7` | same | yes |
| 30064 | `0x8c7e142cac50eedabc29a403f7377212e998eeda` | same | yes |

The JSON artifact stores addresses in `allPools` index order (`format: addresses_in_allPools_index_order`) and includes `address_list_sha256` for integrity.

## Scope / caveats

- This is an **exhaustive snapshot for the Aerodrome V2 Base `PoolFactory` pool array only** (solidly family) at the frozen head.
- Enumeration rows are **provisional discovery evidence** (no token metadata / no creation block from enumeration). It is not a Quoteable/Simulation-ready/Execution-ready claim.
- Other Base factory families were intentionally excluded from this scoped run (`factory_enumeration_protocols=["solidly"]`) to avoid `bounded` downgrade from unrelated large factories.
- The run also performed a small receipts scan window (`66291611..66291621`) as part of the normal discover command; that window side effect is not the snapshot itself.
- RPC failover/rate-limit warnings occurred during the run (public endpoints), but the enumeration completed exhaustive.
- Not a Velodrome/Optimism snapshot. Not a full-universe all-DEX Base inventory.

## Reproduction (representative)

```powershell
# Build
cargo build -p mev-scout-cli

# Exhaustive scoped enumeration (solidly only). Use a temp db/config as needed.
# Config must set: enumerate_factories=true, factory_enumeration_protocols=["solidly"],
# factory_enumeration_max_pairs>=40000, and a Base RPC set.
target\debug\mev-scout.exe -f <config.toml> discover --from-block 66291611 --to-block 66291621

# Independent spot checks
node bench/reference/fetch_aerodrome_enumeration_head_2026_12_04.mjs --block 66291621
```

## Evidence files

- `bench/reference/aerodrome-base-solidly-enumeration-2026-12-05.json` (exhaustive address list + metadata)
- `bench/reference/fetch_aerodrome_enumeration_head_2026_12_04.mjs` (independent head/count/spot-check script; run with `--block 66291621`)
- `bench/acquisition/aerodrome-base-enumeration-exhaustive-2026-12-04.toml` (scoped config used as basis)
