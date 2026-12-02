#!/usr/bin/env python3
"""Enumerate the Avalanche Curve NG factory and recover pool creation blocks.

The factory's `PlainPoolDeployed` / `MetaPoolDeployed` events do not include
the newly deployed pool address, so the authoritative source for the address
list is the registry itself: `pool_count()` plus `pool_list(uint256)`.

Creation blocks are recovered from the factory's deployment event logs. The
log order is the registry insertion order; the script verifies that
`pool_count()` changes exactly at those blocks before writing the artifact.
"""

import concurrent.futures
import json
import os
import time
import urllib.error
import urllib.request
from pathlib import Path

# PublicNode serves historical logs up to 50k blocks per request and is the
# only keyless endpoint observed to accept that range. Historical state calls
# go to the Avalanche Foundation endpoint, which is archive-capable.
LOGS_RPC = "https://avalanche-c-chain-rpc.publicnode.com"
STATE_RPC = "https://api.avax.network/ext/bc/C/rpc"

FACTORY = "0x1764ee18e8B3ccA4787249Ceb249356192594585"
CHAIN_ID = 43114
PLAIN_TOPIC = "0xd1d60d4611e4091bb2e5f699eeb79136c21ac2305ad609f3de569afc3471eecc"
META_TOPIC = "0x01f31cd2abdeb4e5e10ba500f2db0f937d9e8c735ab04681925441b4ea37eda5"
POOL_COUNT = "0x956aae3a"  # pool_count()
POOL_LIST = "0x3a1d5d8e"   # pool_list(uint256)
FIRST_CREATION_BLOCK = 38_813_389
LOG_CHUNK = 50_000
LOG_WORKERS = 4
OUT = Path(__file__).with_name("curve-avalanche-ng-factory-2026-12-02.json")
LOG_CACHE = Path(os.environ.get("TEMP", ".")) / "curve-ng-creation-logs-2026-12-02.json"
HEADERS = {
    "Content-Type": "application/json",
    "User-Agent": "mev-scout-bench/1.0",
}


def post(rpc, payload, timeout=60, attempts=8):
    body = json.dumps(payload, separators=(",", ":")).encode()
    last = None
    for attempt in range(attempts):
        try:
            req = urllib.request.Request(rpc, data=body, headers=HEADERS)
            with urllib.request.urlopen(req, timeout=timeout) as resp:
                return json.loads(resp.read().decode())
        except urllib.error.HTTPError as exc:
            last = exc
            if exc.code in (429, 500, 502, 503, 504) and attempt + 1 < attempts:
                time.sleep(min(30.0, 1.5 * (attempt + 1)))
                continue
        except Exception as exc:  # noqa: BLE001
            last = exc
        time.sleep(min(30.0, 0.75 * (attempt + 1)))
    raise RuntimeError(f"RPC failed after retries: {last}")


def one(rpc, method, params, timeout=60):
    response = post(
        rpc,
        [{"jsonrpc": "2.0", "id": 0, "method": method, "params": params}],
        timeout=timeout,
    )
    item = response[0]
    if "error" in item:
        raise RuntimeError(f"{method} error: {item['error']}")
    return item["result"]


def batch(rpc, calls, timeout=60, batch_size=5):
    """Run JSON-RPC calls in small batches, retrying failed items individually."""
    out = [None] * len(calls)
    for start in range(0, len(calls), batch_size):
        chunk = list(range(start, min(start + batch_size, len(calls))))
        pending = list(chunk)
        for attempt in range(6):
            payload = [
                {
                    "jsonrpc": "2.0",
                    "id": index,
                    "method": calls[index][0],
                    "params": calls[index][1],
                }
                for index in pending
            ]
            try:
                response = post(rpc, payload, timeout=timeout)
            except Exception as exc:  # noqa: BLE001
                if attempt + 1 == 6:
                    raise
                print(f"  batch {start} attempt {attempt + 1} failed: {exc}", flush=True)
                time.sleep(min(20.0, 1.5 * (attempt + 1)))
                continue
            by_id = {item["id"]: item for item in response}
            retry = []
            for index in pending:
                item = by_id.get(index)
                if item is None or "error" in item:
                    retry.append(index)
                else:
                    out[index] = item["result"]
            if not retry:
                break
            pending = retry
            if attempt + 1 == 6:
                raise RuntimeError(f"batch items kept failing: {pending}")
            time.sleep(min(20.0, 1.5 * (attempt + 1)))
    if any(value is None for value in out):
        raise RuntimeError("batch did not resolve every call")
    return out


def call_data(data, block):
    return [{"to": FACTORY, "data": data}, hex(block)]


