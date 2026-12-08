// In-process oracle driver for the shipped FactoryDecisionDispatcher.
// Usage: node drive.mjs LAB_DIR [SCENARIO...]
// Loads LAB_DIR/node_modules/@mastra/factory/dist/rules/dispatcher.js with a controlled clock and a
// recording in-memory store. Every storage, controller, board and audit call is written to stdout as
// one JSON line, so the Rust port can be compared call by call. Storage methods the scenario does
// not model throw and are recorded, which shows the surfaces the port still has to cover.
import { pathToFileURL } from "node:url";
import path from "node:path";

const labDir = path.resolve(process.argv[2] ?? "");
const requested = process.argv.slice(3);

const START_MS = Date.parse("2026-06-01T00:00:00.000Z");
let nowMs = START_MS;
const RealDate = Date;
globalThis.Date = class FakeDate extends RealDate {
  constructor(...args) {
    if (args.length === 0) super(nowMs);
    else super(...args);
  }
  static now() {
    return nowMs;
  }
};

const emit = (line) => process.stdout.write(`${JSON.stringify(line)}\n`);
// The dist logs through console; keep that off stdout so the trace stays one JSON object per line.
for (const level of ["log", "info", "warn", "debug"]) {
  console[level] = (...args) => process.stderr.write(`[${level}] ${args.map(String).join(" ")}\n`);
}

function plain(value) {
  if (value instanceof RealDate) return { $date: value.toISOString() };
  if (typeof value === "function") return "[fn]";
  if (Array.isArray(value)) return value.map(plain);
  if (value && typeof value === "object") {
    return Object.fromEntries(Object.entries(value).map(([k, v]) => [k, plain(v)]));
  }
  return value;
}

// Decision records follow the storage row shape the dispatcher reads.
function makeRecord(id, decision, extra = {}) {
  return {
    id,
    orgId: "org-1",
    factoryProjectId: "project-1",
    workItemId: "item-1",
    evaluationId: "eval-1",
    decision,
    causalChain: [],
    actor: null,
    attempts: 0,
    createdAt: new RealDate(START_MS),
    approvedAt: null,
    leaseOwner: null,
    leaseExpiresAt: null,
    availableAt: new RealDate(START_MS),
    status: "queued",
    ...extra,
  };
}

const RUN_BEARING = new Set(["invokeSkill", "sendMessage", "signalActivity"]);
const interactiveFilter = (decision, { actor, causalChain }) =>
  (decision.type === "sendMessage" || decision.type === "signalActivity") &&
  decision.idleBehavior !== "persist" &&
  causalChain.length === 0 &&
  actor?.type === "github" &&
  actor.human === true &&
  actor.trusted === true &&
  actor.factoryAuthored === false;
const automatedFilter = (decision, provenance) =>
  RUN_BEARING.has(decision.type) && !interactiveFilter(decision, provenance);
const bookkeepingFilter = (decision) => !RUN_BEARING.has(decision.type);

