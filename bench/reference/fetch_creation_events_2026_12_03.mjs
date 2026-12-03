#!/usr/bin/env node
/**
 * Independently derive the Avalanche creation-window ground truth from
 * `PairCreated` logs. The 2026-12-02 reference was derived from factory
 * `allPairs(last_index)` enumeration; this script re-derives the same windows
 * from the emitted creation events and compares the two address sets.
 *
 * Usage:
 *   node bench/reference/fetch_creation_events_2026_12_03.mjs [YYYY-MM-DD]
 *   node bench/reference/fetch_creation_events_2026_12_03.mjs [YYYY-MM-DD] \
 *     --reference <windows.json> --out <events.json>
 *
 * When a reference window carries a `factory` field it is used directly;
 * otherwise the original three-window name map is used.
 */

import { readFile, writeFile } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";

const HERE = path.dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = path.resolve(HERE, "../..");
const cliArgs = process.argv.slice(2);
const DATE =
  cliArgs.find((arg) => /^\d{4}-\d{2}-\d{2}$/.test(arg)) ?? "2026-12-03";
const flagValue = (name, fallback) => {
  const index = cliArgs.indexOf(name);
  return index >= 0 && cliArgs[index + 1] ? cliArgs[index + 1] : fallback;
};
const REFERENCE = path.resolve(
  flagValue("--reference", path.join(HERE, "avalanche-creation-windows-2026-12-02.json")),
);
const OUT = path.resolve(
  flagValue("--out", path.join(HERE, `avalanche-creation-events-${DATE}.json`)),
);
const RPC = "https://avalanche-c-chain-rpc.publicnode.com";

// keccak256("PairCreated(address,address,address,uint256)")
const PAIR_CREATED_TOPIC =
  "0x0d3648bd0f6ba80134a33ba9275ac585d9d315f0ad8355cddefde31afa28d0e9";
const CHUNK_BLOCKS = 500;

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
          "user-agent": "mev-scout-creation-events/1.0",
        },
        body: JSON.stringify({ jsonrpc: "2.0", id: 1, method, params }),
        signal: AbortSignal.timeout(60_000),
      });
      const body = await response.text();
      if (!response.ok) throw new Error(`HTTP ${response.status}: ${body.slice(0, 200)}`);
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

function decodePairCreated(log) {
  if (log.topics.length !== 3) {
    throw new Error(`unexpected PairCreated topic count ${log.topics.length}`);
  }
  // PairCreated(address indexed token0, address indexed token1, address pair, uint256)
  const data = log.data.startsWith("0x") ? log.data.slice(2) : log.data;
  const pairWord = data.slice(0, 64);
  const pair = `0x${pairWord.slice(24)}`;
  const token0 = `0x${log.topics[1].slice(-40)}`;
  const token1 = `0x${log.topics[2].slice(-40)}`;
  return {
    block_number: Number(BigInt(log.blockNumber)),
    block_hash: log.blockHash,
    tx_hash: log.transactionHash.toLowerCase(),
    log_index: Number(BigInt(log.logIndex)),
    pair: pair.toLowerCase(),
    token0: token0.toLowerCase(),
    token1: token1.toLowerCase(),
  };
}

async function eventsForWindow(factory, fromBlock, toBlock) {
  const events = [];
  const seen = new Set();
  let start = fromBlock;
  while (start <= toBlock) {
    const end = Math.min(toBlock, start + CHUNK_BLOCKS - 1);
    const logs = await rpc("eth_getLogs", [
      {
        address: factory,
        fromBlock: hex(start),
        toBlock: hex(end),
        topics: [PAIR_CREATED_TOPIC],
      },
    ]);
    for (const log of logs) {
      if (log.removed) continue;
      const event = decodePairCreated(log);
      const key = `${event.tx_hash}:${event.log_index}`;
      if (seen.has(key)) continue;
      seen.add(key);
      events.push(event);
    }
    start = end + 1;
    await sleep(400);
  }
  events.sort(
    (a, b) => a.block_number - b.block_number || a.log_index - b.log_index,
  );
  return events;
}

async function main() {
  const reference = JSON.parse(await readFile(REFERENCE, "utf8"));
  const observedAt = new Date().toISOString().replace(/\.\d{3}Z$/, "Z");
  const factories = reference.scope.factories;

  // The 2026-12-02 report pairs each window with one factory by name.
  const factoryByWindow = {
    "lfj-v1": factories[0],
    sushiswap: factories[1],
    "pangolin-v2": factories[2],
  };

  const windows = [];
  for (const window of reference.scope.windows) {
    const factory = window.factory ?? factoryByWindow[window.name];
    if (!factory) {
      throw new Error(`no factory mapping for window ${window.name}`);
    }
    const events = await eventsForWindow(
      factory,
      window.from_block,
      window.to_block,
    );
    windows.push({
      name: window.name,
      factory,
      from_block: window.from_block,
      to_block: window.to_block,
      event_count: events.length,
      events,
    });
    console.log(
      `${window.name}: ${events.length} PairCreated event(s) ${window.from_block}..${window.to_block}`,
    );
  }

  const eventPairs = new Set(
    windows.flatMap((window) => window.events.map((event) => event.pair)),
  );
  const referencePairs = new Set(
    reference.pools.map((pool) => pool.canonical_identifier.toLowerCase()),
  );
  const referenceMissingEvents = [...referencePairs].filter(
    (pair) => !eventPairs.has(pair),
  );
  const eventsNotInReference = [...eventPairs].filter(
    (pair) => !referencePairs.has(pair),
  );
  const matched = referencePairs.size - referenceMissingEvents.length;

  const output = {
    generated_at: observedAt,
    source_rpc: RPC,
    event_signature: "PairCreated(address,address,address,uint256)",
    topic0: PAIR_CREATED_TOPIC,
    reference: rel(REFERENCE),
    scope: reference.scope,
    windows,
    reference_comparison: {
      reference_pools: referencePairs.size,
      event_pairs: eventPairs.size,
      matched,
      reference_missing_events: referenceMissingEvents,
      events_not_in_reference: eventsNotInReference,
      event_set_recall:
        referencePairs.size === 0 ? 1 : matched / referencePairs.size,
    },
  };

  const out = OUT;
  await writeJson(out, output);
  console.log(
    JSON.stringify(
      {
        out: rel(out),
        windows: windows.map((window) => ({
          name: window.name,
          events: window.event_count,
        })),
        reference_comparison: output.reference_comparison,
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
