// Recorded outputs of the dist `parseActivationTTL` / `parseActivationTTLConfig` (the
// `activateAfterIdle` parsers in @mastra/memory `dist/src-CHDmfrJu.js:37999-38043`), run on the
// JSON-representable inputs below. Writes activation-ttl-cases.json next to this script:
//   node --input-type=module dump-activation-ttl.mjs <path to @mastra/memory/dist/src-CHDmfrJu.js>
import { readFileSync, writeFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, join } from "node:path";

const dist = process.argv[2];
if (!dist) throw new Error("usage: dump-activation-ttl.mjs <dist src-CHDmfrJu.js>");
const src = readFileSync(dist, "utf8");
const start = src.indexOf("function parseActivationTTL(value, fieldPath) {");
const end = src.indexOf("let hasWarnedResourceScopeDeprecation", start);
if (start < 0 || end < 0) throw new Error("parser functions not found in dist");
const { parseActivationTTLConfig } = new Function(`${src.slice(start, end)}\nreturn { parseActivationTTLConfig };`)();

// JS value -> fixture encoding of the TTL it resolves to.
const ttl = (v) => {
  if (v === undefined) return "undefined";
  if (v === false) return "false";
  if (v === "auto") return "auto";
  if (typeof v === "number") return { ms: String(v) };
  throw new Error(`unexpected ttl ${String(v)}`);
};

function run(input) {
  try {
    const parsed = parseActivationTTLConfig(input, "activateAfterIdle");
    if (parsed === undefined || typeof parsed !== "object" || !("providers" in parsed)) {
      return { kind: "scalar", ttl: ttl(parsed) };
    }
    return {
      kind: "map",
      default: parsed.default === undefined ? "absent" : ttl(parsed.default),
      providers: Object.keys(parsed.providers)
        .sort()
        .map((key) => [key, ttl(parsed.providers[key])]),
    };
  } catch {
    return { kind: "error" };
  }
}

const inputs = [
  false, "auto", "auto ", " auto", "AUTO", 0, 0.5, 1000, 1e3, 1.5e6, 1e-7, 123456789.125,
  -1, "5m", "1hr", "1.5h", "1.5 h", "1.5\tms", "0.5ms", "250ms", "1e3", " 2s", "2s ", "\n2s\r\n",
  "1.", ".5h", "1.h", "1.5.h", "5 fortnights", "5MS", "5Min", "1HOURS", "5 m", "5  s",
  "5\u00a0m", "\ufeff5s", "\u00855s", "5s\u0085", "5\u0085ms", "5ms\u2028", "\u20285ms",
  "1".padEnd(400, "0") + "ms", "1" + "0".repeat(308) + "h", "99999999999999999999ms",
  "0.0001ms", "1.0000000000000000001ms", "", "   ", "5ms ms", "-5s", "+5s", "0x10ms",
  "\u0663s", "\uff15s", "5\uff33", "5sec", "5seconds", "5 hours", "3 secs", "1 day", "5.25min",
  "00012.5s", "1.5 hrs", "2 mins", "10 minute", "7 millisecond", "7 Milliseconds",
  true, null, [], [1], {},
  { default: "auto", anthropic: "1h" },
  { default: false, anthropic: "1h" },
  { default: false },
  { default: 0 },
  { default: "1h", "  Anthropic ": "0.5ms" },
  { Default: "1h" },
  { Default: "1h", default: "2h" },
  { "anthropic.messages": "1h" },
  { "a/b": "1h" },
  { " ": "1h" },
  { anthropic: null },
  { anthropic: true },
  { anthropic: false },
  { anthropic: "bogus" },
  { default: "auto", "ANTHROPIC": "auto", "openai": false, "x": 0 },
  { anthropic: 1000, "anthropic ": "2s" },
  { anthropic: -1 },
  { anthropic: "1.5h", google: "1e3" },
  { default: "1.5h" },
  { "123": "1s", "9": "2s" },
];

const cases = inputs.map((input) => ({ input, output: run(input) }));
const out = join(dirname(fileURLToPath(import.meta.url)), "activation-ttl-cases.json");
writeFileSync(out, `${JSON.stringify(cases, null, 2)}\n`);
console.log(`wrote ${cases.length} cases to ${out}`);
