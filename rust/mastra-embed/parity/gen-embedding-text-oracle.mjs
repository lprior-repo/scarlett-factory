// Generates parity/embedding_text.json by running the ORIGINAL functions from the installed
// @mastra/core dist (signals-CqR_iWkg.js, message-list-i1bbRaI6.js, run-registry-CCh16a_c.js),
// not reimplementations. Every text is recorded as UTF-16 code units so lone surrogates survive.
// usage: node gen-embedding-text-oracle.mjs <node_modules dir> > parity/embedding_text.json
import { readFileSync } from "node:fs";

const nm = process.argv[2];
if (!nm) throw new Error("usage: node gen-embedding-text-oracle.mjs <node_modules dir>");
const dist = `${nm}/@mastra/core/dist`;
const signals = readFileSync(`${dist}/signals-CqR_iWkg.js`, "utf8");
const messageList = readFileSync(`${dist}/message-list-i1bbRaI6.js`, "utf8");
const registry = readFileSync(`${dist}/run-registry-CCh16a_c.js`, "utf8");

// Slice a top-level declaration from `start` through the first "\n}\n" after it.
function slice(src, start) {
  const at = src.indexOf(start);
  if (at < 0) throw new Error(`marker not found: ${start}`);
  const end = src.indexOf("\n}\n", at);
  return src.slice(at, end + 3);
}

const constants = [...messageList.matchAll(/^const WORKING_MEMORY_(START|END)_TAG = .*;$/gm)].map(
  (m) => m[0],
);
if (constants.length !== 2) throw new Error("working-memory tag constants not found");

const original = new Function(
  [
    ...constants,
    slice(messageList, "function removeWorkingMemoryTags(text) {"),
    slice(signals, "function isTransientSignalMessage(message) {"),
    slice(registry, "function isEmbeddable(message) {"),
    slice(registry, "function extractMessageEmbeddingText(message) {"),
    "return { removeWorkingMemoryTags, isTransientSignalMessage, isEmbeddable, extractMessageEmbeddingText };",
  ].join("\n"),
)();

// Deterministic PRNG so the fuzz cases are reproducible.
let seed = 0x2545f491;
function rnd(n) {
  seed = (Math.imul(seed, 1664525) + 1013904223) >>> 0;
  return seed % n;
}
const pick = (xs) => xs[rnd(xs.length)];

const units = (s) => Array.from({ length: s.length }, (_, i) => s.charCodeAt(i));
const fromUnits = (u) => String.fromCharCode(...u);

// Text fragments that exercise tag matching, whitespace trimming and surrogates.
const PIECES = [
  "a", "word", " ", "  ", "\n", "\t", "\u00a0", "\u3000", "\ufeff", "\u0085",
  "<working_memory>", "</working_memory>", "<working_memory", "</working_memory",
  "<working_memory>x", "y</working_memory>", "中", "😀", "\ud800", "\udc00",
];
function fuzzText() {
  let out = "";
  const n = rnd(12);
  for (let i = 0; i < n; i++) out += pick(PIECES);
  return out;
}

// Descriptor → the JS message the original receives. Descriptors are the JSON the Rust
// test deserializes, so each case is recorded once and rebuilt the same way on both sides.
function build(desc) {
  const content = (() => {
    switch (desc.content.type) {
      case "text":
        return fromUnits(desc.content.units);
      case "object": {
        const c = desc.content;
        const obj = {};
        if (c.content !== null) obj.content = fromUnits(c.content);
        if (c.parts !== null) {
          obj.parts = c.parts.map((p) => {
            if (p === null) return null;
            return p.type === "text"
              ? { type: "text", text: p.text === null ? 42 : fromUnits(p.text) }
              : { type: p.type };
          });
        }
        if (c.metadata !== null) obj.metadata = c.metadata;
        return obj;
      }
      case "other":
        return desc.content.value;
      default:
        throw new Error(`bad content type ${desc.content.type}`);
    }
  })();
  return { role: desc.role, content };
}

const ROLES = ["user", "assistant", "system", "signal", "tool"];
const SIGNAL_METAS = [
  null,
  { signal: { transient: true } },
  { signal: { transient: false } },
  { signal: { transient: "true" } },
  { signal: { transient: true, type: "x" } },
  { signal: [] },
  { signal: null },
  { signal: "transient" },
  { other: { transient: true } },
  [{ signal: { transient: true } }],
];

