import assert from 'node:assert/strict';
import { resolve } from 'node:path';
import { pathToFileURL } from 'node:url';

// Run in the network-unshared parity lab. All values and keys here are synthetic.
assert.ok(process.argv[2], 'pass the pinned node_modules path');
const {
  createFactorySecretEncryption, createPlaintextFactorySecretEncryption, FactorySecretDecryptionError,
} = await import(pathToFileURL(resolve(process.argv[2], '@mastra/factory/dist/secret-encryption.js')).href);
const primary = { id: 'v1', key: Buffer.alloc(32, 1) };
const wrong = { id: 'v1', key: Buffer.alloc(32, 2) };
const former = { id: 'old', key: primary.key };
const keyed = createFactorySecretEncryption({ primary });
const plaintext = createPlaintextFactorySecretEncryption();
const secret = { type: 'api_key', key: 'fixture-only-🚀' };
const prefix = 'mastra:factory-secret:v1:';
const malformed = `${prefix}bm90IGFuIGVudmVsb3Bl`;
const encrypted = await keyed.encrypt(secret);
let nested = encrypted;
const layers = [[1, nested]];
for (let count = 2; count <= 6; count++) {
  nested = await keyed.encrypt(nested);
  layers.push([count, nested]);
}
const retired = await createFactorySecretEncryption({ primary: former }).encrypt(secret);
const tampered = JSON.parse(Buffer.from(encrypted.slice(prefix.length), 'base64url'));
const tag = Buffer.from(tampered.tag, 'base64url');
tag[0] ^= 1;
tampered.tag = tag.toString('base64url');
const invalidTag = prefix + Buffer.from(JSON.stringify(tampered)).toString('base64url');
const nullEnvelope = await keyed.encrypt(null);
const noisy = prefix + encrypted.slice(prefix.length).replace(/[-_]/g, char => (char === '-' ? '+' : '/')).replace(/(.{16})/g, '$1 \n') + '=';

const cases = [
  ['current envelope', encrypted, primary],
  ['same id but wrong key', encrypted, wrong],
  ['no configured key', encrypted, null],
  ['unknown key id', retired, primary],
  ['modified authentication tag', invalidTag, primary],
  ['forgiving base64 envelope', noisy, primary],
  ['malformed envelope with key', malformed, primary],
  ['malformed envelope without key', malformed, null],
  ['JSONB object with key', secret, primary],
  ['JSONB object without key', secret, null],
  ['legacy JSON text with key', JSON.stringify(secret), primary],
  ['legacy JSON text without key', JSON.stringify(secret), null],
  ['numeric custom-provider key', '12345', primary],
  ['literal custom-provider key', 'fixture-non-json', primary],
  ['legacy envelope text without key stays text', JSON.stringify(encrypted), null],
  ['legacy envelope text with key unwraps', JSON.stringify(encrypted), primary],
  ['nested unknown key stays literal', await keyed.encrypt(retired), primary],
  ['nested invalid shape stays literal', await keyed.encrypt(malformed), primary],
  ['nested null unwraps', await keyed.encrypt(nullEnvelope), primary],
  ['legacy nested null keeps envelope string', JSON.stringify(nullEnvelope), primary],
  ...layers.map(([count, input]) => [`${count} envelope layers`, input, primary]),
];
const receipts = [];
for (const [name, input, config] of cases) {
  const encryptor = config === null ? plaintext : createFactorySecretEncryption({ primary: config });
  let expected;
  try {
    expected = await encryptor.decrypt(input);
  } catch (error) {
    if (error instanceof FactorySecretDecryptionError) {
      expected = { error: error.missingKey ? 'missing_key' : 'wrong_key' };
    } else if (error.message === '[FactorySecretEncryption] Invalid encrypted value.') {
      expected = { error: 'invalid_envelope' };
    } else {
      throw error;
    }
  }
  receipts.push({ name, input, key: config?.key.toString('base64') ?? null, expected });
}
console.log(JSON.stringify(receipts));
