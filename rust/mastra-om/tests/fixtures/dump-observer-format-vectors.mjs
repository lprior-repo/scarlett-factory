// Golden vectors for the observer transcript formatter, taken from the shipped @mastra/memory dist.
// Step 1 covers formatObserverLines (line/date/time layout) and createObserverToolFormattingState
// (which tool invocation starts an exchange, which one is its outcome, and the call signature).
//
// The requested functions are extracted from the dist with acorn: the transitive closure of the
// top-level declarations they reference is copied verbatim and evaluated.
//   node rust/mastra-om/tests/fixtures/dump-observer-format-vectors.mjs <dist src-CHDmfrJu.js> > observer-format-dist-vectors.json
import { readFileSync } from "node:fs";
import { createRequire } from "node:module";

const distPath = process.argv[2];
if (!distPath) throw new Error("usage: node dump-observer-format-vectors.mjs <dist src-CHDmfrJu.js>");
const require = createRequire(distPath);
const acorn = require("acorn");
const src = readFileSync(distPath, "utf8");
const ast = acorn.parse(src, { ecmaVersion: "latest", sourceType: "module" });

const decls = new Map();
for (const node of ast.body) {
  if (node.type === "FunctionDeclaration") decls.set(node.id.name, node);
  else if (node.type === "VariableDeclaration")
    for (const d of node.declarations) if (d.id.type === "Identifier") decls.set(d.id.name, node);
}

const ROOTS = [
  "formatObserverLines",
  "createObserverToolFormattingState",
  "maybeTruncate",
  "toolErrorTextToString",
  "formatToolResultForObserver",
  "truncateStringByTokens",
  "formatObserverAttachmentPlaceholder",
  "extractToolResultAttachments",
  "toObserverInputAttachmentPart",
  "formatObserverToolArguments",
];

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
  if (seen.has(name) || !decls.has(name)) continue;
  seen.add(name);
  const node = decls.get(name);
  included.set(node, true);
  for (const r of refs(node)) if (!seen.has(r)) queue.push(r);
}
const closure = [...included.keys()]
  .sort((a, b) => a.start - b.start)
  .map((n) => src.slice(n.start, n.end))
  .join("\n");

const {
  formatObserverLines,
  createObserverToolFormattingState,
  maybeTruncate,
  toolErrorTextToString,
  formatToolResultForObserver,
  truncateStringByTokens,
  formatObserverAttachmentPlaceholder,
  extractToolResultAttachments,
  toObserverInputAttachmentPart,
  formatObserverToolArguments,
} = new Function(
  `${closure}\nreturn { formatObserverLines, createObserverToolFormattingState, maybeTruncate, toolErrorTextToString, formatToolResultForObserver, truncateStringByTokens, formatObserverAttachmentPlaceholder, extractToolResultAttachments, toObserverInputAttachmentPart, formatObserverToolArguments };`,
)();

// ---- formatObserverLines -------------------------------------------------------------------
const LINE_CASES = [
  {
    name: "date-time-grouping-and-always-show",
    lines: [
      { date: "Dec 8, 2026", time: "9:00 AM", title: "User", body: "hi" },
      { date: "Dec 8, 2026", time: "9:00 AM", title: "Assistant", body: "hello" },
      { date: "Dec 8, 2026", time: "9:05 AM", title: "Tool Call search", body: "{}", alwaysShowTime: true },
      { date: "Dec 8, 2026", time: "9:05 AM", title: "Tool Result search", body: "ok", alwaysShowTime: true },
      { date: "Dec 9, 2026", time: "8:00 AM", title: "", body: "bare" },
      { title: "User", body: "no time or date" },
    ],
    context: {},
  },
  {
    name: "carried-context-suppresses-date-and-time",
    lines: [{ date: "Dec 8, 2026", time: "9:00 AM", title: "User", body: "x" }],
    context: { previousDate: "Dec 8, 2026", previousTime: "9:00 AM" },
  },
  {
    name: "empty-time-keeps-previous-time",
    lines: [
      { date: "Dec 8, 2026", time: "9:10 AM", title: "A", body: "a" },
      { date: "Dec 8, 2026", time: "", title: "B", body: "b" },
      { date: "Dec 8, 2026", time: "9:10 AM", title: "C", body: "c" },
      { date: "Dec 8, 2026", time: "9:11 AM", title: "", body: "d" },
    ],
    context: {},
  },
  {
    name: "untitled-line-with-time",
    lines: [{ date: "Dec 8, 2026", time: "9:00 AM", title: "", body: "bare body" }],
    context: {},
  },
  { name: "empty-input", lines: [], context: {} },
];
const lineVectors = LINE_CASES.map((c) => {
  const out = formatObserverLines(c.lines, c.context);
  return {
    name: c.name,
    lines: c.lines,
    context: c.context,
    text: out.text,
    outContext: {
      previousDate: out.context.previousDate ?? null,
      previousTime: out.context.previousTime ?? null,
    },
  };
});

