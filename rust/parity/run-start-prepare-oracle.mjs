// Captures the original WorkItemsStorage.prepareRunStart against a real PostgreSQL store.
// Usage (from the lab, with DATABASE_URL set): node run-start-prepare-oracle.mjs OUT.json
// Ids and timestamps are replaced by stable placeholders so the captured vectors are deterministic.
import { writeFileSync } from 'node:fs';
import { PgFactoryStorage } from '@mastra/pg';
import { WorkItemsStorage } from '@mastra/factory';
import pg from 'pg';

const out = process.argv[2];
if (!out) throw new Error('usage: run-start-prepare-oracle.mjs OUT.json');
const url = process.env.DATABASE_URL;
if (!url) throw new Error('DATABASE_URL is required');

const storage = new PgFactoryStorage({ id: 'run-start-oracle', connectionString: url });
const workItems = storage.registerDomain(new WorkItemsStorage());
await storage.init();

const org = 'org-run-start';
const project = 'project-run-start';
const session = { sessionId: 'session-a', branch: 'branch-a', threadId: 'thread-a' };
const base = {
  orgId: org,
  factoryProjectId: project,
  userId: 'user-a',
  role: 'build',
  session,
  resourceId: 'resource-a',
  kickoffKey: 'kickoff-1',
  kickoffMessage: 'start',
  expectedBindingId: undefined,
  workItem: { input: { title: 'First card', stages: ['Plan', 'Build'] } },
};

const client = new pg.Client({ connectionString: url });
await client.connect();
const snapshot = async () => ({
  bindings: (await client.query(
    `SELECT role, thread_id, session_id, branch, status FROM factory_run_bindings
     WHERE org_id=$1 AND factory_project_id=$2 ORDER BY created_at, id`, [org, project])).rows,
  pendingStarts: (await client.query(
    `SELECT kickoff_key, message, status, attempts FROM factory_pending_starts
     WHERE org_id=$1 AND factory_project_id=$2 ORDER BY created_at, id`, [org, project])).rows,
});

const normalize = (result) => ({
  replayed: result.replayed,
  item: { title: result.item.title, stages: result.item.stages, board: result.item.board ?? null },
  binding: {
    role: result.binding.role,
    status: result.binding.status,
    branch: result.binding.branch,
    sessionId: result.binding.sessionId,
  },
  pendingStart: {
    kickoffKey: result.pendingStart.kickoffKey,
    status: result.pendingStart.status,
    attempts: result.pendingStart.attempts,
  },
});

const cases = [];
const run = async (name, input) => {
  try {
    const result = await workItems.prepareRunStart(input);
    cases.push({ name, input: name, result: normalize(result), db: await snapshot() });
  } catch (error) {
    cases.push({
      name,
      error: error?.constructor?.name === 'FactoryRunBindingSupersededError' ? 'superseded' : String(error?.message ?? error),
      db: await snapshot(),
    });
  }
};

await run('fresh-create', base);
await run('replay-same-kickoff', base);
// Ids must be UUIDs; no active binding has this id, so the original refuses before writing.
await run('superseded-expected-binding', {
  ...base,
  kickoffKey: 'kickoff-2',
  expectedBindingId: '00000000-0000-4000-8000-0000000000b1',
  workItem: { id: '00000000-0000-4000-8000-0000000000c1', input: base.workItem.input },
});

writeFileSync(out, `${JSON.stringify({ cases }, null, 2)}\n`);
await client.end();
