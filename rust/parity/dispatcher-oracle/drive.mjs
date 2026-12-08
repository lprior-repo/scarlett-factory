// In-process oracle driver for the shipped FactoryDecisionDispatcher, on the dist's real Postgres storage.
// Usage: DATABASE_URL=postgres://... node drive.mjs LAB_DIR SCENARIO
// Every seed and every dispatch goes through the dist's own storage methods (WorkItemsStorage on
// PgFactoryStorage, migrated by its init). Collaborators the scenarios do not model are recording
// doubles that throw, so the trace shows the surfaces the port still has to cover. The controller
// answers "no session, no active run" because an empty controller is what a fresh lab really has.
import { setup, clock, plain, ORG, USER, START_MS } from "./harness.mjs";

const labDir = process.argv[2];
const scenario = process.argv[3];
const databaseUrl = process.env.DATABASE_URL;
if (!labDir || !scenario || !databaseUrl) {
  throw new Error("usage: DATABASE_URL=... node drive.mjs LAB_DIR SCENARIO");
}

const emit = (line) => process.stdout.write(`${JSON.stringify(line)}\n`);
// The dist logs through console; keep it off stdout so the trace stays one JSON object per line.
for (const level of ["log", "info", "warn", "debug"]) {
  console[level] = (...args) => process.stderr.write(`[${level}] ${args.map(String).join(" ")}\n`);
}

const DAY_MS = 864e5;
const SWEEP_MS = 6e5;
const ACTOR_SYSTEM = { type: "system", id: "factory-rule-dispatcher" };

const s = await setup({ labDir, databaseUrl });
// A separate client for reading rows back; the factory storage does not expose its pool.
const { default: pgDriver } = await import(new URL(`file://${labDir}/node_modules/pg/lib/index.js`).href);
const rowsPool = new pgDriver.Pool({ connectionString: databaseUrl });
const { storage } = s;

// Unmodelled collaborators (audit, openRuns, boardEngine, intakeRoutes) are the recording doubles from
// the harness. The controller is an empty one: no session, no active run.
const controllerCalls = s.recorder.calls;
const controller = {
  getSession: async (sessionId) => {
    controllerCalls.push({ op: "controller.getSession", args: { sessionId } });
    return null;
  },
  listActiveThreadRuns: () => {
    controllerCalls.push({ op: "controller.listActiveThreadRuns", args: {} });
    return [];
  },
};

const { FactoryDecisionDispatcher } = await import(
  new URL(`file://${labDir}/node_modules/@mastra/factory/dist/rules/dispatcher.js`).href
);
const dispatcher = new FactoryDecisionDispatcher({
  audit: s.unmodelled("audit"),
  openRuns: s.unmodelled("openRuns"),
  controller,
  boardEngine: s.unmodelled("boardEngine"),
  boards: s.cache,
  intakeRoutes: s.storedBoards,
  storage,
  ownerId: "owner-1",
});

const project = await s.factoryProjects.create({ orgId: ORG, userId: USER, input: { name: "Oracle" } });
const scope = { orgId: ORG, factoryProjectId: project.id };
const { item: seeded } = await storage.upsert({
  orgId: ORG,
  userId: USER,
  factoryProjectId: project.id,
  input: { title: "Seed item", board: "work" },
});
// The cards table is keyed by the board item (`id`), not the work item id.
const item = seeded;

let evaluationSeq = 0;
// One rule evaluation per decision: each has its own ingress identity and actor, as a real intake would.
async function commitDecision(decision, actor = null) {
  evaluationSeq += 1;
  return storage.commitRuleEvaluation({
    orgId: ORG,
    factoryProjectId: project.id,
    workItemId: item.id,
    expectedRevision: item.revision,
    outcome: { status: "accepted" },
    decisions: [decision],
    ingress: { identity: `ingress-${evaluationSeq}` },
    now: clock.now(),
    causalChain: [],
    actor,
    consentedBy: null,
  });
}

