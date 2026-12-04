#!/usr/bin/env node
/**
 * Independently derive the Aerodrome V2 (Base) creation-window ground truth
 * from `PoolCreated` logs, mirroring the Avalanche creation-windows method.
 *
 * The Aerodrome V2 PoolFactory emits
 *   PoolCreated(address indexed token0, address indexed token1,
 *               bool indexed stable, address pool, uint256 allPoolsLength)
 * so the pool is the first non-indexed data word and `stable` is topics[3].
 *
 * This script writes two artifacts consumed by `pool_reference_bench`:
 *   --reference  a reference-pool file (`--reference`)
 *   --events     a windowed creation-event file (`--events`)
 *
 * Usage:
 *   node bench/reference/fetch_aerodrome_events_2026_12_04.mjs
 *   node bench/reference/fetch_aerodrome_events_2026_12_04.mjs \
 *     --from 64635000 --to 64635200 \
 *     --reference-out <pools.json> --events-out <events.json>
 */

import { writeFile } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";

const HERE = path.dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = path.resolve(HERE, "../..");

const RPC = "https://base-rpc.publicnode.com";
const CHAIN_ID = 8453;
const FACTORY = "0x420dd381b31aef6683db6b902084cb0ffece40da";
const TOPIC =
  "0x2128d88d14c80cb081c1252a5acff7a264671bf199ce226b53788fb26065005e";
const EVENT_SIGNATURE = "PoolCreated(address,address,bool,address,uint256)";
const NAME = "aerodrome-v2-64635000";
const CHUNK_BLOCKS = 500;

const cliArgs = process.argv.slice(2);
const flagValue = (name, fallback) => {
  const index = cliArgs.indexOf(name);
  return index >= 0 && cliArgs[index + 1] ? cliArgs[index + 1] : fallback;
};
const FROM = Number(flagValue("--from", "64635000"));
const TO = Number(flagValue("--to", "64635200"));
const REFERENCE_OUT = path.resolve(
  flagValue(
    "--reference-out",
    path.join(HERE, "aerodrome-base-creation-window-2026-12-04.json"),
  ),
);
const EVENTS_OUT = path.resolve(
  flagValue(
    "--events-out",
    path.join(HERE, "aerodrome-base-creation-events-2026-12-04.json"),
  ),
);

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const hex = (value) => `0x${value.toString(16)}`;
const rel = (file) => path.relative(REPO_ROOT, file).replaceAll("\\", "/");
const writeJson = async (file, value) =>
  writeFile(file, `${JSON.stringify(value, null, 2)}\n`, "utf8");

async function rpc(method, params, attempts = 6) {
  let last = "unknown error";
  for (let attempt = 0; attempt < attempts; attempt += 1) {
    try {
      const response = await fetch(RPC, {
        method: "POST",
        headers: {
          "content-type": "application/json",
          "user-agent": "mev-scout-aerodrome-evidence/1.0",
        },
        body: JSON.stringify({ jsonrpc: "2.0", id: 1, method, params }),
        signal: AbortSignal.timeout(60_000),
      });
      const body = await response.text();
      if (!response.ok) {
        throw new Error(`HTTP ${response.status}: ${body.slice(0, 200)}`);
      }
      const parsed = JSON.parse(body);
      if (parsed.error) throw new Error(JSON.stringify(parsed.error));
      return parsed.result;
    } catch (error) {
      last = String(error?.message ?? error);
      await sleep(Math.min(15_000, 750 * (attempt + 1)));
    }
  }
  throw new Error(`RPC ${method} failed: ${last}`);
}

const wordToAddress = (word) => `0x${word.slice(24)}`.toLowerCase();

function decodePoolCreated(log) {
  if (log.topics.length !== 4) {
    throw new Error(`unexpected PoolCreated topic count ${log.topics.length}`);
  }
  const data = log.data.startsWith("0x") ? log.data.slice(2) : log.data;
  const poolWord = data.slice(0, 64);
  const allPoolsLength = Number(BigInt(`0x${data.slice(64, 128)}`));
  return {
    block_number: Number(BigInt(log.blockNumber)),
    block_hash: log.blockHash,
    tx_hash: log.transactionHash.toLowerCase(),
    log_index: Number(BigInt(log.logIndex)),
    pair: wordToAddress(poolWord),
    token0: log.topics[1].slice(-40).toLowerCase(),
    token1: log.topics[2].slice(-40).toLowerCase(),
    stable: BigInt(log.topics[3]) === 1n,
    all_pools_length: allPoolsLength,
  };
}

async function eventsForWindow(fromBlock, toBlock) {
  const events = [];
  const seen = new Set();
  let start = fromBlock;
  while (start <= toBlock) {
    const end = Math.min(toBlock, start + CHUNK_BLOCKS - 1);
    const logs = await rpc("eth_getLogs", [
      {
        address: FACTORY,
        fromBlock: hex(start),
        toBlock: hex(end),
        topics: [TOPIC],
      },
    ]);
    for (const log of logs) {
      if (log.removed) continue;
      const event = decodePoolCreated(log);
      const key = `${event.tx_hash}:${event.log_index}`;
      if (seen.has(key)) continue;
      seen.add(key);
      events.push(event);
    }
    start = end + 1;
    await sleep(300);
  }
  events.sort(
    (a, b) => a.block_number - b.block_number || a.log_index - b.log_index,
  );
  return events;
}

async function main() {
  const events = await eventsForWindow(FROM, TO);
  const observedAt = new Date().toISOString().replace(/\.\d{3}Z$/, "Z");

  const reference = {
    tier: "A",
    completeness: "canonical_factory_events_window_scoped",
    chain_id: CHAIN_ID,
    protocol: "aerodrome",
    source_rpc: RPC,
    event_signature: EVENT_SIGNATURE,
    topic0: TOPIC,
    scope: {
      name: NAME,
      factory: FACTORY,
      from_block: FROM,
      to_block: TO,
      window_blocks: TO - FROM + 1,
    },
    derivation:
      "Aerodrome V2 PoolFactory PoolCreated logs over the bounded window; each factory emits exactly one event per pool.",
    pools: events.map((event) => ({
      chain_id: CHAIN_ID,
      identity_namespace: "evm_pool_address",
      canonical_identifier: event.pair,
      family: "aerodrome",
      protocol: "aerodrome",
    })),
  };

  const eventsFile = {
    generated_at: observedAt,
    source_rpc: RPC,
    event_signature: EVENT_SIGNATURE,
    topic0: TOPIC,
    chain_id: CHAIN_ID,
    factory: FACTORY,
    windows: [
      {
        name: NAME,
        factory: FACTORY,
        from_block: FROM,
        to_block: TO,
        events,
      },
    ],
  };

  await writeJson(REFERENCE_OUT, reference);
  await writeJson(EVENTS_OUT, eventsFile);
  console.log(
    JSON.stringify(
      {
        reference: rel(REFERENCE_OUT),
        events: rel(EVENTS_OUT),
        window: { from: FROM, to: TO, blocks: TO - FROM + 1 },
        event_count: events.length,
        pools: events.map((event) => ({
          block: event.block_number,
          pool: event.pair,
          stable: event.stable,
        })),
      },
      null,
      2,
    ),
  );
}

main().catch((error) => {
  console.error(error);
  process.exit(1);
});
