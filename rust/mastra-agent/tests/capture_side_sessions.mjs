// Capture the real `listSideSessions` store-read orchestration from the installed
// @mastra/factory dist against recording fakes, and write
// tests/fixtures/side_sessions.json. Every listed row, state, label, stamp, sort
// order and port call comes from the installed code; the fakes only answer from the
// scenario world and record what they were asked.
//
//   MASTRA_LAB=<dir containing node_modules/@mastra/factory> \
//     node tests/capture_side_sessions.mjs [out.json]
import { readFileSync, writeFileSync } from "node:fs";
import { homedir } from "node:os";
import { join } from "node:path";
import { pathToFileURL } from "node:url";

const lab = process.env.MASTRA_LAB ?? join(homedir(), ".cache/scarlett-VelvetIntegrate-lab");
const factory = join(lab, "node_modules/@mastra/factory");
const dist = join(factory, "dist");
const packageVersion = JSON.parse(readFileSync(join(factory, "package.json"), "utf8")).version;
const { listSideSessions, SIDE_SESSION_NOTIFICATION_SCAN } = await import(
  pathToFileURL(join(dist, "tools/side-sessions.js")).href,
);
if (SIDE_SESSION_NOTIFICATION_SCAN !== 100) {
  throw new Error(`dist notification scan window changed: ${SIDE_SESSION_NOTIFICATION_SCAN}`);
}

const SCOPE = {
  orgId: "org-1",
  threadId: "thread-1",
  sessionId: "origin-1",
  factoryProjectId: "proj-1",
};

// The error class the fakes throw at the first read, as the journal records it.
class ThrownError extends Error {
  constructor(message) {
    super(message);
    this.name = "StoreError";
  }
}

// The fake `deps` the real listing reads through. Optional deps stay `undefined`
// when unwired, so the real code's optional chains decide whether a port is called.
function makeDeps(world, journal) {
  const rows = (world.rows ?? []).map((row) => ({
    sessionId: row.sessionId,
    title: row.title ?? null,
    factoryProjectId: row.factoryProjectId ?? "proj-1",
    originMutedAt: row.originMutedAt === undefined ? null : new Date(row.originMutedAt),
    updatedAt: new Date(row.updatedAt),
  }));
  const records = (world.records ?? []).map((record) => ({
    kind: record.kind,
    createdAt: new Date(record.createdAt),
    attributes: { "from-session": record.fromSession },
  }));
  const items = world.items ?? {};
  const bindings = world.bindings ?? {};
  const running = world.running ?? {};
  const parked = world.parked ?? {};
  const models = world.models ?? {};
  return {
    sessions: {
      listByOrigin: async (filter) => {
        if (world.thrown !== undefined) {
          journal.push({
            call: "sessions.listByOrigin",
            args: filter,
            result: null,
            thrown: world.thrown,
          });
          throw new ThrownError(world.thrown);
        }
        journal.push({ call: "sessions.listByOrigin", args: filter, result: rows });
        return rows;
      },
    },
    workItems: {
      findActiveRunBindingForSession: async (filter) => {
        const workItemId = bindings[filter.sessionId] ?? null;
        const result = workItemId === null ? null : { workItemId };
        journal.push({
          call: "workItems.findActiveRunBindingForSession",
          args: filter,
          result,
        });
        return result;
      },
      getForProject: async (orgId, factoryProjectId, workItemId) => {
        const result = items[workItemId] ?? null;
        journal.push({
          call: "workItems.getForProject",
          args: [orgId, factoryProjectId, workItemId],
          result,
        });
        return result;
      },
    },
    isRunning: async (sessionId) => {
      const result = running[sessionId] ?? false;
      journal.push({ call: "isRunning", args: [sessionId], result });
      return result;
    },
    isParked: world.wiring?.parked
      ? (sessionId) => {
          const result = parked[sessionId] ?? false;
          journal.push({ call: "isParked", args: [sessionId], result });
          return result;
        }
      : undefined,
    model: world.wiring?.model
      ? async (sessionId) => {
          const result = models[sessionId] ?? null;
          journal.push({ call: "model", args: [sessionId], result });
          return result;
        }
      : undefined,
    notifications: world.wiring?.notifications
      ? {
          listNotifications: async (filter) => {
            journal.push({
              call: "notifications.listNotifications",
              args: filter,
              result: records,
            });
            return records;
          },
        }
      : undefined,
  };
}

