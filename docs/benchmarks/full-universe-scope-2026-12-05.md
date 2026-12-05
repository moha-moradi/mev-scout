# Full-Universe Tier A — Phase A scope freeze (2026-12-05)

- **Status:** Phase A executed (cheap reads only). **No pool enumeration and no
  state export were performed.**
- **Manifest:** `bench/reference/full-universe-scope-2026-12-05.json`
- **Plan:** `docs/POOL_DISCOVERY_FULL_UNIVERSE_TIER_A_PLAN.md`
- **Source config:** `core/data/chains.toml` (via `default_chains()`).
- **Head policy:** per-chain frozen head + hash.

## What Phase A did

1. Loaded the configured chains/factories from `core/data/chains.toml`.
2. Froze one head block per chain and recorded its hash.
3. Read the expected pool count for every **exhaustively enumerable** factory
   at that head:
   - `uniswap_v2` → `allPairsLength()`
   - `solidly` → `allPoolsLength()`
   - `camelot_v2` → `allPairsLength()`
   - `curve_ng` → `pool_count()`
4. Recorded every configured but non-enumerable family (V3/CL, LFJ LB, V4,
   Pancake Infinity) as a scope that still needs creation-event reconstruction
   (Phase C).

## Frozen heads

| Chain | Head block | Hash |
|---|---:|---|
| Polygon | 98514944 | `0x1dfa9ef5e4032257223d2cb96e71c5fa01b270825f1373bdde3d1174124b14c6` |
| Avalanche | 102292752 | `0x846e2242e2e831453e7734fd925c1241a11ba34655a7d4e28bd88cf8a28c59dc` |
| BSC | 137580344 | `0x53513244018e073e2a4d256c3df3dc7022ce88d9d6ae7495fc98320f42cfa00e` |
| Arbitrum | 530459993 | `0x474e26f1a94a1eff7ad7b80a158c203af87a44f8da736616fc40b5d8b5e7de2b` |
| Base | 66437719 | `0x0fed97aa5088ca197870c3f5def83d34bef5588dec7cde1f3c4d5dad1c482535` |
| Ethereum | 26564325 | `0xfddef6c428e333b41610fcbbccd103eb04d5aa96321748e5002503955b557031` |
| Optimism | 160439575 | `0xd85284d69457f997cba867225f39793a9ea6b6ce0ee29200bc61cb33e6ac1bf4` |

## Expected counts — enumerable scopes (26 ok)

