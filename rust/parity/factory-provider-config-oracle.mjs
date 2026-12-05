import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { resolve } from 'node:path';
import { pathToFileURL } from 'node:url';

const packageRoot = resolve(process.argv[2] ?? 'node_modules');
const originalModule = await import(pathToFileURL(resolve(packageRoot, '@mastra/factory/dist/routes/config.js')).href);
const { listProviders } = originalModule;
assert.equal(typeof listProviders, 'function', 'use the installed Factory route export');

const fixturePath = new URL('./factory-provider-config-inputs.jsonl', import.meta.url);
const fixtures = (await readFile(fixturePath, 'utf8')).trim().split('\n').map(JSON.parse);
const environmentNames = new Set([
  'MASTRA_GATEWAY_API_KEY',
  ...fixtures.flatMap(fixture => fixture.models.map(model => model.apiKeyEnvVar).filter(Boolean)),
]);
const receipts = [];
for (const fixture of fixtures) {
  environmentNames.forEach(name => delete process.env[name]);
  if (fixture.serverGatewayKey) process.env.MASTRA_GATEWAY_API_KEY = 'synthetic-present';
  fixture.models.forEach(model => {
    if (model.apiKeyEnvVar && model.environmentKeyPresent) {
      process.env[model.apiKeyEnvVar] = 'synthetic-present';
    }
  });
  const models = fixture.models.map(({ environmentKeyPresent, ...model }) => {
    if (model.apiKeyEnvVar === null) delete model.apiKeyEnvVar;
    return model;
  });
  const records = fixture.tenantCredentials?.map(record => ({
    provider: record.provider,
    scope: record.scope,
    credential: { type: record.credentialType },
    ...(record.refreshFailed ? { refreshFailedAt: 1 } : {}),
  }));
  const authStorage = {
    isLoggedIn: provider => fixture.localCredentials?.loggedInProviders?.includes(provider) ?? false,
    hasStoredApiKey: provider => fixture.localCredentials?.storedApiKeyProviders?.includes(provider) ?? false,
  };
  const listCustomProviders = fixture.listCustomProvidersFails
    ? async () => { throw new Error('synthetic list failure'); }
    : async () => (fixture.customProviders ?? []).map(({ providerId, scope }) => ({ record: { providerId }, scope }));
  const providers = await listProviders({
    controller: { listAvailableModels: async () => models },
    authStorage,
    tenantCredentials: records,
    deploymentProviders: new Set(fixture.deploymentProviders ?? []),
    listCustomProviders: fixture.customProviders || fixture.listCustomProvidersFails ? listCustomProviders : undefined,
    connectWithMastraAccount: fixture.connectWithMastraAccount ?? false,
  });
  receipts.push({ name: fixture.name, providers });
}
process.stdout.write(`${receipts.map(JSON.stringify).join('\n')}\n`);