const CASES = [
  {
    // Two in-project rows plus one other-project row: the other-project row is skipped
    // before any port call, the null-title row falls back to its sessionId, and with no
    // notifications both listed rows report no last report.
    name: "project-filter-and-default-fields",
    world: {
      wiring: { notifications: true, parked: false, model: false },
      records: [],
      rows: [
        { sessionId: "side-1", title: "Side one", updatedAt: "2026-01-03T00:00:00.000Z" },
        { sessionId: "side-2", updatedAt: "2026-01-04T00:00:00.000Z" },
        {
          sessionId: "side-3",
          factoryProjectId: "proj-2",
          updatedAt: "2026-01-05T00:00:00.000Z",
        },
      ],
    },
  },
  {
    // The window is the scope thread's, and the last report is the newest notification
    // from the row's own session: a newer foreign-session record is ignored, the
    // origin session's blocked record wins, and both the blocked state and the
    // lastActivityAt come from that record rather than the row.
    name: "thread-window-and-from-session-filter",
    world: {
      wiring: { notifications: true, parked: false, model: false },
      records: [
        { kind: "progress", createdAt: "2026-01-02T00:00:00.000Z", fromSession: "side-1" },
        { kind: "blocked", createdAt: "2026-01-03T00:00:00.000Z", fromSession: "side-1" },
        { kind: "progress", createdAt: "2026-01-05T00:00:00.000Z", fromSession: "s-x" },
      ],
      rows: [{ sessionId: "side-1", updatedAt: "2026-01-04T00:00:00.000Z" }],
    },
  },
  {
    // A pre-read window short-circuits the notification store entirely.
    name: "pre-read-records-skip-window",
    options: {
      records: [
        { kind: "blocked", createdAt: "2026-01-02T00:00:00.000Z", fromSession: "side-1" },
      ],
    },
    world: {
      wiring: { notifications: true, parked: false, model: false },
      rows: [{ sessionId: "side-1", updatedAt: "2026-01-04T00:00:00.000Z" }],
    },
  },
  {
    // With no notification store wired, the window reads empty.
    name: "notifications-unwired-empty-records",
    world: {
      wiring: { notifications: false, parked: false, model: false },
      rows: [{ sessionId: "side-1", updatedAt: "2026-01-02T00:00:00.000Z" }],
    },
  },
  {
    // A running session is "running" even with a blocked record, while the parked check
    // stays unwired.
    name: "running-beats-blocked",
    world: {
      wiring: { notifications: true, parked: false, model: false },
      records: [
        { kind: "blocked", createdAt: "2026-01-03T00:00:00.000Z", fromSession: "side-1" },
      ],
      rows: [{ sessionId: "side-1", updatedAt: "2026-01-02T00:00:00.000Z" }],
      running: { "side-1": true },
    },
  },
  {
    // With the parked check wired it outruns a running session; the other row stays
    // running.
    name: "parked-wired-wins",
    world: {
      wiring: { notifications: true, parked: true, model: false },
      records: [],
      rows: [
        { sessionId: "side-1", updatedAt: "2026-01-02T00:00:00.000Z" },
        { sessionId: "side-2", updatedAt: "2026-01-03T00:00:00.000Z" },
      ],
      running: { "side-1": true, "side-2": true },
      parked: { "side-1": true, "side-2": false },
    },
  },
  {
    // An active binding resolves the item, its #number label and its first stage.
    name: "active-binding-label-and-stage",
    world: {
      wiring: { notifications: true, parked: false, model: false },
      rows: [{ sessionId: "side-1", updatedAt: "2026-01-02T00:00:00.000Z" }],
      bindings: { "side-1": "wi-9" },
      items: {
        "wi-9": {
          id: "wi-9",
          stages: ["running", "review"],
          workItem: { metadata: { githubIssueNumber: 42 } },
          metadata: {},
        },
      },
    },
  },
  {
    // A null binding skips the item read entirely.
    name: "binding-null-skips-item",
    world: {
      wiring: { notifications: true, parked: false, model: false },
      rows: [{ sessionId: "side-1", updatedAt: "2026-01-02T00:00:00.000Z" }],
      bindings: { "side-1": null },
    },
  },
  {
    // A card filed without an issue is labelled from the card's own number, and an item
    // without stages reports the "unknown" stage.
    name: "card-label-and-empty-stages",
    world: {
      wiring: { notifications: true, parked: false, model: false },
      rows: [{ sessionId: "side-1", updatedAt: "2026-01-02T00:00:00.000Z" }],
      bindings: { "side-1": "wi-11" },
      items: {
        "wi-11": {
          id: "wi-11",
          stages: [],
          workItem: { metadata: {} },
          metadata: { cardNumber: 7 },
        },
      },
    },
  },
  {
    // With no number anywhere, the label falls back to the item id.
    name: "label-falls-back-to-id",
    world: {
      wiring: { notifications: true, parked: false, model: false },
      rows: [{ sessionId: "side-1", updatedAt: "2026-01-02T00:00:00.000Z" }],
      bindings: { "side-1": "wi-12" },
      items: {
        "wi-12": {
          id: "wi-12",
          stages: ["running"],
          workItem: { metadata: {} },
          metadata: {},
        },
      },
    },
  },
  {
    // Newest activity first: two rows sort by updatedAt, and the third row's last
    // activity is its own notification's stamp, which is older than both.
    name: "activity-sort-newest-first",
    world: {
      wiring: { notifications: true, parked: false, model: false },
      records: [
        { kind: "progress", createdAt: "2026-01-02T00:00:00.000Z", fromSession: "side-3" },
      ],
      rows: [
        { sessionId: "side-1", updatedAt: "2026-01-04T00:00:00.000Z" },
        { sessionId: "side-2", updatedAt: "2026-01-03T00:00:00.000Z" },
        { sessionId: "side-3", updatedAt: "2026-01-01T00:00:00.000Z" },
      ],
    },
  },
  {
    // With the model resolver wired, its answer is reported per session and a session
    // the resolver does not answer reports null; the muted row shows its mute stamp and
    // title.
    name: "model-resolver-value-and-null",
    world: {
      wiring: { notifications: true, parked: false, model: true },
      records: [],
      rows: [
        {
          sessionId: "side-1",
          title: "Side one",
          originMutedAt: "2026-01-01T12:00:00.000Z",
          updatedAt: "2026-01-02T00:00:00.000Z",
        },
        { sessionId: "side-2", updatedAt: "2026-01-03T00:00:00.000Z" },
      ],
      models: { "side-1": "claude-sonnet-4-5" },
    },
  },
  {
    // A store throw at the first read propagates as the journal records it.
    name: "store-throws-propagate",
    world: {
      wiring: { notifications: true, parked: false, model: false },
      rows: [{ sessionId: "side-1", updatedAt: "2026-01-02T00:00:00.000Z" }],
      thrown: "db unavailable",
    },
  },
];

