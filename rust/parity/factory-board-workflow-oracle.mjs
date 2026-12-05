import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { resolve } from 'node:path';
import { pathToFileURL } from 'node:url';

// Run inside the disposable PostgreSQL parity lab with network unshared.
const connectionString = 'postgres://factory:factory@127.0.0.1:54339/scarlett_pg_workflow_test';
assert.equal(process.env.SCARLETT_PG_WORKFLOW_DISPOSABLE_DB, 'yes');
assert.equal(process.env.SCARLETT_PG_WORKFLOW_TEST_URL, connectionString);
const packages = resolve(process.argv[2] ?? 'node_modules');
const original = path => import(pathToFileURL(resolve(packages, path)).href);
const [{ Mastra }, { PostgresStore }, { createFactoryBoardWorkflow }] = await Promise.all([
  original('@mastra/core/dist/index.js'),
  original('@mastra/pg/dist/index.js'),
  original('@mastra/factory/dist/board-engine/board-workflow.js'),
]);
const fixture = JSON.parse(await readFile(new URL('./factory-board-workflow-fixture.json', import.meta.url), 'utf8'));
const store = new PostgresStore({ id: 'factory-board-workflow-oracle', schemaName: 'public', connectionString });
const registered = new Map(fixture.registeredInputs.map(({ inputId, nextState }) => [inputId, nextState]));
const calls = [];
let appliedAt;
const workflow = createFactoryBoardWorkflow({
  apply(inputId, workItemId, currentState) {
    calls.push({ inputId, workItemId, currentState });
    appliedAt = Date.now();
    return registered.get(inputId);
  },
});
assert.equal(workflow.id, 'factory-board');
new Mastra({ storage: store, workflows: { [workflow.id]: workflow }, logger: false });

function normalizePhase(step) {
  if (appliedAt !== undefined) {
    assert.ok(step.resumedAt < appliedAt, 'the suspended iteration resumed before applying input');
    assert.ok(appliedAt < step.startedAt, 'the next iteration started after applying input');
  }
  for (const field of ['startedAt', 'resumedAt', 'suspendedAt']) {
    if (Object.hasOwn(step, field)) {
      assert.equal(typeof step[field], 'number', field);
      step[field] = '<time>';
    }
  }
}

const address = { workflowName: workflow.id, runId: fixture.runId };
const snapshot = () => store.stores.workflows.getWorkflowRunById(address);
async function capture(result) {
  assert.equal(result.status, 'suspended');
  assert.equal(result.runId, fixture.runId);
  const record = await snapshot();
  assert.ok(record?.snapshot);
  assert.equal(typeof record.snapshot.timestamp, 'number');
  record.snapshot.timestamp = '<time>';
  normalizePhase(result.steps.phase);
  normalizePhase(record.snapshot.context.phase);
  assert.equal(await store.stores.workflows.loadWorkflowRunHeader(address), null);
  return { result, snapshot: record.snapshot };
}

const wallClock = Date.now;

try {
  await store.init();
  // Give each observed event a distinct time without sleeping or relying on timer resolution.
  let clock = wallClock();
  Date.now = () => clock++;
  const create = () => workflow.createRun({ runId: fixture.runId });
  const initial = await capture(await (await create()).start({ inputData: fixture.initialInput }));
  const resumed = [];
  for (const inputId of [fixture.unregisteredInput, ...registered.keys()]) {
    resumed.push(await capture(await (await create()).resume({ step: 'phase', resumeData: { inputId } })));
  }
  assert.deepEqual(resumed.map(({ result }) => result.steps.phase.payload), [fixture.initialInput, ...registered.values()]);
  assert.deepEqual(calls.map(call => call.currentState), [fixture.initialInput, fixture.initialInput, fixture.registeredInputs[0].nextState]);
  await workflow.deleteWorkflowRunById(fixture.runId);
  const deleted = (await snapshot()) === null;
  assert.equal(deleted, true);
  console.log(JSON.stringify({ initial, resumed, calls, deleted }, null, 2));
} finally {
  Date.now = wallClock;
  await store.close();
}
