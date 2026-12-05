# UI pool-page samples (non-exhaustive, 2026-12-05)

These artifacts are **UI-derived samples** captured to evaluate whether DEX web pages can substitute for missing/key-gated APIs.

## Policy (agreed)
- **Tier A / completeness claims:** only frozen on-chain evidence (factory events / `allPools` / registry enumeration at a frozen block).
- **UI pages:** sample/sanity-check only (**not exhaustive**, not Tier A).

## Captured samples

| DEX / chain | URL | What was captured | Artifact | Usable for |
|---|---|---|---|---|
| Uniswap / Avalanche | https://app.uniswap.org/explore/pools/avalanche | 17 visible pool links extracted from DOM; IDs parseable from URL (V3 address / V4 poolId hex) | `bench/reference/ui-samples/uniswap-avalanche-top-pools-ui-sample-2026-12-05.json` | sanity-check / cross-check |
| QuickSwap / Polygon | https://dapp.quickswap.exchange/liquidity?chainId=137 | 60 visible "Deposit" rows observed; sample row text extracted; no clear JSON pool-list endpoint observed in browser capture during sample | `bench/reference/ui-samples/quickswap-polygon-liquidity-ui-sample-2026-12-05.json` | sanity-check only (weak) |

## Conclusion
- **Uniswap UI:** usable as a *small sample* source (IDs visible in URLs), but it is a ranked/top explore view, not a full inventory.
- **QuickSwap UI:** visible pools are renderable, but canonical pool identifiers were not exposed in sampled DOM text and no obvious pool-list JSON endpoint was observed; extraction would be fragile. Not suitable as a benchmark reference source.
- **Benchmark impact:** UI pages do **not** replace key-gated official APIs/on-chain Tier A references; they can only supplement with explicitly-labeled non-exhaustive samples.
