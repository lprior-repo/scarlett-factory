// Generates parity/remote.json by running the ORIGINAL pinned @ai-sdk packages from the
// installed lab dist (@ai-sdk/openai-compatible 3.0.97, @ai-sdk/openai 4.0.126) with a
// capturing fetch stub, so the recorded request headers and body bytes are real.
// usage: node gen-remote-oracle.mjs <node_modules dir> > parity/remote.json
// The recorded User-Agent carries the runtime segment `node.js/<major>`; the shipped app
// runs on Node 24, so the capture must too.
if (!process.version.startsWith("v24.")) {
  throw new Error(`run under Node 24 (shipped runtime); got ${process.version}`);
}
const nm = process.argv[2];
if (!nm) throw new Error("usage: node gen-remote-oracle.mjs <node_modules dir>");

const { createOpenAICompatible } = await import(`${nm}/@ai-sdk/openai-compatible/dist/index.js`);
const { createOpenAI } = await import(`${nm}/@ai-sdk/openai/dist/index.js`);

const values = ["alpha", "beta gamma"];
// Lone surrogates, control characters, quotes, backslashes and U+2028: the original's
// JSON.stringify escapes the controls and lone surrogates and leaves the rest raw.
const escapedValues = ["x\ud800y\udc00\u0000\u001f\"\\/\u2028", "😀\ud83d\b\f\n\r\t\u007f"];
const units = (s) => Array.from({ length: s.length }, (_, i) => s.charCodeAt(i));
const reply = {
  data: [
    { embedding: [0.25, -0.5, 1], index: 0 },
    { embedding: [0.5, -0.5, 1], index: 1 },
  ],
  usage: { prompt_tokens: 3, total_tokens: 3 },
};

async function capture(factory, modelId, apiKey, inputs = values) {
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
  const result = await model.doEmbed({ values: inputs });
  return {
    request: { ...seen, model: modelId, inputUnits: inputs.map(units) },
    embeddings: result.embeddings,
  };
}

const compat = await capture(
  (o) => createOpenAICompatible({ name: "fixture", ...o }),
  "embed-small",
  "sk-fixture",
);
const openai = await capture(createOpenAI, "text-embedding-3-small", "sk-openai-fixture");
const compatEscaped = await capture(
  (o) => createOpenAICompatible({ name: "fixture", ...o }),
  "embed-small",
  "sk-fixture",
  escapedValues,
);

// The header set the original sends is recorded verbatim; the body is the exact bytes.
for (const side of [compat, openai, compatEscaped]) {
  if (side.request.body === undefined) throw new Error("no body captured");
}

const pick = (side) => ({
  request: {
    method: side.request.method,
    url: side.request.url,
    headers: side.request.headers,
    body: side.request.body,
    model: side.request.model,
    inputUnits: side.request.inputUnits,
  },
  embeddings: side.embeddings,
});
const out = { compat: pick(compat), openai: pick(openai), compatEscaped: pick(compatEscaped) };
process.stdout.write(JSON.stringify(out, null, 1) + "\n");
