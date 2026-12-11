// Golden vectors for the process zone: what the shipped @mastra/memory dist formats for an instant when Node starts with
// a given `TZ`. Each case is a fresh Node process that extracts the dist's own formatObserverDate/formatObserverTime and
// calls them with no zone, so Node's process default applies. `hostTimeZone` is the zone Node uses with TZ unset.
//   node rust/mastra-om/tests/fixtures/dump-process-tz-vectors.mjs <dist src-CHDmfrJu.js> \
//     > rust/mastra-om/tests/fixtures/process-tz-dist-vectors.json
import { execFileSync } from "node:child_process";
import { createRequire } from "node:module";
import { readFileSync } from "node:fs";

const INSTANT_MS = Date.UTC(2026, 6, 4, 12, 0);
const distPath = process.argv[2];
const CHILD = process.argv[3] === "--child";

// `null` leaves TZ unset.
const TZ_VALUES = [
  null, "", ":", "Invalid/Zone", ":America/New_York", "America/New_York", "US/Eastern", "america/new_york",
  "Europe/Paris ", "::America/New_York", "America/New_York:", "UTC", "Etc/GMT-14", "EST5EDT", "EST5",
  "EST23", "EST+24", "EST-23", "EST25", "EST99", "UTC+3", "UTC+3:30", "GMT-5", "AEST-10", "XYZ", "+03",
  "+05:30", "<+03>-3", "EST5EDT,M3.2.0,M11.1.0", "EST166", "EST000", "EST9999999999999999999999",
  "UTC+99999999999999999999",
  "EST-25", "UTC+25", "GMT+99", "EST-24", "EST00", "EST100",
];

// Child mode: runs with the TZ under test and prints the dist's output for the instant.
function child(distSource) {
  const acorn = createRequire(distPath)("acorn");
  const ast = acorn.parse(distSource, { ecmaVersion: "latest", sourceType: "module" });
  const decls = new Map();
  for (const node of ast.body) {
    if (node.type === "FunctionDeclaration") decls.set(node.id.name, node);
    else if (node.type === "VariableDeclaration")
      for (const d of node.declarations) if (d.id.type === "Identifier") decls.set(d.id.name, node);
  }
  const refs = (node) => {
    const names = new Set();
    (function walk(n) {
      if (!n || typeof n !== "object") return;
      if (Array.isArray(n)) return n.forEach(walk);
      if (n.type === "Identifier") names.add(n.name);
      for (const k of Object.keys(n)) if (k !== "type") walk(n[k]);
    })(node);
    return names;
  };
  const included = new Map();
  const queue = ["formatObserverDate", "formatObserverTime"];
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
    .map((n) => distSource.slice(n.start, n.end))
    .join("\n");
  const { formatObserverDate, formatObserverTime } = new Function(
    `${closure}\nreturn { formatObserverDate, formatObserverTime };`,
  )();
  const d = new Date(INSTANT_MS);
  console.log(
    JSON.stringify({
      date: formatObserverDate(d, undefined),
      time: formatObserverTime(d, undefined),
      resolved: Intl.DateTimeFormat().resolvedOptions().timeZone,
    }),
  );
}

function run(tz) {
  const env = { ...process.env };
  if (tz === null) delete env.TZ;
  else env.TZ = tz;
  return JSON.parse(execFileSync(process.execPath, [process.argv[1], distPath, "--child"], { env, encoding: "utf8" }));
}

if (CHILD) {
  child(readFileSync(distPath, "utf8"));
} else {
  if (!distPath) throw new Error("usage: node dump-process-tz-vectors.mjs <dist src-CHDmfrJu.js>");
  const host = run(null);
  const cases = TZ_VALUES.map((tz) => {
    const { date, time, resolved } = run(tz);
    return { tz, date, time, resolved: resolved ?? null };
  });
  console.log(JSON.stringify({ instantMs: INSTANT_MS, hostTimeZone: host.resolved, cases }, null, 2));
}
