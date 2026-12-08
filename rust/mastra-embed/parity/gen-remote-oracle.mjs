// Generates parity/remote.json by running the ORIGINAL pinned @ai-sdk packages from the
// installed lab dist (@ai-sdk/openai-compatible 3.0.97, @ai-sdk/openai 4.0.126) with a
// capturing fetch stub, so the recorded request headers and body bytes are real.
// usage: node gen-remote-oracle.mjs <node_modules dir> > parity/remote.json
const nm = process.argv[2];
if (!nm) throw new Error("usage: node gen-remote-oracle.mjs <node_modules dir>");

const { createOpenAICompatible } = await import(`${nm}/@ai-sdk/openai-compatible/dist/index.js`);
const { createOpenAI } = await import(`${nm}/@ai-sdk/openai/dist/index.js`);

const values = ["alpha", "beta gamma"];
const reply = {
  data: [
    { embedding: [0.25, -0.5, 1], index: 0 },
    { embedding: [0.5, -0.5, 1], index: 1 },
  ],
  usage: { prompt_tokens: 3, total_tokens: 3 },
};

async function capture(factory, modelId, apiKey) {
  let seen;
  const fetch = async (url, init) => {
    const headers = {};
    new Headers(init.headers).forEach((v, k) => {
      headers[k] = v;
    });
    seen = { method: init.method, url: new URL(url).pathname, headers, body: init.body };
    return new Response(JSON.stringify(reply), {
      status: 200,
      headers: { "content-type": "application/json" },
    });
  };
  const provider = factory({ apiKey, baseURL: "https://fixture.invalid/v1", fetch });
  const model = provider.embeddingModel(modelId);
  const result = await model.doEmbed({ values });
  return { request: seen, embeddings: result.embeddings };
}

const compat = await capture(
  (o) => createOpenAICompatible({ name: "fixture", ...o }),
  "embed-small",
  "sk-fixture",
);
const openai = await capture(createOpenAI, "text-embedding-3-small", "sk-openai-fixture");

// The header set the original sends is recorded verbatim; the body is the exact bytes.
for (const side of [compat, openai]) {
  if (side.request.body === undefined) throw new Error("no body captured");
}

const out = {
  compat: { request: { method: compat.request.method, url: compat.request.url, headers: compat.request.headers, body: compat.request.body }, embeddings: compat.embeddings },
  openai: { request: { method: openai.request.method, url: openai.request.url, headers: openai.request.headers, body: openai.request.body }, embeddings: openai.embeddings },
};
process.stdout.write(JSON.stringify(out, null, 1) + "\n");
