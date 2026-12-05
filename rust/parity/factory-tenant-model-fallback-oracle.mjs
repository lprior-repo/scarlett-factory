import assert from 'node:assert/strict';
import { resolve } from 'node:path';
import { pathToFileURL } from 'node:url';

const modules = process.argv[2];
assert.ok(modules, 'pass the shipped app node_modules');
const {
  registerTenantCredentialResolver,
  resetTenantCredentialResolverForTests,
  resolveTenantProviderDefaultModel,
} = await import(pathToFileURL(resolve(modules, '@mastra/factory/dist/routes/tenant-credentials.js')).href);

const fable = 'anthropic/claude-fable-5';
const sol = 'openai/gpt-5.6-sol';
const gateway = 'mastra/anthropic/claude-opus-5.5';
const kimi = 'kimi-code-plan-cn/kimi-for-coding';
const fixtureTenant = { orgId: 'fallback-org', userId: 'fallback-user', credentialScope: 'user' };
const cases = [
  { name: 'unregistered', state: 'unregistered', configured: 'configured/model', catalog: ['configured/model'] },
  { name: 'freshness-failed', state: 'error', configured: 'configured/model', catalog: ['configured/model'] },
  { name: 'no-connected-provider', configured: 'configured/model' },
  { name: 'first-connected-by-sdk-order', available: ['mastra-gateway', 'openai-codex', 'xai', 'anthropic'], catalog: [sol, gateway, fable] },
  { name: 'openai-credential-alias', available: ['anthropic', 'openai-codex'], configured: 'openai/current', catalog: [fable, 'openai/current'] },
  { name: 'openai-display-id-is-not-a-credential', available: ['anthropic', 'openai'], configured: 'openai/current', catalog: [fable, 'openai/current'] },
  { name: 'kimi-credential-alias', available: ['anthropic', 'kimi-for-coding'], configured: kimi, catalog: [fable, kimi] },
  { name: 'gateway-credential-alias', available: ['mastra-gateway', 'xai'], configured: 'mastra/google/current', catalog: [gateway, 'mastra/google/current'] },
  { name: 'deployment-retains-current', deployment: ['amazon-bedrock'], available: ['anthropic'], configured: 'amazon-bedrock/current', catalog: ['amazon-bedrock/current', fable] },
  { name: 'deployment-not-a-connected-default', deployment: ['anthropic'], catalog: [fable] },
  { name: 'foreign-credential-scope-excluded', otherScope: ['anthropic'], available: ['openai-codex'], catalog: [sol, fable] },
  { name: 'gateway-only', available: ['mastra-gateway'], catalog: [gateway] },
  { name: 'catalog-miss-does-not-fall-back-a-second-time', available: ['anthropic'], configured: 'configured/model', catalog: ['configured/model', `${fable}-suffix`] },
  { name: 'empty-current-is-not-a-provider', available: ['anthropic'], configured: '', catalog: [fable] },
  { name: 'configured-model-without-slash', available: ['anthropic'], configured: 'anthropic', catalog: ['anthropic'] },
  { name: 'openai-connected-model', available: ['openai-codex'], catalog: [sol] },
  { name: 'copilot-connected-model', available: ['github-copilot'], catalog: ['github-copilot/gpt-4.1'] },
  { name: 'kimi-connected-model', available: ['kimi-for-coding'], catalog: [kimi] },
  { name: 'xai-connected-model', available: ['xai'], catalog: ['xai/grok-4.5'] },
];

const records = (scope, ids) => ids.map(provider => ({ scope, provider, credential: { type: 'api_key', key: 'synthetic-not-usable' } }));
for (const input of cases) {
  const { state = 'fresh', available = [], deployment = [], otherScope = [], configured, catalog = [] } = input;
  resetTenantCredentialResolverForTests();
  const listFailed = new Error('synthetic credential snapshot read failed');
  if (state !== 'unregistered') {
    registerTenantCredentialResolver({
      ensureReady: async () => {},
      listCredentials: async () => {
        if (state === 'error') throw listFailed;
        return [...records('user', available), ...records('org', otherScope)];
      },
    }, new Set(deployment));
  }
  let resolved;
  let resolverFailed = false;
  try {
    resolved = await resolveTenantProviderDefaultModel(fixtureTenant, configured);
  } catch (error) {
    assert.equal(error, listFailed);
    resolverFailed = true;
  }
  // The HTTP handler catches resolver failures and compares the selected ID verbatim.
  const candidate = resolved ?? configured ?? null;
  const fallback = catalog.find(id => id === candidate) ?? null;
  console.log(JSON.stringify({ ...input, state, candidate, fallback, resolverFailed }));
}
resetTenantCredentialResolverForTests();
