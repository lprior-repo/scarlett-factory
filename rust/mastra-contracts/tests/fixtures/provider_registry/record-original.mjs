// Records the shipped @mastra/core registry refresh (models.dev + Netlify gateways) against
// a local HTTP fixture server. Usage:
//   MASTRA_CORE_DIST=<lab>/node_modules/@mastra/core/dist node record-original.mjs <outDir>
//   (add RECORD_MASTRA_GATEWAY=1 with MASTRA_GATEWAY_API_KEY and optionally MASTRA_GATEWAY_VERSION for the Gateway)
// Writes <outDir>/{global-provider-registry.json,dist-provider-registry.json,
// provider-types.generated.d.ts,capabilities/*.json}. Node 24 (lab default).
import fs from "node:fs";
import http from "node:http";
import os from "node:os";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const dist = process.env.MASTRA_CORE_DIST;
const outDir = process.argv[2];
if (!dist || !outDir) throw new Error("need MASTRA_CORE_DIST and an output dir");

const routes = {
  "models.dev/api.json": fs.readFileSync(path.join(here, "models-dev-api.json")),
  "api.netlify.com/api/v1/ai-gateway/providers": fs.readFileSync(path.join(here, "netlify-providers.json")),
  "gateway-api.mastra.ai/v1/models": fs.readFileSync(path.join(here, "gateway-models-v2.json")),
};

const server = http.createServer((req, res) => {
  const body = routes[req.url.slice(1)];
  if (!body) {
    res.statusCode = 404;
    res.end();
    return;
  }
  res.setHeader("content-type", "application/json");
  res.end(body);
});
await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
const { port } = server.address();

// Redirect the hard-coded upstream URLs to the local server; everything else is untouched.
const realFetch = globalThis.fetch;
globalThis.fetch = (input, init) => {
  const url = new URL(String(input));
  return realFetch(`http://127.0.0.1:${port}/${url.host}${url.pathname}`, init);
};

const findChunk = (prefix) => {
  const name = fs.readdirSync(dist).find((file) => file.startsWith(prefix) && file.endsWith(".js"));
  if (!name) throw new Error(`no ${prefix}*.js in ${dist}`);
  return path.join(dist, name);
};
const netlify = await import(pathToFileURL(findChunk("netlify-")).href);
const generator = await import(pathToFileURL(findChunk("registry-generator-")).href);

// RECORD_MASTRA_GATEWAY=1 adds the third gateway, as syncGateways does (provider-registry-B9YvVrng.js:25229-25231).
// Its key and version come from MASTRA_GATEWAY_API_KEY / MASTRA_GATEWAY_VERSION in the environment.
const gateways = [new netlify.r({}), new netlify.t()];
if (process.env.RECORD_MASTRA_GATEWAY) {
  const mastra = await import(pathToFileURL(findChunk("provider-registry-")).href);
  gateways.push(new mastra.f());
}
const { providers, models, attachmentCapabilities, temperatureCapabilities, structuredOutputCapabilities, reasoningCapabilities, failedGateways } =
  await generator.fetchProvidersFromGateways(gateways);
if (failedGateways.length > 0) throw new Error(`gateways failed: ${failedGateways.join(",")}`);

const work = fs.mkdtempSync(path.join(os.tmpdir(), "mdr-record-"));
const globalJson = path.join(work, "global", "provider-registry.json");
const globalTypes = path.join(work, "global", "provider-types.generated.d.ts");
const distJson = path.join(work, "dist", "provider-registry.json");
const distTypes = path.join(work, "dist", "llm", "model", "provider-types.generated.d.ts");
const caps = [attachmentCapabilities, temperatureCapabilities, structuredOutputCapabilities, reasoningCapabilities];

await generator.writeRegistryFiles(globalJson, globalTypes, providers, models, ...caps, { includeModelsKey: true });
await generator.writeRegistryFiles(distJson, distTypes, providers, models, ...caps);

fs.mkdirSync(outDir, { recursive: true });
fs.copyFileSync(globalJson, path.join(outDir, "global-provider-registry.json"));
fs.copyFileSync(distJson, path.join(outDir, "dist-provider-registry.json"));
fs.copyFileSync(distTypes, path.join(outDir, "provider-types.generated.d.ts"));
fs.rmSync(path.join(outDir, "capabilities"), { recursive: true, force: true });
fs.cpSync(path.join(work, "dist", "capabilities"), path.join(outDir, "capabilities"), { recursive: true });
fs.rmSync(work, { recursive: true, force: true });
server.close();
console.log(`recorded ${Object.keys(providers).length} providers into ${outDir}`);
