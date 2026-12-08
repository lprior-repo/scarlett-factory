// Generates parity/chunk.json by running the ORIGINAL functions from the installed
// @mastra/core dist (run-registry-CCh16a_c.js) and xxhash-wasm, not reimplementations.
// Texts are recorded as UTF-16 code units so lone surrogates survive the JSON file;
// `text` is kept alongside for readability when the string is well-formed.
// usage: node gen-chunk-oracle.mjs <node_modules dir> > parity/chunk.json
import { readFileSync } from "node:fs";
import { pathToFileURL } from "node:url";

const nm = process.argv[2];
if (!nm) throw new Error("usage: node gen-chunk-oracle.mjs <node_modules dir>");
const src = readFileSync(`${nm}/@mastra/core/dist/run-registry-CCh16a_c.js`, "utf8");

// Slice a top-level declaration from `start` through the first "\n}\n" after it.
function slice(start, from = 0) {
  const at = src.indexOf(start, from);
  if (at < 0) throw new Error(`marker not found: ${start}`);
  const end = src.indexOf("\n}\n", at);
  return src.slice(at, end + 3);
}

const chunkMessageText = new Function(
  slice("function chunkMessageText(text, maxChars) {") + "\nreturn chunkMessageText;",
)();

const resolveSrc = slice("function resolveMaxChunkChars({ maxChunkChars, embedder }) {");
const resolveMaxChunkChars = new Function(
  "MastraError",
  "ErrorDomain",
  "ErrorCategory",
  "EMBEDDER_LIMIT_HEADROOM",
  "DEFAULT_MESSAGE_EMBEDDING_MAX_CHUNK_CHARS",
  resolveSrc + "\nreturn resolveMaxChunkChars;",
)(
  class extends Error {
    constructor(opts) {
      super(opts.text);
      this.id = opts.id;
    }
  },
  { MASTRA_MEMORY: "MASTRA_MEMORY" },
  { USER: "USER", SYSTEM: "SYSTEM" },
  0.75,
  16384,
);

const idSrc = slice("const UUID_PATTERN", 0);
const messageVectorId = new Function(
  idSrc.slice(0) + "\nreturn messageVectorId;",
)();

const xxhashMod = await import(pathToFileURL(`${nm}/xxhash-wasm/esm/xxhash-wasm.js`).href);
const xxhash = await (xxhashMod.default ?? xxhashMod)();

// Deterministic PRNG so the fuzz cases are reproducible.
let seed = 0x9e3779b9;
function rnd(n) {
  seed = (Math.imul(seed, 1664525) + 1013904223) >>> 0;
  return seed % n;
}
const ALPHABET = [
  "a", "b", "Z", "7", " ", " ", "\t", "\n", "\r", "\v", "\f",
  "\u00a0", "\u1680", "\u2000", "\u200a", "\u2028", "\u2029", "\u202f", "\u205f",
  "\u3000", "\ufeff", "\u0085", "\u200b", "\u00e9", "中", "文", "😀", "🎉",
  "\ud800", "\udc00", "\ud83d", "\ude00",
];
function fuzzText() {
  const len = rnd(60);
  let out = "";
  for (let i = 0; i < len; i++) out += ALPHABET[rnd(ALPHABET.length)];
  return out;
}

const units = (s) => Array.from({ length: s.length }, (_, i) => s.charCodeAt(i));
// JSON cannot carry lone surrogates losslessly as text, so the record keeps units
// and adds `text` only when the string is well-formed.
const record = (s) => (s.isWellFormed() ? { text: s, units: units(s) } : { units: units(s) });

const chunkTexts = [
  "",
  "hello world",
  "  leading and trailing  ",
  "a  b\t\tc\nd",
  "a \u00a0b\u3000c\ufeffd",
  "nbsp\u00a0sep\u0085keeps",
  "abcdefghijkl",
  "😀😀😀😀😀",
  "中文字符很长很长",
  "lone\ud800 high and\udc00 low",
  "\ud83d alone",
  "pair\ud83d\ude00then\ud800",
  "\udc00\udc00 \ud800\ud800",
];
const chunkCases = chunkTexts.flatMap((text) => [1, 3, 5, 8].map((max) => ({ text, max })));
for (let i = 0; i < 400; i++) chunkCases.push({ text: fuzzText(), max: 1 + rnd(14) });

const chunk = chunkCases.map(({ text, max }) => ({
  ...record(text),
  max,
  chunks: chunkMessageText(text, max).map(units),
}));

const resolveCases = [
  { maxChunkChars: 100, maxInputTokens: 8191 },
  { maxChunkChars: null, maxInputTokens: 8191 },
  { maxChunkChars: null, maxInputTokens: null },
  { maxChunkChars: null, maxInputTokens: 1 },
  { maxChunkChars: null, maxInputTokens: 0 },
  { maxChunkChars: 0, maxInputTokens: null },
  { maxChunkChars: -4, maxInputTokens: null },
  { maxChunkChars: 1.5, maxInputTokens: null },
  { maxChunkChars: 2 ** 53, maxInputTokens: null },
].map(({ maxChunkChars, maxInputTokens }) => {
  const embedder = maxInputTokens === null ? undefined : { maxInputTokens };
  try {
    const value = resolveMaxChunkChars({
      maxChunkChars: maxChunkChars ?? undefined,
      embedder,
    });
    return { maxChunkChars, maxInputTokens, value };
  } catch (error) {
    return { maxChunkChars, maxInputTokens, error: error.id };
  }
});

const hashTexts = ["", "hello", "héllo 😀", "a b c", "中文", "x\ud800y", "\udc00", "\ud83d\ude00\ud83d"];
for (let i = 0; i < 40; i++) hashTexts.push(fuzzText());
const hash = hashTexts.map((text) => ({
  ...record(text),
  hex: xxhash.h64(text).toString(16),
}));

const vectorIds = [
  ["550e8400-e29b-41d4-a716-446655440000", 0],
  ["550E8400-E29B-41D4-A716-446655440000", 0],
  ["550e8400-e29b-41d4-a716-446655440000", 1],
  ["12", 0],
  ["123456789012345", 0],
  ["1234567890123456", 0],
  ["0", 0],
  ["abc", 0],
  ["abc", 1],
  ["", 0],
  ["12", 1],
];
const vector = [];
for (const [id, index] of vectorIds) {
  vector.push({ id, index, value: await messageVectorId(id, index) });
}

process.stdout.write(
  JSON.stringify({ chunk, resolve: resolveCases, hash, vector }, null, 1) + "\n",
);