// ---- createObserverToolFormattingState ------------------------------------------------------
const tool = (toolInvocation) => ({ type: "tool-invocation", toolInvocation });
const TOOL_MESSAGE_CASES = [
  {
    name: "call-result-error-and-non-tool-state",
    messages: [
      {
        id: "m1",
        role: "assistant",
        content: {
          format: 2,
          parts: [
            { type: "text", text: "Let me search" },
            tool({ state: "call", toolCallId: "t1", toolName: "search", args: { q: "a" } }),
            tool({ state: "partial-call", toolCallId: "t2", toolName: "fetch" }),
          ],
        },
      },
      {
        id: "m2",
        role: "assistant",
        content: {
          format: 2,
          parts: [
            tool({ state: "result", toolCallId: "t1", toolName: "search", args: { q: "a" }, result: "found" }),
            tool({ state: "output-error", toolCallId: "t2", toolName: "fetch", errorText: "boom" }),
            tool({ state: "input-streaming", toolCallId: "t3", toolName: "x" }),
          ],
        },
      },
      { id: "m3", role: "user", content: "plain string content" },
    ],
  },
  {
    name: "signature-replacement-and-orphan-outcomes",
    messages: [
      {
        id: "a",
        role: "assistant",
        content: {
          parts: [
            tool({ state: "call", toolCallId: "c1", toolName: "x", args: { v: 1 } }),
            tool({ state: "call", toolCallId: "c1", toolName: "x" }),
          ],
        },
      },
      {
        id: "b",
        role: "assistant",
        content: {
          parts: [
            tool({ state: "call", toolCallId: "c2", toolName: "y" }),
            tool({ state: "call", toolCallId: "c2", toolName: "y", args: { v: 2 } }),
            tool({ state: "output-denied", toolCallId: "c2", toolName: "y", approval: { reason: "no" } }),
          ],
        },
      },
      {
        id: "c",
        role: "assistant",
        content: {
          parts: [
            tool({ state: "result", toolCallId: "o1", toolName: "orphan", result: 1 }),
            tool({ state: "result", toolCallId: "c1", toolName: "x", result: 2 }),
            tool({ state: "call", toolCallId: "n1", toolName: "nullargs", args: null }),
            tool({ state: "result", toolCallId: "n1", toolName: "nullargs", result: 3 }),
          ],
        },
      },
    ],
  },
];

function toolVector(c) {
  // Identify every tool-invocation part by its message/part location, and map each occurrence
  // number and each invocation object back to that location.
  const locOf = new Map();
  const partLoc = new Map();
  c.messages.forEach((m, mi) => {
    if (typeof m.content === "string" || !Array.isArray(m.content?.parts)) return;
    m.content.parts.forEach((p, pi) => {
      if (p.type !== "tool-invocation") return;
      locOf.set(p.toolInvocation, [mi, pi]);
      partLoc.set(p, [mi, pi]);
    });
  });
  const state = createObserverToolFormattingState(c.messages);
  const occLoc = new Map();
  const occurrences = [];
  for (const [part, occ] of state.occurrences) {
    const loc = partLoc.get(part);
    occLoc.set(occ, loc);
    occurrences.push([loc[0], loc[1], occ]);
  }
  occurrences.sort((a, b) => a[0] - b[0] || a[1] - b[1]);
  const exchanges = [...state.exchanges.entries()]
    .map(([toolCallId, ex]) => {
      let signature = null;
      if (ex.signature !== undefined) {
        if (ex.signature === ex.terminal) signature = { kind: "terminal" };
        else signature = { kind: "call", loc: locOf.get(ex.signature) };
      }
      const terminal = ex.terminal
        ? { loc: occLoc.get(ex.terminal.occurrence), occurrence: ex.terminal.occurrence }
        : null;
      return { toolCallId, firstOccurrence: ex.firstOccurrence, signature, terminal };
    })
    .sort((a, b) => (a.toolCallId < b.toolCallId ? -1 : a.toolCallId > b.toolCallId ? 1 : 0));
  return {
    name: c.name,
    messages: c.messages,
    occurrences,
    exchanges,
    emittedCallCount: state.emittedCalls.size,
    emittedOutcomeCount: state.emittedOutcomes.size,
  };
}