function randomDesc() {
  const role = pick(ROLES);
  const kind = rnd(10);
  let content;
  if (kind < 3) {
    content = { type: "text", units: units(fuzzText()) };
  } else if (kind < 9) {
    const parts = rnd(3) === 0 ? null : Array.from({ length: rnd(4) }, () => {
      const r = rnd(5);
      if (r === 0) return { type: "image" };
      if (r === 1) return { type: "text", text: null };
      return { type: "text", text: units(fuzzText()) };
    });
    content = {
      type: "object",
      content: rnd(3) === 0 ? null : units(fuzzText()),
      parts,
      metadata: pick(SIGNAL_METAS),
    };
  } else {
    content = { type: "other", value: pick([null, 0, 7, true]) };
  }
  return { role, content };
}

const HAND = [
  { role: "user", content: { type: "text", units: units("  hello  ") } },
  { role: "user", content: { type: "text", units: units("") } },
  { role: "user", content: { type: "text", units: units("   \n\t ") } },
  { role: "user", content: { type: "text", units: units("before <working_memory>secret</working_memory> after") } },
  { role: "user", content: { type: "text", units: units("<working_memory>only</working_memory>") } },
  { role: "user", content: { type: "text", units: units("keep <working_memory>never closed") } },
  { role: "user", content: { type: "text", units: units("a<working_memory>x</working_memory>b<working_memory>y</working_memory>c") } },
  { role: "user", content: { type: "text", units: units("<working_memory></working_memory>") } },
  { role: "user", content: { type: "text", units: units("<working_memory>a</working_memory>") } },
  { role: "user", content: { type: "text", units: units("<working_memory>a</working_memory>   ") } },
  { role: "user", content: { type: "text", units: units("<working_memory>a</working_memory>x<working_memory>b") } },
  { role: "user", content: { type: "text", units: units("<working_memory>a</working_memory><working_memory>b</working_memory>") } },
  { role: "user", content: { type: "text", units: units("x</working_memory>y") } },
  { role: "system", content: { type: "text", units: units("system prompt") } },
  { role: "signal", content: { type: "text", units: units("signal as string") } },
  { role: "signal", content: { type: "object", content: units("reminder"), parts: null, metadata: { signal: { transient: true } } } },
  { role: "signal", content: { type: "object", content: units("reminder"), parts: null, metadata: { signal: { transient: false } } } },
  { role: "signal", content: { type: "object", content: units("reminder"), parts: null, metadata: null } },
  { role: "user", content: { type: "object", content: units("reminder"), parts: null, metadata: { signal: { transient: true } } } },
  { role: "signal", content: { type: "object", content: null, parts: [{ type: "text", text: units("from parts") }], metadata: { signal: { transient: true } } } },
  { role: "user", content: { type: "object", content: null, parts: [{ type: "text", text: units("one") }, { type: "image" }, { type: "text", text: null }, { type: "text", text: units("  ") }, null, { type: "text", text: units("two") }], metadata: null } },
  { role: "user", content: { type: "object", content: units("   "), parts: [{ type: "text", text: units("fallback") }], metadata: null } },
  { role: "user", content: { type: "object", content: units("chosen"), parts: [{ type: "text", text: units("ignored") }], metadata: null } },
  { role: "user", content: { type: "object", content: null, parts: [{ type: "image" }], metadata: null } },
  { role: "user", content: { type: "object", content: null, parts: [{ type: "text", text: units("<working_memory>gone</working_memory>") }, { type: "text", text: units("kept") }], metadata: null } },
  { role: "user", content: { type: "object", content: null, parts: null, metadata: null } },
  { role: "user", content: { type: "other", value: null } },
  { role: "user", content: { type: "other", value: 7 } },
  { role: "user", content: { type: "text", units: units("\ud83d\ude00 lone \ud800 tail\udc00") } },
  { role: "user", content: { type: "text", units: units("  \ud800  ") } },
  { role: "user", content: { type: "object", content: null, parts: [{ type: "text", text: units("\udc00") }, { type: "text", text: units("\ud83d") }], metadata: null } },
];

const FUZZ = Array.from({ length: 400 }, randomDesc);
const descs = [...HAND, ...FUZZ];

const cases = descs.map((desc) => {
  const message = build(desc);
  const embeddable = original.isEmbeddable(message);
  const text = original.extractMessageEmbeddingText(message);
  return {
    message: desc,
    transient: original.isTransientSignalMessage(message),
    embeddable,
    text: text === null ? null : units(text),
  };
});

const removeTexts = [
  "",
  "plain",
  "<working_memory>",
  "<working_memory>a",
  "<working_memory>a</working_memory>",
  "x<working_memory>a</working_memory>y",
  "</working_memory>",
  "<working_memory></working_memory><working_memory></working_memory>",
  "<working_memory>a</working_memory><working_memory>b",
];
for (let i = 0; i < 300; i++) removeTexts.push(fuzzText());
const remove = removeTexts.map((text) => ({
  text: units(text),
  out: units(original.removeWorkingMemoryTags(text)),
}));

process.stdout.write(JSON.stringify({ cases, remove }, null, 1) + "\n");