| Chain | Protocol | Factory | Expected pools |
|---|---|---|---:|
| Arbitrum | camelot_v2 | `0x6EcCab422D763aC031210895C81787E87B43A652` | 4,460 |
| Arbitrum | curve_ng | `0x9AF14D26075f142eb3F292D5065EB3faa646167b` | 329 |
| Avalanche | curve_ng | `0x1764ee18e8B3ccA4787249Ceb249356192594585` | 55 |
| Avalanche | uniswap_v2 (LFJ V1) | `0x9Ad6C38BE94206cA50bb0d90783181662f0Cfa10` | 48,940 |
| Avalanche | uniswap_v2 (Sushi) | `0xc35DADB65012eC5796536bD9864eD8773aBc74C4` | 555 |
| Avalanche | uniswap_v2 (Pangolin) | `0xefa94DE7a4656D787667C749f7E1223D71E9FD88` | 3,660 |
| Avalanche | uniswap_v2 (Blackhole) | `0xfE926062Fb99CA5653080d6C14fE945Ad68c265C` | 87 |
| Base | curve_ng | `0xd2002373543Ce3527023C75e7518C274A51ce712` | 757 |
| Base | solidly (Aerodrome) | `0x420DD381b31aEf6683db6B902084cB0FFECe40Da` | **30,067** |
| BSC | curve_ng | `0xd7E72f3615aa65b92A4DBdC211E296a35512988B` | 300 |
| BSC | uniswap_v2 (Pancake) | `0xcA143Ce32Fe78f1f7019d7d551a6402fC5350c73` | **3,874,473** |
| BSC | uniswap_v2 (Sushi) | `0xc35DADB65012eC5796536bD9864eD8773aBc74C4` | 3,172 |
| BSC | uniswap_v2 (BiSwap) | `0x858E3312ed3A876947EA49d572A7C42DE08af7EE` | 3,510 |
| BSC | uniswap_v2 (Lista) | `0x28F5E6C71C7541b1C6523351AE331CcAfC443626` | 81 |
| Ethereum | curve_ng | `0x6A8cbed756804B16E05E741eDaBd5cB544AE21bf` | 1,090 |
| Ethereum | uniswap_v2 (Uniswap) | `0x5C69bEe701ef814a2B6a3EDD4B1652CB9cc5aA6f` | **529,308** |
| Ethereum | uniswap_v2 (Sushi) | `0xC0AEe478e3658e2610c5F7A4A2E1777cE9e4f2Ac` | 4,845 |
| Ethereum | uniswap_v2 (Shiba) | `0x115934131916C8b277DD010Ee02de363c09d037c` | 1,067 |
| Optimism | curve_ng | `0x5eeE3091f747E60a045a2E715a4c71e600e31F6E` | 93 |
| Optimism | solidly (Velodrome) | `0xF1046053aa5682b4F9a81b5481394DA16BE5FF5a` | 1,397 |
| Polygon | curve_ng | `0x1764ee18e8B3ccA4787249Ceb249356192594585` | 434 |
| Polygon | uniswap_v2 (QuickSwap) | `0x5757371414417b8C6CAad45bAeF941aBc7d3Ab32` | **136,899** |
| Polygon | uniswap_v2 (Sushi) | `0xc35DADB65012eC5796536bD9864eD8773aBc74C4` | 11,127 |
| Polygon | uniswap_v2 | `0xCf083Be4164828f00cAE704EC15a36D711491284` | 1,468 |
| Polygon | uniswap_v2 | `0xE7Fb3e833eFE5F9c441105EB65Ef8b261266423B` | 1,791 |
| Polygon | uniswap_v2 | `0x9F3044f7F9FC8bC9eD615d54845b4577B833282d` | 129 |

Sum across scopes (overlaps not deduped): **4,660,094** raw expected pool rows.
The distribution is extremely skewed: BSC Pancake V2 alone is ~83% of the total.

## Not enumerable — needs Phase C (creation-event reconstruction)

| Protocol | Configured scopes |
|---|---:|
| `uniswap_v3_or_cl_fork` (V3/CL, `getPool` lookup only) | 22 |
| `lfj_lb` (Liquidity Book, `LBPairCreated` events) | 7 |
| `uniswap_v4` (singleton Initialize) | 7 |
| `pancake_infinity` (singleton Initialize) | 1 |

These cannot be declared full-universe from a count read. They require log /
receipt reconstruction from a defensible start block to the frozen head, which
is the expensive, separately-approved phase.

## Reverted count read (1)

- Ethereum `curve_ng` `0xF6c9ffA64bD0aE8a068dd7b7d954c654A3E7F8a6`:
  `pool_count()` reverts (`execution reverted`, empty data). This address is
  configured as a Curve-like/Lista factory, but it does not expose the Curve NG
  registry method. It needs a family-specific method or creation events; it is
  **not** counted as covered.

## Cost read from Phase A

- Phase B is **not** flat-cost: 4.6M raw rows, dominated by three factories
  (BSC Pancake V2 3.87M, Ethereum Uniswap V2 529k, Polygon QuickSwap 137k).
- Enumeration is one `eth_call` per pool (batched via multicall in code), so
  these three should be sharded and run first/last deliberately, not in one
  unbounded pass.
- The tractable subset (everything except those three) is ~120k rows and is a
  good candidate for a first accepted Phase B batch.

## What this does / does not prove

- **Proves:** at the recorded heads, each enumerable factory reported a concrete
  expected pool count, and every configured scope is now classified as
  enumerable vs. event-only.
- **Does not prove:** that any pool list is complete. No addresses were
  enumerated; the manifest is a scope/cost map, not an inventory.

## Recommended next step

Approve **Phase B on the tractable subset first** (~120k rows: all enumerable
factories except BSC Pancake V2, Ethereum Uniswap V2, Polygon QuickSwap),
sharded by index range, one artifact per `(chain, protocol, factory)` with
`address_list_sha256` and first/mid/last spot checks. The three large factories
get their own separate approval/budget.
