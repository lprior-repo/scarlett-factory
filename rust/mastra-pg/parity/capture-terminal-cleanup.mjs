import assert from "node:assert/strict";
import { createRequire } from "node:module";
import path from "node:path";
import { readFileSync } from "node:fs";
import { pathToFileURL } from "node:url";

const factoryDist = process.env.FACTORY_DIST ?? "/home/lewis/.cache/scarlett-VelvetIntegrate-lab/node_modules/@mastra/factory/dist";
const factoryBase = path.join(factoryDist, "storage/domains/work-items/base.js");
const pgEntry = path.resolve(factoryDist, "../../pg/dist/index.js");
const pgPackage = path.resolve(factoryDist, "../../pg/package.json");
const { PgFactoryStorage } = await import(pathToFileURL(pgEntry));
const { WorkItemsStorage } = await import(pathToFileURL(factoryBase));
const requireFromPg = createRequire(pathToFileURL(pgPackage));
const { Pool } = requireFromPg("pg");

const inputText = readFileSync(0, "utf8");
const fixture = JSON.parse(inputText);
const input = fixture.input;
const databaseUrl = process.env.SCARLETT_PG_TEST_URL;
if (process.env.SCARLETT_PARITY_DISPOSABLE_DB !== "yes") {
  throw new Error("SCARLETT_PARITY_DISPOSABLE_DB=yes is required");
}
if (!databaseUrl) {
  throw new Error("SCARLETT_PG_TEST_URL must name a disposable PostgreSQL database");
}
const parsedUrl = new URL(databaseUrl);
if (!["localhost", "127.0.0.1", "::1"].includes(parsedUrl.hostname)) {
  throw new Error("terminal cleanup replay only accepts local PostgreSQL");
}

const schema = `factory_terminal_cleanup_${process.pid}`;
const admin = new Pool({ connectionString: databaseUrl });
let storage;
let schemaCreated = false;

const asDate = (value) => value === null || value === undefined ? null : new Date(value);
const millis = (value) => value === null || value === undefined ? null : new Date(value).getTime();
const byId = (left, right) => left.id.localeCompare(right.id);

const bindingSnapshot = (row) => ({
  id: row.id,
  org_id: row.org_id ?? row.orgId,
  factory_project_id: row.factory_project_id ?? row.factoryProjectId,
  work_item_id: row.work_item_id ?? row.workItemId,
  role: row.role,
  thread_id: row.thread_id ?? row.threadId,
  resource_id: row.resource_id ?? row.resourceId,
  session_id: row.session_id ?? row.sessionId,
  branch: row.branch,
  status: row.status,
  created_at_ms: millis(row.created_at ?? row.createdAt),
  revoked_at_ms: millis(row.revoked_at ?? row.revokedAt),
});
const bindingState = (row) => ({
  id: row.id,
  status: row.status,
  created_at_ms: millis(row.created_at ?? row.createdAt),
  revoked_at_ms: millis(row.revoked_at ?? row.revokedAt),
});

const decisionState = (row) => ({
  id: row.id,
  status: row.status,
  failure_occurrence: row.failure_occurrence,
  completed_at_ms: millis(row.completed_at),
  updated_at_ms: millis(row.updated_at),
});

const receiptIds = (rows) => rows.map((row) => row.id).sort();

