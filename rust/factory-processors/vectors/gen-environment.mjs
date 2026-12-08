// Generates environment-vectors.json by executing the shipped
// @mastra/factory `session/environment-state-processor.js`.
// Usage: node gen-environment.mjs <lab-factory-package-dir>  (run under bwrap --unshare-net)
import { pathToFileURL } from "node:url";
import { join } from "node:path";

const lab = process.argv[2];
if (!lab) throw new Error("usage: gen-environment.mjs <lab-factory-package-dir>");
const mod = await import(pathToFileURL(join(lab, "dist/session/environment-state-processor.js")).href);
const { FactoryEnvironmentStateProcessor, recordSessionEnvironment, updateSessionEnvironmentRepository, setSessionEnvironmentNote, clearSessionEnvironment, peekSessionEnvironment, peekSessionEnvironmentTeardown, __clearSessionEnvironmentsForTests } = mod;

const repo = (slug, extra = {}) => ({ slug, dir: `/work/${slug}`, branch: "main", defaultBranch: "main", setupStatus: "ready", ...extra });
const single = { workingDirectory: "/work", repositories: [repo("acme/app")] };
const multi = { workingDirectory: "/work", repositories: [repo("acme/app"), repo("acme/<lib>&co", { branch: null, changeRequestUrl: "https://x/pr/1" })] };

// A call is one computeStateSignal invocation. `hasSnapshot` = lastSnapshot present and contextWindow.hasSnapshot.
// `tracking` (when set) is tracking.currentCacheKey; `meta` is lastSnapshot.metadata.state.cacheKey.
const cases = [
  { name: "no-session", ops: [], calls: [{ sessionId: null, untrusted: false }] },
  { name: "unrecorded-session", ops: [], calls: [{ sessionId: "s1", untrusted: false }] },
  { name: "single-repo-first", ops: [{ op: "record", sessionId: "s1", state: single }], calls: [{ sessionId: "s1", untrusted: false }] },
  { name: "single-repo-untrusted", ops: [{ op: "record", sessionId: "s1", state: single }], calls: [{ sessionId: "s1", untrusted: true }] },
  { name: "multi-repo-with-detached-and-pr", ops: [{ op: "record", sessionId: "s1", state: multi }], calls: [{ sessionId: "s1", untrusted: false }] },
  { name: "unchanged-with-base-is-silent", ops: [{ op: "record", sessionId: "s1", state: single }], calls: [{ sessionId: "s1", untrusted: false, hasSnapshot: true, tracking: "k" }] },
  { name: "tracking-undefined-falls-to-meta", ops: [{ op: "record", sessionId: "s1", state: single }], calls: [{ sessionId: "s1", untrusted: false, hasSnapshot: true, meta: "environment:0000000000000000" }] },
  { name: "tracking-null-falls-to-meta", ops: [{ op: "record", sessionId: "s1", state: single }], calls: [{ sessionId: "s1", untrusted: false, hasSnapshot: true, tracking: null, meta: "x" }] },
  { name: "no-snapshot-flag-never-silent", ops: [{ op: "record", sessionId: "s1", state: single }], calls: [{ sessionId: "s1", untrusted: false, hasSnapshot: false, tracking: "k" }] },
  {
    name: "update-branch-and-pr-case-insensitive",
    ops: [
      { op: "record", sessionId: "s1", state: multi },
      { op: "update", sessionId: "s1", slug: "ACME/APP", patch: { branch: "feat/x", changeRequestUrl: "https://x/pr/9" } },
      { op: "update", sessionId: "s1", slug: "acme/<LIB>&CO", patch: { branch: null } },
      { op: "update", sessionId: "s1", slug: "nope", patch: { branch: "ignored" } },
    ],
    peek: ["s1"],
    calls: [{ sessionId: "s1", untrusted: false }],
  },
  {
    name: "update-unrecorded-session-is-noop",
    ops: [{ op: "update", sessionId: "ghost", slug: "acme/app", patch: { branch: "b" } }, { op: "note", sessionId: "ghost", note: "n" }],
    peek: ["ghost"],
    calls: [{ sessionId: "ghost", untrusted: false }],
  },
  {
    name: "note-set-moves_to_end-and-escapes",
    ops: [
      { op: "record", sessionId: "s1", state: { note: "old", workingDirectory: "/work", repositories: [repo("a/b")] } },
      { op: "note", sessionId: "s1", note: "use <tags> & more" },
    ],
    peek: ["s1"],
    calls: [{ sessionId: "s1", untrusted: false }],
  },
  {
    name: "note-empty-clears",
    ops: [
      { op: "record", sessionId: "s1", state: { note: "old", workingDirectory: "/work", repositories: [repo("a/b")] } },
      { op: "note", sessionId: "s1", note: "" },
    ],
    peek: ["s1"],
    calls: [{ sessionId: "s1", untrusted: false }],
  },
  {
    name: "clear-then-silent",
    ops: [{ op: "record", sessionId: "s1", state: single }, { op: "clear", sessionId: "s1" }],
    peek: ["s1"],
    calls: [{ sessionId: "s1", untrusted: false }],
  },
  {
    name: "teardown-recorded",
    ops: [{ op: "record", sessionId: "s1", state: single, teardown: [{ command: "make clean", position: 1 }] }],
    peek: ["s1"],
    teardown: ["s1"],
    calls: [],
  },
  {
    name: "zero-repositories-multi-header",
    ops: [{ op: "record", sessionId: "s1", state: { workingDirectory: "/work", repositories: [] } }],
    calls: [{ sessionId: "s1", untrusted: false }],
  },
];

const results = [];
for (const c of cases) {
  __clearSessionEnvironmentsForTests();
  for (const op of c.ops) {
    if (op.op === "record") recordSessionEnvironment(op.sessionId, op.state, op.teardown ?? []);
    else if (op.op === "update") updateSessionEnvironmentRepository(op.sessionId, op.slug, op.patch);
    else if (op.op === "note") setSessionEnvironmentNote(op.sessionId, op.note);
    else if (op.op === "clear") clearSessionEnvironment(op.sessionId);
  }
  const signals = [];
  for (const call of c.calls) {
    const processor = new FactoryEnvironmentStateProcessor();
    const requestContext = {
      get(key) {
        if (key !== "controller" || call.sessionId === null) return undefined;
        return { sessionId: call.sessionId, getState: () => ({ untrustedCheckout: call.untrusted }) };
      },
    };
    const hasSnapshot = call.hasSnapshot === true;
    const meta = call.meta;
    const lastSnapshot = hasSnapshot || meta !== undefined ? { metadata: { state: { cacheKey: meta } } } : undefined;
    const tracking = call.tracking === undefined && !("tracking" in call) ? undefined : { currentCacheKey: call.tracking };
    const signal = await processor.computeStateSignal({
      requestContext,
      lastSnapshot,
      contextWindow: { hasSnapshot },
      tracking,
    });
    signals.push(signal === undefined ? null : JSON.parse(JSON.stringify(signal)));
  }
  const peeked = {};
  for (const sid of c.peek ?? []) peeked[sid] = peekSessionEnvironment(sid) ?? null;
  const teardown = {};
  for (const sid of c.teardown ?? []) teardown[sid] = peekSessionEnvironmentTeardown(sid);
  results.push({ name: c.name, ops: c.ops, calls: c.calls, signals, peeked, teardown });
}
process.stdout.write(JSON.stringify({ source: "@mastra/factory/dist/session/environment-state-processor.js", cases: results }, null, 1) + "\n");
