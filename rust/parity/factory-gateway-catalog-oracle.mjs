import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { resolve } from 'node:path';
import { pathToFileURL } from 'node:url';
import { runInNewContext } from 'node:vm';

// Synthetic-only characterization against the pinned installed Mastra packages.
assert.ok(process.argv[2], 'pass the pinned node_modules path');
const nodeModules = resolve(process.argv[2]);
const importInstalled = path => import(pathToFileURL(resolve(nodeModules, path)).href);
const [{ f: MastraGateway, n: PROVIDER_REGISTRY }] = await Promise.all([
  importInstalled('@mastra/core/dist/provider-registry-B9YvVrng.js'),
]);
const openrouter = PROVIDER_REGISTRY.openrouter;
assert.ok(openrouter && Array.isArray(openrouter.models), 'installed core OpenRouter registry is available');

if (process.argv.includes('--v1-tsv')) {
  // The Rust parity fixture is the gateway's ordered v1 names plus its release dates.
  const gateway = new MastraGateway({ apiKey: 'synthetic-v1-key' });
  const catalog = (await gateway.fetchProviders()).mastra;
  assert.deepEqual(catalog.models, openrouter.models, 'v1 model ordering matches the bundled registry');
  for (const name of catalog.models) {
    const date = catalog.modelReleaseDates?.[name];
    assert.equal(typeof date, 'string', `v1 release date is present for ${name}`);
    process.stdout.write(`${name}\t${date}\n`);
  }
  process.exit(0);
}

const source = await readFile(resolve(nodeModules, '@mastra/factory/dist/routes/config.js'), 'utf8');
const start = source.indexOf('async function listCatalogModels(');
const end = source.indexOf('/**\n* Build a deduplicated', start + 1);
assert.ok(start >= 0 && end > start, 'installed Factory listCatalogModels source is found');
const listCatalogModels = runInNewContext(`${source.slice(start, end)}\nlistCatalogModels`, {
  MastraGateway,
  MASTRA_GATEWAY_CATALOG_PROVIDER: 'mastra',
});

const receipts = [];
const differential = [];
function errorReceipt(name, error, expected) {
  assert.ok(error instanceof Error, `${name} rejects with Error`);
  const actual = { name: error.name, message: error.message };
  assert.deepEqual(actual, expected, name);
  receipts.push({ name, error: actual });
}
function response(body, status = 200) {
  return new Response(typeof body === 'string' ? body : JSON.stringify(body), {
    status,
    headers: { 'content-type': 'application/json' },
  });
}
const v2Rows = [
  { id: 'clean/model-a', endpoints: ['chat'] },
  { id: 'clean/model-a', endpoints: ['chat', 'embeddings'] },
  { id: 'filtered/no-chat', endpoints: ['embeddings'] },
  { id: 'filtered/not-an-array', endpoints: 'chat' },
  null,
  7,
  { id: 9, endpoints: ['chat'] },
  { endpoints: ['chat'] },
  { id: 'filtered/no-endpoints' },
  { id: 'filtered/non-chat', endpoints: [null, 'completion'] },
];
const v2Ids = ['clean/model-a', 'clean/model-a'];

const savedEnv = {
  MASTRA_GATEWAY_VERSION: process.env.MASTRA_GATEWAY_VERSION,
  MASTRA_GATEWAY_API_KEY: process.env.MASTRA_GATEWAY_API_KEY,
  MASTRA_GATEWAY_URL: process.env.MASTRA_GATEWAY_URL,
};
function restoreEnv() {
  for (const [key, value] of Object.entries(savedEnv)) {
    if (value === undefined) delete process.env[key];
    else process.env[key] = value;
  }
}
async function captureGateway(name, { config = {}, env = {}, body, status = 200, expectedError, customFetch = true }) {
  restoreEnv();
  for (const [key, value] of Object.entries(env)) {
    if (value === undefined) delete process.env[key];
    else process.env[key] = value;
  }
  const input = {
    version: process.env.MASTRA_GATEWAY_VERSION ?? null,
    key: config.apiKey ?? process.env.MASTRA_GATEWAY_API_KEY ?? null,
    baseUrl: config.baseUrl ?? process.env.MASTRA_GATEWAY_URL ?? null,
    customFetch,
    body: typeof body === 'string' ? body : JSON.stringify(body),
    status,
  };
  const requests = [];
  const fetch = async (url, init) => {
    requests.push({
      url: String(url),
      method: init?.method ?? 'GET',
      headers: Object.fromEntries(new Headers(init?.headers).entries()),
      signalPresent: init?.signal instanceof AbortSignal,
      signalAborted: init?.signal?.aborted ?? null,
    });
    assert.ok(requests.length === 1, `${name} does not retry`);
    return response(body, status);
  };
  const previousFetch = globalThis.fetch;
  if (!customFetch) globalThis.fetch = fetch;
  const gateway = new MastraGateway(customFetch ? { ...config, customFetch: fetch } : config);
  try {
    const result = (await gateway.fetchProviders()).mastra;
    if (expectedError) throw new Error('expected gateway request to reject');
    differential.push({ name, input, expected: {
      request: requests[0] ?? null,
      result: requests.length === 0 ? 'bundled' : { models: result.models },
    } });
    return { catalog: result, requests };
  } catch (error) {
    if (!expectedError) throw error;
    const result = { name: error.name, message: error.message };
    const category = result.message.startsWith('Gateway model catalog unavailable (') ? `http_${status}`
      : result.message === 'Gateway model catalog has an invalid response' ? 'invalid_response'
      : result.name === 'SyntaxError' ? 'invalid_json'
      : result.message.includes('Missing MASTRA_GATEWAY_API_KEY') ? 'missing_key'
      : undefined;
    assert.ok(category, `${name} has a recognized installed error: ${error}`);
    differential.push({ name, input, expected: { request: requests[0] ?? null, result: { error: category } } });
    return { error: result, requests };
  } finally {
    globalThis.fetch = previousFetch;
  }
}

