import { resolve } from "node:path";
import { pathToFileURL } from "node:url";

const factoryDist = process.env.FACTORY_DIST;
if (!factoryDist) throw new Error("FACTORY_DIST must point to @mastra/factory/dist");
const moduleUrl = pathToFileURL(resolve(factoryDist, "rules/update-fold.js")).href;
const {
  FOLDABLE_UPDATE_STATUSES,
  eventRouteIngress,
  foldUpdate,
  foldsWith,
  updateGroup,
  updateSuperseded,
} = await import(moduleUrl);

const event = (type, fields = {}) => ({ type, ...fields });
const route = (boardEvent, fields = {}) => ({ type: "routeEvent", event: boardEvent, ...fields });
const decision = (kind, fields = {}) => ({ type: kind, ...fields });
const record = (id, status, createdAt, storedDecision, fields = {}) => ({
  id,
  status,
  createdAt: new Date(createdAt),
  decision: storedDecision,
  ...fields,
});
const fixtureRecord = (item) => ({ ...item, createdAt: item.createdAt.toISOString() });

const foldWithRows = [
  {
    name: "same event, pull request and session origin",
    stored: route(event("pull_request.updated", { pullRequest: "github:41" }), { fromCardSession: true }),
    decision: route(event("pull_request.updated", { pullRequest: "github:41" }), { fromCardSession: true }),
  },
  {
    name: "same event without session origin",
    stored: route(event("work_item.updated")),
    decision: route(event("work_item.updated"), { fromCardSession: false }),
  },
  {
    name: "another decision type",
    stored: decision("signalActivity", { event: event("work_item.updated") }),
    decision: route(event("work_item.updated")),
  },
  {
    name: "different event type",
    stored: route(event("work_item.updated")),
    decision: route(event("pull_request.updated")),
  },
  {
    name: "different pull request",
    stored: route(event("pull_request.updated", { pullRequest: "github:41" })),
    decision: route(event("pull_request.updated", { pullRequest: "github:42" })),
  },
  {
    name: "explicit null pull request differs from absence",
    stored: route(event("pull_request.updated", { pullRequest: null })),
    decision: route(event("pull_request.updated")),
  },
  {
    name: "non-boolean session flags count as false",
    stored: route(event("work_item.updated"), { fromCardSession: "true" }),
    decision: route(event("work_item.updated"), { fromCardSession: 1 }),
  },
  {
    name: "only literal true is a session origin",
    stored: route(event("work_item.updated"), { fromCardSession: true }),
    decision: route(event("work_item.updated"), { fromCardSession: "true" }),
  },
];

const groupDecision = route(event("pull_request.updated", { pullRequest: "github:41" }));
const groupRows = [
  record("30000000-0000-4000-8000-000000000020", "failed", "2025-01-01T00:00:03.000Z", groupDecision, { note: "latest" }),
  record("20000000-0000-4000-8000-00000000000b", "succeeded", "2025-01-01T00:00:02.000Z", groupDecision, { note: "tie-b" }),
  record("20000000-0000-4000-8000-00000000000a", "pending", "2025-01-01T00:00:02.000Z", groupDecision, { note: "tie-a" }),
  record("10000000-0000-4000-8000-000000000001", "dismissed", "2025-01-01T00:00:01.000Z", groupDecision, { note: "earliest" }),
  record("40000000-0000-4000-8000-000000000001", "pending", "2025-01-01T00:00:00.000Z", route(event("work_item.updated", { pullRequest: "github:41" }))),
  record("40000000-0000-4000-8000-000000000002", "pending", "2025-01-01T00:00:00.000Z", route(event("pull_request.updated", { pullRequest: "github:42" }))),
  record("40000000-0000-4000-8000-000000000003", "pending", "2025-01-01T00:00:00.000Z", route(event("pull_request.updated", { pullRequest: "github:41" }), { fromCardSession: true })),
];

const supersededRows = [
  {
    name: "only given-up updates follow",
    group: [
      { id: "target", status: "pending" },
      { id: "failed", status: "failed" },
      { id: "dismissed", status: "dismissed" },
    ],
    id: "target",
  },
  {
    name: "active update follows",
    group: [
      { id: "target", status: "pending" },
      { id: "failed", status: "failed" },
      { id: "leased", status: "leased" },
    ],
    id: "target",
  },
  {
    name: "missing id checks the whole group",
    group: [{ id: "next", status: "pending" }],
    id: "missing",
  },
  {
    name: "missing id with only given-up rows",
    group: [
      { id: "failed", status: "failed" },
      { id: "dismissed", status: "dismissed" },
    ],
    id: "missing",
  },
];