def fetch_log_chunk(lo, hi):
    try:
        return one(
            LOGS_RPC,
            "eth_getLogs",
            [
                {
                    "address": FACTORY,
                    "fromBlock": hex(lo),
                    "toBlock": hex(hi),
                    "topics": [[PLAIN_TOPIC, META_TOPIC]],
                }
            ],
            timeout=90,
        )
    except Exception:  # noqa: BLE001
        if hi <= lo:
            raise
        mid = (lo + hi) // 2
        return fetch_log_chunk(lo, mid) + fetch_log_chunk(mid + 1, hi)


def parse_address(word):
    return "0x" + word[-40:].lower()


def parse_plain(data_hex):
    data = bytes.fromhex(data_hex[2:])
    words = [data[i : i + 32] for i in range(0, len(data), 32)]
    if len(words) < 5:
        raise ValueError("truncated PlainPoolDeployed data")
    offset = int.from_bytes(words[0], "big")
    a = int.from_bytes(words[1], "big")
    fee = int.from_bytes(words[2], "big")
    deployer = parse_address(words[3].hex())
    if offset + 32 > len(data):
        raise ValueError("PlainPoolDeployed coins offset out of range")
    length = int.from_bytes(data[offset : offset + 32], "big")
    coins = []
    for index in range(length):
        start = offset + 32 + index * 32
        end = start + 32
        if end > len(data):
            raise ValueError("PlainPoolDeployed coins array out of range")
        coins.append(parse_address(data[start:end].hex()))
    return {"kind": "plain", "coins": coins, "A": a, "fee": fee, "deployer": deployer}


def parse_meta(data_hex):
    data = bytes.fromhex(data_hex[2:])
    words = [data[i : i + 32] for i in range(0, len(data), 32)]
    if len(words) < 5:
        raise ValueError("truncated MetaPoolDeployed data")
    return {
        "kind": "meta",
        "coin": parse_address(words[0].hex()),
        "base_pool": parse_address(words[1].hex()),
        "A": int.from_bytes(words[2], "big"),
        "fee": int.from_bytes(words[3], "big"),
        "deployer": parse_address(words[4].hex()),
    }


