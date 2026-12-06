import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { resolve } from 'node:path';
import { pathToFileURL } from 'node:url';
import { runInNewContext } from 'node:vm';

// Run with en-US locale in the network-unshared parity lab; use only synthetic grants.
assert.ok(process.argv[2], 'pass the pinned node_modules path');
const file = path => resolve(process.argv[2], path);
const original = path => import(pathToFileURL(file(path)).href);
const [{ credentialLabel, getAuthProviderId }, { withCodexFastModels }, { getModelReasoningOptions }] = await Promise.all([
  original('@mastra/factory/dist/routes/provider-credentials.js'),
  original('@mastra/code-sdk/dist/providers/model-ids.js'),
  original('@mastra/core/dist/llm/index.js'),
]);
const source = await readFile(file('@mastra/factory/dist/routes/config.js'), 'utf8');
function excerpt(first, after) {
  const start = source.indexOf(first);
  const end = source.indexOf(after, start + 1);
  assert.ok(start >= 0 && end > start, `source boundaries missing: ${first}`);
  return source.slice(start, end);
}
const { buildModelCatalog, buildProviderAccess } = runInNewContext(`
${excerpt('async function listCatalogModels(', '/**\n* Build a deduplicated')}
${excerpt('const DEPLOYMENT_MODEL_PROVIDERS =', '/**\n* The tenant credentials a session')}
({ buildModelCatalog, buildProviderAccess })`, {
  AMAZON_BEDROCK_GATEWAY_ID: 'amazon-bedrock',
  GOOGLE_VERTEX_GATEWAY_ID: 'google-vertex',
  credentialLabel,
  getAuthProviderId,
  getModelReasoningOptions,
  withCodexFastModels,
});
const fixture = JSON.parse(await readFile(new URL('./factory-model-projection.json', import.meta.url), 'utf8'));
const input = {
  controller: { listAvailableModels: async () => fixture.models },
  tenantCredentials: fixture.tenant_credentials.map(({ provider, scope, kind }) => ({
    provider,
    scope,
    credential: kind === 'api_key' ? { type: kind, key: 'synthetic-do-not-use' } : { type: kind },
  })),
  deploymentProviders: new Set(fixture.deployment_providers),
  listCustomProviders: async () => fixture.custom_providers,
};
const access = await buildProviderAccess(input);
for (const { provider, access: expected } of fixture.provider_access) assert.equal(access[provider], expected, provider);
const reasoning = Object.fromEntries(fixture.models.flatMap(({ id }) => {
  const options = typeof id === 'string' ? getModelReasoningOptions(id) : undefined;
  return options === undefined ? [] : [[id, options]];
}));
assert.ok(reasoning['openai/gpt-5.4'].length > 0, 'known model must supply actual controls');
assert.deepEqual(reasoning['openai/gpt-4o'], [], 'known non-reasoning model must supply an empty list');
assert.equal(reasoning['anthropic/claude-synthetic'], undefined, 'unknown model must omit controls');
console.log(JSON.stringify(await buildModelCatalog(input), null, 2));
