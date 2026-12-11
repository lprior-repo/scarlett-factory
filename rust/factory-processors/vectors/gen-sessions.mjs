// Generates sessions-vectors.json by executing the shipped @mastra/factory
// `tools/sessions-state-processor.js` against fake storage built from each case's world.
// Usage: node gen-sessions.mjs <lab-factory-package-dir> <cases.json>  (run under bwrap --unshare-net)
//
// A case is { name, now, world, calls }. A world holds rows keyed as the Rust fake store reads
// them; a call may override `now` and `world`. `hasBase` says the harness holds a previous
// snapshot; its previous key is the cacheKey of the last snapshot the processor emitted in this
// case (undefined before any), mirroring how the harness feeds `lastSnapshot` back.
// A silent processor is recorded as null.
import { pathToFileURL } from "node:url";
import { join } from "node:path";
import { readFileSync } from "node:fs";

const lab = process.argv[2];
if (!lab) throw new Error("usage: gen-sessions.mjs <lab-factory-package-dir> <cases.json>");
const { FactorySessionsStateProcessor } = await import(pathToFileURL(join(lab, "dist/tools/sessions-state-processor.js")).href);

const TERMINAL = { work: new Set(["done"]), review: new Set(["merged"]) };
const boards = new Map(Object.entries(TERMINAL).map(([id, terminal]) => [id, { isTerminal: (stage) => terminal.has(stage) }]));

const date = (value) => (value == null ? null : new Date(value));

function fakeDeps(world, now) {
  const rows = (world.sessions ?? []).map((r) => ({
    ...r,
    orgId: "local",
    updatedAt: new Date(r.updatedAt),
    originMutedAt: date(r.originMutedAt),
  }));
  const projects = new Set(world.projects ?? []);
  const bindings = world.runBindings ?? [];
  const items = (world.workItems ?? []).map((i) => ({ ...i, updatedAt: new Date(i.updatedAt) }));
  const toBinding = (b) => ({ workItemId: b.workItemId, sessionId: b.sessionId, threadId: b.threadId, role: b.role, status: b.status });
  const workItems = {
    hasRunBindingForSession: async ({ sessionId }) => bindings.some((b) => b.sessionId === sessionId),
    findActiveRunBindingForSession: async ({ sessionId }) => {
      const b = bindings.find((x) => x.sessionId === sessionId && x.status === "active");
      return b ? toBinding(b) : null;
    },
    listWorkItemSubscribers: async ({ workItemId }) => (world.subscribers?.[workItemId] ?? []).map((sessionId) => ({ sessionId })),
    getForProject: async (_org, _project, id) => items.find((i) => i.id === id) ?? null,
    listByIds: async ({ ids }) => items.filter((i) => ids.includes(i.id)),
    listRunBindings: async (_org, _project, ids) => bindings.filter((b) => ids.includes(b.workItemId)).map(toBinding),
    listSessionSubscriptions: async ({ sessionId }) => (world.sessionSubscriptions?.[sessionId] ?? []).map((workItemId) => ({ workItemId })),
  };
  const sessions = {
    getBySessionId: async (id) => rows.find((r) => r.sessionId === id) ?? null,
    listByOrigin: async ({ originSessionId }) => rows.filter((r) => r.originSessionId === originSessionId),
  };
  const running = new Set(world.running ?? []);
  const parked = new Set(world.parked ?? []);
  return {
    authEnabled: false,
    sessions,
    projects: { get: async ({ id }) => (projects.has(id) ? { id } : null) },
    workItems,
    notifications: () =>
      world.notifications === null
        ? undefined
        : { listNotifications: async ({ threadId }) => (world.notifications?.[threadId] ?? []).map((r) => ({ ...r, createdAt: new Date(r.createdAt) })) },
    isRunning: async (id) => running.has(id),
    isParked: (id) => parked.has(id),
    lastActivity: async (threadId) => (world.lastActivity?.[threadId] ? new Date(world.lastActivity[threadId]) : undefined),
    boards,
    now: () => now,
  };
}

function requestContext(controller) {
  return { get: (key) => (key === "controller" ? controller : undefined) };
}

const cases = JSON.parse(readFileSync(process.argv[3], "utf8"));
const results = [];
for (const c of cases.cases) {
  const signals = [];
  const calls = [];
  let lastKey;
  for (const call of c.calls) {
    const world = call.world ?? c.world ?? {};
    const now = Date.parse(call.now ?? c.now);
    const proc = new FactorySessionsStateProcessor(fakeDeps(world, now));
    const hasBase = Boolean(call.hasBase);
    const args = {
      requestContext: requestContext(call.controller === undefined ? c.controller : call.controller),
      lastSnapshot: hasBase ? { metadata: { state: { cacheKey: lastKey } } } : undefined,
      contextWindow: { hasSnapshot: hasBase },
      tracking: undefined,
    };
    calls.push({ ...call, previous: hasBase ? lastKey ?? null : undefined });
    const signal = await proc.computeStateSignal(args);
    if (signal === undefined) {
      signals.push(null);
    } else {
      const json = JSON.parse(JSON.stringify(signal));
      signals.push(json);
      lastKey = json.cacheKey;
    }
  }
  results.push({ name: c.name, now: c.now, controller: c.controller, world: c.world ?? {}, calls, signals });
}
process.stdout.write(JSON.stringify({ source: "@mastra/factory/dist/tools/sessions-state-processor.js", cases: results }, null, 1) + "\n");