const SEEDS = {
  "lanes-one-each": async () => {
    await commitDecision({ type: "invokeSkill", idempotencyKey: "k-auto", role: "r", skillName: "s", arguments: "x" });
    await commitDecision(
      { type: "sendMessage", idempotencyKey: "k-inter", role: "r", message: "m" },
      ACTOR_SYSTEM,
    );
    await commitDecision({ type: "transition", idempotencyKey: "k-book", board: "work", stage: "planning" });
    return { clock: [0] };
  },
  // The decision was claimed by another owner whose lease ran out: the dispatcher reclaims it.
  "expired-lease": async () => {
    await commitDecision({ type: "invokeSkill", idempotencyKey: "k-exp", role: "r", skillName: "s", arguments: "x" });
    const claimed = await storage.claimDeferredDecisions({
      ownerId: "owner-0",
      limit: 1,
      now: clock.now(),
      leaseExpiresAt: new Date(START_MS - 1000),
    });
    if (claimed.length !== 1) throw new Error(`seed: expected one claimed decision, got ${claimed.length}`);
    return { clock: [0] };
  },
  // A binding created a day before the sweep, against a session that no longer exists.
  "stale-binding": async () => {
    await storage.prepareRunStart({
      orgId: ORG,
      factoryProjectId: project.id,
      role: "r",
      kickoffKey: "k-start",
      userId: USER,
      // Trusted fresh start: the coordinator uses the project id as the memory resource.
      resourceId: project.id,
      session: { sessionId: "s-gone", threadId: "t-gone", branch: "b" },
      workItem: { id: item.id, input: { title: "Seed item", board: "work" } },
    });
    return { clock: [0, DAY_MS + SWEEP_MS] };
  },
  // Boot through start(): one decision waits before start, and a second commit lands while the boot cycle runs.
  "start-boot-wake": async () => {
    await commitDecision({ type: "invokeSkill", idempotencyKey: "k-boot", role: "r", skillName: "s", arguments: "x" });
    return { clock: [0], drive: "start" };
  },
};

// Rows the lease, settle and sweep steps write, read back after each cycle. Generated ids are dropped
// (random uuids); timestamps stay so the Rust replay can compare them on the same fake clock.
const ROW_TABLES = {
  factory_deferred_decisions: "status, attempts, delivery_generation, failure_occurrence, lease_owner, lease_expires_at, failure_code, available_at, completed_at, decision->>'type' AS decision_type",
  factory_pending_starts: "*",
  factory_run_bindings: "*",
};
async function dumpRows(pool) {
  const out = {};
  for (const [table, cols] of Object.entries(ROW_TABLES)) {
    const { rows } = await pool.query(`SELECT ${cols} FROM ${table} ORDER BY 1`);
    out[table] = rows.map((row) => {
      const { id: _id, ...rest } = row;
      return rest;
    });
  }
  return out;
}

const seed = SEEDS[scenario];
if (!seed) throw new Error(`unknown scenario ${scenario}`);
emit({ scenario, event: "begin", now: plain(clock.now()) });
  const { clock: steps, drive = "runOnce" } = await seed();
  if (drive === "start") {
    // The dist's own boot path: start() subscribes to claimable work and runs the first cycle.
    dispatcher.start();
    // This commit fires onClaimableWork, so the loop runs again after the cycle in flight.
    await commitDecision({ type: "transition", idempotencyKey: "k-wake", board: "work", stage: "planning" });
    await dispatcher.stop();
    for (let i = 0; i < 50; i += 1) await new Promise((resolve) => setImmediate(resolve));
    s.recorder.drain((call) => emit({ scenario, ...call }));
    emit({ scenario, event: "rows", cycle: "stop", rows: await dumpRows(rowsPool) });
  } else {
    for (const [cycle, advanceMs] of steps.entries()) {
      clock.advance(advanceMs);
      emit({ scenario, event: "cycle", cycle, now: plain(clock.now()) });
      await dispatcher.runOnce(clock.now());
      // Let fire-and-forget dispatches settle before the trace closes this cycle.
      for (let i = 0; i < 50; i += 1) await new Promise((resolve) => setImmediate(resolve));
      s.recorder.drain((call) => emit({ scenario, ...call }));
      emit({ scenario, event: "rows", cycle, rows: await dumpRows(rowsPool) });
    }
  }
emit({ scenario, event: "end", scope });
await rowsPool.end();
await s.close();
