// Route-effects oracle: drives the shipped FactoryDecisionDispatcher with the dist's real board engine
// (createDispatcherBoardEngine over a real FactoryTransitionService and AuditDomain), on the dist's
// real Postgres storage. Nothing on the transition path is a recording double: the move, its
// persisted rows and its audit rows all come from executing dist code. The board engine is wrapped
// only to record the requestMove input and result the dispatcher hands it.
// Usage: DATABASE_URL=postgres://... node route-effects.mjs LAB_DIR SCENARIO
import { setup, clock, plain, recording, ORG, USER } from "./harness.mjs";

const labDir = process.argv[2];
const scenario = process.argv[3];
const databaseUrl = process.env.DATABASE_URL;
if (!labDir || !scenario || !databaseUrl) {
  throw new Error("usage: DATABASE_URL=... node route-effects.mjs LAB_DIR SCENARIO");
}

const emit = (line) => process.stdout.write(`${JSON.stringify(line)}\n`);
for (const level of ["log", "info", "warn", "debug"]) {
  console[level] = (...args) => process.stderr.write(`[${level}] ${args.map(String).join(" ")}\n`);
}

const ACTOR_SYSTEM = { type: "system", id: "factory-rule-dispatcher" };
const CONFIG_VERSION = "factory-config-v1";

const s = await setup({
  labDir,
  databaseUrl,
  domains: async (dist) => {
    const { AuditStorage } = await dist("storage/domains/audit/base.js");
    return { audit: new AuditStorage() };
  },
});
const { storage } = s;

const { FactoryDecisionDispatcher } = await import(
  new URL(`file://${labDir}/node_modules/@mastra/factory/dist/rules/dispatcher.js`).href
);
const { FactoryTransitionService } = await import(
  new URL(`file://${labDir}/node_modules/@mastra/factory/dist/rules/transition-service.js`).href
);
const { createDispatcherBoardEngine } = await import(
  new URL(`file://${labDir}/node_modules/@mastra/factory/dist/board-engine/engine.js`).href
);
const { AuditDomain } = await import(
  new URL(`file://${labDir}/node_modules/@mastra/factory/dist/storage/domains/audit/domain.js`).href
);

const controller = {
  getSession: async () => null,
  listActiveThreadRuns: () => [],
};

// The dispatcher and the transition service reference each other (runInFlight asks the dispatcher),
// so the dispatcher is bound after both are constructed, as factory.js does through `this.#dispatcher`.
let dispatcher;
const transitionService = new FactoryTransitionService({
  configVersion: CONFIG_VERSION,
  boards: s.cache,
  storage,
  audit: new AuditDomain({
    auth: undefined,
    audit: s.audit,
    projects: s.factoryProjects,
    users: undefined,
    sinks: [],
    agentTenant: () => ({ orgId: ORG, userId: USER }),
  }),
  runInFlight: async (card) => (await dispatcher?.hasRunInFlightOnCard(card)) ?? false,
});
const engineCalls = [];
const boardEngine = recording(
  engineCalls,
  "boardEngine",
  createDispatcherBoardEngine({
    transitionService,
    workItems: storage,
    boards: s.cache,
    runs: {
      inFlight: async (card) => (await dispatcher?.hasRunInFlightOnCard(card)) ?? false,
      stop: s.unmodelled("runs.stop"),
    },
  }),
);

dispatcher = new FactoryDecisionDispatcher({
  audit: s.unmodelled("audit"),
  openRuns: s.unmodelled("openRuns"),
  controller,
  boardEngine,
  boards: s.cache,
  intakeRoutes: s.storedBoards,
  storage,
  ownerId: "owner-1",
});

const project = await s.factoryProjects.create({ orgId: ORG, userId: USER, input: { name: "Effects" } });
const { item: item0 } = await storage.upsert({
  orgId: ORG,
  userId: USER,
  factoryProjectId: project.id,
  input: { title: "Effects item", board: "work" },
});
const item = item0;

let evaluationSeq = 0;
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

