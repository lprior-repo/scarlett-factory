// Records the request order and timing of the shipped `fetchProvidersFromGateways` when the models.dev gateway
// always fails (HTTP 500) and Netlify succeeds. Usage:
//   MASTRA_CORE_DIST=<lab>/node_modules/@mastra/core/dist node record-gateway-timing.mjs
// Writes expected/gateway-request-timing.json: each upstream request with its offset from the first request.
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const dist = process.env.MASTRA_CORE_DIST;
if (!dist) throw new Error("need MASTRA_CORE_DIST");

const findChunk = (prefix) => {
  const name = fs.readdirSync(dist).find((file) => file.startsWith(prefix) && file.endsWith(".js"));
  if (!name) throw new Error(`no ${prefix}*.js in ${dist}`);
  return path.join(dist, name);
};
const netlify = await import(pathToFileURL(findChunk("netlify-")).href);
const generator = await import(pathToFileURL(findChunk("registry-generator-")).href);

const netlifyBody = fs.readFileSync(path.join(here, "netlify-providers.json"));
const requests = [];
let start;
globalThis.fetch = async (input) => {
  const url = new URL(String(input));
  const gateway = url.host === "models.dev" ? "models.dev" : "netlify";
  const now = performance.now();
  start ??= now;
  requests.push({ gateway, offset_ms: Math.round(now - start) });
  if (gateway === "models.dev") {
    return new Response("", { status: 500, statusText: "Internal Server Error" });
  }
  return new Response(netlifyBody, { status: 200, headers: { "content-type": "application/json" } });
};

const { failedGateways } = await generator.fetchProvidersFromGateways([new netlify.r({}), new netlify.t()]);
const out = path.join(here, "expected", "gateway-request-timing.json");
fs.writeFileSync(out, `${JSON.stringify({ requests, failedGateways }, null, 2)}\n`);
console.log(`recorded ${requests.length} requests into ${out}`);