const foldRows = [
  {
    name: "newer active update supersedes without reading move ingress",
    id: "target",
    records: [
      record("earlier", "pending", "2025-02-01T00:00:00.000Z", route(event("work_item.updated", { labels: { added: ["old"], removed: [] } }))),
      record("target", "retry", "2025-02-01T00:00:01.000Z", route(event("work_item.updated", { labels: { added: ["target"], removed: [] } }))),
      record("newer", "leased", "2025-02-01T00:00:02.000Z", route(event("work_item.updated", { labels: { added: ["new"], removed: [] } }))),
    ],
    moveCommitted: { earlier: true },
  },
  {
    name: "committed move after latest success limits fold and probes newest first",
    id: "own",
    records: [
      record("before-success", "pending", "2025-02-02T00:00:00.000Z", route(event("work_item.updated", { labels: { added: ["ignored"], removed: [] } }))),
      record("success", "succeeded", "2025-02-02T00:00:01.000Z", route(event("work_item.updated", { labels: { added: ["settled"], removed: [] } }))),
      record("committed", "pending", "2025-02-02T00:00:02.000Z", route(event("work_item.updated", { labels: { added: ["committed"], removed: [] } }))),
      record("latest", "retry", "2025-02-02T00:00:03.000Z", route(event("work_item.updated", { labels: { added: ["latest"], removed: [] } }))),
      record("own", "pending", "2025-02-02T00:00:04.000Z", route(event("work_item.updated", { labels: { added: ["own"], removed: [] } }))),
    ],
    moveCommitted: { committed: true },
  },
  {
    name: "successful status prevents older move checks",
    id: "own",
    records: [
      record("older", "pending", "2025-02-03T00:00:00.000Z", route(event("work_item.updated", { labels: { added: ["older"], removed: [] } }))),
      record("success", "succeeded", "2025-02-03T00:00:01.000Z", route(event("work_item.updated", { labels: { added: ["success"], removed: [] } }))),
      record("own", "pending", "2025-02-03T00:00:02.000Z", route(event("work_item.updated", { labels: { added: ["own"], removed: [] } }))),
    ],
    moveCommitted: { older: true },
  },
  {
    name: "net-zero event is undefined",
    id: "own",
    records: [
      record("older", "pending", "2025-02-04T00:00:00.000Z", route(event("work_item.updated", { labels: { added: ["x"], removed: [] } }))),
      record("own", "pending", "2025-02-04T00:00:01.000Z", route(event("work_item.updated", { labels: { added: [], removed: ["x"] } }))),
    ],
    moveCommitted: {},
  },
  {
    name: "explicit null trust is a defined false vote",
    id: "own",
    records: [
      record("older", "pending", "2025-02-05T00:00:00.000Z", route(event("pull_request.updated", {
        pullRequest: null,
        actorTrusted: null,
        pullRequestTrusted: true,
        labels: { added: ["x"], removed: [] },
      }))),
      record("own", "pending", "2025-02-05T00:00:01.000Z", route(event("pull_request.updated", {
        pullRequest: null,
        actorTrusted: true,
        pullRequestTrusted: true,
        labels: { added: [], removed: ["x"] },
      }))),
    ],
    moveCommitted: {},
  },
  {
    name: "missing update errors before move checks",
    id: "absent",
    records: [record("only", "pending", "2025-02-06T00:00:00.000Z", route(event("work_item.updated")))],
    moveCommitted: { only: true },
  },
  {
    name: "move ingress failure propagates after newest-first read",
    id: "own",
    records: [
      record("older", "pending", "2025-02-07T00:00:00.000Z", route(event("work_item.updated", { labels: { added: ["older"], removed: [] } }))),
      record("newer", "pending", "2025-02-07T00:00:01.000Z", route(event("work_item.updated", { labels: { added: ["newer"], removed: [] } }))),
      record("own", "pending", "2025-02-07T00:00:02.000Z", route(event("work_item.updated", { labels: { added: ["own"], removed: [] } }))),
    ],
    moveCommitted: {},
    failOn: "newer",
    failureMessage: "synthetic move ingress failure",
  },
  {
    name: "non-foldable earlier record remains in since but not in event",
    id: "own",
    records: [
      record("failed", "failed", "2025-02-08T00:00:00.000Z", route(event("work_item.updated", { labels: { added: ["ignored"], removed: [] } }))),
      record("pending", "pending", "2025-02-08T00:00:01.000Z", route(event("work_item.updated", { labels: { added: ["kept"], removed: [] } }))),
      record("own", "pending", "2025-02-08T00:00:02.000Z", route(event("work_item.updated", { labels: { added: ["own"], removed: [] } }))),
    ],
    moveCommitted: {},
  },
  {
    name: "awaits pending move ingress before older probes",
    id: "own",
    records: [
      record("older", "pending", "2025-02-09T00:00:00.000Z", route(event("work_item.updated", { labels: { added: ["older"], removed: [] } }))),
      record("newer", "pending", "2025-02-09T00:00:01.000Z", route(event("work_item.updated", { labels: { added: ["newer"], removed: [] } }))),
      record("own", "pending", "2025-02-09T00:00:02.000Z", route(event("work_item.updated", { labels: { added: ["own"], removed: [] } }))),
    ],
    moveCommitted: {},
    pendingOn: "newer",
  },
  {
    name: "sorted group flows directly into folding",
    id: "50000000-0000-4000-8000-00000000000c",
    viaUpdateGroup: true,
    records: [
      record("50000000-0000-4000-8000-00000000000b", "pending", "2025-02-10T00:00:00.000Z", route(event("work_item.updated", { labels: { added: ["b"], removed: [] } }))),
      record("50000000-0000-4000-8000-00000000000a", "pending", "2025-02-10T00:00:00.000Z", route(event("work_item.updated", { labels: { added: ["a"], removed: [] } }))),
      record("50000000-0000-4000-8000-00000000000c", "pending", "2025-02-10T00:00:01.000Z", route(event("work_item.updated", { labels: { added: ["own"], removed: [] } }))),
    ],
    moveCommitted: {},
  },
];