const resumeRouted = async ({ enabled }) => {
  const { externalSourceForWorkItem } = await import(
    new URL(`file://${labDir}/node_modules/@mastra/factory/dist/packages/_internals/factory-contract/dist/index.js`).href
  );
  const route = await s.storedBoards.createIntakeRoute(
    { orgId: ORG, factoryProjectId: project.id },
    { name: "Issues to planning", enabled, target: { boardKey: "work", phaseKey: "planning" } },
    USER,
  );
  const sourceKey = "acme/widgets#21";
  await storage.upsert({
    orgId: ORG,
    userId: USER,
    factoryProjectId: project.id,
    input: {
      externalSource: externalSourceForWorkItem("github-issue", sourceKey, undefined),
      title: "Routed issue",
      board: "work",
      stages: ["intake"],
      sessions: {},
      metadata: { intakeRouteId: route.id, factoryRuleMaterializationKey: "k-resume" },
    },
    reuseMode: "preserve",
  });
  await commitDecision(
    { type: "upsertLinkedWorkItem", idempotencyKey: "k-resume", board: "work", stage: "planning", source: "github-issue", sourceKey, title: "Routed issue", url: null },
    ACTOR_SYSTEM,
  );
  return { clock: [0] };
};

const SEEDS = {
  // A rule transition with no event: the dispatcher applies it through the real board engine.
  "transition-applies": async () => {
    await commitDecision(
      { type: "transition", idempotencyKey: "k-move", board: "work", stage: "planning" },
      ACTOR_SYSTEM,
    );
    return { clock: [0] };
  },
  // Same move with reenter and a transition message: the message is queued as a follow-up decision.
  "transition-message": async () => {
    await commitDecision(
      {
        type: "transition",
        idempotencyKey: "k-msg",
        board: "work",
        stage: "planning",
        reenter: true,
        message: { text: "Start planning" },
      },
      ACTOR_SYSTEM,
    );
    return { clock: [0] };
  },
  // A linked-card decision for a card already in the project that is not placed by an intake route:
  // the dispatcher keeps it on its board and, when the item is at its initial phase, reconciles it
  // to the decision's stage through the real board engine (`linked_item_reconciled`).
  "keep-reconciled": async () => {
    const { externalSourceForWorkItem } = await import(
      new URL(`file://${labDir}/node_modules/@mastra/factory/dist/packages/_internals/factory-contract/dist/index.js`).href
    );
    const source = "github-issue";
    const sourceKey = "acme/widgets#7";
    await storage.upsert({
      orgId: ORG,
      userId: USER,
      factoryProjectId: project.id,
      input: {
        externalSource: externalSourceForWorkItem(source, sourceKey, undefined),
        title: "Linked issue",
        board: "work",
        stages: ["intake"],
        sessions: {},
        metadata: {},
      },
      reuseMode: "preserve",
    });
    await commitDecision(
      { type: "upsertLinkedWorkItem", idempotencyKey: "k-keep", board: "work", stage: "planning", source, sourceKey, title: "Linked issue", url: null },
      ACTOR_SYSTEM,
    );
    return { clock: [0] };
  },
  // A linked-card decision for a source with no card yet: the dispatcher creates the card, files it on
  // the board's initial phase (`linked_item_materialized`), then moves it to the decision's stage.
  "create-linked": async () => {
    await commitDecision(
      { type: "upsertLinkedWorkItem", idempotencyKey: "k-create", board: "work", stage: "planning", source: "github-issue", sourceKey: "acme/widgets#9", title: "Created issue", url: null },
      ACTOR_SYSTEM,
    );
    return { clock: [0] };
  },
  // A retry of the decision that filed a card an intake route placed: the dispatcher resumes the card on
  // its own board at the route's phase (`#resumeRoutedCard`), keeping the route id in its metadata.
  "resume-routed": () => resumeRouted({ enabled: true }),
  // The same retry after the route was disabled: the card resumes at the board's first phase.
  "resume-routed-disabled": () => resumeRouted({ enabled: false }),
  "linear-renamed": async () => {
    const { externalSourceForWorkItem } = await import(
      new URL(`file://${labDir}/node_modules/@mastra/factory/dist/packages/_internals/factory-contract/dist/index.js`).href
    );
    // A Linear issue whose source key changed: the card is found by its linearIssueId, not its source.
    await storage.upsert({
      orgId: ORG,
      userId: USER,
      factoryProjectId: project.id,
      input: {
        externalSource: externalSourceForWorkItem("linear-issue", "LIN-OLD", undefined),
        title: "Renamed linear issue",
        board: "work",
        stages: ["intake"],
        sessions: {},
        metadata: { linearIssueId: "lin-1" },
      },
      reuseMode: "preserve",
    });
    await commitDecision(
      {
        type: "upsertLinkedWorkItem",
        idempotencyKey: "k-linear",
        board: "work",
        stage: "planning",
        source: "linear-issue",
        sourceKey: "LIN-NEW",
        title: "Renamed linear issue",
        url: null,
        metadata: { linearIssueId: "lin-1" },
      },
      ACTOR_SYSTEM,
    );
    return { clock: [0] };
  },
  // Storage `attachSource` called directly: a fresh attach, a repeat on the same card, a source another
  // card owns, a stale revision, and a card id that no longer exists.
  "attach-source-direct": async () => {
    const { externalSourceForWorkItem } = await import(
      new URL(`file://${labDir}/node_modules/@mastra/factory/dist/packages/_internals/factory-contract/dist/index.js`).href
    );
    const prSource = (key) => externalSourceForWorkItem("github-pr", key, undefined);
    const upsertWith = (type, key, title) =>
      storage.upsert({
        orgId: ORG,
        userId: USER,
        factoryProjectId: project.id,
        input: {
          externalSource: externalSourceForWorkItem(type, key, undefined),
          title,
          board: "work",
          stages: ["planning"],
          sessions: {},
          metadata: {},
        },
        reuseMode: "preserve",
      });
    const { item: card } = await upsertWith("github-issue", "acme/widgets#40", "Attach target");
    await upsertWith("github-pr", "acme/widgets#41", "Owner");
    const attach = (id, key, expectedRevision) =>
      storage
        .attachSource({ orgId: ORG, id, source: prSource(key), metadata: null, expectedRevision })
        .catch(() => undefined);
    await attach(card.id, "acme/widgets#42", card.revision);
    await attach(card.id, "acme/widgets#42", undefined);
    await attach(card.id, "acme/widgets#41", undefined);
    await attach(card.id, "acme/widgets#43", 1);
    await attach("00000000-0000-4000-8000-000000000000", "acme/widgets#44", undefined);
    return { clock: [0] };
  },
  // A pull request decision that names an existing card to attach to: the dispatcher attaches the
  // pull request's source to that card (`attachSource`) when its board has a pull request review, and
  // otherwise routes the pull request as a card of its own.
  "attach-pull-request": async () => {
    const { externalSourceForWorkItem } = await import(
      new URL(`file://${labDir}/node_modules/@mastra/factory/dist/packages/_internals/factory-contract/dist/index.js`).href
    );
    const issue = await storage.upsert({
      orgId: ORG,
      userId: USER,
      factoryProjectId: project.id,
      input: {
        externalSource: externalSourceForWorkItem("github-issue", "acme/widgets#9", undefined),
        title: "Issue to attach to",
        board: "work",
        stages: ["planning"],
        sessions: {},
        metadata: {},
      },
      reuseMode: "preserve",
    });
    await commitDecision(
      {
        type: "upsertLinkedWorkItem",
        idempotencyKey: "k-attach",
        board: "work",
        stage: "planning",
        source: "github-pr",
        sourceKey: "acme/widgets#10",
        title: "Pull request",
        url: null,
        attachTo: { workItemId: issue.item.id },
      },
      ACTOR_SYSTEM,
    );
    return { clock: [0] };
  },
};

const seed = SEEDS[scenario];
if (!seed) throw new Error(`unknown scenario ${scenario}`);
emit({ scenario, event: "begin", now: plain(clock.now()) });
const { clock: steps } = await seed();
for (const [cycle, advanceMs] of steps.entries()) {
  clock.advance(advanceMs);
  emit({ scenario, event: "cycle", cycle, now: plain(clock.now()) });
  await dispatcher.runOnce(clock.now());
  for (let i = 0; i < 50; i += 1) await new Promise((resolve) => setImmediate(resolve));
  for (const call of engineCalls.splice(0)) emit({ scenario, ...call });
  s.recorder.drain((call) => emit({ scenario, ...call }));
}
const persisted = await storage.get({ orgId: ORG, id: item.id });
emit({ scenario, event: "item", item: plain(persisted) });
for (const call of engineCalls.splice(0)) emit({ scenario, ...call });
s.recorder.drain((call) => emit({ scenario, ...call }));
await s.close();
