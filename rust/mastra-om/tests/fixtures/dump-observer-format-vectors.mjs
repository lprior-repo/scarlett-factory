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
} = new Function(
  `${closure}\nreturn { formatObserverLines, createObserverToolFormattingState, maybeTruncate, toolErrorTextToString, formatToolResultForObserver, truncateStringByTokens };`,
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

process.stdout.write(
  JSON.stringify(
    { formatObserverLines: lineVectors, toolFormattingState: TOOL_MESSAGE_CASES.map(toolVector), ...stepTwoA },
    null,
    1,
  ) + "\n",
);