// ---- step 2a: truncation, tool error text, tool result formatting -------------------------
const TRUNCATE_CASES = [
  { name: "no-limit", text: "abcdef" },
  { name: "zero-limit-is-unlimited", text: "abcdef", maxLen: 0 },
  { name: "within-limit", text: "abcdef", maxLen: 6 },
  { name: "over-limit", text: "abcdefghij", maxLen: 4 },
  { name: "surrogate-pair-not-split", text: "a\u{1F600}bc", maxLen: 2 },
  { name: "utf16-units-counted", text: "\u{1F600}\u{1F600}x", maxLen: 3 },
];
const LONG_ASCII = Array.from({ length: 400 }, (_, i) => `word${i}`).join(" ");
const TRUNCATE_TOKEN_CASES = [
  { name: "no-budget", text: "hello world", maxTokens: 0 },
  { name: "within-budget", text: "hello world", maxTokens: 100 },
  { name: "long-ascii", text: LONG_ASCII, maxTokens: 50 },
  { name: "cjk", text: "日本語のテキスト".repeat(60), maxTokens: 30 },
  { name: "emoji", text: "\u{1F600} ".repeat(200), maxTokens: 20 },
];
const TOOL_RESULT_CASES = [
  { name: "string-as-is", value: "plain text", maxTokens: 5000 },
  { name: "object-pretty-default-budget", value: { a: 1, b: [true, null] } },
  { name: "encrypted-content-redacted", value: { encryptedContent: "x".repeat(300) } },
  { name: "encrypted-content-short", value: { encryptedContent: "short" } },
  {
    name: "large-result-truncated",
    value: { rows: Array.from({ length: 300 }, (_, i) => ({ id: i, name: `row ${i}` })) },
    maxTokens: 120,
  },
  { name: "null-result", value: null },
];
const ERROR_TEXT_CASES = [
  { name: "null", errorText: null },
  { name: "string", errorText: "boom" },
  { name: "object", errorText: { code: 7 } },
];
const withOptional = (c, key, value) => (c[key] === undefined ? {} : { [key]: c[key] });
const stepTwoA = {
  maybeTruncate: TRUNCATE_CASES.map((c) => ({
    name: c.name,
    text: c.text,
    ...withOptional(c, "maxLen"),
    expected: maybeTruncate(c.text, c.maxLen),
  })),
  truncateStringByTokens: TRUNCATE_TOKEN_CASES.map((c) => ({
    name: c.name,
    text: c.text,
    maxTokens: c.maxTokens,
    expected: truncateStringByTokens(c.text, c.maxTokens),
  })),
  toolResultForObserver: TOOL_RESULT_CASES.map((c) => ({
    name: c.name,
    value: c.value,
    ...withOptional(c, "maxTokens"),
    expected: formatToolResultForObserver(c.value, c.maxTokens === undefined ? undefined : { maxTokens: c.maxTokens }),
  })),
  toolErrorText: ERROR_TEXT_CASES.map((c) => ({ name: c.name, errorText: c.errorText, expected: toolErrorTextToString(c.errorText) })),
};

