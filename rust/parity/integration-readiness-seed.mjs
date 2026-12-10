// Seal one GitHub stored-settings value with the original's own secret-encryption module.
// Usage: node integration-readiness-seed.mjs LAB_DIR healthy|mismatch|corrupt
// Prints the JSON string to store in integration_settings.config. Writes nothing to LAB_DIR.
import { pathToFileURL } from 'node:url';
import { join } from 'node:path';

const [lab, variant] = process.argv.slice(2);
if (!lab || !['healthy', 'mismatch', 'corrupt'].includes(variant)) {
  console.error('usage: integration-readiness-seed.mjs LAB_DIR healthy|mismatch|corrupt');
  process.exit(2);
}
const { createFactorySecretEncryption } = await import(
  pathToFileURL(join(lab, 'node_modules/@mastra/factory/dist/secret-encryption.js')).href
);
const primary = Buffer.alloc(32, 0);
const other = Buffer.alloc(32, 1);
const value = { token: 'synthetic-github-token' };
let ciphertext;
if (variant === 'corrupt') {
  ciphertext = 'mastra:factory-secret:v1:not-a-valid-envelope';
} else {
  const key = variant === 'mismatch' ? other : primary;
  const enc = createFactorySecretEncryption({ primary: { id: 'v1', key } });
  ciphertext = await enc.encrypt(value);
}
process.stdout.write(JSON.stringify(ciphertext));
