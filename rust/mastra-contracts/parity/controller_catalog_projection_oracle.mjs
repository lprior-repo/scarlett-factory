import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { readFile } from 'node:fs/promises';
import { resolve } from 'node:path';
import { pathToFileURL } from 'node:url';

// Pass the shipped core LLM and AgentController bundle paths; this oracle has no transport.
const [, , managerBundle, controllerBundle] = process.argv;
assert.ok(managerBundle && controllerBundle, 'pass the installed LLM and AgentController bundle paths');
const managerPath = resolve(managerBundle);
const controllerPath = resolve(controllerBundle);
const managerSource = await readFile(managerPath, 'utf8');
const controllerSource = await readFile(controllerPath, 'utf8');
const managerLines = managerSource.split('\n');
const controllerLines = controllerSource.split('\n');
const [GatewayManager] = Object.values(await import(pathToFileURL(managerPath).href))
  .filter((value) => typeof value === 'function' && value.name === 'GatewayManager');
if (!GatewayManager) throw new Error('Installed GatewayManager export was not found');

const manager = new GatewayManager([]);
const gatewayProvider = (id, models, extra = {}) => ({
  id,
  models,
  releaseDates: { x: '2025-01-01' },
  apiKeyEnvVar: 'FIRST_ENV',
  hasApiKey: true,
  ...extra,
});
const gateways = [
  { gatewayId: 'alpha', providers: [gatewayProvider('openai', ['x', 'y'])] },
  { gatewayId: 'models.dev', providers: [
    gatewayProvider('alpha/openai', ['loser']),
    gatewayProvider('2', ['two'], { hasApiKey: false }),
    gatewayProvider('1', ['one']),
    gatewayProvider('b', ['bee']),
    gatewayProvider('a', ['aye'], { apiKeyEnvVar: null }),
    gatewayProvider('constructor', ['must-not-appear']),
    gatewayProvider('empty', ['', 'later'], { apiKeyEnvVar: '' }),
  ] },
];
const authRequests = [];
manager.hasAuth = async (routerId) => {
  authRequests.push(routerId);
  return routerId !== '2/two';
};
const registry = manager.mergeProviders(gateways.map(({ gatewayId, providers }) => ({
  gateway: { id: gatewayId },
  providers: Object.fromEntries(providers.map(({ id, models, releaseDates, apiKeyEnvVar }) => [
    id,
    {
      models,
      modelReleaseDates: releaseDates,
      apiKeyEnvVar: apiKeyEnvVar === null ? undefined : [apiKeyEnvVar, 'IGNORED_ENV'],
    },
  ])),
})));
const gatewayModels = await manager.listModelsForProviders(registry);
assert.deepEqual(authRequests, ['1/one', '2/two', 'alpha/openai/x', 'b/bee', 'a/aye']);

const reducerBody = controllerLines.slice(8727, 8736).join('\n');
if (!reducerBody.includes('modelsById.set(model.id')) {
  throw new Error('Installed controller reducer extraction did not match expected source lines');
}
const reducer = new Function('catalog', 'useCounts', `${reducerBody}\nreturn models;`);
const controllerInput = [
  { id: 'a', provider: 'p', modelName: 'first', releaseDate: 'old', hasApiKey: false },
  { id: '', provider: 'p', modelName: 'invalid', hasApiKey: false },
  { id: 'b', provider: 'p', modelName: 'second', hasApiKey: false },
  { id: 'a', provider: 'p', modelName: 'replacement', hasApiKey: true },
  { id: 'c', provider: 'p', modelName: '', hasApiKey: false },
];
const useCounts = { a: 7, b: null };
const controllerModels = reducer(controllerInput, useCounts);

const source = (file, first, last, body) => ({
  file,
  lines: `${first}-${last}`,
  sha256: createHash('sha256').update(body).digest('hex'),
});
const receipt = {
  gateways,
  gatewayModels,
  controllerInput,
  useCounts,
  controllerModels,
  sources: [
    source('llm-AERnUMLT.js', 8593, 8639, managerLines.slice(8592, 8639).join('\n')),
    source('agent-controller-uT4kW9LT.js', 8728, 8736, reducerBody),
  ],
};
process.stdout.write(`${JSON.stringify(receipt, null, 2)}\n`);