function buildStore(calls, queue, bindings) {
  const record = (op, args) => calls.push({ op, args: plain(args) });
  const unhandled = (op) => async () => {
    record(`storage.${op}`, []);
    throw new Error(`driver: storage.${op} is not modelled`);
  };
  const claim = (op, filter) => async (args) => {
    record(`storage.${op}`, args);
    const rows = [];
    for (const row of queue) {
      if (rows.length >= args.limit) break;
      // Mirrors the dist's #claimLeases: a queued row is due at availableAt; a leased row is reclaimed
      // once its lease has expired.
      const due = row.status === "queued"
        ? row.availableAt.getTime() <= args.now.getTime()
        : row.status === "leased" && row.leaseExpiresAt.getTime() <= args.now.getTime();
      if (!due) continue;
      if (filter && !filter(row.decision, row)) continue;
      row.status = "leased";
      row.leaseOwner = args.ownerId;
      row.leaseExpiresAt = args.leaseExpiresAt;
      row.attempts += 1;
      rows.push(plain(row));
    }
    return rows;
  };
  const storage = {
    onClaimableWork: () => () => {},
    nextClaimableAt: async () => {
      record("storage.nextClaimableAt", []);
      const due = queue.filter((row) => row.status === "queued").map((row) => row.availableAt);
      return due.length ? new RealDate(Math.min(...due.map((d) => d.getTime()))) : null;
    },
    claimDeferredDecisions: async (args) => {
      const { decisionFilter, ...rest } = args;
      return claim("claimDeferredDecisions", decisionFilter)({ ...rest, decisionFilter: decisionFilter ? "[fn]" : undefined });
    },
    claimPendingStarts: async (args) => {
      record("storage.claimPendingStarts", args);
      return [];
    },
    // Mirrors the dist's revokeStaleRunBindings (storage/domains/work-items/base.js): an old binding
    // is stale when `keep` refuses it; any binding whose card no longer fits is stale too.
    revokeStaleRunBindings: async (args) => {
      record("storage.revokeStaleRunBindings", { olderThan: args.olderThan, now: args.now });
      let revoked = 0;
      for (const binding of bindings.filter((b) => b.status === "active")) {
        let stale = binding.createdAt.getTime() < args.olderThan.getTime() && !(await args.keep?.(binding));
        if (!stale) {
          const item = await storage.get({ orgId: binding.orgId, id: binding.workItemId });
          stale = !item || item.stages.length !== 1 || item.factoryProjectId !== binding.factoryProjectId;
        }
        if (!stale) continue;
        if (await storage.revokeRunBinding({ orgId: binding.orgId, factoryProjectId: binding.factoryProjectId, bindingId: binding.id, revokedAt: args.now })) {
          revoked += 1;
          args.onRevoked?.(binding);
        }
      }
      return revoked;
    },
    revokeRunBinding: async (args) => {
      record("storage.revokeRunBinding", args);
      const binding = bindings.find((b) => b.id === args.bindingId && b.status === "active");
      if (!binding) return false;
      binding.status = "revoked";
      return true;
    },
    listRunBindings: async (orgId, projectId, workItemId) => {
      record("storage.listRunBindings", { orgId, projectId, workItemId });
      return bindings.filter((b) => b.status === "active" && b.orgId === orgId && b.factoryProjectId === projectId && b.workItemId === workItemId);
    },
    get: async (args) => {
      record("storage.get", args);
      if (args.id !== "item-1") return null;
      return { id: "item-1", orgId: "org-1", factoryProjectId: "project-1", title: "Seed item", status: "open", stages: ["planning"], board: "work", boardKey: "work" };
    },
    getTransitionResultByIngress: async (args) => {
      record("storage.getTransitionResultByIngress", args);
      return null;
    },
    listDecisionsForEvaluations: async (orgId, projectId, evaluationIds) => {
      record("storage.listDecisionsForEvaluations", { orgId, projectId, evaluationIds });
      return [];
    },
    renewDeferredDecisionLease: async (identity, leaseExpiresAt) => {
      record("storage.renewDeferredDecisionLease", { identity, leaseExpiresAt });
      return true;
    },
    completeDeferredDecision: async (identity, now) => {
      record("storage.completeDeferredDecision", { identity, now });
      const row = queue.find((r) => r.id === identity.id);
      if (row) row.status = "completed";
      return true;
    },
    failDeferredDecision: async (args) => {
      record("storage.failDeferredDecision", args);
      const row = queue.find((r) => r.id === args.id);
      if (row) {
        row.status = args.terminal ? "failed" : "queued";
        row.availableAt = args.availableAt;
        row.lastError = args.lastError;
        row.failureCode = args.failureCode;
      }
      return row ? plain(row) : null;
    },
    postponeDeferredDecision: async (identity, availableAt, now) => {
      record("storage.postponeDeferredDecision", { identity, availableAt, now });
      const row = queue.find((r) => r.id === identity.id);
      if (row) {
        row.status = "queued";
        row.availableAt = availableAt;
      }
      return true;
    },
    proposeDeferredDecision: async (identity, now) => {
      record("storage.proposeDeferredDecision", { identity, now });
      const row = queue.find((r) => r.id === identity.id);
      if (row) row.status = "proposed";
      return true;
    },
    supersedeLeasedDecision: async (identity, now) => {
      record("storage.supersedeLeasedDecision", { identity, now });
      const row = queue.find((r) => r.id === identity.id);
      if (row) row.status = "superseded";
      return true;
    },
    supersedeDecisionsForWorkItem: unhandled("supersedeDecisionsForWorkItem"),
  };
  return new Proxy(storage, {
    get(target, prop) {
      if (prop in target || typeof prop !== "string" || prop === "then") return target[prop];
      return unhandled(prop);
    },
  });
}

function buildController(calls) {
  return {
    getSession: async (sessionId) => {
      calls.push({ op: "controller.getSession", args: { sessionId } });
      return null;
    },
    listActiveThreadRuns: () => {
      calls.push({ op: "controller.listActiveThreadRuns", args: {} });
      return [];
    },
  };
}

function nullProxy(name, calls) {
  return new Proxy(
    {},
    {
      get(_target, prop) {
        if (typeof prop !== "string" || prop === "then") return undefined;
        return (...args) => {
          calls.push({ op: `${name}.${prop}`, args: plain(args) });
          throw new Error(`driver: ${name}.${prop} is not modelled`);
        };
      },
    },
  );
}

const DAY_MS = 864e5;
const SWEEP_MS = 6e5;

