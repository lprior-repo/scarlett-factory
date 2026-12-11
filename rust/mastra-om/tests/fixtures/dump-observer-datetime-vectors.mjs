// Golden vectors for the observer message date/time labels, taken from the shipped @mastra/memory dist.
// Covers resolveTimeZone, formatObserverDate and formatObserverTime: zone resolution (unknown zones
// fall back to the process zone), DST edges, midnight/noon, and years outside 1000..=9999.
//
// The functions are extracted from the dist with acorn: the transitive closure of the top-level
// declarations they reference is copied verbatim and evaluated. The process zone is whatever TZ the
// generator runs under; the output records it as `hostTimeZone`, so regenerate under the same TZ the
// Rust default-zone test expects.
//   TZ=<zone> node rust/mastra-om/tests/fixtures/dump-observer-datetime-vectors.mjs <dist src-CHDmfrJu.js> > observer-datetime-dist-vectors.json
import { readFileSync } from "node:fs";
import { createRequire } from "node:module";

const distPath = process.argv[2];
if (!distPath) throw new Error("usage: node dump-observer-datetime-vectors.mjs <dist src-CHDmfrJu.js>");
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

const ROOTS = ["resolveTimeZone", "formatObserverDate", "formatObserverTime"];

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

const { resolveTimeZone, formatObserverDate, formatObserverTime } = new Function(
  `${closure}\nreturn { resolveTimeZone, formatObserverDate, formatObserverTime };`,
)();

// Instants as epoch milliseconds. Years below 100 and above 9999 are set with setUTCFullYear so
// Date.UTC's two-digit-year mapping does not apply.
function utcMs(year, month, day, h = 0, mi = 0, s = 0) {
  const d = new Date(0);
  d.setUTCFullYear(year, month - 1, day);
  d.setUTCHours(h, mi, s, 0);
  return d.getTime();
}

const INSTANTS = {
  dstSpringLastMinuteBefore: Date.parse("2026-03-08T06:59:59.999Z"), // US spring-forward at 07:00Z
  dstSpringTransition: Date.parse("2026-03-08T07:00:00.000Z"),
  dstFallLastMinuteBefore: Date.parse("2026-11-01T05:59:59.999Z"), // US fall-back at 06:00Z
  dstFallTransition: Date.parse("2026-11-01T06:00:00.000Z"),
  noonUtc: Date.parse("2026-07-04T12:00:00.000Z"),
  midnightUtc: Date.parse("2026-07-04T00:00:00.000Z"),
  yearEndUtc: Date.parse("2026-12-31T23:59:59.000Z"),
  epoch: 0,
  beforeEpoch: Date.parse("1969-12-31T23:59:59.000Z"),
  year999: utcMs(999, 6, 15, 12),
  year100: utcMs(100, 1, 1, 0),
  year1: utcMs(1, 1, 1, 0),
  year0: utcMs(0, 1, 1, 0),
  yearMinus1: utcMs(-1, 12, 31, 0),
  year9999: utcMs(9999, 12, 31, 23, 59),
  year10000: utcMs(10000, 1, 1, 0),
  yearMax: 8.64e15,
  yearMin: -8.64e15,
};

const ZONES = [
  undefined,
  "",
  "UTC",
  "Etc/UTC",
  "America/New_York",
  "America/Chicago",
  "America/Los_Angeles",
  "Europe/London",
  "Europe/Berlin",
  "Asia/Kolkata",
  "Asia/Kathmandu",
  "Australia/Lord_Howe",
  "Pacific/Chatham",
  "Pacific/Kiritimati",
  "America/Sao_Paulo",
  "Etc/GMT+5",
  "america/new_york",
  "Not/A_Zone",
  "+05:30",
];

const cases = [];
for (const zone of ZONES) {
  for (const [label, ms] of Object.entries(INSTANTS)) {
    const date = new Date(ms);
    cases.push({
      name: `${label}|${zone ?? "<unset>"}`,
      ms,
      timeZone: zone ?? null,
      resolvedTimeZone: resolveTimeZone(zone) ?? null,
      date: formatObserverDate(date, resolveTimeZone(zone)),
      time: formatObserverTime(date, resolveTimeZone(zone)),
    });
  }
}

// Every zone named in the footer table, at instants after chrono-tz's tabulated span (2037), so the POSIX footers are
// checked against ICU. Rows are [zone, ms, date, time]; zones ICU does not recognise are skipped.
const FOOTER_TABLE = readFileSync(
  new URL("../../src/observe/zone_footers.rs", import.meta.url),
  "utf8",
);
const FOOTER_ZONES = [...FOOTER_TABLE.matchAll(/^    \("([^"]+)", "[^"]*"\),$/gm)].map((m) => m[1]);
const FOOTER_INSTANTS = [
  Date.parse("2037-07-15T12:00:00Z"),
  Date.parse("2038-01-15T12:00:00Z"),
  Date.parse("2040-01-15T12:00:00Z"),
  Date.parse("2040-07-15T12:00:00Z"),
  Date.parse("2060-03-10T12:00:00Z"),
  Date.parse("2060-11-05T12:00:00Z"),
  Date.parse("2099-06-01T12:00:00Z"),
  utcMs(9999, 7, 1, 12),
];
const zoneCases = [];
for (const zone of FOOTER_ZONES) {
  const resolved = resolveTimeZone(zone);
  if (resolved == null) continue;
  for (const ms of FOOTER_INSTANTS) {
    const date = new Date(ms);
    zoneCases.push([zone, ms, formatObserverDate(date, resolved), formatObserverTime(date, resolved)]);
  }
}

const hostTimeZone = Intl.DateTimeFormat().resolvedOptions().timeZone;
const rows = zoneCases.map((row) => `    ${JSON.stringify(row)}`).join(",\n");
process.stdout.write(
  `{\n  "hostTimeZone": ${JSON.stringify(hostTimeZone)},\n  "cases": ${JSON.stringify(cases, null, 2).replace(/\n/g, "\n  ")},\n  "zoneCases": [\n${rows}\n  ]\n}\n`,
);
