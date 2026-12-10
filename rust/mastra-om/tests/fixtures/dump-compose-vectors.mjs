// Golden vectors for `ObservationStrategy.compose` (@mastra/memory dist src-CHDmfrJu.js:34497) and its
// helpers `buildMessageRange` (:37946) and `messageHasVisibleContent` (:37933), generated from the dist.
//
// Declarations are extracted verbatim with acorn (transitive closure of the roots), evaluated, and the
// prototype is used directly via Object.create(S), so every dist method resolves with the right `this`.
// Shims: the xxhash singleton is the real xxhash-wasm package; generateAnchorId returns a fixed id.
// Cases avoid the wall clock: every message has a positive `createdAt`, because the dist falls back to
// `new Date()` when a message has none.
//   TZ=UTC node rust/mastra-om/tests/fixtures/dump-compose-vectors.mjs <dist src-CHDmfrJu.js>
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { createRequire } from "node:module";

const distPath = process.argv[2];
if (!distPath) throw new Error("usage: node dump-compose-vectors.mjs <dist src-CHDmfrJu.js>");
const require = createRequire(distPath);
const acorn = require("acorn");
const xxhash = require("xxhash-wasm");
const src = readFileSync(distPath, "utf8");
const ast = acorn.parse(src, { ecmaVersion: "latest", sourceType: "module" });

const decls = new Map();
for (const node of ast.body) {
  if (node.type === "FunctionDeclaration" || node.type === "ClassDeclaration") decls.set(node.id.name, node);
  else if (node.type === "VariableDeclaration")
    for (const d of node.declarations) if (d.id.type === "Identifier") decls.set(d.id.name, node);
}

const ROOTS = ["stripThreadTags", "wrapInObservationGroup", "SyncObservationStrategy", "buildMessageRange", "estimateTokenCount"];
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

const shims = `
const hasherPromise = __hasherPromise;
function generateAnchorId() { return "anchor0000000000"; }
`;

const factory = new Function(
  "__hasherPromise",
  shims + closure + `\nreturn { SyncObservationStrategy, buildMessageRange, messageHasVisibleContent, estimateTokenCount };`,
);
const hasher = await xxhash();
const f = factory(Promise.resolve(hasher));
const S = f.SyncObservationStrategy.prototype;
// Stock TokenCounter.countString (:29455): if (!text) return 0; return estimateTokenCount(text). countObservations (:30046) delegates to it.
const tokenCounter = { countObservations: (text) => (!text ? 0 : f.estimateTokenCount(text)) };

// Context fields the dist reads through `this`: scope, retrieval, deps, opts, tokenCounter.
function makeCtx({ scope, retrieval, obscureThreadIds, threadId, messages }) {
  const c = Object.create(S);
  Object.assign(c, {
    scope,
    retrieval,
    deps: { obscureThreadIds },
    opts: { threadId, messages },
    tokenCounter,
  });
  return c;
}

const T0 = 1765120000000;
const MSG = {
  visible: (id, createdAt, text = "hi") => ({ id, role: "user", createdAt, content: { format: 2, parts: [{ type: "text", text }] } }),
  dataOnly: (id, createdAt) => ({ id, role: "assistant", createdAt, content: { format: 2, parts: [{ type: "data-om-status" }] } }),
  stepStart: (id, createdAt) => ({ id, role: "assistant", createdAt, content: { format: 2, parts: [{ type: "step-start" }] } }),
  stringContent: (id, createdAt) => ({ id, role: "user", createdAt, content: "plain text" }),
  legacyContent: (id, createdAt, content) => ({ id, role: "assistant", createdAt, content: { format: 1, content } }),
  emptyParts: (id, createdAt) => ({ id, role: "assistant", createdAt, content: { format: 2, parts: [{ type: "" }, {}, { type: "data-x" }] } }),
};

const MESSAGE_SETS = {
  textPair: [MSG.visible("m1", T0), MSG.visible("m2", T0 + 5000, "yo")],
  dataTail: [MSG.visible("m1", T0), MSG.dataOnly("m2", T0 + 9000)],
  allData: [MSG.dataOnly("m1", T0 + 1000), MSG.stepStart("m2", T0 + 2000)],
  stringFirst: [MSG.stringContent("m1", T0 + 4000), MSG.legacyContent("m2", T0 + 6000, "legacy")],
  outOfOrder: [MSG.visible("m1", T0 + 8000), MSG.visible("m2", T0 + 2000)],
  emptyParts: [MSG.emptyParts("m1", T0 + 3000), MSG.visible("m2", T0 + 1000, "ok"), MSG.emptyParts("m3", T0 + 7000)],
  single: [MSG.visible("solo", T0 + 100000, "only")],
};

const OBSERVATIONS = {
  lines: "* 🙂 observed\n* b",
  padded: "  <thread id=\"t\">* a</thread>\n* b  ",
  empty: "",
};

const EXISTING = [undefined, "", "* prior line", "<thread id=\"thread-1\">\n* old\n</thread>"];
// baseRecord.observedMessageIds: an array, an absent field, and a non-array (dist falls back to []).
const BASE_IDS = [undefined, ["old1", "m1"], "not-an-array"];

