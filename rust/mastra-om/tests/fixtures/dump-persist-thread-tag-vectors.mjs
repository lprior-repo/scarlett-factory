// Golden vectors for the observe-side thread tagging and observation-group wrapping of
// `ObservationStrategy` (@mastra/memory dist src-CHDmfrJu.js), taken from the dist itself.
//
// The requested declarations are extracted verbatim with acorn (the transitive closure of
// top-level declarations they reference, including the ObservationStrategy class), evaluated, and
// the prototype methods are called on a plain context object. Only the dependencies named in SHIM
// are replaced: the xxhash singleton is the real xxhash-wasm package, and generateAnchorId returns
// a fixed id so vectors are deterministic (the Rust port takes the id as a parameter).
//   TZ=UTC node rust/mastra-om/tests/fixtures/dump-persist-thread-tag-vectors.mjs <dist src-CHDmfrJu.js>
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { createRequire } from "node:module";

const distPath = process.argv[2];
if (!distPath) throw new Error("usage: node dump-persist-thread-tag-vectors.mjs <dist src-CHDmfrJu.js>");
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

const ROOTS = ["stripThreadTags", "wrapInObservationGroup", "ObservationStrategy"];
// Not copied: supplied by the shim below.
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
  shims + closure + `\nreturn { stripThreadTags, wrapInObservationGroup, ObservationStrategy };`,
);
const hasher = await xxhash();
const f = factory(Promise.resolve(hasher));
const S = f.ObservationStrategy.prototype;

// Context object the prototype methods read: scope, retrieval, obscureThreadIds and the
// replaceOrAppendThreadSection method (dist's own).
function ctx(scope, { retrieval = false, obscureThreadIds = false } = {}) {
  const c = {
    scope,
    retrieval,
    deps: { obscureThreadIds },
    replaceOrAppendThreadSection: (...a) => S.replaceOrAppendThreadSection.apply(c, a),
    wrapWithThreadTag: (...a) => S.wrapWithThreadTag.apply(c, a),
  };
  return c;
}

const THREAD_IDS = ["thread-1", "t", "7e0d1c2a-9f3b-4b8e-8c1d-2a3b4c5d6e7f", "ünï/cødé thread", ""];
const obscureIds = THREAD_IDS.map((threadId) => ({ threadId, obscured: hasher.h32ToString(threadId) }));

const STRIP_INPUTS = [
  "",
  "plain observations",
  "<thread id=\"x\">\n* a\n</thread>",
  "  <THREAD>\n* b\n</THREAD >  ",
  "<thread>a</thread><thread id=\"y\" other=\"z\">b</thread>",
  "<threadx>keep</threadx>",
  "<observation-group id=\"g\" range=\"m1:m2\">\n* c\n</observation-group>",
  "a <thread " + "q".repeat(1100) + ">b</thread>",
  "<thread " + "\u{1F642}".repeat(511) + ">obs</thread>",
  "<thread " + "\u{1F642}".repeat(512) + ">obs</thread>",
  "<thread " + "\u{1F642}".repeat(513) + ">obs</thread>",
  "<thread " + "\u{1F642}".repeat(511) + "\u{1F642}>obs</thread>",
];
const stripThreadTags = STRIP_INPUTS.map((input) => ({ input, output: f.stripThreadTags(input) }));

const GROUP_CASES = [
  { observations: "  * a\n* b  ", range: "m1:m2", id: "g1", kind: undefined },
  { observations: "* a", range: "m1:m2", id: "g2", kind: "reflection" },
  { observations: "* a", range: "m1:m2", id: "g3", kind: "" },
];
const wrapInObservationGroup = GROUP_CASES.map((c) => ({ ...c, output: f.wrapInObservationGroup(c.observations, c.range, c.id, undefined, c.kind) }));

const OBS = "* 🙂 observed\n* b";
const GROUP = { id: "grp1", range: "m1:m3", content: "* grouped content" };
const WRAP_TAG_CASES = [];
for (const scope of ["resource", "thread"]) {
  for (const obscureThreadIds of [false, true]) {
    for (const threadId of ["thread-1", "ünï/cødé thread"]) {
      for (const group of [undefined, GROUP]) {
        const c = ctx(scope, { obscureThreadIds });
        const out = await S.wrapWithThreadTag.call(c, threadId, OBS, group);
        WRAP_TAG_CASES.push({ scope, obscureThreadIds, threadId, observations: OBS, group: group ?? null, output: out });
      }
    }
  }
}

const CREATE_GROUP_CASES = [];
for (const scope of ["resource", "thread"]) {
  for (const retrieval of [false, true]) {
    const c = ctx(scope, { retrieval });
    const g = S.createObservationGroup.call(c, "  <thread id=\"t\">* a</thread>\n* b  ", "m1:m9");
    CREATE_GROUP_CASES.push({ scope, retrieval, observations: "  <thread id=\"t\">* a</thread>\n* b  ", range: "m1:m9", group: g ? { range: g.range, content: g.content } : null });
  }
}

const BOUNDARY_DATES = [0, 1_765_120_000_123, -1];
const boundaries = BOUNDARY_DATES.map((ms) => ({ ms, output: ms < 0 ? null : S.constructor.createMessageBoundary(new Date(ms)) }));

const WRAP_OBS_CASES = [];
const EXISTING = [undefined, "", "<thread id=\"thread-1\">\n* old\n</thread>", "* prior"];
const LAST = [undefined, new Date(1_765_120_000_000)];
for (const scope of ["resource", "thread"]) {
  for (const existing of EXISTING) {
    for (const lastObservedAt of LAST) {
      for (const group of [undefined, GROUP]) {
        const c = ctx(scope, { obscureThreadIds: false });
        const out = await S.wrapObservations.call(
          c,
          OBS,
          existing,
          "thread-1",
          lastObservedAt,
          group,
        );
        WRAP_OBS_CASES.push({
          scope,
          existing: existing ?? null,
          lastObservedAt: lastObservedAt ? lastObservedAt.toISOString() : null,
          group: group ?? null,
          output: out,
        });
      }
    }
  }
}

const out = {
  source: "@mastra/memory dist src-CHDmfrJu.js (ObservationStrategy methods extracted verbatim via acorn; see dump-persist-thread-tag-vectors.mjs)",
  timezone: process.env.TZ ?? "",
  obscureIds,
  stripThreadTags,
  wrapInObservationGroup,
  wrapWithThreadTag: WRAP_TAG_CASES,
  createObservationGroup: CREATE_GROUP_CASES,
  messageBoundaries: boundaries,
  wrapObservations: WRAP_OBS_CASES,
};
const here = new URL(".", import.meta.url).pathname;
writeFileSync(join(here, "persist-thread-tag-dist-vectors.json"), JSON.stringify(out, null, 2) + "\n");