const out =
  process.argv[2] ?? new URL("./fixtures/side_sessions.json", import.meta.url).pathname;
const captured = [];
for (const testCase of CASES) {
  const journal = [];
  const deps = makeDeps(testCase.world, journal);
  const scope = testCase.scope ?? SCOPE;
  const options = testCase.options
    ? {
        records: (testCase.options.records ?? []).map((record) => ({
          kind: record.kind,
          createdAt: new Date(record.createdAt),
          attributes: { "from-session": record.fromSession },
        })),
      }
    : {};
  const result = await listSideSessions(deps, scope, options).then(
    (value) => ({ ok: true, value }),
    (error) => ({ ok: false, error: { name: error.name, message: error.message } }),
  );
  captured.push({
    name: testCase.name,
    scope,
    options,
    world: testCase.world,
    expected: result,
    calls: journal,
  });
}
writeFileSync(
  out,
  `${JSON.stringify(
    {
      capturedFrom: {
        files: ["dist/tools/side-sessions.js"],
        package: "@mastra/factory",
        version: packageVersion,
        runtime: `node ${process.version}`,
        driver: "tests/capture_side_sessions.mjs",
      },
      caseCount: captured.length,
      cases: captured,
    },
    null,
    2,
  )}\n`,
);
console.log(`captured ${captured.length} side-session cases -> ${out}`);