// Golden vectors for the thread-metadata plan of `ObservationStrategy.persist` (@mastra/memory dist
// src-CHDmfrJu.js:34521). The helpers it calls are extracted verbatim from the dist with acorn (the
// transitive closure of the declarations named in ROOTS), evaluated, and run. The persist body itself
// (the title, metadata and cursor composition) is mirrored in planPersist below, line for line.
//   TZ=UTC node rust/mastra-om/tests/fixtures/dump-persist-plan-vectors.mjs <dist src-CHDmfrJu.js>
import { readFileSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";

const [distPath, corePath, outPath] = process.argv.slice(2);
if (!distPath || !corePath) throw new Error("usage: node dump-persist-plan-vectors.mjs <memory dist src-CHDmfrJu.js> <core dist stream-*.js> [out.json]");
const require = createRequire(distPath);
const acorn = require("acorn");

// name -> { node, src }; the OM helpers are imported by the memory dist from /core/memory.
const decls = new Map();
for (const file of [distPath, corePath]) {
  const text = readFileSync(file, "utf8");
  const body = acorn.parse(text, { ecmaVersion: "latest", sourceType: "module" }).body;
  for (const node of body) {
    const add = (name) => decls.set(name, { node, src: text });
    if (node.type === "FunctionDeclaration" || node.type === "ClassDeclaration") add(node.id.name);
    else if (node.type === "VariableDeclaration")
      for (const d of node.declarations) if (d.id.type === "Identifier") add(d.id.name);
  }
}

const ROOTS = [
  "resolveThreadTitleUpdate",
  "buildThreadMetadataFromExtractedValues",
  "getThreadOMMetadata",
  "setThreadOMMetadata",
  "getLastObservedMessageCursor",
];
for (const r of ROOTS) if (!decls.has(r)) throw new Error(`dist declaration missing: ${r}`);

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

const included = new Map(); // node -> src text
const queue = [...ROOTS];
const seen = new Set();
while (queue.length) {
  const name = queue.shift();
  if (seen.has(name) || !decls.has(name)) continue;
  seen.add(name);
  const { node, src } = decls.get(name);
  included.set(node, src);
  for (const r of refs(node)) if (!seen.has(r)) queue.push(r);
}
const closure = [...included].map(([n, text]) => text.slice(n.start, n.end)).join("\n");

const f = new Function(
  closure +
    `\nreturn { resolveThreadTitleUpdate, buildThreadMetadataFromExtractedValues, getThreadOMMetadata, setThreadOMMetadata, getLastObservedMessageCursor };`,
)();

// Mirror of `ObservationStrategy.prototype.persist` (dist 34548-34566), from the thread read onward.
// Returns the patch the dist hands to `storage.patchThread`; `title` is undefined when it is kept.
function planPersist(thread, processed, extractors, messages) {
  const newTitle = f.resolveThreadTitleUpdate(thread, processed.threadTitle);
  const shouldUpdateThreadTitle = newTitle !== void 0;
  const previousOmMetadata = f.getThreadOMMetadata(thread.metadata);
  const metadataUpdate = f.buildThreadMetadataFromExtractedValues(processed.extractors ?? extractors, processed.extractedValues);
  const newMetadata = f.setThreadOMMetadata(thread.metadata, {
    suggestedResponse: metadataUpdate.suggestedResponse ?? processed.suggestedContinuation,
    currentTask: metadataUpdate.currentTask ?? processed.currentTask,
    threadTitle: metadataUpdate.threadTitle ?? processed.threadTitle,
    extracted: {
      ...previousOmMetadata?.extracted ?? {},
      ...metadataUpdate.extracted ?? {},
    },
    lastObservedMessageCursor: f.getLastObservedMessageCursor(messages),
  });
  return { title: shouldUpdateThreadTitle ? newTitle : void 0, metadata: newMetadata };
}

const EXTRACTORS = [
  { slug: "topic", metadataKeyPath: "research.topic" },
  { slug: "budget", metadataKeyPath: "budget" },
  { slug: "notes", metadataKeyPath: false },
];

const MSG = (id, ms) => ({ id, createdAt: new Date(ms) });

const CASES = [
  {
    name: "fresh thread, title and extracted values",
    thread: { title: null, metadata: null },
    processed: {
      threadTitle: "  Plan the rollout  ",
      currentTask: "ship it",
      suggestedContinuation: "continue",
      extractedValues: { topic: "rust", budget: 42, notes: "skipped" },
    },
    messages: [MSG("m1", 1000), MSG("m2", 2000)],
  },
  {
    name: "pinned title keeps the stored title",
    thread: { title: "Old", metadata: { titlePinned: true } },
    processed: { threadTitle: "A better title", extractedValues: {} },
    messages: [],
  },
  {
    name: "short candidate title is not persisted",
    thread: { title: "Keep me", metadata: {} },
    processed: { threadTitle: "ab" },
    messages: [],
  },
  {
    name: "merge over stored extracted values and sibling keys",
    thread: {
      title: "Same",
      metadata: {
        other: { keep: true },
        mastra: {
          keep: 1,
          om: { currentTask: "old task", suggestedResponse: "old", extracted: { topic: "old", extra: "kept" } },
        },
      },
    },
    processed: {
      threadTitle: "Same",
      extractedValues: { topic: "new", budget: null },
    },
    messages: [MSG("m9", 5000)],
  },
  {
    name: "absent fields remove stored om keys",
    thread: {
      title: null,
      metadata: { mastra: { om: { currentTask: "gone", threadTitle: "gone", suggestedResponse: "gone" } } },
    },
    processed: {},
    messages: [MSG("", 100)],
  },
  {
    name: "extractor list from processed overrides the config list",
    thread: { title: null, metadata: null },
    processed: {
      extractors: [{ slug: "budget", metadataKeyPath: "x.y" }],
      extractedValues: { topic: "dropped", budget: "kept" },
    },
    messages: [MSG("a", 1), MSG("b", 1)],
  },
];

const vectors = CASES.map((c) => ({
  name: c.name,
  thread: c.thread,
  processed: c.processed,
  extractors: EXTRACTORS,
  messages: c.messages.map((m) => ({ id: m.id, createdAtMs: m.createdAt.getTime() })),
  expected: planPersist(c.thread, c.processed, EXTRACTORS, c.messages),
}));

const out = outPath ?? new URL("./persist-plan-dist-vectors.json", import.meta.url).pathname;
writeFileSync(out, JSON.stringify(vectors, null, 2) + "\n");
console.log(`wrote ${vectors.length} vectors to ${out}`);
