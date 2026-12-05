# Velodrome Optimism V2 — exhaustive solidly enumeration snapshot (2026-12-05)

- **Date:** 2026-12-05
- **Chain:** Optimism (`chain_id=10`)
- **Protocol/family:** Velodrome V2 `PoolFactory` (`solidly`)
- **Factory:** `0xF1046053aa5682b4F9a81b5481394DA16BE5FF5a`
- **Frozen snapshot block (head):** `160426391` (`0x98fe997`)
- **On-chain `allPoolsLength()` at snapshot block:** `1397`
- **Enumerated pools (scanner):** `1397` (complete, exhaustive)
- **Artifact:** `bench/reference/velodrome-optimism-solidly-enumeration-2026-12-05.json`
- **Method:** production discovery enumeration path (`allPoolsLength()` + `allPools(uint256)` via Multicall3 batching), scoped with `factory_enumeration_protocols = ["solidly"]`.

## Result

The scoped enumeration completed with:

- `Factory enumeration: 1397 provisional pool(s), coverage exhaustive, window complete`
- `count_matches_onchain_length: true` (`1397 == 1397`)
- `unique_addresses: 1397`

Independent on-chain spot checks (`eth_call` via `https://optimism.drpc.org` at block `160426391`) matched the exported snapshot addresses:

| `allPools` index | On-chain address | Snapshot address | Match |
|---:|---|---|:---:|
| 0 | `0x585af0b397ac42dbef7f18395426bf878634f18d` | same | yes |
| 698 | `0x30162a70b4e803742a69165a01e60648fcd02f3a` | same | yes |
| 1396 | `0x0abae5d075b44880793b26b95c234940d0986b25` | same | yes |

The JSON artifact stores addresses in `allPools` index order (`format: addresses_in_allPools_index_order`) and includes `address_list_sha256` for integrity.

## Scope / caveats

- This is an **exhaustive snapshot for the Velodrome V2 Optimism `PoolFactory` pool array only** (solidly family) at the frozen head.
- Enumeration rows are **provisional discovery evidence** (no token metadata / no creation block from enumeration). It is not a Quoteable/Simulation-ready/Execution-ready claim.
- Other Optimism factory families were intentionally excluded from this scoped run (`factory_enumeration_protocols=["solidly"]`).
- The run also performed a small receipts scan window (`160426390..160426391`) as part of the normal discover command; that window side effect is not the snapshot itself.
- PublicNode served the discovery/enumeration run, but historical `eth_call` spot checks on that PublicNode endpoint required a token at this block; spot checks were independently verified via `optimism.drpc.org` at the same block.
- Not Aerodrome/Base, not a full-universe all-DEX Optimism inventory. This closes the “exhaustive snapshot” gap for this factory; it does not by itself measure missed-event recall on Optimism creation windows.

## Reproduction (representative)

```powershell
# Build
cargo build -p mev-scout-cli

# Exhaustive scoped enumeration (solidly only). Use a temp db/config as needed.
# Config must set: enumerate_factories=true, factory_enumeration_protocols=["solidly"],
# factory_enumeration_max_pairs>=5000, and an Optimism RPC.
target\debug\mev-scout.exe -f <config.toml> discover --from-block 160426390 --to-block 160426391
```

## Evidence files

- `bench/reference/velodrome-optimism-solidly-enumeration-2026-12-05.json` (exhaustive address list + metadata)
- `bench/acquisition/aerodrome-base-enumeration-exhaustive-2026-12-04.toml` (same pattern; set chain/DB/RPC/factory scope for Optimism)
