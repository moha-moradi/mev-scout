"""Fetch the official PancakeSwap explorer pool API into normalized reference files.

Method mirrors the 2026-11-29 source-verification pass: keyless, at most
2.5 requests/second, and an endpoint is only recorded as verified when the
live response succeeded and exposed canonical pool identity. Outputs one
normalized file per (chain, protocol) plus a fetch summary, in the same
shape `pool_reference_bench` consumes for the Curve references.
"""

import json
import time
import urllib.request
import urllib.error
from datetime import datetime, timezone
from pathlib import Path

BASE = "https://explorer.pancakeswap.com/api/cached/pools/list"
CHAINS = [
    ("bsc", 56),
    ("ethereum", 1),
    ("base", 8453),
    ("arbitrum", 42161),
    ("zksync", 324),
    ("opbnb", 204),
    ("linea", 59144),
    ("monad", 143),
]
PROTOCOLS = ["v2", "v3", "stable", "infinityBin", "infinityCl", "infinityStable"]
LIMIT = 100
OUT_DIR = Path(__file__).resolve().parent
OBSERVED_AT = datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")


def fetch(url: str) -> tuple[int, bytes]:
    req = urllib.request.Request(url, headers={"User-Agent": "mev-scout-source-verification/1.0"})
    try:
        with urllib.request.urlopen(req, timeout=30) as resp:
            return resp.status, resp.read()
    except urllib.error.HTTPError as e:
        return e.code, e.read()
    except Exception as e:  # noqa: BLE001 - record the failure verbatim
        return 0, str(e).encode()


def normalize(protocol: str, chain_id: int, rows: list) -> list:
    pools = []
    for row in rows:
        ident = row["id"]
        if len(ident) == 66:  # 32-byte PoolId: Pancake Infinity singleton
            namespace = "evm_singleton_pool"
            identifier = f"0x{ident[26:]}:0x{ident[2:]}"
        elif len(ident) == 42:
            namespace = "evm_pool_address"
            identifier = ident
        else:
            raise ValueError(f"unexpected id length {len(ident)}: {ident}")
        pools.append(
            {
                "chain_id": chain_id,
                "identity_namespace": namespace,
                "canonical_identifier": identifier,
                "tvl_usd": float(row.get("tvlUSD") or 0.0),
                "family": "pancakeswap",
                "protocol": protocol,
                "fee_tier": row.get("feeTier"),
                "hook_address": row.get("hookAddress"),
                "token0": row.get("token0", {}).get("id"),
                "token1": row.get("token1", {}).get("id"),
            }
        )
    return pools


def main() -> None:
    summary = []
    for chain_name, chain_id in CHAINS:
        for protocol in PROTOCOLS:
            url = f"{BASE}?protocols={protocol}&chains={chain_name}&limit={LIMIT}"
            status, body = fetch(url)
            entry = {
                "chain": chain_name,
                "chainId": chain_id,
                "protocol": protocol,
                "url": url,
                "status": status,
                "observedAt": OBSERVED_AT,
            }
            out_name = f"pancakeswap-{chain_name}-{protocol}-2026-12-01.json"
            if status == 200:
                data = json.loads(body)
                rows = data.get("rows", [])
                entry["pools"] = len(rows)
                entry["hasNextPage"] = data.get("hasNextPage")
                normalized = {
                    "tier": "B",
                    "completeness": "official_ranked_subset",
                    "observed_at": OBSERVED_AT,
                    "source": url,
                    "identity_fields": ["id"],
                    "pools": normalize(protocol, chain_id, rows),
                }
                (OUT_DIR / out_name).write_text(json.dumps(normalized, indent=2) + "\n")
                entry["out"] = f"bench/reference/{out_name}"
            else:
                entry["pools"] = None
                entry["error"] = body.decode(errors="replace")[:300]
                entry["out"] = None
            summary.append(entry)
            print(entry["chain"], entry["protocol"], entry["status"], entry["pools"])
            time.sleep(0.5)
    (OUT_DIR / "pancakeswap-fetch-summary-2026-12-01.json").write_text(
        json.dumps(summary, indent=2) + "\n"
    )


if __name__ == "__main__":
    main()