// Clean/duplicate/non-chat/invalid v2 rows: the core filters invalid rows, keeps chat rows,
// and intentionally preserves duplicate IDs and source order.
const valid = await captureGateway('v2-row-filter', {
  config: { apiKey: 'mskv2_synthetic', baseUrl: 'https://gateway.synthetic.test/root/v1///' },
  body: { data: v2Rows },
});
assert.deepEqual(valid.catalog.models, v2Ids);
assert.equal(valid.catalog.modelReleaseDates, undefined);
assert.deepEqual(valid.requests.map(({ url }) => url), ['https://gateway.synthetic.test/root/v1/models']);
assert.equal(valid.requests[0].method, 'GET');
assert.equal(valid.requests[0].headers['x-memory-gateway-authorization'], 'Bearer mskv2_synthetic');
assert.equal(valid.requests[0].signalPresent, true);
assert.equal(valid.requests[0].signalAborted, false);
receipts.push({ name: 'v2-row-filter-and-get-contract', result: {
  models: valid.catalog.models,
  modelReleaseDates: valid.catalog.modelReleaseDates ?? null,
  request: valid.requests[0],
} });

const malformedCases = [
  ['v2-missing-data', {}, { name: 'Error', message: 'Gateway model catalog has an invalid response' }],
  ['v2-array-envelope', [], { name: 'Error', message: 'Gateway model catalog has an invalid response' }],
  ['v2-wrong-data-type', { data: {} }, { name: 'Error', message: 'Gateway model catalog has an invalid response' }],
  ['v2-invalid-json', '{not-json', null],
];
for (const [name, body, error] of malformedCases) {
  const result = await captureGateway(name, {
    config: { apiKey: 'msk-gateway-synthetic' }, body, expectedError: true,
  });
  if (error) assert.deepEqual(result.error, error, name);
  else assert.equal(result.error.name, 'SyntaxError', name);
  receipts.push({ name, error: result.error, requests: result.requests });
}

const unavailable = await captureGateway('v2-http-non-ok', {
  config: { apiKey: 'msk-gateway-synthetic' }, status: 503, body: { message: 'synthetic outage' }, expectedError: true,
});
errorReceipt('v2-http-non-ok', Object.assign(new Error(unavailable.error.message), { name: unavailable.error.name }), {
  name: 'Error', message: 'Gateway model catalog unavailable (503)',
});
receipts[receipts.length - 1].requests = unavailable.requests;

