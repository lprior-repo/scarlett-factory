import assert from 'node:assert/strict';
import { resolve } from 'node:path';
import { pathToFileURL } from 'node:url';

const connectionString = 'postgres://factory:factory@127.0.0.1:54339/scarlett_credential_reads';
assert.equal(process.env.SCARLETT_CREDENTIAL_READ_DB, connectionString);
assert.ok(process.argv[2], 'pass pinned node_modules');
const original = file => import(pathToFileURL(resolve(process.argv[2], file)).href);
const [{ PgFactoryStorage }, { ModelCredentialsStorage }, encryption] = await Promise.all([
  original('@mastra/pg/dist/index.js'),
  original('@mastra/factory/dist/storage/domains/credentials/base.js'),
  original('@mastra/factory/dist/secret-encryption.js'),
]);
const { createFactorySecretEncryption, FactorySecretDecryptionError } = encryption;
const configured = createFactorySecretEncryption({ primary: { id: 'v1', key: Buffer.alloc(32, 1) } });
const other = createFactorySecretEncryption({ primary: { id: 'v1', key: Buffer.alloc(32, 2) } });
const storage = new PgFactoryStorage({ connectionString });
const credentials = storage.registerDomain(new ModelCredentialsStorage(configured));
const orgA = 'catalog-test-org-a';
const orgB = 'catalog-test-org-b';
const user = 'same-user-in-two-organizations';
const colleague = 'catalog-colleague';
const apiKey = key => ({ type: 'api_key', key });
const apiKeyShape = credential => ({
  kind: 'api_key',
  nonblank: typeof credential.key === 'string' ? credential.key.trim().length > 0 : null,
});
const shape = credential => credential?.type === 'api_key' ? apiKeyShape(credential)
  : { kind: credential?.type === 'oauth' ? 'oauth' : credential === null ? 'null' : 'other' };

try {
  await storage.init();
  await credentials.ensureReady();
  for (const [orgId, userId, provider, credential] of [
    [orgA, user, 'anthropic', { type: 'oauth', expires: 0, refresh: 'fixture-not-a-token' }],
    [orgA, user, 'openai-codex', apiKey('\uFEFF\u00a0\t\u3000')],
    [orgA, user, 'custom-provider', apiKey(12345)],
    [orgA, null, 'openai-codex', apiKey('fixture-not-a-key')],
    [orgA, null, 'deepseek', apiKey('\u0085')],
    [orgA, null, 'zai', { type: 'unrecognized' }],
    [orgA, colleague, 'xai', apiKey('another-person-synthetic-key')],
    [orgB, null, 'github-copilot', { type: 'oauth' }],
    [orgB, user, 'google', apiKey('different-organization-synthetic-key')],
  ]) {
    await credentials.setCredential({ orgId, userId }, provider, credential);
  }
  await storage.ops.updateMany('model_provider_credentials', {
    org_id: orgA, user_id: user, provider: 'anthropic',
  }, { refresh_failed_at: new Date('2026-01-02T03:04:05Z') });
  const date = new Date('2026-01-02T03:04:05Z');
  async function insert(org, user, provider, data) {
    await storage.ops.insertOne('model_provider_credentials', {
      org_id: org, user_id: user, provider, type: 'column-is-not-authoritative',
      data, created_at: date, updated_at: date,
    });
  }
  // Post-init legacy data can still land while older instances are running.
  await insert(orgB, user, 'legacy-object', apiKey('nonempty-legacy-object'));
  await insert(orgB, user, 'legacy-wrapped', JSON.stringify(await configured.encrypt(apiKey('fixture-wrapped'))));
  await insert(orgB, user, 'legacy-null', await configured.encrypt(null));
  await insert(orgA, 'different-key', 'unknown', await other.encrypt(apiKey('unreadable-synthetic-value')));
  await insert(orgA, 'bad-envelope', 'invalid', 'mastra:factory-secret:v1:bm90IGFuIGVudmVsb3Bl');

  const receipts = [];
  for (const [name, org, userId] of [
    ['personal rows before shared incl blank personal and refresh failure', orgA, user],
    ['colleague sees own and shared only', orgA, colleague],
    ['shared only when no personal rows', orgA, 'not-a-member-with-personal-rows'],
    ['same user id in another organization', orgB, user],
    ['other organization shared only', orgB, colleague],
    ['no rows for unrelated organization', 'not-the-org', user],
    ['matching wrong key fails the whole read', orgA, 'different-key'],
    ['matching invalid envelope fails the whole read', orgA, 'bad-envelope'],
  ]) {
    let expected;
    try {
      expected = (await credentials.listCredentials(org, userId)).map(record => ({
        provider: record.provider, scope: record.scope,
        refresh_failed: record.refreshFailedAt !== undefined, ...shape(record.credential),
      }));
    } catch (error) {
      if (error instanceof FactorySecretDecryptionError) {
        expected = { error: error.missingKey ? 'missing_key' : 'wrong_key' };
      } else if (error.message === '[FactorySecretEncryption] Invalid encrypted value.') {
        expected = { error: 'invalid_envelope' };
      } else {
        throw error;
      }
    }
    receipts.push({ name, org, user: userId, expected });
  }
  assert.equal(receipts[0].expected.find(row => row.provider === 'openai-codex').nonblank, false);
  assert.equal(receipts[0].expected.find(row => row.provider === 'anthropic').refresh_failed, true);
  assert.deepEqual(receipts[6].expected, { error: 'wrong_key' });
  assert.deepEqual(receipts[7].expected, { error: 'invalid_envelope' });
  console.log(JSON.stringify(receipts));
} finally {
  await storage.close();
}