// Each scenario: `queue` (decision rows), `bindings` (run-binding rows), `clock` (ms advanced before
// each runOnce; the first cycle starts the stale-binding sweep clock, so later cycles reach it).
const SCENARIOS = {
  // One automated run decision, one interactive wake, one bookkeeping transition, all claimable.
  "lanes-one-each": () => ({
    queue: [
      makeRecord("d-auto", { type: "invokeSkill", idempotencyKey: "k-auto", role: "r", skillName: "s", arguments: "x" }),
      makeRecord("d-inter", { type: "sendMessage", idempotencyKey: "k-inter", role: "r", message: "m", idleBehavior: "wake" }, {
        actor: { type: "github", human: true, trusted: true, factoryAuthored: false },
      }),
      makeRecord("d-book", { type: "transition", idempotencyKey: "k-book", board: "work", stage: "planning" }),
    ],
    bindings: [],
    clock: [0],
  }),
  // A decision whose lease expired under another owner is reclaimed and runs the automated path.
  "expired-lease": () => ({
    queue: [
      makeRecord("d-expired", { type: "invokeSkill", idempotencyKey: "k-exp", role: "r", skillName: "s", arguments: "x" }, {
        status: "leased",
        leaseOwner: "owner-0",
        leaseExpiresAt: new RealDate(START_MS - 1000),
        attempts: 1,
      }),
    ],
    bindings: [],
    clock: [0],
  }),
  // A binding older than the one-day TTL whose session is gone is revoked by the second sweep.
  "stale-binding": () => ({
    queue: [],
    bindings: [{
      id: "b-old", orgId: "org-1", factoryProjectId: "project-1", workItemId: "item-1",
      role: "r", sessionId: "s-gone", threadId: "t-gone", createdAt: new RealDate(START_MS), status: "active",
    }],
    clock: [0, DAY_MS + SWEEP_MS],
  }),
};

// Board rows the project cache reads, keyed by board id. Seeded from the shipped code boards via the
// dist's own stored-board definition, so the cache compiles the same rows a stored project holds.
function buildBoardStorage(calls) {
  const rows = new Map();
  let version = 0;
  const record = (op, args) => calls.push({ op: `boardStorage.${op}`, args: plain(args) });
  return {
    async readVersion(scope) {
      record("readVersion", [scope]);
      return version;
    },
    async snapshot(scope) {
      record("snapshot", [scope]);
      return { version, boards: [...rows.values()] };
    },
    async seededBoardKeys(scope) {
      record("seededBoardKeys", [scope]);
      return [...rows.keys()];
    },
    async seedBoards(scope, definitions) {
      record("seedBoards", [scope, definitions.map((d) => d.key)]);
      for (const definition of definitions) {
        if (rows.has(definition.key)) continue;
        rows.set(definition.key, { ...definition, revision: 1 });
        version += 1;
      }
    },
    async adoptSeed(scope) {
      record("adoptSeed", [scope]);
    },
    async applyBoardMigrations(scope) {
      record("applyBoardMigrations", [scope]);
      return [];
    },
  };
}

async function runScenario(name, makeScenario) {
  nowMs = START_MS;
  const calls = [];
  const { queue, bindings, clock } = makeScenario();
  const { createBoardRegistry } = await import(pathToFileURL(path.join(labDir, "node_modules/@mastra/factory/dist/boards/registry.js")).href);
  const { ProjectBoardCache } = await import(pathToFileURL(path.join(labDir, "node_modules/@mastra/factory/dist/boards/project-boards.js")).href);
  const boards = new ProjectBoardCache({
    codeRegistry: createBoardRegistry(),
    storage: buildBoardStorage(calls),
    projects: null,
    occupiedPhases: null,
    now: () => nowMs,
    recheckMs: 0,
    warn: (message) => calls.push({ op: "boards.warn", args: [message] }),
  });
  const { FactoryDecisionDispatcher } = await import(
    pathToFileURL(path.join(labDir, "node_modules/@mastra/factory/dist/rules/dispatcher.js")).href
  );
  const dispatcher = new FactoryDecisionDispatcher({
    audit: nullProxy("audit", calls),
    openRuns: nullProxy("openRuns", calls),
    controller: buildController(calls),
    boardEngine: nullProxy("boardEngine", calls),
    boards,
    intakeRoutes: nullProxy("intakeRoutes", calls),
    storage: buildStore(calls, queue, bindings),
    ownerId: "owner-1",
  });
  emit({ scenario: name, event: "begin", now: new RealDate(nowMs).toISOString() });
  for (const [cycle, advanceMs] of clock.entries()) {
    nowMs += advanceMs;
    emit({ scenario: name, event: "cycle", cycle, now: new RealDate(nowMs).toISOString() });
    await dispatcher.runOnce(new Date());
    // Let fire-and-forget dispatches settle before the trace is closed.
    for (let i = 0; i < 50; i += 1) await new Promise((resolve) => setImmediate(resolve));
    for (const call of calls.splice(0)) emit({ scenario: name, ...call });
  }
  emit({
    scenario: name,
    event: "end",
    rows: queue.map((row) => ({ id: row.id, status: row.status, attempts: row.attempts })),
    bindings: bindings.map((b) => ({ id: b.id, status: b.status })),
    slots: dispatcher.runSlots(),
  });
}

const names = requested.length ? requested : Object.keys(SCENARIOS);
for (const name of names) {
  const make = SCENARIOS[name];
  if (!make) throw new Error(`unknown scenario ${name}`);
  await runScenario(name, make);
}
