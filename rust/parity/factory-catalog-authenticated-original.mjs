// Run via run-factory-models-http-oracle.sh SHIPPED_FACTORY_APP --authenticated.
// The app and original storage exports share one disposable PostgreSQL database.
// The network namespace cannot reach real gateways or custom-provider endpoints.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { resolve } from 'node:path';
import { pathToFileURL } from 'node:url';

const databaseUrl = 'postgres://factory@127.0.0.1:54339/scarlett_rust_parity';
assert.equal(process.env.SCARLETT_PARITY_DISPOSABLE_DB, 'yes');
assert.equal(process.env.DATABASE_URL, databaseUrl);
const key = Buffer.alloc(32);
assert.equal(process.env.FACTORY_CREDENTIAL_ENCRYPTION_KEY, key.toString('base64'));
const [modules, port] = process.argv.slice(2);
assert.ok(modules, 'pass the shipped app node_modules');
assert.equal(port, '4127');
const original = file => import(pathToFileURL(resolve(modules, file)).href);
const [
  { PgFactoryStorage }, { FactoryProjectsStorage }, { ModelCredentialsStorage },
  { CustomProvidersStorage }, { createFactorySecretEncryption },
] = await Promise.all([
  original('@mastra/pg/dist/index.js'),
  original('@mastra/factory/dist/storage/domains/projects/base.js'),
  original('@mastra/factory/dist/storage/domains/credentials/base.js'),
  original('@mastra/factory/dist/storage/domains/custom-providers/base.js'),
  original('@mastra/factory/dist/secret-encryption.js'),
]);

const apiKey = 'catalog-oracle-synthetic-key';
const secretHeader = 'catalog-oracle-synthetic-secret-header';
const publicHeader = 'catalog-oracle-visible-header';
const org = { orgId: 'local' };
const user = { ...org, userId: 'local' };
const encryption = createFactorySecretEncryption({ primary: { id: 'v1', key } });
const storage = new PgFactoryStorage({ connectionString: databaseUrl });
const projects = storage.registerDomain(new FactoryProjectsStorage());
const credentials = storage.registerDomain(new ModelCredentialsStorage(encryption));
const customProviders = storage.registerDomain(new CustomProvidersStorage(encryption));
const scopeProjects = {};
try {
  await storage.init();
  await Promise.all([projects.ensureReady(), credentials.ensureReady(), customProviders.ensureReady()]);
  for (const owner of [org, user]) {
    await credentials.setCredential(owner, 'mastra-gateway', { type: 'api_key', key: apiKey });
  }
  for (const [scope, owner] of [['org', org], ['user', user]]) {
    const saved = await customProviders.create({
      owner,
      createdBy: user.userId,
      input: {
        providerId: `offline-oracle-${scope}`,
        name: `Offline Oracle ${scope}`,
        url: 'http://127.0.0.1:9/not-called',
        apiKey,
        headers: [
          { name: 'X-Oracle-Sensitive', value: secretHeader },
          { name: 'X-Oracle-Visible', value: publicHeader, secret: false },
        ],
        models: [`synthetic-${scope}-model`],
        lastCheck: { at: '2026-01-02T03:04:05.000Z', ok: true },
      },
    });
    assert.ok('saved' in saved, `could not seed custom provider for ${scope}`);
    scopeProjects[scope] = await projects.create({
      ...user,
      input: { name: `Catalog oracle ${scope}`, modelScope: scope === 'org' ? 'factory' : 'user' },
    });
  }
} finally {
  await storage.close();
}

const trustedOrigin = 'http://localhost:4173';
const untrustedOrigin = 'https://untrusted.invalid';
const modelUrl = '/web/config/models';
const providerUrl = '/web/config/providers';
const customUrl = '/web/config/custom-providers';
const records = [];
async function capture(name, path, origin = trustedOrigin) {
  const response = await fetch(`http://127.0.0.1:${port}${path}`, {
    redirect: 'error', signal: AbortSignal.timeout(10000), headers: { accept: 'application/json', origin },
  });
  const text = await response.text();
  assert.ok(!text.includes(apiKey) && !text.includes(secretHeader), `secret leaked in ${name}`);
  const body = JSON.parse(text);
  const headers = Object.fromEntries([...response.headers].filter(([header]) =>
    header === 'content-type' || header === 'vary' || header.startsWith('access-control-')));
  const record = { name, status: response.status, body, headers };
  records.push(record);
  return record;
}

