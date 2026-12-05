import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { resolve } from 'node:path';
import { pathToFileURL } from 'node:url';

assert.ok(process.argv[2], 'pass the pinned node_modules path');
const contract = await import(pathToFileURL(resolve(
  process.argv[2],
  '@mastra/factory/dist/packages/_internals/factory-contract/dist/index.js',
)).href);
const fixtures = JSON.parse(await readFile(new URL('./factory-model-selection-fixtures.json', import.meta.url), 'utf8'));
for (const fixture of fixtures) {
  const stored = fixture.stored === null ? undefined : contract.parseStoredModelSelection(fixture.stored);
  const selected = contract.resolveModelSelection(fixture.set, stored, fixture.sessionModelId ?? undefined);
  assert.equal(selected?.id ?? null, fixture.selectedPackId, fixture.name);
  if (fixture.expectedFirstModelId !== undefined) {
    assert.equal(selected?.models[0]?.modelId, fixture.expectedFirstModelId, fixture.name);
  }
}
assert.deepEqual(
  contract.parseStoredModelSelection({ kind: 'pack', packId: 'p', ignored: true }),
  { kind: 'pack', packId: 'p' },
);
assert.equal(contract.parseStoredModelSelection({ kind: 'pack', packId: '' }), undefined);
console.log(`verified ${fixtures.length} model-selection fixtures against installed factory-contract`);