const foldUpdateRows = await Promise.all(foldRows.map(async (row) => {
  const input = {
    name: row.name,
    id: row.id,
    records: row.records.map(fixtureRecord),
    moveCommitted: row.moveCommitted,
    ...(row.pendingOn === undefined ? {} : { pendingOn: row.pendingOn }),
    ...(row.viaUpdateGroup === undefined ? {} : { viaUpdateGroup: row.viaUpdateGroup }),
    ...(row.failOn === undefined ? {} : { failOn: row.failOn }),
    ...(row.failureMessage === undefined ? {} : { failureMessage: row.failureMessage }),
  };
  const calls = [];
  const trace = [];
  let release;
  const gate = new Promise((resolve) => {
    release = resolve;
  });
  const pendingCase = row.pendingOn !== undefined;
  try {
    const own = row.records.find((record) => record.id === row.id);
    const group = row.viaUpdateGroup ? updateGroup(row.records, own.decision) : row.records;
    const foldedPromise = foldUpdate(group, row.id, async (other) => {
      calls.push(other.id);
      if (pendingCase) trace.push(`start:${other.id}`);
      if (other.id === row.failOn) throw new Error(row.failureMessage);
      if (other.id === row.pendingOn) {
        trace.push(`pending:${other.id}`);
        await gate;
        trace.push(`resume:${other.id}`);
      }
      if (pendingCase) trace.push(`done:${other.id}`);
      return row.moveCommitted[other.id] === true;
    });
    let pendingCapture = {};
    if (pendingCase) {
      pendingCapture = {
        pendingCalls: [...calls],
        pendingTrace: [...trace],
      };
      release();
    }
    const folded = await foldedPromise;
    return {
      ...input,
      expect: {
        ...folded,
        since: folded.since.map(fixtureRecord),
        calls,
        ...pendingCapture,
        ...(pendingCase ? { trace } : {}),
      },
    };
  } catch (error) {
    return { ...input, expect: { error: error.message, calls } };
  }
}));

const capture = {
  source: "rules/update-fold.js",
  foldableStatuses: [...FOLDABLE_UPDATE_STATUSES],
  eventRouteIngress: [
    { name: "empty key", key: "" },
    { name: "delivery key", key: "delivery:abc" },
    { name: "path key", key: "x/y" },
  ].map((row) => ({ ...row, expect: eventRouteIngress(row.key) })),
  foldsWith: foldWithRows.map(({ name, stored, decision: candidate }) => ({
    name,
    stored,
    decision: candidate,
    expect: foldsWith(stored, candidate),
  })),
  updateGroup: {
    decision: groupDecision,
    records: groupRows.map(fixtureRecord),
    expect: updateGroup(groupRows, groupDecision).map(fixtureRecord),
  },
  updateSuperseded: supersededRows.map((row) => ({
    ...row,
    expect: updateSuperseded(row.group, row.id),
  })),
  foldUpdate: foldUpdateRows,
};

process.stdout.write(`${JSON.stringify(capture, null, 2)}\n`);