// Invoke the actual Factory wrapper with process-global fetch replaced only for this call.
// The in-process transport captures the request and returns seeded synthetic gateway rows.
const factoryEnv = {
  MASTRA_GATEWAY_VERSION: process.env.MASTRA_GATEWAY_VERSION,
  MASTRA_GATEWAY_API_KEY: process.env.MASTRA_GATEWAY_API_KEY,
};
const previousFetch = globalThis.fetch;
const factoryRequests = [];
process.env.MASTRA_GATEWAY_VERSION = 'v2';
process.env.MASTRA_GATEWAY_API_KEY = 'mskv2_factory_synthetic';
globalThis.fetch = async (url, init) => {
  factoryRequests.push({ url: String(url), method: init?.method ?? 'GET', authorization: new Headers(init?.headers).get('authorization') });
  return response({ data: v2Rows });
};
let gatewayFactory;
try {
  gatewayFactory = await listCatalogModels(
    { listAvailableModels: async () => [{ id: 'existing/model', provider: 'existing' }] },
    [{ provider: 'synthetic', scope: 'user' }],
  );
} finally {
  globalThis.fetch = previousFetch;
  for (const [key, value] of Object.entries(factoryEnv)) {
    if (value === undefined) delete process.env[key];
    else process.env[key] = value;
  }
}
assert.deepEqual(Array.from(gatewayFactory.slice(1), model => ({ ...model })), v2Ids.map(modelName => ({
  id: `mastra/${modelName}`, provider: 'mastra', modelName, hasApiKey: false, releaseDate: undefined,
})));
assert.deepEqual(factoryRequests, [{
  url: 'https://gateway-api.mastra.ai/v1/models',
  method: 'GET',
  authorization: 'Bearer mskv2_factory_synthetic',
}]);
receipts.push({ name: 'factory-listCatalogModels-v2-integration', result: gatewayFactory, request: factoryRequests[0] });

// Version selection: env v2 wins, both v2 key prefixes select v2, regular keys stay v1,
// and absent version/key use the bundled v1 catalog without making a request.
const versionCases = [
  ['version-env-v2', { env: { MASTRA_GATEWAY_VERSION: 'v2' }, config: { apiKey: 'synthetic-key' }, body: { data: v2Rows }, expected: v2Ids }],
  ['version-prefix-msk-gateway', { config: { apiKey: 'msk-gateway-synthetic' }, body: { data: v2Rows }, expected: v2Ids }],
  ['version-prefix-mskv2', { config: { apiKey: 'mskv2_synthetic' }, body: { data: v2Rows }, expected: v2Ids }],
  ['version-default-regular-key', { env: { MASTRA_GATEWAY_VERSION: undefined }, config: { apiKey: 'synthetic-key' }, body: { data: [] }, expected: openrouter.models, noRequest: true }],
  ['version-default-no-key', { env: { MASTRA_GATEWAY_VERSION: undefined, MASTRA_GATEWAY_API_KEY: undefined }, body: { data: [] }, expected: openrouter.models, noRequest: true }],
];
for (const [name, item] of versionCases) {
  const actual = await captureGateway(name, item);
  assert.deepEqual(actual.catalog.models, item.expected, name);
  assert.equal(actual.requests.length, item.noRequest ? 0 : 1, name);
  receipts.push({ name, result: { mode: item.noRequest ? 'v1' : 'v2', models: actual.catalog.models, requestCount: actual.requests.length } });
}

// Exact endpoint composition: default, environment URL with trailing slashes and /v1,
// and configured baseUrl all use /v1/models once (without doubled /v1).
for (const [name, env, config, url] of [
  ['base-default', {}, { apiKey: 'mskv2_synthetic' }, 'https://gateway-api.mastra.ai/v1/models'],
  ['base-env-prefix', { MASTRA_GATEWAY_URL: 'https://env.synthetic.test/custom/v1///' }, { apiKey: 'mskv2_synthetic' }, 'https://env.synthetic.test/custom/v1/models'],
  ['base-configured', {}, { apiKey: 'mskv2_synthetic', baseUrl: 'https://configured.synthetic.test/custom/v1/' }, 'https://configured.synthetic.test/custom/v1/models'],
]) {
  const result = await captureGateway(name, { env, config, body: { data: [] } });
  assert.equal(result.requests[0].url, url, name);
  receipts.push({ name, result: { url: result.requests[0].url, method: result.requests[0].method } });
}

await captureGateway('v2-process-fetch-authorization', {
  config: { apiKey: 'msk-gateway-synthetic' }, body: { data: v2Rows }, customFetch: false,
});
await captureGateway('forced-v2-without-key', {
  env: { MASTRA_GATEWAY_VERSION: 'v2', MASTRA_GATEWAY_API_KEY: undefined },
  body: { data: [] }, expectedError: true,
});
await captureGateway('forced-v2-with-empty-configured-key', {
  env: { MASTRA_GATEWAY_VERSION: 'v2', MASTRA_GATEWAY_API_KEY: 'msk-gateway-synthetic' },
  config: { apiKey: '' }, body: { data: [] }, expectedError: true,
});

restoreEnv();
process.stdout.write(`${JSON.stringify({ schema: 'factory-gateway-catalog-oracle@1', seed: {
  clean_and_duplicate_chat_ids: v2Ids,
  non_chat_and_invalid_rows: v2Rows.length - v2Ids.length,
  http_status: 503,
  api_key: 'synthetic-only',
}, receipts, differential })}\n`);