function verifyCatalog(result, customScopes, holder) {
  assert.equal(result.status, 200, result.name);
  const models = result.body.models;
  assert.deepEqual(models.filter(model => model.provider.startsWith('offline-oracle-')).map(model => model.id),
    customScopes.map(scope => `offline-oracle-${scope}/synthetic-${scope}-model`));
  const gateway = models.filter(model => model.provider === 'mastra');
  if (holder) {
    assert.ok(gateway.length > 0, `${result.name}: shipped gateway did not supply any models`);
    assert.ok(gateway.every(model => model.hasApiKey && model.credentialHolder === holder));
  } else {
    assert.equal(gateway.length, 0, `${result.name}: untrusted Origin got a scoped catalog`);
  }
  return result.body;
}
verifyCatalog(await capture('models-loopback', modelUrl), ['org', 'user'], 'personal');
for (const [scope, holder] of [['user', 'personal'], ['org', 'organization']]) {
  const scoped = verifyCatalog(await capture(`models-scope-${scope}`, `${modelUrl}?scope=${scope}`), [scope], holder);
  const project = verifyCatalog(await capture(`models-project-${scope}`, `${modelUrl}?factoryId=${scopeProjects[scope].id}`), [scope], holder);
  assert.deepEqual(project, scoped, `project policy must match explicit ${scope} scope`);
}
const invalidScope = await capture('models-invalid-scope', `${modelUrl}?scope=bogus`);
assert.equal(invalidScope.status, 400);
assert.equal(invalidScope.body.error, 'invalid_model_scope');
const missingProject = await capture('models-missing-project', `${modelUrl}?factoryId=00000000-0000-4000-8000-000000000000`);
assert.equal(missingProject.status, 404);
assert.equal(missingProject.body.error, 'factory_project_not_found');
const providers = await capture('providers-loopback', providerUrl);
assert.equal(providers.status, 200);
assert.equal(providers.body.orgKeyAdmin, true);
const gateway = providers.body.providers.find(provider => provider.provider === 'mastra');
assert.deepEqual([gateway.source, gateway.userCredential, gateway.orgCredential], ['stored-user', 'api_key', 'api_key']);
const custom = await capture('custom-providers-loopback', customUrl);
assert.equal(custom.status, 200);
assert.deepEqual(custom.body.providers.map(provider => provider.id), ['offline-oracle-user', 'offline-oracle-org']);
for (const provider of custom.body.providers) {
  assert.equal(provider.hasApiKey, true);
  assert.deepEqual(provider.headers, [
    { name: 'X-Oracle-Sensitive', secret: true },
    { name: 'X-Oracle-Visible', secret: false, value: publicHeader },
  ]);
}
verifyCatalog(await capture('models-untrusted-origin', modelUrl, untrustedOrigin), [], undefined);
const untrustedProviders = await capture('providers-untrusted-origin', providerUrl, untrustedOrigin);
assert.equal(untrustedProviders.status, 200);
assert.ok(!Object.hasOwn(untrustedProviders.body, 'orgKeyAdmin'));
assert.ok(!untrustedProviders.body.providers.some(provider => provider.custom || provider.userCredential || provider.orgCredential));
const untrustedCustom = await capture('custom-providers-untrusted-origin', customUrl, untrustedOrigin);
assert.equal(untrustedCustom.status, 401);
assert.equal(untrustedCustom.body.error, 'unauthorized');
// Hash complete ordered model arrays with sorted object keys. Keep other fields,
// small bodies and CORS headers verbatim; do not store five copies of the catalog.
for (const { body, ...record } of records) {
  if (!body.models?.length) {
    console.log(JSON.stringify({ ...record, body }));
    continue;
  }
  const canonical = JSON.stringify(body.models, (_key, value) =>
    value && typeof value === 'object' && !Array.isArray(value)
      ? Object.fromEntries(Object.keys(value).sort().map(key => [key, value[key]]))
      : value);
  console.log(JSON.stringify({
    ...record,
    body: { ...body, models: {
      length: body.models.length,
      sha256: createHash('sha256').update(canonical).digest('hex'),
    } },
  }));
}