// ---- attachments -----------------------------------------------------------------------------
const PLACEHOLDER_CASES = [
  {
    name: "image-and-file-counters-are-independent",
    counter: { nextImageId: 1, nextFileId: 1 },
    parts: [
      { type: "image", image: "data:image/png;base64,AAAA", mimeType: "image/png" },
      { type: "file", data: "https://example.com/a%20b/report.pdf", mimeType: "application/pdf" },
      { type: "image", image: "https://example.com/pics/cat%21.JPG" },
      { type: "file", data: "data:application/pdf;base64,AAAA", filename: "  spec.pdf  " },
      { type: "file", data: "https://example.com/x/bad%ZZ.png" },
      { type: "image", image: "not a url", mimeType: "image/webp" },
      { type: "image", image: "data:image/png;base64,AAAA", mimeType: "" },
      { type: "file", data: "https://example.com/x/y.bin", mimeType: "" },
      { type: "file", data: "https://example.com/x/%E9.bin" },
      { type: "file", data: "https://example.com/x/%E2%9C%93.txt", mimeType: "text/plain" },
      { type: "file", data: "https://example.com/x/a.png", filename: "   " },
      { type: "file", data: "https://example.com/x/z.bin", filename: "named.bin", mimeType: "application/octet-stream" },
      { type: "file", data: "ZZ", filename: "shot.PNG" },
      { type: "file", data: "data:image/jpeg;base64,AAAA", mimeType: "IMAGE/JPEG" },
    ],
  },
  {
    name: "counters-start-mid-sequence",
    counter: { nextImageId: 7, nextFileId: 3 },
    parts: [
      { type: "file", data: "https://example.com/x/doc.pdf", filename: "Q3 report.pdf" },
      { type: "image", image: "https://example.com/x/a%2Fb.gif" },
    ],
  },
];
const MIXED_RESULT = {
  type: "content",
  value: [
    { type: "text", text: "before" },
    { type: "image-data", data: "AAAA", mediaType: "image/png" },
    { type: "image-url", url: "https://example.com/a/b.jpg" },
    { type: "media", data: "BBBB", mediaType: "application/pdf" },
    { type: "media", data: "CCCC", mediaType: "IMAGE/GIF" },
    { type: "file-data", data: "DDDD", mediaType: "text/plain", filename: "notes.txt" },
    { type: "file-url", url: "https://example.com/doc.pdf" },
    { type: "file-data", data: "EEEE", mediaType: "image/webp" },
    { type: "file-data", data: "ZZ", filename: "shot.PNG" },
    { type: "image-data", data: "FFFF", mediaType: "" },
    { type: "unknown", data: 1 },
    { type: "image-data", data: 5 },
    null,
  ],
};
const EXTRACT_CASES = [
  { name: "text-only-content-is-unchanged", result: { type: "content", value: [{ type: "text", text: "hi" }] }, filter: true },
  { name: "non-content-result-is-unchanged", result: { type: "json", value: { a: 1 } }, filter: true },
  { name: "mixed-blocks-filter-all", result: MIXED_RESULT, filter: true },
  { name: "mixed-blocks-filter-off", result: MIXED_RESULT, filter: false },
  { name: "mixed-blocks-filter-mime-patterns", result: MIXED_RESULT, filter: ["image/*", "application/pdf"] },
  { name: "mixed-blocks-filter-empty-list", result: MIXED_RESULT, filter: [] },
  { name: "mixed-blocks-filter-exact-mime-case", result: MIXED_RESULT, filter: ["IMAGE/GIF", "text/plain"] },
  { name: "counters-continue-from-given-values", result: MIXED_RESULT, filter: true, counter: { nextImageId: 4, nextFileId: 2 } },
  {
    name: "file-url-image-extension-without-mime-is-image",
    result: { type: "content", value: [{ type: "file-url", url: "https://example.com/p.webp?x=1" }] },
    filter: ["image/*"],
  },
];
const attachmentsStep = {
  placeholder: PLACEHOLDER_CASES.map((c) => {
    const counter = { ...c.counter };
    const placeholders = c.parts.map((part) => formatObserverAttachmentPlaceholder(part, counter));
    return { name: c.name, counter: c.counter, parts: c.parts, placeholders, counterAfter: { ...counter } };
  }),
  extract: EXTRACT_CASES.map((c) => {
    const counter = { nextImageId: 1, nextFileId: 1, ...c.counter };
    const start = { ...counter };
    const out = extractToolResultAttachments(c.result, counter, c.filter);
    return {
      name: c.name,
      result: c.result,
      filter: c.filter,
      counter: start,
      resultWithoutAttachments: out.resultWithoutAttachments,
      attachments: out.attachments,
      counterAfter: { ...counter },
    };
  }),
};

// ---- formatObserverToolArguments -----------------------------------------------------------
// `argsJson` is parsed with JSON.parse, so `-0.0` keeps its sign; an absent `argsJson` is `undefined`.
const bigSingleKeyFields = (count, width) =>
  JSON.stringify(Object.fromEntries(Array.from({ length: count }, (_, i) => [`field${i}`, "v".repeat(width)])));
