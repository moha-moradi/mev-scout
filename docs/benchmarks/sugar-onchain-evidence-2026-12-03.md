# Aerodrome / Velodrome on-chain Sugar evidence — 2026-12-03

- **Status:** measured, current-state on-chain enumeration. Not a creation-event
  inventory and not yet a scanner-ingestion result.
- **Chains:** Base (Aerodrome), Optimism (Velodrome).
- **Collector:** `bench/reference/fetch_sugar_evidence_2026_12_03.mjs`
- **Artifact:** `bench/reference/sugar-onchain-evidence-2026-12-03.json`
- **Tier label:** A for the enumerated scope (official registry + factory arrays),
  with the event-history caveat below.

## Why this run exists

Aerodrome and Velodrome have no hosted public pool API. The documented path is
the protocols' on-chain **Sugar** helper contracts, which read the
`FactoryRegistry` and enumerate pools over RPC. Earlier source-verification
reports recorded the path as documented but **not collected**. This run collects
it.

## Method

The collectors read the current state of the official Sugar and FactoryRegistry
contracts with plain `eth_call`:

| Call | Selector | Purpose |
|---|---|---|
| Sugar `count()` | `0x06661abd` | Total pools the helper reports |
| Sugar `all(uint256,uint256,uint256)` | `0x48523ff0` | Sample real pool addresses |
| Registry `poolFactories()` | `0x06121cd5` | Registered factories |
| Factory `allPoolsLength()` | `0xefde4e64` | Per-factory length (Solidly-style) |

Selectors were derived locally with Keccak-256 and cross-checked against known
values (`allPoolsLength()` `0xefde4e64`, `allPools(uint256)` `0x41d1de97`).

| Chain | Sugar | Registry |
|---|---|---|
| Base (Aerodrome) | `0x69dD9db6d8f8E7d83887A704f447b1a584b599A1` | `0x5C3F18F06CC09CA1910767A34a20F771039E37C0` |
| Optimism (Velodrome) | `0x347512180804A8B40AA7525AE932a31198F074aA` | `0xF4c67CdEAaB8360370F41514d06e32CcD8aA1d7B` |

Deployment addresses are the official values in
`velodrome-finance/sugar/deployments/{base,optimism}.env`.

## Results

### Base / Aerodrome (block `65,562,299`)

| Factory | `allPoolsLength()` |
|---|---:|
| V2 `0x420dd381…40da` | 30,062 |
| CL `0x5e7bb104…09a` | 3,703 |
| CL `0xade65c38…16a` | 2,318 |
| CL `0xf8f2eb49…1ef` | 5,875 |
| **Factory sum** | **41,958** |
| **Sugar `count()`** | **41,958** |
| **Delta** | **0** |

Sugar `all(3, 0, 0)` returned 3 pools; element 0 is
`0x723aef6543aece026a15662be4d3fb3424d502a9`, which is also the V2 factory's
`allPools(0)`. The sugar path and the raw factory array agree exactly.

### Optimism / Velodrome (block `160,352,030`)

| Factory | `allPoolsLength()` |
|---|---:|
| V2 `0xf1046053…ff5a` | 1,397 |
| CL `0xcc0bddb7…12f` | 136 |
| `0x31832f2a…bc0` | 58 |
| `0x04625b04…55f` | 167 |
| `0x718e46d0…dcd` | 0 |
| `0xe13dd1fb…879` | 33 |
| **Factory sum** | **1,791** |
| **Sugar `count()`** | **1,565** |
| **Delta** | **−226** |

Sugar `all(3, 0, 0)` returned 3 pools:
`0x904f14f9…7158`, `0x7a7f1187…d90a`, `0x8134a2fd…54c5`.

The Optimism delta is **recorded, not reconciled away**. The arithmetic is
consistent with the helper counting the two primary factories plus launcher
pools and excluding three registered factories:

```
1,397 + 136 + 32 (launcher pools) = 1,565
two primary factories  = 1,533
three excluded factories (58 + 167 + 33) = 258
1,791 − 258 + 32 = 1,565
```

That decomposition is a **hypothesis**: this run did not resolve the Sugar's
internal launcher/root-placeholder filtering. It is stated so the gap is not
mistaken for exact agreement.

## Configuration defects found

The probe also checked the `solidly_factories` entries the scanner uses:

| Chain | Previous entry | Code bytes | Result |
|---|---|---:|---|
| Base | `0x8909Dc15e40173Ff4699343b6eB8132c0eE88a14` | **0** | not a contract |
| Optimism | `0x420DD381b31aEf6683db6B902084cB0FFECe40Da` | **0** | Aerodrome is Base-only |

So the scanner's Aerodrome/Velodrome factory list pointed at addresses with no
code. This run corrects both to the verified PoolFactory addresses:

- Base/Aerodrome: `0x420DD381b31aEf6683db6B902084cB0FFECe40Da`
- Optimism/Velodrome: `0xF1046053aa5682b4F9a81b5481394DA16BE5FF5a`

Updated in `core/data/chains.toml` and `ChainName::default_solidly_factories`.

## Remaining integration gap (important)

Fixing the addresses does **not** make the scanner ingest these venues yet:

1. **Enumeration ABI.** `factory_enumeration` calls `allPairsLength()` for the
   `solidly` protocol, but Aerodrome/Velodrome expose `allPoolsLength()` (and
   `allPools(uint256)`). The selector must be family-aware before enumeration
   can succeed.
2. **Creation event.** Aerodrome's verified `IPoolFactory` declares
   `PoolCreated(address indexed token0, address indexed token1, bool indexed
   stable, address pool, uint256)`, while the discovery decoder matches the
   `PairCreated(address,address,bool,address)` topic and decodes a non-indexed
   `stable` word. Scanning the current Aerodrome V2 factory for either topic over
   the last 200,000 blocks returned 0 events, so the deployed event shape was
   not confirmed by this run.
3. **No event history here.** Sugar/registry calls describe the *current* pool
   set; they do not provide creation blocks or a historical inventory.

These are code follow-ups, not evidence gaps. Until they are fixed, treat
Aerodrome/Velodrome as **verified-enumerable but not scanner-ingested**.

## Caveats

- Point-in-time state at the recorded blocks; pools created later are absent.
- PublicNode RPC only; no independent node cross-check.
- `sugar_minus_factory_sum` is reported raw. The Base zero delta is exact; the
  Optimism −226 is explained only as a hypothesis.
- The sample `all()` addresses prove the call decodes and returns real pools;
  they are not a random or exhaustive sample.
- The `0x8909…` Base address with code (`…c65e18eC6`, `allPairsLength() =
  3,088,292`) is a different factory and was not used for `solidly`.

## Reproduction

```powershell
node bench\reference\fetch_sugar_evidence_2026_12_03.mjs
```

## Follow-up

- Make `allPoolsLength()`/`allPools(uint256)` selectable for the `solidly`
  enumeration path, then run a bounded Aerodrome/Velodrome enumeration.
- Confirm the deployed creation-event ABI from a historical creation block and
  align the topic/decoder before claiming creation-event recall for these venues.
