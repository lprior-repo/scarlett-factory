// Golden vectors for the observational-memory features temporalMarkers, observeAttachments and
// threadTitle, taken from the shipped @mastra/memory dist (not re-typed by hand).
//
// The requested functions are extracted from the dist with acorn: the transitive closure of
// top-level declarations they reference is copied verbatim and evaluated. Names in STUBS are not
// copied; they are supplied by the shim below (only where the dist body is outside this feature).
//   TZ=UTC node rust/mastra-om/tests/fixtures/dump-om-features-vectors.mjs <dist src-CHDmfrJu.js>
import { readFileSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { createRequire } from "node:module";

const distPath = process.argv[2];
if (!distPath) throw new Error("usage: node dump-om-features-vectors.mjs <dist src-CHDmfrJu.js>");
const require = createRequire(distPath);
const acorn = require("acorn");
const src = readFileSync(distPath, "utf8");
const ast = acorn.parse(src, { ecmaVersion: "latest", sourceType: "module" });

// name -> [start, end) of its top-level declaration
const decls = new Map();
for (const node of ast.body) {
  if (node.type === "FunctionDeclaration") decls.set(node.id.name, node);
  else if (node.type === "VariableDeclaration")
    for (const d of node.declarations) if (d.id.type === "Identifier") decls.set(d.id.name, node);
}

const ROOTS = [
  "formatTemporalGap", "shouldIncludeObserverAttachment", "resolveObserverAttachmentMimeType",
  "resolveThreadTitleUpdate", "parseObserverOutput", "parseMultiThreadObserverOutput", "OBSERVER_IMAGE_FILE_EXTENSIONS",
  "describeDegenerateOutput", "detectDegenerateRepetition", "sanitizeObservationLines", "withoutRequiredSections",
  "insertTemporalGapMarkers", "getTemporalGapReminderText", "getTemporalGapReminderMetadata",
  "getTemporalGapReminderAttributes", "isTemporalGapMarkerForMessage",
  "buildObserverSystemPrompt", "OBSERVER_EXTRACTION_INSTRUCTIONS", "OBSERVER_GUIDELINES",
  "currentTaskInstructions", "suggestedResponseInstructions", "threadTitleInstructions",
  "buildThreadMetadataFromExtractedValues", "getLastObservedMessageCursor", "createThreadUpdateMarker",
];
// Not copied: replaced by the shim, or the OBSERVER_SYSTEM_PROMPT default constant (unused by vectors).
const STUBS = new Set([
  "OBSERVER_SYSTEM_PROMPT", "isThreadTitlePinned", "formatTemporalTimestamp",
  "getDateTimeFormat", "getObservableMessages",
]);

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

const included = new Map(); // decl node -> name order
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
const isThreadTitlePinned = (m) => m?.titlePinned === true;
function getDateTimeFormat(name, timeZone, options) {
  return new Intl.DateTimeFormat("en-US", { ...options, timeZone });
}
function formatTemporalTimestamp(date) {
  if (Number.isNaN(date.getTime())) return "Invalid Date";
  return getDateTimeFormat("temporal-timestamp", void 0, {
    year: "numeric", month: "2-digit", day: "2-digit", hour: "numeric", minute: "2-digit", hour12: true, timeZoneName: "short",
  }).format(date);
}
// The scenario's messageList carries the full observable list on __all.
function getObservableMessages(messageList) {
  return messageList.__all;
}
`;

const factory = new Function(
  shims + closure + `\nreturn { ${ROOTS.join(", ")} , formatTemporalTimestamp };`,
);
const f = factory();

const GAP_MS = [0, 599_999, 600_000, 600_000 * 2, 3_600_000, 3_600_000 + 60_000, 3_600_000 * 2 + 60_000 * 3,
  86_400_000, 86_400_000 * 2 + 3_600_000 * 5, 7 * 86_400_000, 9 * 86_400_000, 30 * 86_400_000, 45 * 86_400_000,
  365 * 86_400_000, 2 * 365 * 86_400_000 + 3 * 30 * 86_400_000, -5_000_000];
const formatTemporalGap = GAP_MS.map((gapMs) => ({ gapMs, gapText: f.formatTemporalGap(gapMs) }));

const TS_MS = [1_765_120_000_000, 1_735_732_800_000, 0];
const timestamps = TS_MS.map((ms) => ({ ms, text: f.formatTemporalTimestamp(new Date(ms)) }));
timestamps.push({ ms: "NaN", text: f.formatTemporalTimestamp(new Date(Number.NaN)) });

const PARTS = [
  { type: "file", mimeType: "application/pdf", filename: "a.pdf" },
  { type: "file", mimeType: "IMAGE/PNG", filename: "x" },
  { type: "file", filename: "photo.JPG" },
  { type: "file", data: "data:image/webp;base64,AAAA" },
  { type: "file", data: "https://cdn.example.com/p/render.gif?v=1#x" },
  { type: "file", data: "https://cdn.example.com/doc.pdf" },
  { type: "file", data: "ftp://example.com/render.png" },
  { type: "file", filename: "notes.txt" },
  { type: "file" },
  { type: "image", image: "data:image/png;base64,AAAA" },
];
const FILTERS = [undefined, true, false, [], ["image/*", "application/pdf"], ["*"], ["  "], ["image/png"], ["video/*"]];
const attachments = PARTS.map((part, partIndex) => ({
  partIndex,
  mimeType: f.resolveObserverAttachmentMimeType(part),
  included: FILTERS.map((filter) => f.shouldIncludeObserverAttachment(part, filter)),
}));

const TITLE_OUTPUTS = [
  "<observations>\n* a\n</observations>\n<thread-title>Auth bug fix</thread-title>",
  "<observations>* a</observations>\n  <thread-title>  Deploy pipeline  </thread-title>",
  "<observations>* a</observations>\n<THREAD-TITLE>Upper Case</THREAD-TITLE>",
  "<observations>* a</observations>\n<thread-title></thread-title>",
  "<observations>* a</observations>",
  "<observations>* a</observations>\n<thread-title>first</thread-title>\n<thread-title>second</thread-title>",
];
const singleThread = TITLE_OUTPUTS.map((output) => {
  const r = f.parseObserverOutput(output, []);
  return { output, threadTitle: r.threadTitle, observations: r.observations };
});
const MULTI_OUTPUTS = [
  "<thread id=\"t1\">\n<observations>* a</observations>\n<thread-title>Alpha title</thread-title>\n</thread>\n<thread id=\"t2\">\n<observations>* b</observations>\n</thread>",
  "<thread id=\"t1\"><observations>* a</observations><THREAD-TITLE>Mixed case</THREAD-TITLE></thread>",
];
const multiThread = MULTI_OUTPUTS.map((output) => {
  const r = f.parseMultiThreadObserverOutput(output, []);
  return { output, threads: Object.fromEntries([...r.threads.entries()].map(([id, t]) => [id, { threadTitle: t.threadTitle, observations: t.observations }])) };
});

const TITLE_UPDATES = [
  { thread: { title: "Old", metadata: {} }, generated: "New topic" },
  { thread: { title: "Old", metadata: {} }, generated: "  ab  " },
  { thread: { title: "Old", metadata: {} }, generated: "  Trimmed title  " },
  { thread: { title: "Same", metadata: {} }, generated: "Same" },
  { thread: { title: "Old", metadata: { titlePinned: true } }, generated: "Replacement" },
  { thread: { title: "Old", metadata: { titlePinned: "yes" } }, generated: "Accepted since not === true" },
  { thread: { title: "Old", metadata: {} }, generated: undefined },
  { thread: { title: undefined, metadata: undefined }, generated: "Fresh" },
];
const titleUpdates = TITLE_UPDATES.map((c) => ({ ...c, update: f.resolveThreadTitleUpdate(c.thread, c.generated) ?? null }));

// Temporal gap markers: run the dist's insertTemporalGapMarkers and record each sendSignal payload.
const MIN = 60_000;
const HOUR = 3_600_000;
const T0 = 1_765_120_000_000;
const msg = (id, createdAt, parts = [], metadata = {}) => ({ id, createdAt, content: { parts, metadata } });
const TEMPORAL_SCENARIOS = [
  { name: "gap-two-hours", all: [msg("m1", T0, [{ type: "text", text: "a", createdAt: T0 }]), msg("m2", T0 + 2 * HOUR, [{ type: "text", text: "b" }])], latest: "m2" },
  { name: "gap-under-threshold", all: [msg("m1", T0), msg("m2", T0 + 5 * MIN)], latest: "m2" },
  { name: "latest-first-message", all: [msg("m1", T0)], latest: "m1" },
  { name: "latest-is-marker", all: [msg("m1", T0), msg("__temporal_gap_old", T0 + 2 * HOUR)], latest: "__temporal_gap_old" },
  { name: "already-marked", all: [msg("m1", T0), msg("__temporal_gap_old", T0 + 30 * MIN, [], { precedesMessageId: "m2" }), msg("m2", T0 + 2 * HOUR)], latest: "m2" },
  { name: "skip-previous-marker", all: [msg("m1", T0), msg("__temporal_gap_old", T0 + 30 * MIN, [], { precedesMessageId: "zz" }), msg("m2", T0 + 2 * HOUR)], latest: "m2" },
  { name: "part-timestamps", all: [msg("m1", T0, [{ type: "text", text: "a", createdAt: T0 }, { type: "text", text: "b", createdAt: T0 + HOUR }]), msg("m2", T0 + 3 * HOUR, [{ type: "text", text: "c", createdAt: T0 + 1.5 * HOUR }, { type: "text", text: "d", createdAt: T0 + 4 * HOUR }])], latest: "m2" },
];
const temporalGaps = [];
for (const sc of TEMPORAL_SCENARIOS) {
  const latestMsg = sc.all.find((m) => m.id === sc.latest);
  const messageList = { __all: sc.all, get: { input: { db: () => [latestMsg] } } };
  const signals = [];
  await f.insertTemporalGapMarkers({ messageList, sendSignal: async (s) => { signals.push(s); } });
  temporalGaps.push({
    name: sc.name,
    all: sc.all,
    latest: sc.latest,
    signals: signals.map((s) => ({
      idPrefix: s.id.replace(/[0-9a-f-]{36}$/, "<uuid>"),
      type: s.type,
      tagName: s.tagName,
      contents: s.contents,
      createdAt: s.createdAt.getTime(),
      acceptedAt: s.acceptedAt.getTime(),
      attributes: s.attributes,
      metadata: s.metadata,
    })),
  });
}

// Observer system prompts: the dist's buildObserverSystemPrompt over every config axis the runtime uses.
// Extractor sets follow the dist's built-in Extractor shape (dist 24432) and composeObservationExtractors (dist 33429).
const SCARLETT_OM = JSON.parse(readFileSync(new URL("scarlett-factory-om-config.json", import.meta.url), "utf8"))[0].observationalMemory;
const BUILT_INS = [
  { slug: "current-task", mode: "inline", required: false, instructions: f.currentTaskInstructions },
  { slug: "suggested-response", mode: "inline", required: false, instructions: f.suggestedResponseInstructions },
  { slug: "thread-title", mode: "inline", required: false, instructions: f.threadTitleInstructions },
];
const EXTRACTOR_SETS = {
  undefined: undefined,
  none: [],
  builtIns: BUILT_INS,
  currentTaskOnly: [BUILT_INS[0]],
  threadTitleOnly: [BUILT_INS[2]],
  requiredCurrentTask: [{ ...BUILT_INS[0], required: true }, BUILT_INS[1], BUILT_INS[2]],
  withStructured: [...BUILT_INS, { slug: "custom-field", mode: "structured", required: false, instructions: "Custom field" }],
};
const INSTRUCTIONS = {
  undefined: undefined,
  empty: "",
  scarlett: SCARLETT_OM.observation.instruction,
};
const observerPrompts = [];
for (const [multiThread, multiName] of [[false, "single"], [true, "multi"]])
  for (const [instrName, instruction] of Object.entries(INSTRUCTIONS))
    for (const includeThreadTitle of [false, true])
      for (const [setName, extractors] of Object.entries(EXTRACTOR_SETS))
        observerPrompts.push({
          multiThread: multiName,
          instructionName: instrName,
          instruction: instruction ?? null,
          includeThreadTitle,
          extractorSet: setName,
          extractors: extractors?.map(({ slug, mode, required, instructions }) => ({ slug, mode, required, instructions })) ?? null,
          prompt: f.buildObserverSystemPrompt(multiThread, instruction, includeThreadTitle, extractors),
        });
// parseObserverOutput / parseMultiThreadObserverOutput over extracted-values blocks, inline tags,
// structured extractors, degenerate repetition and batched multi-thread calls (withoutRequiredSections).
// Extractors carry the built-in z.string() schema the dist reads via extractor.schema.safeParse.
const { z } = require("zod");
const withSchema = (list) => list.map((e) => ({ ...e, schema: z.string() }));
const PARSE_SETS = {
  none: withSchema([]),
  builtIns: withSchema(BUILT_INS),
  requiredCurrentTask: withSchema(EXTRACTOR_SETS.requiredCurrentTask),
  withStructured: withSchema(EXTRACTOR_SETS.withStructured),
};
PARSE_SETS.batchRequired = f.withoutRequiredSections(PARSE_SETS.requiredCurrentTask);
const toParsed = (r) => ({
  observations: r.observations,
  currentTask: r.currentTask ?? null,
  suggestedContinuation: r.suggestedContinuation ?? null,
  threadTitle: r.threadTitle ?? null,
  extractedValues: Object.entries(r.extractedValues ?? {}),
  extractionFailures: (r.extractionFailures ?? []).map(({ slug, error }) => ({ slug, error })),
  degenerate: r.degenerate === true,
});
const REPEAT = `<observations>\n${Array.from({ length: 30 }, () => ["* 🔴 (14:30) the same observation one", "* 🔴 (14:31) the same observation two", "* 🔴 (14:32) the same observation three", "* 🔴 (14:33) the same observation four", "* 🔴 (14:34) the same observation five"].join("\n")).join("\n")}\n</observations>`;
const PARSE_OUTPUTS = [
  "<observations>\n* a\n</observations>\n<current-task>Fix bug</current-task>\n<suggested-response>Run tests</suggested-response>\n<thread-title>Auth</thread-title>",
  "<observations>\n* 🔴 (14:30) first\n* 🟡 (14:31) second\n</observations>\n<extracted-values>\n{\"current-task\": \"Ship it\", \"suggested-response\": \"UNCHANGED\"}\n</extracted-values>",
  "<observations>* a</observations>\n<extracted-values>Write only the extracted values JSON object here.</extracted-values>\n<current-task>From tag</current-task>",
  "<observations>* a</observations>\n<extracted-values>{\"current-task\": \"UNCHANGED\", \"thread-title\": \"Unchanged title\"}</extracted-values>",
  "<observations>* a</observations>\n<extracted-values>{\"current-task\": 5, \"suggested-response\": \"\"}</extracted-values>",
  "<observations>* a</observations>\n<extracted-values>{bad json</extracted-values>",
  "<observations>* a</observations>\n<extracted-values>[1, 2]</extracted-values>",
  "<observations>* a</observations>\n<current-task>\"Quoted task\"</current-task>\n<current-task>  \n</current-task>",
  "<observations>* a</observations>\n<current-task>   </current-task>",
  "<observations>* a</observations>",
  "* item one\n  * nested item\n* item two",
  "<observations>* a</observations>\n<extracted-values>{\"current-task\": \"x\"}</extracted-values>\n<extracted-values>{\"current-task\": \"y\", \"suggested-response\": \"second\"}</extracted-values>",
  "<observations>* a</observations>\n<suggested-response>Use <b>tags</b> here</suggested-response>",
  REPEAT,
];
const observerParse = [];
for (const output of PARSE_OUTPUTS)
  for (const [setName, extractors] of Object.entries(PARSE_SETS))
    observerParse.push({ output, extractorSet: setName, result: toParsed(f.parseObserverOutput(output, extractors)) });
const MULTI_PARSE_OUTPUTS = [
  "<observations>\n<thread id=\"t1\">\n<observations>* a</observations>\n<current-task>Task A</current-task>\n<thread-title>Title A</thread-title>\n<extracted-values>{\"suggested-response\": \"Reply A\"}</extracted-values>\n</thread>\n<thread id=\"t2\">\n* b\n</thread>\n</observations>",
  "<thread id=\"t1\">* a</thread>\n<thread id=\"t1\">* replaced</thread>\n<thread id=\"t2\">  </thread>\n<thread id=\"t3\"><current-task>  </current-task>* c</thread>",
  "<THREAD ID=\"t9\">* upper\n<current-task>Upper task</current-task></THREAD>\n<thread id=\"t8\"></thread>",
  "<thread id=\"t4\"><extracted-values>{\"current-task\": \"JSON task\", \"thread-title\": 7}</extracted-values>* d</thread>",
  "<thread id=\"t5\">* e\n<current-task>Required missing?</current-task></thread>\n<thread id=\"t6\">* f</thread>",
  REPEAT,
];
const observerParseMulti = [];
for (const output of MULTI_PARSE_OUTPUTS)
  for (const [setName, extractors] of Object.entries(PARSE_SETS)) {
    const r = f.parseMultiThreadObserverOutput(output, extractors);
    observerParseMulti.push({
      output,
      extractorSet: setName,
      degenerate: r.degenerate === true,
      threads: [...r.threads.entries()].map(([id, t]) => [id, toParsed(t)]),
    });
  }
// describeDegenerateOutput over degenerate and non-degenerate text (dist 24xxx: strategy, ratios, head/tail).
const DEGENERATE_TEXTS = [
  REPEAT,
  `<observations>\n${Array.from({ length: 80 }, (_, i) => `* 🟡 (09:${String(i % 60).padStart(2, "0")}) distinct observation number ${i}`).join("\n")}\n</observations>`,
  Array.from({ length: 300 }, () => "* short loop alpha beta\n* short loop gamma delt").join("\n"),
];
const degenerateDescriptions = DEGENERATE_TEXTS.map((text) => ({
  text,
  degenerate: f.detectDegenerateRepetition(f.sanitizeObservationLines(text)),
  description: f.describeDegenerateOutput(text),
}));
console.log("wrote om-features-dist-vectors.json; closure decls:", ordered.length);

// Thread metadata persisted after an observation cycle (persist, dist 34520-34575). Extracted
// values are strings (the observer parser yields only strings). The om update always lists all
// five keys, as persist does; `undefined` is dropped by JSON, which removes the key from the record.
const core = await import(join(dirname(distPath), "../../core/dist/memory/index.js"));
const plain = (value) => (value === undefined ? "<undefined>" : JSON.parse(JSON.stringify(value)));
const EXTRACTOR_CASES = [
  {
    name: "mixed-paths",
    extractors: [
      { slug: "current-task", metadataKeyPath: "currentTask" },
      { slug: "thread-title", metadataKeyPath: "threadTitle" },
      { slug: "custom", metadataKeyPath: "extracted.custom" },
      { slug: "free", metadataKeyPath: "a.b.c" },
      { slug: "off", metadataKeyPath: false },
    ],
    values: { "current-task": "Ship it", "thread-title": "T", custom: "5", free: "x1", off: "no", unlisted: "z" },
  },
  { name: "empty-values-dropped", extractors: [{ slug: "current-task", metadataKeyPath: "currentTask" }, { slug: "custom", metadataKeyPath: "extracted.custom" }], values: { "current-task": "", custom: "0" } },
  { name: "no-values", extractors: [{ slug: "current-task", metadataKeyPath: "currentTask" }], values: undefined },
  { name: "empty-segments-trimmed", extractors: [{ slug: "s", metadataKeyPath: "..x." }], values: { s: "v" } },
  { name: "unsafe-segment", extractors: [{ slug: "bad", metadataKeyPath: "a.__proto__.x" }], values: { bad: "v" } },
  {
    name: "later-path-replaces-scalar",
    extractors: [{ slug: "s1", metadataKeyPath: "extracted" }, { slug: "s2", metadataKeyPath: "extracted.s2" }],
    values: { s1: "scalar", s2: "nested" },
  },
];
const extractorMetadata = EXTRACTOR_CASES.map(({ name, extractors, values }) => {
  try {
    return { name, extractors, values: values ?? null, metadata: plain(f.buildThreadMetadataFromExtractedValues(extractors, values)) };
  } catch (error) {
    return { name, extractors, values: values ?? null, error: String(error.message) };
  }
});

const CURSOR_FOR_PERSIST = { createdAt: "2026-01-01T10:00:05.000Z", id: "b" };
const OM_CASES = [
  {
    name: "no-metadata",
    metadata: undefined,
    om: { suggestedResponse: undefined, currentTask: "c", threadTitle: "T", extracted: {}, lastObservedMessageCursor: undefined },
  },
  {
    name: "non-object-mastra",
    metadata: { a: 1, mastra: "str" },
    om: { suggestedResponse: "s", currentTask: undefined, threadTitle: undefined, extracted: {}, lastObservedMessageCursor: CURSOR_FOR_PERSIST },
  },
  {
    name: "keeps-siblings",
    metadata: { mastra: { other: 2, om: { suggestedResponse: "old", extracted: { k: "1" } } } },
    om: { suggestedResponse: undefined, currentTask: undefined, threadTitle: undefined, extracted: { k: "1", j: "2" }, lastObservedMessageCursor: undefined },
  },
  {
    name: "undefined-clears-key",
    metadata: { mastra: { om: { threadTitle: "Old", currentTask: "keep" } } },
    om: { suggestedResponse: undefined, currentTask: "keep", threadTitle: undefined, extracted: {}, lastObservedMessageCursor: undefined },
  },
];
const omMetadata = OM_CASES.map(({ name, metadata, om }) => ({
  name,
  metadata: plain(metadata),
  om: plain(om),
  set: plain(core.setThreadOMMetadata(metadata, om)),
}));
const GET_CASES = [undefined, { mastra: [] }, { mastra: { om: [] } }, { mastra: { om: null } }, { mastra: { om: { a: "1" } } }, { mastra: null }];
const omReads = GET_CASES.map((metadata) => ({ metadata: plain(metadata), om: plain(core.getThreadOMMetadata(metadata)) }));

const T_BASE = Date.parse("2026-01-01T10:00:00.000Z");
const cursorMsg = (id, offsetMs) => ({ id, createdAt: new Date(T_BASE + offsetMs) });
const CURSOR_CASES = [
  { name: "empty", messages: [] },
  { name: "latest-by-time", messages: [cursorMsg("a", 0), cursorMsg("b", 5000), cursorMsg("c", 1000)] },
  { name: "tie-keeps-first", messages: [cursorMsg("a", 0), cursorMsg("b", 0)] },
  { name: "skips-empty-id", messages: [{ id: "", createdAt: new Date(T_BASE + 9e6) }, cursorMsg("a", 1)] },
  { name: "only-empty-id", messages: [{ id: "", createdAt: new Date(T_BASE) }] },
  { name: "fractional-ms-truncated", messages: [cursorMsg("a", 0.9), cursorMsg("b", 0.2)] },
  { name: "epoch-zero", messages: [{ id: "e", createdAt: new Date(0) }] },
  { name: "pre-epoch", messages: [{ id: "p", createdAt: new Date(-1) }] },
  { name: "leap-day-2000", messages: [{ id: "l", createdAt: new Date(Date.UTC(2000, 1, 29, 12, 34, 56, 789)) }] },
  { name: "year-10000", messages: [{ id: "y", createdAt: new Date(Date.UTC(10000, 0, 1)) }] },
  { name: "year-minus-1", messages: [{ id: "m", createdAt: new Date(Date.UTC(-1, 0, 1)) }] },
];
const cursors = CURSOR_CASES.map(({ name, messages }) => {
  const cursor = f.getLastObservedMessageCursor(messages);
  return {
    name,
    messages: messages.map((m) => ({ id: m.id, createdAtMs: m.createdAt.getTime() })),
    cursor: cursor ? plain(cursor) : null,
  };
});

const markerData = f.createThreadUpdateMarker({ cycleId: "cycle-1", threadId: "t1", oldTitle: "Old", newTitle: "New" });
const markerNoOld = f.createThreadUpdateMarker({ cycleId: "cycle-2", threadId: "t2", oldTitle: undefined, newTitle: "Fresh" });
const threadUpdateMarkers = [markerData, markerNoOld].map(({ type, data }) => {
  const { timestamp, ...rest } = data;
  return { type, data: plain(rest), timestampIso: typeof timestamp === "string" };
});

const out = {
  source: "@mastra/memory dist src-CHDmfrJu.js (functions extracted verbatim via acorn; see dump-om-features-vectors.mjs)",
  timezone: process.env.TZ ?? "",
  imageExtensions: [...f.OBSERVER_IMAGE_FILE_EXTENSIONS],
  formatTemporalGap,
  timestamps,
  parts: PARTS,
  attachmentFilters: FILTERS,
  attachments,
  singleThread,
  multiThread,
  titleUpdates,
  temporalGaps,
  observerPrompts,
  observerParse,
  observerParseMulti,
  degenerateDescriptions,
  extractorMetadata,
  omMetadata,
  omReads,
  cursors,
  threadUpdateMarkers,
};
const here = new URL(".", import.meta.url).pathname;
writeFileSync(join(here, "om-features-dist-vectors.json"), JSON.stringify(out, null, 2) + "\n");
