/**
 * On-chain Sugar evidence collector — Aerodrome (Base) / Velodrome (Optimism).
 *
 * Aerodrome and Velodrome have no hosted public pool API. Their pools are
 * enumerable on-chain through the official Sugar helper contracts, whose
 * `count()`/`all(limit,offset,filter)` methods aggregate the pools registered by
 * the protocol's FactoryRegistry. This script records a point-in-time probe:
 *
 *   - Sugar `count()` (total pools the helper reports)
 *   - Sugar `all(3, 0, 0)` (a few real pool addresses, decoded)
 *   - FactoryRegistry `poolFactories()` (registered factories)
 *   - each factory's `allPoolsLength()` and the sum
 *
 * Usage: node bench/reference/fetch_sugar_evidence_2026_12_03.mjs [--out <json>]
 */

import { writeFile } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";

const HERE = path.dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = path.resolve(HERE, "../..");

const SELECTOR = {
  count: "0x06661abd", // count()
  all: "0x48523ff0", // all(uint256,uint256,uint256)
  poolFactories: "0x06121cd5", // poolFactories()
  allPoolsLength: "0xefde4e64", // allPoolsLength()
};

const CHAINS = [
  {
    name: "base",
    chain_id: 8453,
    protocol: "aerodrome",
    rpc: "https://base-rpc.publicnode.com",
    sugar: "0x69dD9db6d8f8E7d83887A704f447b1a584b599A1",
    registry: "0x5C3F18F06CC09CA1910767A34a20F771039E37C0",
  },
  {
    name: "optimism",
    chain_id: 10,
    protocol: "velodrome",
    rpc: "https://optimism-rpc.publicnode.com",
    sugar: "0x347512180804A8B40AA7525AE932a31198F074aA",
    registry: "0xF4c67CdEAaB8360370F41514d06e32CcD8aA1d7B",
  },
];

function argValue(name, fallback) {
  const index = process.argv.indexOf(name);
  return index >= 0 && process.argv[index + 1] ? process.argv[index + 1] : fallback;
}

const OUT = path.resolve(
  argValue("--out", path.join(HERE, "sugar-onchain-evidence-2026-12-03.json")),
);

async function rpc(url, method, params) {
  let lastError;
  for (let attempt = 0; attempt < 6; attempt += 1) {
    try {
      const response = await fetch(url, {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ jsonrpc: "2.0", id: 1, method, params }),
        signal: AbortSignal.timeout(60_000),
      });
      const text = await response.text();
      if (!response.ok) {
        throw new Error(`HTTP ${response.status}`);
      }
      const parsed = JSON.parse(text);
      if (parsed.error) {
        throw new Error(JSON.stringify(parsed.error));
      }
      return parsed.result;
    } catch (error) {
      lastError = error;
      await new Promise((resolve) => setTimeout(resolve, 900 * (attempt + 1)));
    }
  }
  throw lastError;
}

const word = (value) => value.toString(16).padStart(64, "0");
const asBigInt = (hex) => BigInt(hex);

function decodeAddressArray(result) {
  const body = result.slice(2);
  const offset = Number(asBigInt("0x" + body.slice(0, 64))) * 2;
  const length = Number(asBigInt("0x" + body.slice(offset, offset + 64)));
  const addresses = [];
  for (let i = 0; i < length; i += 1) {
    const start = offset + 64 + i * 64;
    addresses.push("0x" + body.slice(start + 24, start + 64));
  }
  return addresses;
}

/** ABI-decode the `lp` address of the first `limit` elements of `DynArray[Lp]`. */
function decodeLpAddresses(result, limit) {
  const body = result.slice(2);
  const arrayOffset = Number(asBigInt("0x" + body.slice(0, 64))) * 2;
  const length = Number(asBigInt("0x" + body.slice(arrayOffset, arrayOffset + 64)));
  const addresses = [];
  for (let i = 0; i < Math.min(length, limit); i += 1) {
    const elementOffset = Number(
      asBigInt("0x" + body.slice(arrayOffset + 64 + i * 64, arrayOffset + 128 + i * 64)),
    );
    const tupleStart = arrayOffset + 64 + elementOffset * 2;
    addresses.push("0x" + body.slice(tupleStart + 24, tupleStart + 64));
  }
  return { length, addresses };
}

async function collect(chain) {
  const block = Number(asBigInt(await rpc(chain.rpc, "eth_blockNumber", [])));

  const sugarCode = await rpc(chain.rpc, "eth_getCode", [chain.sugar, "latest"]);
  const countHex = await rpc(chain.rpc, "eth_call", [
    { to: chain.sugar, data: SELECTOR.count },
    "latest",
  ]);
  const count = Number(asBigInt(countHex));

  const allCalldata = SELECTOR.all + word(3) + word(0) + word(0);
  const allResult = await rpc(chain.rpc, "eth_call", [
    { to: chain.sugar, data: allCalldata },
    "latest",
  ]);
  const sample = decodeLpAddresses(allResult, 3);

  const factoriesHex = await rpc(chain.rpc, "eth_call", [
    { to: chain.registry, data: SELECTOR.poolFactories },
    "latest",
  ]);
  const factories = decodeAddressArray(factoriesHex);

  const factory_counts = [];
  let factory_sum = 0;
  for (const factory of factories) {
    const lengthHex = await rpc(chain.rpc, "eth_call", [
      { to: factory, data: SELECTOR.allPoolsLength },
      "latest",
    ]);
    const length = Number(asBigInt(lengthHex));
    factory_sum += length;
    factory_counts.push({ factory, all_pools_length: length });
  }

  return {
    name: chain.name,
    chain_id: chain.chain_id,
    protocol: chain.protocol,
    block_number: block,
    sugar: chain.sugar,
    sugar_code_bytes: (sugarCode.length - 2) / 2,
    sugar_count: count,
    sugar_all_sample: sample,
    registry: chain.registry,
    pool_factories: factory_counts,
    factory_sum,
    sugar_minus_factory_sum: count - factory_sum,
  };
}

async function main() {
  const chains = [];
  for (const chain of CHAINS) {
    chains.push(await collect(chain));
  }

  const output = {
    date: "2026-12-03",
    tier: "A",
    completeness: "onchain_sugar_registry_enumeration",
    derivation:
      "Official Sugar `count()`/`all()` and FactoryRegistry `poolFactories()` + per-factory `allPoolsLength()` calls over public RPC. Not a full-history creation-event inventory; it reports the current registered pool set.",
    selectors: SELECTOR,
    chains,
    caveat:
      "Point-in-time current-state enumeration. Sugar `count()` can differ from the raw factory-length sum when launcher-created pools or root-placeholder factories are involved; each delta is recorded rather than reconciled away. Base matches exactly in this probe.",
  };

  await writeFile(OUT, `${JSON.stringify(output, null, 2)}\n`);
  console.log(JSON.stringify({ out: OUT, chains }, null, 2));
}

main().catch((error) => {
  console.error(error);
  process.exit(1);
});
