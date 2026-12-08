// Golden vectors for `ObservationStrategy.persist` head-retry (@mastra/memory dist src-CHDmfrJu.js:34521,
// commitActiveObservationsToHead :34075, getLineageHead :33652), generated from the dist.
//
// Declarations are extracted verbatim with acorn (transitive closure of the roots) and evaluated. The
// prototype is used via Object.create(S) so dist methods resolve with the right `this`. Storage is a
// scripted in-memory fake: each scenario fixes the head record(s) read per call and the outcome of each
// commitActiveObservations call, so every branch of the retry loop is exercised deterministically.
//   TZ=UTC node rust/mastra-om/tests/fixtures/dump-persist-head-retry.mjs <dist src-CHDmfrJu.js> > vectors.json
import { readFileSync } from "node:fs";
import { pathToFileURL } from "node:url";
import { createRequire, isBuiltin } from "node:module";

const distPath = process.argv[2];
if (!distPath) throw new Error("usage: node dump-persist-head-retry.mjs <dist src-CHDmfrJu.js>");
const require = createRequire(distPath);
const acorn = require("acorn");
const xxhash = require("xxhash-wasm");
const src = readFileSync(distPath, "utf8");
const ast = acorn.parse(src, { ecmaVersion: "latest", sourceType: "module" });

const decls = new Map();
for (const node of ast.body) {
  if (node.type === "FunctionDeclaration" || node.type === "ClassDeclaration") decls.set(node.id.name, node);
  else if (node.type === "VariableDeclaration")
    for (const d of node.declarations) {
      if (d.id.type === "Identifier") decls.set(d.id.name, node);
      else if (d.id.type === "ObjectPattern") for (const p of d.id.properties) decls.set(p.value.name, node);
    }
}

const ROOTS = ["SyncObservationStrategy", "getLineageHead", "resolveThreadTitleUpdate", "MAX_HEAD_COMMIT_RETRIES"];
const STUBS = new Set(["hasherPromise", "generateAnchorId"]);

function refs(node) {
  const names = new Set();
  (function walk(n) {
    if (!n || typeof n !== "object") return;
    if (Array.isArray(n)) return n.forEach(walk);
    if (n.type === "Identifier") names.add(n.name);
    for (const k of Object.keys(n)) if (k !== "type") walk(n[k]);
  })(node);
  return names;
}

const included = new Map();
const queue = [...ROOTS];
const seen = new Set();
while (queue.length) {
  const name = queue.shift();
  if (seen.has(name) || STUBS.has(name) || !decls.has(name)) continue;
  seen.add(name);
  const node = decls.get(name);
  included.set(node, true);
  for (const r of refs(node)) if (!seen.has(r)) queue.push(r);
}
const ordered = [...included.keys()].sort((a, b) => a.start - b.start);
const closure = ordered.map((n) => src.slice(n.start, n.end)).join("\n");
// Imports the closure uses (e.g. @mastra/core/memory thread-metadata helpers) come from the real packages.
const importedNames = new Map();
for (const node of ast.body)
  if (node.type === "ImportDeclaration")
    for (const s of node.specifiers) importedNames.set(s.local.name, { source: node.source.value, imported: s.imported?.name ?? "default" });
const referenced = new Set();
for (const node of included.keys()) for (const r of refs(node)) referenced.add(r);
const usedImports = [...referenced].filter((name) => importedNames.has(name)).map((name) => ({ local: name, ...importedNames.get(name) }));
const importBindings = {};
for (const { local, source, imported } of usedImports) {
  const url = isBuiltin(source) ? source : pathToFileURL(require.resolve(source)).href;
  importBindings[local] = (await import(url))[imported];
}
const importShims = usedImports.map(({ local }) => `const ${local} = __imports[${JSON.stringify(local)}];`).join("\n");

const shims = `
${importShims}
const hasherPromise = __hasherPromise;

function generateAnchorId() { return "anchor0000000000"; }
`;

const factory = new Function(
  "__hasherPromise",
  "__asyncHooks",
  "__imports",
  shims + closure + `\nreturn { SyncObservationStrategy, getLineageHead, MAX_HEAD_COMMIT_RETRIES, estimateTokenCount };`,
);
const hasher = await xxhash();
const f = factory(Promise.resolve(hasher), require("node:async_hooks"), importBindings);
const S = f.SyncObservationStrategy.prototype;
const tokenCounter = { countObservations: (text) => (!text ? 0 : f.estimateTokenCount(text)) };

const T0 = 1765120000000;
const MESSAGES = [
  { id: "m1", role: "user", createdAt: T0, content: { format: 2, parts: [{ type: "text", text: "hi" }] } },
  { id: "m2", role: "user", createdAt: T0 + 5000, content: { format: 2, parts: [{ type: "text", text: "yo" }] } },
];
const CYCLE_IDS = MESSAGES.map((m) => m.id);

const OBSERVER_RESULT = {
  observations: "* 🙂 observed\n* b",
  currentTask: "triage the queue",
  suggestedContinuation: "keep going",
  threadTitle: "Queue triage",
};