const TOOL_ARGUMENT_CASES = [
  { name: "absent-args-unbounded" },
  { name: "absent-args-limited", maxCharacters: 10 },
  { name: "null-root", argsJson: "null" },
  { name: "root-boolean", argsJson: "true" },
  { name: "root-float", argsJson: "0.1" },
  { name: "root-large-exponent", argsJson: "1e21" },
  { name: "root-small-exponent", argsJson: "1e-7" },
  { name: "root-negative-zero-float", argsJson: "-0.0" },
  { name: "root-short-string", argsJson: JSON.stringify('hello "q"\n') },
  { name: "root-long-string-unbounded", argsJson: JSON.stringify("ab".repeat(200)) },
  { name: "root-long-string-budget", argsJson: JSON.stringify("\u00e9\u{1F600}".repeat(300)), maxCharacters: 400 },
  { name: "flat-object", argsJson: '{"query":"rust","limit":5,"exact":true,"tags":null}' },
  { name: "flat-object-budget", argsJson: bigSingleKeyFields(12, 40), maxCharacters: 180 },
  { name: "array-over-twenty", argsJson: JSON.stringify(Array.from({ length: 25 }, (_, i) => i * 1.5)) },
  { name: "empty-containers", argsJson: '{"a":{},"b":[],"c":[[]]}' },
  { name: "object-over-twenty-keys", argsJson: JSON.stringify(Object.fromEntries(Array.from({ length: 23 }, (_, i) => [`k${i}`, i]))) },
  { name: "numeric-keys-order", argsJson: '{"b":1,"10":2,"2":3,"a":4,"01":5}' },
  { name: "quoted-keys", argsJson: '{"my key":1,"$ok_1":2,"1st":3,"":4,"\u00fcn\u00ef":5}' },
  { name: "deep-nesting-max-depth", argsJson: '{"a":{"b":{"c":{"d":{"e":{"f":{"g":1}}}}}}}' },
  { name: "long-path-truncated", argsJson: JSON.stringify({ ["k".repeat(120)]: { ["j".repeat(120)]: "v" } }) },
  {
    name: "outline-structure-limit",
    argsJson: JSON.stringify(Object.fromEntries(Array.from({ length: 20 }, (_, i) => [`g${i}`, Object.fromEntries(Array.from({ length: 6 }, (_, j) => [`f${j}`, j]))]))),
  },
  { name: "previews-share-budget", argsJson: JSON.stringify({ first: "a".repeat(900), second: "b".repeat(700), note: "short" }), maxCharacters: 1200 },
  { name: "previews-budget-omits", argsJson: JSON.stringify({ a: "x".repeat(3000), b: "y".repeat(3000), c: "z".repeat(3000) }), maxCharacters: 900 },
  { name: "outline-budget-marker", argsJson: JSON.stringify(Object.fromEntries(Array.from({ length: 30 }, (_, i) => [`key${i}`, "value".repeat(3)]))), maxCharacters: 300 },
  { name: "zero-limit-is-unbounded", argsJson: '{"a":1}', maxCharacters: 0 },
  { name: "token-budget-only", argsJson: JSON.stringify({ text: "word ".repeat(3000) }) },
  { name: "multiline-preview", argsJson: JSON.stringify({ body: Array.from({ length: 40 }, (_, i) => `line ${i} ${"x".repeat(10)}`).join("\n") }) },
  { name: "emoji-preview-boundary", argsJson: JSON.stringify({ e: "\u{1F600}".repeat(200) }), maxCharacters: 300 },
];
const toolArgumentVectors = TOOL_ARGUMENT_CASES.map((c) => {
  const args = c.argsJson === undefined ? undefined : JSON.parse(c.argsJson);
  return {
    name: c.name,
    argsJson: c.argsJson ?? null,
    maxCharacters: c.maxCharacters ?? null,
    expected: formatObserverToolArguments(args, c.maxCharacters),
  };
});

process.stdout.write(
  JSON.stringify(
    { formatObserverLines: lineVectors, toolFormattingState: TOOL_MESSAGE_CASES.map(toolVector), ...stepTwoA, attachments: attachmentsStep, toolArguments: toolArgumentVectors },
    null,
    1,
  ) + "\n",
);
