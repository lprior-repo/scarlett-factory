// Drives the original Mastra ModelsDevGateway.resolveLanguageModel (the production model resolver) against
// the Rust fake provider, so the recorded wire is exactly what the original sends. The host of each
// production base url is swapped for the fake; its path is kept, so SDK-appended paths match production.
// Usage: LAB=<lab checkout> FAKE_BASE=http://127.0.0.1:<port> node complete-text-wire-orig.mjs <providerId> <modelId> [apiKey]
import { pathToFileURL } from "node:url";
import { createRequire } from "node:module";
import { join } from "node:path";

// Base path of each SDK's default endpoint. The models.dev registry is not loaded offline, so production
// resolves these defaults; perplexity's SDK appends /v1/agent itself.
const SDK_DEFAULT_PATH = {
  openai: "/v1",
  anthropic: "/v1",
  google: "/v1beta",
  perplexity: "",
  vercel: "/v3/ai",
  "fireworks-ai": "/inference/v1",
  groq: "/openai/v1",
};

const lab = process.env.LAB;
const fake = process.env.FAKE_BASE;
const [providerId, modelId, apiKey = "k"] = process.argv.slice(2);
if (!lab || !fake || !providerId || !modelId) {
  console.error("LAB, FAKE_BASE, providerId, modelId are required");
  process.exit(2);
}
const require = createRequire(join(lab, "package.json"));
await import(pathToFileURL(require.resolve("@mastra/core")).href);
const dist = join(lab, "node_modules/@mastra/core/dist");
const { r: ModelsDevGateway } = await import(pathToFileURL(join(dist, "netlify-BT7R5zDf.js")).href);
const gateway = new ModelsDevGateway();
const productionBuildUrl = gateway.buildUrl.bind(gateway);
gateway.buildUrl = (routerId) => {
  const real = productionBuildUrl(routerId);
  const path = real ? new URL(real).pathname.replace(/\/$/, "") : SDK_DEFAULT_PATH[providerId];
  if (path === undefined) throw new Error(`no production base for ${providerId}`);
  return `${fake}/${providerId}${path}`;
};
const model = await gateway.resolveLanguageModel({
  modelId,
  providerId,
  apiKey,
  headers: {},
});
try {
  const result = await model.doGenerate({
    prompt: [
      { role: "system", content: "Name this session." },
      { role: "user", content: [{ type: "text", text: "Fix the login bug" }] },
    ],
  });
  console.log(JSON.stringify({ provider: model.provider, finish: result.finishReason }));
} catch (error) {
  // Error path: print what the original surfaces (name, message, status, type) for comparison.
  console.log(JSON.stringify({ error: { name: error.name, message: error.message, statusCode: error.statusCode, type: error.type, isRetryable: error.isRetryable } }));
}
