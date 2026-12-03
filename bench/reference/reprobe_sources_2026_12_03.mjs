#!/usr/bin/env node
/**
 * Keyless re-probe of the verified Curve and PancakeSwap references, plus a
 * lightweight Curve NG registry re-check. Python is not available in this
 * environment, so this mirrors the existing Python collectors without adding
 * a runtime dependency.
 *
 * Usage: node bench/reference/reprobe_sources_2026_12_03.mjs [YYYY-MM-DD]
 */

import { readFile, writeFile } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";

const HERE = path.dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = path.resolve(HERE, "../..");
const DATE = process.argv[2] ?? "2026-12-03";
const OBSERVED_AT = new Date().toISOString().replace(/\.\d{3}Z$/, "Z");
const PREVIOUS_DATE = "2026-12-01";

const PANCAKE_BASE = "https://explorer.pancakeswap.com/api/cached/pools/list";
const PANCAKE_CHAINS = [
  ["bsc", 56],
  ["ethereum", 1],
  ["base", 8453],
  ["arbitrum", 42161],
  ["zksync", 324],
  ["opbnb", 204],
  ["linea", 59144],
  ["monad", 143],
];
const PANCAKE_PROTOCOLS = [
  "v2",
  "v3",
  "stable",
  "infinityBin",
  "infinityCl",
  "infinityStable",
];

const CURVE_SOURCES = [
  ["ethereum", 1, "main"],
  ["ethereum", 1, "crypto"],
  ["bsc", 56, "main"],
  ["bsc", 56, "crypto"],
  ["polygon", 137, "main"],
  ["polygon", 137, "crypto"],
  ["avalanche", 43114, "main"],
  ["avalanche", 43114, "crypto"],
  ["arbitrum", 42161, "main"],
  ["arbitrum", 42161, "crypto"],
  ["base", 8453, "main"],
  ["base", 8453, "crypto"],
  ["optimism", 10, "main"],
  ["optimism", 10, "crypto"],
];

const CURVE_NG_RPC = "https://api.avax.network/ext/bc/C/rpc";
const CURVE_NG_FACTORY = "0x1764ee18e8B3ccA4787249Ceb249356192594585";
const CURVE_NG_POOL_COUNT = "0x956aae3a";
const CURVE_NG_POOL_LIST = "0x3a1d5d8e";
const CURVE_NG_PREVIOUS = path.join(
  HERE,
  "curve-avalanche-ng-factory-2026-12-02.json",
);

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const rel = (file) => path.relative(REPO_ROOT, file).replaceAll("\\", "/");
const writeJson = async (file, value) =>
  writeFile(file, `${JSON.stringify(value, null, 2)}\n`, "utf8");

async function fetchText(url, attempts = 5) {
  let last = "unknown error";
  for (let attempt = 0; attempt < attempts; attempt += 1) {
    try {
      const response = await fetch(url, {
        headers: { "user-agent": "mev-scout-source-verification/1.0" },
        signal: AbortSignal.timeout(30_000),
      });
      const body = await response.text();
      if (response.status === 200) return { status: 200, body };
      last = `HTTP ${response.status}: ${body.slice(0, 200)}`;
      if ([429, 500, 502, 503, 504].includes(response.status)) {
        await sleep(Math.min(15_000, 1_000 * (attempt + 1)));
        continue;
      }
      return { status: response.status, body: last };
    } catch (error) {
      last = String(error?.message ?? error);
      await sleep(Math.min(15_000, 1_000 * (attempt + 1)));
    }
  }
  return { status: 0, body: last };
}