function observerOutput(observations, overrides = {}) {
  return {
    observations,
    currentTask: "triage the queue",
    suggestedContinuation: "keep going",
    threadTitle: "Queue triage",
    ...overrides,
  };
}

async function runCase({ messageSet, scope, retrieval, obscureThreadIds = false, existing, baseIds, observations, overrides = {} }) {
  const messages = MESSAGE_SETS[messageSet];
  const threadId = "thread-1";
  const c = makeCtx({ scope, retrieval, obscureThreadIds, threadId, messages });
  const output = observerOutput(observations, overrides);
  const baseRecord = baseIds === undefined ? {} : { observedMessageIds: baseIds };
  const s = await S.compose.call(c, output, existing, baseRecord);
  return {
    messageSet,
    messages,
    scope,
    retrieval,
    obscureThreadIds,
    threadId,
    existingObservations: existing ?? null,
    baseRecord: baseIds === undefined ? {} : { observedMessageIds: baseIds },
    output: {
      observations,
      currentTask: output.currentTask ?? null,
      suggestedContinuation: output.suggestedContinuation ?? null,
      threadTitle: output.threadTitle ?? null,
      extractors: output.extractors ?? null,
    },
    expected: {
      observations: s.observations,
      observationTokens: s.observationTokens,
      cycleObservationTokens: s.cycleObservationTokens,
      observedMessageIds: s.observedMessageIds,
      lastObservedAt: s.lastObservedAt.toISOString(),
      newObservationGroup: s.newObservationGroup
        ? { id: s.newObservationGroup.id, range: s.newObservationGroup.range, content: s.newObservationGroup.content }
        : null,
      suggestedContinuation: s.suggestedContinuation ?? null,
      currentTask: s.currentTask ?? null,
      threadTitle: s.threadTitle ?? null,
      extractors: s.extractors ?? null,
    },
  };
}

const jobs = [];
for (const messageSet of Object.keys(MESSAGE_SETS)) {
  for (const scope of ["resource", "thread"]) {
    for (const retrieval of [false, true]) {
      jobs.push({ messageSet, scope, retrieval, observations: OBSERVATIONS.lines, existing: EXISTING[2], baseIds: BASE_IDS[1] });
    }
  }
}
for (const existing of EXISTING) {
  for (const baseIds of BASE_IDS) {
    for (const scope of ["resource", "thread"]) {
      for (const obscureThreadIds of [false, true]) {
        jobs.push({ messageSet: "textPair", scope, retrieval: true, obscureThreadIds, observations: OBSERVATIONS.padded, existing, baseIds });
      }
    }
  }
}
for (const observations of Object.values(OBSERVATIONS)) {
  jobs.push({ messageSet: "dataTail", scope: "resource", retrieval: true, observations, existing: EXISTING[3], baseIds: BASE_IDS[2] });
  jobs.push({ messageSet: "emptyParts", scope: "thread", retrieval: true, observations, existing: EXISTING[1], baseIds: undefined });
}
jobs.push({
  messageSet: "single",
  scope: "thread",
  retrieval: false,
  observations: OBSERVATIONS.lines,
  existing: undefined,
  baseIds: undefined,
  overrides: { threadTitle: undefined, suggestedContinuation: undefined, currentTask: undefined },
});

jobs.push({
  messageSet: "textPair",
  scope: "thread",
  retrieval: false,
  observations: OBSERVATIONS.lines,
  existing: undefined,
  baseIds: undefined,
  overrides: {
    extractors: [
      { slug: "current-task", metadataKeyPath: "currentTask" },
      { slug: "custom-notes", metadataKeyPath: false },
    ],
  },
});
jobs.push({
  messageSet: "dataTail",
  scope: "resource",
  retrieval: true,
  observations: OBSERVATIONS.padded,
  existing: EXISTING[2],
  baseIds: BASE_IDS[1],
  overrides: { extractors: [] },
});
const compose = [];
for (const job of jobs) compose.push(await runCase(job));

const ranges = Object.entries(MESSAGE_SETS).map(([messageSet, messages]) => ({
  messageSet,
  messages,
  messageRange: f.buildMessageRange(messages),
  visible: messages.map((m) => f.messageHasVisibleContent(m)),
}));

const out = {
  source:
    "@mastra/memory dist src-CHDmfrJu.js: ObservationStrategy.compose (:34497) with getMaxMessageTimestamp (:33972), createObservationGroup, wrapObservations, TokenCounter.countObservations (:30046, countString :29455); buildMessageRange (:37946), messageHasVisibleContent (:37933). Extracted verbatim via acorn (dump-compose-vectors.mjs).",
  timezone: process.env.TZ ?? "",
  anchorId: "anchor0000000000",
  ranges,
  compose,
};
const here = new URL(".", import.meta.url).pathname;
writeFileSync(join(here, "compose-dist-vectors.json"), JSON.stringify(out, null, 2) + "\n");
console.log(`wrote ${compose.length} compose cases, ${ranges.length} range cases`);
