#!/usr/bin/env node
/**
 * Independent head-block cross-check for the exhaustive Aerodrome V2
 * enumeration run on Base. It reads allPoolsLength() and three
 * allPools(uint256) samples from a separate RPC client, so the scanner's
 * declared count and array endpoints can be compared against raw eth_call.
 *
 * This is a spot check, not an independently enumerated full address list.
 *
 * Usage:
 *   node bench/reference/fetch_aerodrome_enumeration_head_2026_12_04.mjs [--block 65951688]
 */

import { writeFile } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";

const HERE = path.dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = path.resolve(HERE, "../..");
const RPC = "https://base-rpc.publicnode.com";
const FACTORY = "0x420dd381b31aef6683db6b902084cb0ffece40da";
const OUT = path.join(HERE, "aerodrome-base-enumeration-head-2026-12-04.json");
const cliArgs = process.argv.slice(2);
const blockFlag = cliArgs.indexOf("--block");
const BLOCK = blockFlag >= 0 ? Number(cliArgs[blockFlag + 1]) : 65_951_688;

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const hex = (value) => `0x${value.toString(16)}`;
const rel = (file) => path.relative(REPO_ROOT, file).replaceAll("\\", "/");
const word = (value) => BigInt(value).toString(16).padStart(64, "0");

async function rpc(method, params, attempts = 6) {
  let last = "unknown error";
  for (let attempt = 0; attempt < attempts; attempt += 1) {
    try {
      const response = await fetch(RPC, {
        method: "POST",
        headers: {
          "content-type": "application/json",
          "user-agent": "mev-scout-aerodrome-enumeration-evidence/1.0",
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

async function call(data) {
  const result = await rpc("eth_call", [{ to: FACTORY, data }, hex(BLOCK)]);
  if (!result || result === "0x") throw new Error("empty eth_call result");
  return result;
}

// keccak256 signatures, pinned here so the script has no runtime dependency:
//   allPoolsLength()   -> 0xefde4e64
//   allPools(uint256)  -> 0x41d1de97
const LENGTH_SELECTOR = "0xefde4e64";
const POOL_AT_SELECTOR = "0x41d1de97";

const lengthRaw = await call(LENGTH_SELECTOR);
const count = Number(BigInt(lengthRaw));
if (!Number.isSafeInteger(count) || count <= 0) {
  throw new Error(`invalid allPoolsLength at ${BLOCK}: ${lengthRaw}`);
}
const indices = [0, Math.floor(count / 2), count - 1];
const samples = [];
for (const index of indices) {
  const raw = await call(`${POOL_AT_SELECTOR}${word(index)}`);
  samples.push({ index, address: `0x${raw.slice(-40).toLowerCase()}` });
}

await writeFile(
  OUT,
  `${JSON.stringify(
    {
      date: "2026-12-04",
      chain_id: 8453,
      protocol: "aerodrome_v2",
      factory: FACTORY,
      block: BLOCK,
      method: "eth_call allPoolsLength() + allPools(uint256) spot checks",
      all_pools_length: count,
      samples,
      caveat:
        "Spot checks only: this does not enumerate every pool address. It is an independent cross-check of the scanner's declared length and array endpoints.",
      script: rel(fileURLToPath(import.meta.url)),
    },
    null,
  )}\n`,
  "utf8",
);
console.log(`wrote ${rel(OUT)}: allPoolsLength=${count}, samples=${samples.length}`);
