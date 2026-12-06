// Seed only the disposable database used by --models-http; all secrets are synthetic.
import assert from 'node:assert/strict';
import { writeFile } from 'node:fs/promises';
import { resolve } from 'node:path';
import { pathToFileURL } from 'node:url';

const databaseUrl = 'postgres://factory@127.0.0.1:54339/scarlett_rust_parity';
assert.equal(process.env.SCARLETT_PARITY_DISPOSABLE_DB, 'yes');
assert.equal(process.env.DATABASE_URL, databaseUrl);
const key = Buffer.alloc(32);
assert.equal(process.env.FACTORY_CREDENTIAL_ENCRYPTION_KEY, key.toString('base64'));
const [modules, fixturePath] = process.argv.slice(2);
assert.ok(modules, 'pass the shipped app node_modules');
assert.ok(fixturePath, 'pass a path for seeded project ids');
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
const encryption = createFactorySecretEncryption({ primary: { id: 'v1', key } });
const storage = new PgFactoryStorage({ connectionString: databaseUrl });
const projects = storage.registerDomain(new FactoryProjectsStorage());
const credentials = storage.registerDomain(new ModelCredentialsStorage(encryption));
const customProviders = storage.registerDomain(new CustomProvidersStorage(encryption));
const org = { orgId: 'local' };
const user = { ...org, userId: 'local' };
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
        headers: [{ name: 'X-Oracle-Sensitive', value: 'synthetic-secret-header' }],
        models: [`synthetic-${scope}-model`],
      },
    });
    assert.ok('saved' in saved, `could not seed custom provider for ${scope}`);
    scopeProjects[scope] = await projects.create({
      ...user,
      input: { name: `Catalog oracle ${scope}`, modelScope: scope === 'org' ? 'factory' : 'user' },
    });
  }
  await writeFile(fixturePath, JSON.stringify({
    user: scopeProjects.user.id,
    org: scopeProjects.org.id,
  }));
} finally {
  await storage.close();
}