async function rpc(method, params, attempts = 6) {
  let last = "unknown error";
  for (let attempt = 0; attempt < attempts; attempt += 1) {
    try {
      const response = await fetch(CURVE_NG_RPC, {
        method: "POST",
        headers: {
          "content-type": "application/json",
          "user-agent": "mev-scout-bench/1.0",
        },
        body: JSON.stringify({
          jsonrpc: "2.0",
          id: 1,
          method,
          params,
        }),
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

function normalizePancakePool(protocol, chainId, row) {
  const id = row.id;
  let namespace;
  let identifier;
  if (typeof id === "string" && id.length === 66) {
    namespace = "evm_singleton_pool";
    identifier = `0x${id.slice(26)}:0x${id.slice(2)}`;
  } else if (typeof id === "string" && id.length === 42) {
    namespace = "evm_pool_address";
    identifier = id;
  } else {
    throw new Error(`unexpected Pancake id length: ${id}`);
  }
  return {
    chain_id: chainId,
    identity_namespace: namespace,
    canonical_identifier: identifier,
    tvl_usd: Number(row.tvlUSD ?? 0),
    family: "pancakeswap",
    protocol,
    fee_tier: row.feeTier ?? null,
    hook_address: row.hookAddress ?? null,
    token0: row.token0?.id ?? null,
    token1: row.token1?.id ?? null,
  };
}

async function probePancake() {
  const summary = [];
  for (const [chain, chainId] of PANCAKE_CHAINS) {
    for (const protocol of PANCAKE_PROTOCOLS) {
      const url = `${PANCAKE_BASE}?protocols=${protocol}&chains=${chain}&limit=100`;
      const { status, body } = await fetchText(url);
      const entry = {
        chain,
        chainId,
        protocol,
        url,
        status,
        observedAt: OBSERVED_AT,
      };
      const outName = `pancakeswap-${chain}-${protocol}-${DATE}.json`;
      if (status === 200) {
        const data = JSON.parse(body);
        const rows = data.rows ?? [];
        const pools = rows.map((row) => normalizePancakePool(protocol, chainId, row));
        const unique = new Set(pools.map((pool) => pool.canonical_identifier));
        entry.pools = rows.length;
        entry.uniquePools = unique.size;
        entry.hasNextPage = data.hasNextPage;
        entry.out = `bench/reference/${outName}`;
        await writeJson(path.join(HERE, outName), {
          tier: "B",
          completeness: "official_ranked_subset",
          observed_at: OBSERVED_AT,
          source: url,
          identity_fields: ["id"],
          pools,
        });
      } else {
        entry.pools = null;
        entry.uniquePools = null;
        entry.error = body.slice(0, 300);
        entry.out = null;
      }
      summary.push(entry);
      console.log(
        `pancake ${chain}/${protocol}: status=${status} rows=${entry.pools ?? "-"}`,
      );
      await sleep(500);
    }
  }
  const out = path.join(HERE, `pancakeswap-fetch-summary-${DATE}.json`);
  await writeJson(out, summary);
  return summary;
}

async function probeCurve() {
  const summary = [];
  for (const [chain, chainId, registry] of CURVE_SOURCES) {
    const url = `https://api.curve.finance/api/getPools/${chain}/${registry}`;
    const { status, body } = await fetchText(url);
    const entry = {
      chain,
      chainId,
      registry,
      url,
      status,
      pools: null,
      generatedTimeMs: null,
      out: null,
    };
    if (status === 200) {
      const data = JSON.parse(body);
      const rows = data.data?.poolData ?? [];
      const pools = rows.map((pool) => ({
        chain_id: chainId,
        identity_namespace: "evm_pool_address",
        canonical_identifier: pool.address,
        tvl_usd: Number(pool.usdTotal ?? 0),
        family: "curve",
      }));
      entry.pools = pools.length;
      entry.uniquePools = new Set(pools.map((pool) => pool.canonical_identifier)).size;
      entry.generatedTimeMs = data.generatedTimeMs ?? null;
      const outName = `curve-${chain}-${registry}-${DATE}.json`;
      entry.out = `bench/reference/${outName}`;
      await writeJson(path.join(HERE, outName), {
        tier: "B",
        completeness: "official_registry_subset",
        observed_at: OBSERVED_AT,
        source: url,
        identity_fields: ["address"],
        pools,
      });
    } else {
      entry.error = body.slice(0, 300);
    }
    summary.push(entry);
    console.log(`curve ${chain}/${registry}: status=${status} rows=${entry.pools ?? "-"}`);
    await sleep(500);
  }
  const out = path.join(HERE, `curve-fetch-summary-${DATE}.json`);
  await writeJson(out, summary);
  return summary;
}

function sourceMatrixEntryFromPancake(entry) {
  return {
    provider: "pancakeswap",
    chain: entry.chain,
    registry: entry.protocol,
    endpoint: entry.url,
    verification_status: entry.status === 200 ? "verified" : "unverified",
    http_status: entry.status,
    identity_fields: ["id"],
    pagination: "cursor-based (startCursor/endCursor/hasNextPage); server caps one page at 50 rows",
    limits: "official explorer ranked subset ordered by tvlUSD",
    freshness_field: "none in response; cached explorer snapshot",
    completeness_tier: "B",
    completeness_label: "official_ranked_subset",
    observed_at: OBSERVED_AT,
    notes:
      entry.status === 200
        ? `${entry.pools} canonical pool identities observed`
        : `HTTP ${entry.status}: ${entry.error ?? "probe failed"}`,
    evidence: entry.out,
  };
}

function sourceMatrixEntryFromCurve(entry) {
  return {
    provider: "curve",
    chain: entry.chain,
    endpoint: entry.url,
    verification_status: entry.status === 200 ? "verified" : "unverified",
    http_status: entry.status,
    identity_fields: ["address"],
    pagination: "single registry response; no pagination observed",
    limits: "registry subset only",
    freshness_field: "generatedTimeMs",
    completeness_tier: "B",
    completeness_label: "official_registry_subset",
    observed_at: OBSERVED_AT,
    notes:
      entry.status === 200
        ? `${entry.pools} canonical pool addresses observed`
        : `HTTP ${entry.status}: ${entry.error ?? "probe failed"}`,
    evidence: entry.out,
  };
}

async function buildSourceMatrix(pancake, curve) {
  const previousPath = path.join(HERE, `source-matrix-${PREVIOUS_DATE}.json`);
  const previous = JSON.parse(await readFile(previousPath, "utf8"));
  const pancakeByEndpoint = new Map(pancake.map((entry) => [entry.url, entry]));
  const curveByEndpoint = new Map(curve.map((entry) => [entry.url, entry]));

  const sources = previous.sources.map((source) => {
    if (source.provider === "pancakeswap") {
      const probed = pancakeByEndpoint.get(source.endpoint);
      return probed ? sourceMatrixEntryFromPancake(probed) : source;
    }
    if (source.provider === "curve") {
      const probed = curveByEndpoint.get(source.endpoint);
      return probed ? sourceMatrixEntryFromCurve(probed) : source;
    }
    return source;
  });

  const out = path.join(HERE, `source-matrix-${DATE}.json`);
  await writeJson(out, { observed_at: OBSERVED_AT, sources });
  return { out, sources };
}

async function probeCurveNg() {
  const previous = JSON.parse(await readFile(CURVE_NG_PREVIOUS, "utf8"));
  const headHex = await rpc("eth_blockNumber", []);
  const head = Number(BigInt(headHex));
  const countHex = await rpc("eth_call", [
    { to: CURVE_NG_FACTORY, data: CURVE_NG_POOL_COUNT },
    headHex,
  ]);
  const poolCount = Number(BigInt(countHex));
  console.log(`curve-ng head=${head} pool_count=${poolCount}`);

  const addresses = [];
  for (let index = 0; index < poolCount; index += 1) {
    const data = `${CURVE_NG_POOL_LIST}${index.toString(16).padStart(64, "0")}`;
    const result = await rpc("eth_call", [
      { to: CURVE_NG_FACTORY, data },
      headHex,
    ]);
    const address = `0x${result.slice(-40).toLowerCase()}`;
    if (address === `0x${"0".repeat(40)}`) {
      throw new Error(`zero address at pool_list(${index})`);
    }
    addresses.push(address);
    if (index % 10 === 0 || index + 1 === poolCount) {
      console.log(`curve-ng pool_list ${index + 1}/${poolCount}`);
    }
    await sleep(200);
  }

  if (new Set(addresses).size !== addresses.length) {
    throw new Error("duplicate addresses in Curve NG pool_list");
  }

  const expected = previous.pools.map((pool) =>
    pool.canonical_identifier.toLowerCase(),
  );
  const expectedSet = new Set(expected);
  const observedSet = new Set(addresses);
  const missing = [...expectedSet].filter((address) => !observedSet.has(address));
  const additional = [...observedSet].filter((address) => !expectedSet.has(address));
  const matched = expectedSet.size - missing.length;
  const recall = expectedSet.size === 0 ? 1 : matched / expectedSet.size;

  const reprobe = {
    chain_id: previous.scope.chain_id,
    factory: previous.scope.factory,
    observed_at: OBSERVED_AT,
    frozen_head: head,
    pool_count: poolCount,
    previous_reference: rel(CURVE_NG_PREVIOUS),
    previous_frozen_head: previous.scope.frozen_head,
    previous_pool_count: previous.scope.pool_count,
    matched,
    missing,
    additional,
    recall,
    source_rpc: CURVE_NG_RPC,
    method:
      "pool_count() + pool_list(uint256) at the current head; address-set comparison against the 2026-12-02 registry snapshot; creation-log and coins() verification were not repeated",
    caveat:
      "Registry-list re-probe only. The 2026-12-02 artifact remains the creation-log/coins()-verified snapshot; this file checks registry continuity, not deployment-event recall.",
  };
  await writeJson(
    path.join(HERE, `curve-avalanche-ng-reprobe-${DATE}.json`),
    reprobe,
  );

  const reference = {
    tier: "A",
    completeness: "canonical_registry_list_snapshot_reprobe",
    observed_at: OBSERVED_AT,
    source_rpc: CURVE_NG_RPC,
    scope: {
      chain_id: previous.scope.chain_id,
      factory: previous.scope.factory,
      frozen_head: head,
      pool_count: poolCount,
      first_creation_block: previous.scope.first_creation_block,
      method:
        "pool_count() + pool_list(uint256) at the frozen head (re-probe; creation logs not rescanned)",
    },
    pools: addresses.map((address, index) => ({
      chain_id: previous.scope.chain_id,
      identity_namespace: "evm_pool_address",
      canonical_identifier: address,
      family: "curve",
      protocol: "curve_ng",
      factory: previous.scope.factory,
      factory_index: index,
    })),
  };
  await writeJson(
    path.join(HERE, `curve-avalanche-ng-factory-${DATE}.json`),
    reference,
  );

  return { reprobe, reference };
}

async function main() {
  const pancakes = await probePancake();
  const curves = await probeCurve();
  const matrix = await buildSourceMatrix(pancakes, curves);
  const curveNg = await probeCurveNg();

  const pancakeOk = pancakes.filter((entry) => entry.status === 200).length;
  const curveOk = curves.filter((entry) => entry.status === 200).length;
  console.log(
    JSON.stringify(
      {
        observed_at: OBSERVED_AT,
        pancake_verified: `${pancakeOk}/${pancakes.length}`,
        curve_verified: `${curveOk}/${curves.length}`,
        source_matrix: rel(matrix.out),
        curve_ng: curveNg.reprobe,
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