// Head record shape read by getLineageHead / commitActiveObservationsToHead.
function record(over = {}) {
  return {
    id: "gen-1",
    threadId: "thread-1",
    resourceId: "res-1",
    generationCount: 1,
    activeObservations: "",
    observedMessageIds: [],
    observationTokenCount: 0,
    ...over,
  };
}

// Each scenario: `heads` is the ordered list returned by getObservationalMemory (last repeats), `history`
// the generation history, `commits` the ordered commitActiveObservations outcomes ("applied" or a
// {applied:false,reason} record), `thread` the getThreadById result, and `origin` the strategy's record.
function scenario(name, s) {
  return { name, ...s };
}

const SCENARIOS = [
  scenario("applied-same-head", {
    origin: record(),
    heads: [record()],
    history: [],
    commits: ["applied"],
    thread: { id: "thread-1", title: undefined, metadata: {} },
    composedFrom: "",
  }),
  scenario("head-moved-recomposes", {
    origin: record(),
    heads: [record({ id: "gen-2", generationCount: 2, activeObservations: "* prior line" })],
    history: [{ record: record(), gen: 1 }],
    commits: ["applied"],
    thread: { id: "thread-1", title: undefined, metadata: {} },
    composedFrom: "",
  }),
  scenario("already-covered-skips-thread-patch", {
    origin: record(),
    heads: [record({ id: "gen-2", generationCount: 2, activeObservations: "* other", observedMessageIds: ["m1", "m2"] })],
    history: [{ record: record(), gen: 1 }],
    commits: [],
    thread: { id: "thread-1", title: undefined, metadata: {} },
    composedFrom: "",
  }),
  scenario("retry-after-not-applied", {
    origin: record(),
    heads: [record(), record({ id: "gen-2", generationCount: 2, activeObservations: "* raced" })],
    history: [{ record: record(), gen: 1 }],
    commits: [{ applied: false, reason: "expectedActiveObservations mismatch" }, "applied"],
    thread: { id: "thread-1", title: undefined, metadata: {} },
    composedFrom: "",
  }),
  scenario("record-cleared-not-committed", {
    origin: record(),
    heads: [null],
    history: [],
    commits: [],
    thread: null,
    composedFrom: "",
  }),
  scenario("retries-exhausted-not-committed", {
    origin: record(),
    heads: [record()],
    history: [],
    commits: Array.from({ length: 64 }, () => ({ applied: false, reason: "raced" })),
    thread: null,
    composedFrom: "",
  }),
];

async function runScenario(s) {
  const calls = { commits: [], patches: [], indexed: [], getThread: 0 };
  let headIdx = 0;
  let commitIdx = 0;
  const storage = {
    async getObservationalMemory() {
      const h = s.heads[Math.min(headIdx, s.heads.length - 1)];
      headIdx += 1;
      return h;
    },
    async getObservationalMemoryHistory() {
      return s.history.map((h) => h.record);
    },
    async commitActiveObservations(input) {
      calls.commits.push(input);
      const next = s.commits[commitIdx++];
      if (next === undefined) throw new Error(`scenario ${s.name}: unscripted commit`);
      return next === "applied" ? { applied: true } : next;
    },
    async getThreadById() {
      calls.getThread += 1;
      return s.thread;
    },
    async patchThread(args) {
      calls.patches.push(args);
    },
  };
  const c = Object.create(S);
  Object.assign(c, {
    storage,
    scope: "thread",
    retrieval: { vector: true },
    tokenCounter,
    observationConfig: { extractors: undefined },
    cycleId: "cycle-fixed",
    deps: { onIndexObservations: async (args) => calls.indexed.push(args) },
    opts: { threadId: "thread-1", resourceId: "res-1", messages: MESSAGES, record: s.origin, abortSignal: undefined },
    observerResult: OBSERVER_RESULT,
    composedFrom: s.composedFrom,
    streamMarker: async () => {},
  });
  const processed = await c.compose(OBSERVER_RESULT, s.origin.activeObservations ?? "", s.origin);
  const out = await c.persist(processed);
  return {
    scenario: s.name,
    status: out.status,
    reason: out.reason,
    alreadyCovered: out.alreadyCovered,
    recordId: out.record?.id,
    processedObservations: out.processed?.observations,
    newObservationGroupId: out.processed?.newObservationGroup?.id,
    threadTitle: out.processed?.threadTitle,
    observedMessageIds: out.processed?.observedMessageIds,
    commitCount: calls.commits.length,
    commitExpected: calls.commits.map((c) => c.expectedActiveObservations),
    commitObservations: calls.commits.map((c) => c.observations),
    indexedGroupIds: calls.indexed.map((i) => i.groupId),
    threadPatched: calls.patches.length,
    patch: calls.patches[0] ?? null,
  };
}

const vectors = [];
for (const s of SCENARIOS) vectors.push(await runScenario(s));
process.stdout.write(JSON.stringify({ maxHeadCommitRetries: f.MAX_HEAD_COMMIT_RETRIES, vectors }, null, 2) + "\n");
