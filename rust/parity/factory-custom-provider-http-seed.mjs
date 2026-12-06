// Run via run-factory-models-http-oracle.sh SHIPPED_FACTORY_APP --custom-provider-http.
// Seeds local org and user custom providers through the installed storage only;
// the HTTP server under test is started separately against the same database.
import assert from 'node:assert/strict';
import { resolve } from 'node:path';
import { pathToFileURL } from 'node:url';

const databaseUrl = 'postgres://factory@127.0.0.1:54339/scarlett_rust_parity';
assert.equal(process.env.SCARLETT_PARITY_DISPOSABLE_DB, 'yes');
const key = Buffer.alloc(32);
assert.equal(process.env.FACTORY_CREDENTIAL_ENCRYPTION_KEY, key.toString('base64'));
const [modules] = process.argv.slice(2);
assert.ok(modules, 'pass the shipped app node_modules');
const original = file => import(pathToFileURL(resolve(modules, file)).href);
const [{ PgFactoryStorage }, { CustomProvidersStorage }, { createFactorySecretEncryption }] = await Promise.all([
  original('@mastra/pg/dist/index.js'),
  original('@mastra/factory/dist/storage/domains/custom-providers/base.js'),
  original('@mastra/factory/dist/secret-encryption.js'),
]);

const org = { orgId: 'local' };
const user = { ...org, userId: 'local' };
const storage = new PgFactoryStorage({ connectionString: databaseUrl });
const customProviders = storage.registerDomain(
  new CustomProvidersStorage(createFactorySecretEncryption({ primary: { id: 'v1', key } })),
);
try {
  await storage.init();
  await customProviders.ensureReady();
  const seeds = [
    ['org', org, { apiKey: 'custom-http-synthetic-key', authScheme: 'bearer' }],
    ['user', user, { apiKey: 'custom-http-synthetic-key' }],
    ['keyless', user, {}],
  ];
  for (const [scope, owner, extra] of seeds) {
    const saved = await customProviders.create({
      owner,
      createdBy: user.userId,
      input: {
        providerId: `offline-http-${scope}`,
        name: `Offline HTTP ${scope}`,
        url: scope === 'keyless' ? 'https://example.invalid/v1' : 'http://127.0.0.1:9/not-called',
        headers: [
          { name: 'X-Oracle-Sensitive', value: 'custom-http-synthetic-secret-header' },
          { name: 'X-Oracle-Visible', value: 'custom-http-visible-header', secret: false },
        ],
        models: [`synthetic-${scope}-model`],
        lastCheck: { at: '2026-01-02T03:04:05.000Z', ok: scope !== 'keyless' },
        ...extra,
      },
    });
    assert.ok('saved' in saved, `could not seed custom provider ${scope}`);
  }
} finally {
  await storage.close();
}