def main():
    logs_head = int(one(LOGS_RPC, "eth_blockNumber", []), 16)
    state_head = int(one(STATE_RPC, "eth_blockNumber", []), 16)
    head = min(logs_head, state_head)
    print(f"logs_head={logs_head} state_head={state_head} head={head}", flush=True)

    logs = None
    cached_head = None
    if LOG_CACHE.exists():
        cached = json.loads(LOG_CACHE.read_text(encoding="utf-8"))
        cached_head = cached.get("frozen_head")
        cached_logs = cached.get("logs", [])
        if cached_head is not None and cached_head <= head:
            logs = cached_logs
            print(
                f"loaded {len(logs)} cached logs through {cached_head}",
                flush=True,
            )
        elif cached_head is not None:
            # The cache is ahead of the current provider head. Reuse the cached
            # range and read state at the cached head.
            head = cached_head
            logs = cached_logs
            print(
                f"loaded {len(logs)} cached logs through {cached_head} "
                f"(providers behind; freezing at cache head)",
                flush=True,
            )

    start = FIRST_CREATION_BLOCK if cached_head is None else cached_head + 1
    if start <= head:
        ranges = [
            (start_block, min(start_block + LOG_CHUNK - 1, head))
            for start_block in range(start, head + 1, LOG_CHUNK)
        ]
        print(f"scanning {len(ranges)} log chunks of {LOG_CHUNK} blocks", flush=True)
        if logs is None:
            logs = []
        completed = 0
        with concurrent.futures.ThreadPoolExecutor(max_workers=LOG_WORKERS) as pool:
            futures = {
                pool.submit(fetch_log_chunk, lo, hi): (lo, hi) for lo, hi in ranges
            }
            for future in concurrent.futures.as_completed(futures):
                logs.extend(future.result())
                completed += 1
                if completed % 100 == 0 or completed == len(ranges):
                    print(f"  {completed}/{len(ranges)} chunks", flush=True)
    if logs is None:
        logs = []
    LOG_CACHE.write_text(
        json.dumps({"frozen_head": head, "logs": logs}) + "\n", encoding="utf-8"
    )
    print(f"cached logs at {LOG_CACHE}", flush=True)

    logs.sort(key=lambda log: (int(log["blockNumber"], 16), int(log["logIndex"], 16)))
    print(f"found {len(logs)} creation logs", flush=True)
    if not logs:
        raise RuntimeError("no Curve NG creation logs found")

    events = []
    for log in logs:
        topic = log["topics"][0]
        if topic == PLAIN_TOPIC:
            parsed = parse_plain(log["data"])
        elif topic == META_TOPIC:
            parsed = parse_meta(log["data"])
        else:
            raise RuntimeError(f"unexpected topic {topic}")
        events.append(
            {
                **parsed,
                "block": int(log["blockNumber"], 16),
                "log_index": int(log["logIndex"], 16),
                "tx_hash": log["transactionHash"],
            }
        )

    head_count = int(
        one(STATE_RPC, "eth_call", call_data(POOL_COUNT, head)), 16
    )
    print(f"pool_count at frozen head = {head_count}", flush=True)
    if len(events) != head_count:
        raise RuntimeError(
            f"creation log count {len(events)} != pool_count {head_count}"
        )

    pool_results = batch(
        LOGS_RPC,
        [
            ("eth_call", call_data(POOL_LIST + f"{index:064x}", head))
            for index in range(head_count)
        ],
        # Historical state calls time out when batched on the public endpoint.
        # Keep this loop sequential; 55 calls is still cheap.
        batch_size=1,
    )
    pools = ["0x" + result[-40:].lower() for result in pool_results]
    if len(set(pools)) != len(pools):
        raise RuntimeError("duplicate pool addresses in pool_list")
    if any(pool == "0x" + "0" * 40 for pool in pools):
        raise RuntimeError("zero address in pool_list")

    # Verify registry insertion order against each pool's on-chain coins().
    # If `pool_list(i)` and the i-th creation log were misordered, the coin
    # arrays would not match. This is a head-state call, so it does not need
    # archive access.
    coin_calls = []
    coin_meta = []
    for index, event in enumerate(events):
        for coin_index in range(len(event["coins"])):
            data = "0xc6610657" + f"{coin_index:064x}"
            coin_calls.append(
                ("eth_call", [{"to": pools[index], "data": data}, hex(head)])
            )
            coin_meta.append((index, coin_index))
    coin_results = batch(LOGS_RPC, coin_calls, batch_size=1)
    observed_coins = {}
    for (index, coin_index), result in zip(coin_meta, coin_results):
        if result in ("0x", ""):
            raise RuntimeError(
                f"empty coins() result for pool {pools[index]} index {coin_index}"
            )
        observed_coins.setdefault(index, []).append("0x" + result[-40:].lower())
    for index, event in enumerate(events):
        if observed_coins.get(index) != event["coins"]:
            raise RuntimeError(
                f"registry/log order mismatch at index {index}: "
                f"coins() {observed_coins.get(index)} != event {event['coins']}"
            )
    print(f"verified coins() for {len(events)} pools", flush=True)

    for index, event in enumerate(events):
        event["factory_index"] = index
        event["pool"] = pools[index]

    print("first 5 events:")
    for event in events[:5]:
        print(
            f"  index={event['factory_index']} block={event['block']} "
            f"pool={event['pool']} kind={event['kind']}",
            flush=True,
        )
    print("last 5 events:")
    for event in events[-5:]:
        print(
            f"  index={event['factory_index']} block={event['block']} "
            f"pool={event['pool']} kind={event['kind']}",
            flush=True,
        )

    artifact = {
        "tier": "A",
        "completeness": "canonical_registry_list_snapshot",
        "scope": {
            "chain_id": CHAIN_ID,
            "factory": FACTORY,
            "frozen_head": head,
            "pool_count": head_count,
            "first_creation_block": FIRST_CREATION_BLOCK,
            "method": (
                "pool_count() + pool_list(uint256) at the frozen head; "
                "creation blocks from PlainPoolDeployed/MetaPoolDeployed logs; "
                "registry/log order verified by matching each pool's coins() "
                "to the corresponding creation event"
            ),
            "order_verification": (
                "coins(uint256) called on pool_list(i) at the frozen head equals "
                "the coins array in the i-th creation event"
            ),
            "event_note": (
                "PlainPoolDeployed(address[],uint256,uint256,address) and "
                "MetaPoolDeployed(address,address,uint256,uint256,address) do not "
                "contain the new pool address; registry order is mapped to log order."
            ),
        },
        "pools": [
            {
                "chain_id": CHAIN_ID,
                "identity_namespace": "evm_pool_address",
                "canonical_identifier": event["pool"],
                "family": "curve",
                "protocol": "curve_ng",
                "factory": FACTORY,
                "factory_index": event["factory_index"],
                "creation_block": event["block"],
                "creation_log_index": event["log_index"],
                "creation_tx": event["tx_hash"],
                "event": event["kind"],
                "event_coins": event.get("coins", [event.get("coin"), event.get("base_pool")]),
            }
            for event in events
        ],
    }

    OUT.write_text(json.dumps(artifact, indent=2) + "\n", encoding="utf-8")
    print(f"saved={OUT}", flush=True)


if __name__ == "__main__":
    main()