try {
  await admin.query(`CREATE SCHEMA "${schema}"`);
  schemaCreated = true;
  const scopedUrl = new URL(databaseUrl);
  scopedUrl.searchParams.set("options", `-c search_path=${schema},public`);
  storage = new PgFactoryStorage({ connectionString: scopedUrl.toString() });
  const workItems = new WorkItemsStorage();
  storage.registerDomain(workItems);
  await storage.init();
  const ops = storage.ops;
  const at = (value) => asDate(value);

  for (const row of input.bindings) {
    await ops.insertOne("factory_run_bindings", {
      id: row.id,
      org_id: row.org_id,
      factory_project_id: row.factory_project_id,
      work_item_id: row.work_item_id,
      role: row.role,
      thread_id: row.thread_id,
      resource_id: row.resource_id,
      session_id: row.session_id,
      branch: row.branch,
      status: row.status,
      created_at: at(row.created_at_ms),
      revoked_at: at(row.revoked_at_ms),
      stop_requested_at: null,
    });
  }
  for (const row of input.decisions) {
    await ops.insertOne("factory_deferred_decisions", {
      id: row.id,
      org_id: row.org_id,
      factory_project_id: row.factory_project_id,
      evaluation_id: row.evaluation_id,
      work_item_id: row.work_item_id,
      source_key: null,
      idempotency_key: row.idempotency_key,
      causal_chain: row.causal_chain,
      actor: row.actor,
      decision: row.decision,
      status: row.status,
      attempts: row.attempts,
      delivery_generation: row.delivery_generation,
      failure_occurrence: row.failure_occurrence,
      available_at: at(row.available_at_ms),
      lease_owner: row.lease_owner,
      lease_expires_at: at(row.lease_expires_at_ms),
      last_error: row.last_error,
      failure_code: row.failure_code,
      approved_at: at(row.approved_at_ms),
      approved_by: row.approved_by,
      completed_at: at(row.completed_at_ms),
      created_at: at(row.created_at_ms),
      updated_at: at(row.updated_at_ms),
    });
  }
  for (const row of input.receipts) {
    await ops.insertOne("factory_attention_receipts", {
      id: row.id,
      org_id: row.org_id,
      factory_project_id: row.factory_project_id,
      user_id: row.user_id,
      kind: row.kind,
      source_id: row.source_id,
      occurrence: row.occurrence,
      state: row.state,
      read_at: at(row.read_at_ms),
      archived_at: at(row.archived_at_ms),
      created_at: at(row.created_at_ms),
      updated_at: at(row.updated_at_ms),
    });
  }

  const bindingList = await workItems.listRunBindings(
    input.scope.org_id,
    input.scope.factory_project_id,
    input.scope.work_item_id,
  );
  const sessionLookups = {};
  for (const [name, address] of Object.entries(input.addresses)) {
    const row = await workItems.findRunBindingBySession({
      factoryProjectId: address.factory_project_id,
      threadId: address.thread_id,
      resourceId: address.resource_id,
      sessionId: address.session_id,
    });
    sessionLookups[name] = row ? bindingSnapshot(row) : null;
  }
  const revokeCount = await workItems.revokeRunBindingsForWorkItem({
    orgId: input.scope.org_id,
    factoryProjectId: input.scope.factory_project_id,
    workItemId: input.scope.work_item_id,
    revokedAt: at(input.scope.revoked_at_ms),
  });
  await workItems.supersedeTerminalDecisionsForWorkItem({
    orgId: input.scope.org_id,
    factoryProjectId: input.scope.factory_project_id,
    workItemId: input.scope.work_item_id,
    supersededAt: at(input.scope.superseded_at_ms),
  });
  const bindingsAfter = (await ops.findMany("factory_run_bindings", {}))
    .map(bindingState)
    .sort(byId);
  const decisionsAfter = (await ops.findMany("factory_deferred_decisions", {}))
    .map(decisionState)
    .sort(byId);
  const receiptIdsAfter = receiptIds(await ops.findMany("factory_attention_receipts", {}));
  const expected = {
    binding_list: bindingList.map(bindingSnapshot),
    session_lookups: sessionLookups,
    revoke_count: Number(revokeCount),
    bindings_after: bindingsAfter,
    decisions_after: decisionsAfter,
    receipt_ids_after: receiptIdsAfter,
  };

  if (process.argv.includes("--verify")) {
    assert.deepStrictEqual(expected, fixture.expected);
    process.stdout.write("pinned Factory terminal cleanup replay matched\n");
  } else {
    process.stdout.write(`${JSON.stringify({ input, expected }, null, 2)}\n`);
  }
} finally {
  try {
    if (storage) await storage.close();
  } finally {
    if (schemaCreated) await admin.query(`DROP SCHEMA "${schema}" CASCADE`);
    await admin.end();
  }
}
