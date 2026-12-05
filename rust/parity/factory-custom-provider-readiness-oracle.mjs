import assert from 'node:assert/strict';
import { writeFile } from 'node:fs/promises';
import { resolve } from 'node:path';
import { pathToFileURL } from 'node:url';

const modules = process.env.SCARLETT_NODE_MODULES;
const db = 'postgres://factory@127.0.0.1:54339/scarlett_custom_provider_readiness_original';
assert.ok(modules, 'SCARLETT_NODE_MODULES must point at the installed upstream package dependencies');
assert.equal(process.env.SCARLETT_PARITY_DISPOSABLE_DB, 'yes');
assert.equal(process.env.DATABASE_URL, db);
const fixturePath = process.env.SCARLETT_CUSTOM_PROVIDER_READINESS_V1_FIXTURE;
assert.ok(fixturePath, 'SCARLETT_CUSTOM_PROVIDER_READINESS_V1_FIXTURE must name a disposable fixture file');
const original = file => import(pathToFileURL(resolve(modules, file)).href);
const [{ PgFactoryStorage }, { CustomProvidersStorage }, { createFactorySecretEncryption, createPlaintextFactorySecretEncryption }] = await Promise.all([
  original('@mastra/pg/dist/index.js'),
  original('@mastra/factory/dist/storage/domains/custom-providers/base.js'),
  original('@mastra/factory/dist/secret-encryption.js'),
]);
const key = Buffer.alloc(32, 7);
const current = createFactorySecretEncryption({ primary: { id: 'v1', key } });
const plaintext = createPlaintextFactorySecretEncryption();
assert.equal(await plaintext.encrypt('literal'), JSON.stringify('literal'));
assert.deepEqual(await plaintext.decrypt(JSON.stringify('literal')), { value: 'literal', needsReencryption: false });
assert.deepEqual(await plaintext.decrypt('literal'), { value: 'literal', needsReencryption: true });
const wrappedV1 = await current.encrypt('wrapped-key');
await writeFile(fixturePath, wrappedV1, 'utf8');
const storage = new PgFactoryStorage({ connectionString: db });
const domain = storage.registerDomain(new CustomProvidersStorage(current));
const pool = storage.authDatabase().pool;
try {
  await domain.init();
  for (const table of ['user_custom_providers', 'custom_providers']) await pool.query(`DROP TABLE ${table}`);
  await pool.query(`CREATE TABLE custom_providers (
    id uuid PRIMARY KEY, org_id text NOT NULL, created_by text NOT NULL,
    provider_id text NOT NULL, name text NOT NULL, url text NOT NULL,
    api_key text, models jsonb NOT NULL, created_at timestamptz NOT NULL, updated_at timestamptz NOT NULL)`);
  await pool.query(`CREATE TABLE user_custom_providers (
    id uuid PRIMARY KEY, org_id text NOT NULL, user_id text NOT NULL, created_by text NOT NULL,
    provider_id text NOT NULL, name text NOT NULL, url text NOT NULL,
    api_key text, models jsonb NOT NULL, created_at timestamptz NOT NULL, updated_at timestamptz NOT NULL)`);
  await domain.init();
  const validId = '00000000-0000-4000-8000-000000000001';
  const secondId = '00000000-0000-4000-8000-000000000002';
  const badId = '00000000-0000-4000-8000-000000000003';
  await pool.query(`INSERT INTO custom_providers
    (id, org_id, created_by, provider_id, name, url, api_key, headers, models, created_at, updated_at)
    VALUES ($1, 'oracle', 'fixture', 'org', 'org', 'http://localhost', 'org-key', $2, '[]', now(), now())`,
    ['00000000-0000-4000-8000-000000000010', JSON.stringify([{ name: 'X-Test', value: 'v', extra: true }])]);
  await pool.query(`INSERT INTO custom_providers
    (id, org_id, created_by, provider_id, name, url, api_key, models, created_at, updated_at)
    VALUES ('00000000-0000-4000-8000-000000000011', 'oracle', 'fixture', 'numeric', 'numeric', 'http://localhost', '12345', '[]', now(), now())`);
  await pool.query(`INSERT INTO custom_providers
    (id, org_id, created_by, provider_id, name, url, api_key, models, created_at, updated_at)
    VALUES ('00000000-0000-4000-8000-000000000012', 'oracle', 'fixture', 'wrapped', 'wrapped', 'http://localhost', $1, '[]', now(), now())`, [wrappedV1]);
  await pool.query(`INSERT INTO user_custom_providers
    (id, org_id, user_id, created_by, provider_id, name, url, api_key, models, created_at, updated_at)
    VALUES ($1, 'oracle', 'fixture-user', 'fixture', 'valid', 'valid', 'http://localhost', 'sibling-key', '[]', now(), now())`,
    [validId]);
  await pool.query(`INSERT INTO user_custom_providers
    (id, org_id, user_id, created_by, provider_id, name, url, api_key, models, created_at, updated_at)
    VALUES ($1, 'oracle', 'fixture-user', 'fixture', 'second', 'second', 'http://localhost', $2, '[]', now(), now())`,
    [secondId, JSON.stringify('second-key')]);
  const corrupt = 'mastra:factory-secret:v1:bm90IGFuIGVudmVsb3Bl';
  await pool.query(`INSERT INTO user_custom_providers
    (id, org_id, user_id, created_by, provider_id, name, url, api_key, models, created_at, updated_at)
    VALUES ($1, 'oracle', 'fixture-user', 'fixture', 'bad', 'bad', 'http://localhost', $2, '[]', now(), now())`,
    [badId, corrupt]);
  await pool.query(`CREATE FUNCTION hold_readiness_sibling() RETURNS trigger LANGUAGE plpgsql AS $$
    BEGIN IF NEW.id = '${validId}'::uuid THEN PERFORM pg_advisory_xact_lock(814, 47); END IF; RETURN NEW; END $$`);
  await pool.query(`CREATE TRIGGER hold_readiness_sibling BEFORE UPDATE OF api_key ON user_custom_providers
    FOR EACH ROW EXECUTE FUNCTION hold_readiness_sibling()`);
  const readSibling = async () =>
    (await pool.query('SELECT api_key FROM user_custom_providers WHERE id = $1', [validId])).rows[0].api_key;
  const gate = await pool.connect();
  try {
    await gate.query('SELECT pg_advisory_lock(814, 47)');
    await assert.rejects(domain.init(), /Invalid encrypted value/);
    assert.equal(await readSibling(), 'sibling-key', 'init rejects before its held valid sibling commits');
  } finally {
    try {
      await gate.query('SELECT pg_advisory_unlock(814, 47)');
    } finally {
      gate.release();
    }
  }
  const deadline = Date.now() + 5000;
  let migratedSibling = await readSibling();
  while (migratedSibling === 'sibling-key' && Date.now() < deadline) {
    await new Promise(resolve => setTimeout(resolve, 10));
    migratedSibling = await readSibling();
  }
  assert.deepEqual(await current.decrypt(migratedSibling), { value: 'sibling-key', needsReencryption: false });
  const org = (await pool.query('SELECT api_key, headers FROM custom_providers WHERE id = $1', ['00000000-0000-4000-8000-000000000010'])).rows[0];
  assert.deepEqual(await current.decrypt(org.api_key), { value: 'org-key', needsReencryption: false });
  const migratedHeaders = await current.decrypt(org.headers);
  assert.deepEqual(migratedHeaders.value, [{ name: 'X-Test', value: 'v', secret: true }]);
  const migratedWrapped = (await pool.query('SELECT api_key FROM custom_providers WHERE id = $1', ['00000000-0000-4000-8000-000000000012'])).rows[0].api_key;
  assert.equal(migratedWrapped, wrappedV1, 'primary v1 value remains unchanged');
  const numeric = (await pool.query("SELECT api_key FROM custom_providers WHERE provider_id = 'numeric'")).rows[0].api_key;
  assert.deepEqual(await current.decrypt(numeric), { value: '12345', needsReencryption: false });
  console.log(JSON.stringify({ coldSchema: 'passed', legacySchema: 'passed', corruptUser: 'init rejected before sibling commit', validSiblingEventually: 'migrated', orgMigrated: true, keyless: 'passed', primaryV1: 'passed', numericFallback: 'passed' }));
} finally {
  await storage.close();
}
