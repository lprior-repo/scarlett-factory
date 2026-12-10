// Generates environment-vectors.json by executing the shipped
// @mastra/factory `session/environment-state-processor.js`.
// Usage: node gen-environment.mjs <lab-factory-package-dir>  (run under bwrap --unshare-net)
// A call or op that throws in the dist is recorded as `{ "threw": true }` (ops: `opThrew[i]`).
//
// A call's `tracking` may be a literal key, or `SAME` / `SAME_PLAIN`: the digest the dist itself
// computes for the session's current state (`SAME_PLAIN` omits the `:untrusted` suffix).
import { createHash } from "node:crypto";
import { pathToFileURL } from "node:url";
import { join } from "node:path";

const lab = process.argv[2];
if (!lab) throw new Error("usage: gen-environment.mjs <lab-factory-package-dir>");
const mod = await import(pathToFileURL(join(lab, "dist/session/environment-state-processor.js")).href);
const { FactoryEnvironmentStateProcessor, recordSessionEnvironment, updateSessionEnvironmentRepository, setSessionEnvironmentNote, clearSessionEnvironment, peekSessionEnvironment, peekSessionEnvironmentTeardown, __clearSessionEnvironmentsForTests } = mod;

const repo = (slug, extra = {}) => ({ slug, dir: `/work/${slug}`, branch: "main", defaultBranch: "main", setupStatus: "ready", ...extra });
const single = { workingDirectory: "/work", repositories: [repo("acme/app")] };
const multi = { workingDirectory: "/work", repositories: [repo("acme/app"), repo("acme/<lib>&co", { branch: null, changeRequestUrl: "https://x/pr/1" })] };
const bare = (extra) => ({ slug: "a/b", dir: "/work/a/b", branch: "main", defaultBranch: "main", setupStatus: "ok", ...extra });
const withRepo = (repository, extra = {}) => ({ workingDirectory: "/work", repositories: [repository], ...extra });

// A call is one computeStateSignal invocation.
//   base: lastSnapshot present; ctxHas: contextWindow.hasSnapshot (defaults to base);
//   tracking: present key => tracking = { currentCacheKey }; meta: lastSnapshot.metadata.state.cacheKey.
const cases = [
  { name: "no-session", ops: [], calls: [{ sessionId: null, untrusted: false }] },
  { name: "unrecorded-session", ops: [], calls: [{ sessionId: "s1", untrusted: false }] },
  { name: "single-repo-first", ops: [{ op: "record", sessionId: "s1", state: single }], calls: [{ sessionId: "s1", untrusted: false }] },
  { name: "single-repo-untrusted", ops: [{ op: "record", sessionId: "s1", state: single }], calls: [{ sessionId: "s1", untrusted: true }] },
  { name: "multi-repo-with-detached-and-pr", ops: [{ op: "record", sessionId: "s1", state: multi }], calls: [{ sessionId: "s1", untrusted: false }] },
  { name: "unchanged-tracking-match-is-silent", ops: [{ op: "record", sessionId: "s1", state: single }], calls: [{ sessionId: "s1", untrusted: false, base: true, tracking: "SAME" }] },
  { name: "unchanged-meta-fallback-is-silent", ops: [{ op: "record", sessionId: "s1", state: single }], calls: [{ sessionId: "s1", untrusted: false, base: true, meta: "SAME" }] },
  { name: "tracking-null-falls-to-meta", ops: [{ op: "record", sessionId: "s1", state: single }], calls: [{ sessionId: "s1", untrusted: false, base: true, tracking: null, meta: "SAME" }] },
  { name: "tracking-stale-overrides-meta", ops: [{ op: "record", sessionId: "s1", state: single }], calls: [{ sessionId: "s1", untrusted: false, base: true, tracking: "stale", meta: "SAME" }] },
  { name: "no-context-snapshot-renders", ops: [{ op: "record", sessionId: "s1", state: single }], calls: [{ sessionId: "s1", untrusted: false, base: true, ctxHas: false, tracking: "SAME" }] },
  { name: "no-base-renders", ops: [{ op: "record", sessionId: "s1", state: single }], calls: [{ sessionId: "s1", untrusted: false, base: false, tracking: "SAME" }] },
  { name: "untrusted-plain-key-renders", ops: [{ op: "record", sessionId: "s1", state: single }], calls: [{ sessionId: "s1", untrusted: true, base: true, tracking: "SAME_PLAIN" }] },
  { name: "untrusted-matching-key-is-silent", ops: [{ op: "record", sessionId: "s1", state: single }], calls: [{ sessionId: "s1", untrusted: true, base: true, tracking: "SAME" }] },
  { name: "unchanged-throwing-state-stays-silent", ops: [{ op: "record", sessionId: "s1", state: withRepo(bare({ branch: 5 })) }], calls: [{ sessionId: "s1", untrusted: false, base: true, tracking: "SAME" }] },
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
    name: "update-null-url-clears",
    ops: [
      { op: "record", sessionId: "s1", state: multi },
      { op: "update", sessionId: "s1", slug: "acme/<lib>&co", patch: { changeRequestUrl: null } },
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
    name: "note-set-moves-to-end-and-escapes",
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
    teardown: ["s1", "ghost"],
    calls: [],
  },
  {
    name: "zero-repositories-multi-header",
    ops: [{ op: "record", sessionId: "s1", state: { workingDirectory: "/work", repositories: [] } }],
    calls: [{ sessionId: "s1", untrusted: false }],
  },
  // Missing or wrong-typed fields: the dist renders String(value) / "undefined" where it uses a
  // template literal, and throws where it calls a string method.
  {
    name: "missing-setup-status-renders-undefined",
    ops: [{ op: "record", sessionId: "s1", state: withRepo(bare({ setupStatus: undefined })) }],
    peek: ["s1"],
    calls: [{ sessionId: "s1", untrusted: false }],
  },
  {
    name: "setup-status-number-array-object",
    ops: [{ op: "record", sessionId: "s1", state: { workingDirectory: "/work", repositories: [bare({ setupStatus: 3 }), bare({ slug: "c/d", dir: "/work/c/d", setupStatus: ["a", null, 2] }), bare({ slug: "e/f", dir: "/work/e/f", setupStatus: {} })] } }],
    calls: [{ sessionId: "s1", untrusted: false }],
  },
  {
    name: "setup-status-null-renders-null",
    ops: [{ op: "record", sessionId: "s1", state: withRepo(bare({ setupStatus: null })) }],
    calls: [{ sessionId: "s1", untrusted: false }],
  },
  // An object with an own `toString` key: ToPrimitive skips the non-callable own property, the
  // inherited valueOf returns the object itself, so the template literal throws.
  {
    name: "setup-status-own-tostring-throws",
    ops: [{ op: "record", sessionId: "s1", state: withRepo(bare({ setupStatus: { toString: "x" } })) }],
    calls: [{ sessionId: "s1", untrusted: false }],
  },
  {
    name: "setup-status-array-nested-own-tostring-throws",
    ops: [{ op: "record", sessionId: "s1", state: withRepo(bare({ setupStatus: ["a", { toString: "x" }] })) }],
    calls: [{ sessionId: "s1", untrusted: false }],
  },
  // An own valueOf does not reach ToPrimitive's string path: the inherited toString answers.
  {
    name: "setup-status-own-valueof-renders-object",
    ops: [{ op: "record", sessionId: "s1", state: withRepo(bare({ setupStatus: { valueOf: 1 } })) }],
    peek: ["s1"],
    calls: [{ sessionId: "s1", untrusted: false }],
  },
  {
    name: "missing-branch-is-detached",
    ops: [{ op: "record", sessionId: "s1", state: withRepo(bare({ branch: undefined })) }],
    calls: [{ sessionId: "s1", untrusted: false }],
  },
  {
    name: "branch-number-throws",
    ops: [{ op: "record", sessionId: "s1", state: withRepo(bare({ branch: 5 })) }],
    calls: [{ sessionId: "s1", untrusted: false }],
  },
  {
    name: "branch-false-throws",
    ops: [{ op: "record", sessionId: "s1", state: withRepo(bare({ branch: false })) }],
    calls: [{ sessionId: "s1", untrusted: false }],
  },
  {
    name: "missing-slug-throws",
    ops: [{ op: "record", sessionId: "s1", state: withRepo(bare({ slug: undefined })) }],
    calls: [{ sessionId: "s1", untrusted: false }],
  },
  {
    name: "missing-default-branch-throws",
    ops: [{ op: "record", sessionId: "s1", state: withRepo(bare({ defaultBranch: undefined })) }],
    calls: [{ sessionId: "s1", untrusted: false }],
  },
  {
    name: "change-request-url-zero-is-silent",
    ops: [{ op: "record", sessionId: "s1", state: withRepo(bare({ changeRequestUrl: 0 })) }],
    calls: [{ sessionId: "s1", untrusted: false }],
  },
  {
    name: "change-request-url-number-throws",
    ops: [{ op: "record", sessionId: "s1", state: withRepo(bare({ changeRequestUrl: 7 })) }],
    calls: [{ sessionId: "s1", untrusted: false }],
  },
  {
    name: "note-zero-is-silent",
    ops: [{ op: "record", sessionId: "s1", state: withRepo(bare(), { note: 0 }) }],
    calls: [{ sessionId: "s1", untrusted: false }],
  },
  {
    name: "note-number-throws",
    ops: [{ op: "record", sessionId: "s1", state: withRepo(bare(), { note: 5 }) }],
    calls: [{ sessionId: "s1", untrusted: false }],
  },
  {
    name: "note-set-to-number-throws",
    ops: [{ op: "record", sessionId: "s1", state: single }, { op: "note", sessionId: "s1", note: 42 }],
    calls: [{ sessionId: "s1", untrusted: false }],
  },
  {
    name: "missing-repositories-throws",
    ops: [{ op: "record", sessionId: "s1", state: { workingDirectory: "/work" } }],
    calls: [{ sessionId: "s1", untrusted: false }],
  },
  {
    name: "repositories-not-array-throws",
    ops: [{ op: "record", sessionId: "s1", state: { workingDirectory: "/work", repositories: "acme/app" } }],
    calls: [{ sessionId: "s1", untrusted: false }],
  },
  {
    name: "repository-not-object-throws",
    ops: [{ op: "record", sessionId: "s1", state: { workingDirectory: "/work", repositories: ["acme/app"] } }],
    calls: [{ sessionId: "s1", untrusted: false }],
  },
  {
    name: "multi-missing-working-directory-throws",
    ops: [{ op: "record", sessionId: "s1", state: { repositories: [repo("a/b"), repo("c/d")] } }],
    calls: [{ sessionId: "s1", untrusted: false }],
  },
  {
    name: "single-missing-working-directory-renders",
    ops: [{ op: "record", sessionId: "s1", state: { repositories: [repo("a/b")] } }],
    peek: ["s1"],
    calls: [{ sessionId: "s1", untrusted: false }],
  },
  {
    name: "update-non-string-slug-throws-and-keeps-state",
    ops: [
      { op: "record", sessionId: "s1", state: { workingDirectory: "/work", repositories: [repo("acme/app"), repo("x", { slug: 9 })] } },
      { op: "update", sessionId: "s1", slug: "acme/app", patch: { branch: "feat/y" } },
    ],
    peek: ["s1"],
    calls: [{ sessionId: "s1", untrusted: false }],
  },
  {
    name: "update-number-url-renders-throws",
    ops: [
      { op: "record", sessionId: "s1", state: multi },
      { op: "update", sessionId: "s1", slug: "acme/app", patch: { changeRequestUrl: 3 } },
    ],
    peek: ["s1"],
    calls: [{ sessionId: "s1", untrusted: false }],
  },
];

const sha16 = (state) => createHash("sha256").update(JSON.stringify(state)).digest("hex").slice(0, 16);

const results = [];
for (const c of cases) {
  __clearSessionEnvironmentsForTests();
  const opThrew = [];
  for (const op of c.ops) {
    try {
      if (op.op === "record") recordSessionEnvironment(op.sessionId, op.state, op.teardown ?? []);
      else if (op.op === "update") updateSessionEnvironmentRepository(op.sessionId, op.slug, op.patch);
      else if (op.op === "note") setSessionEnvironmentNote(op.sessionId, op.note);
      else if (op.op === "clear") clearSessionEnvironment(op.sessionId);
      opThrew.push(false);
    } catch (error) {
      opThrew.push(true);
    }
  }
  const signals = [];
  const resolvedCalls = [];
  for (const call of c.calls) {
    const processor = new FactoryEnvironmentStateProcessor();
    const requestContext = {
      get(key) {
        if (key !== "controller" || call.sessionId === null) return undefined;
        return { sessionId: call.sessionId, getState: () => ({ untrustedCheckout: call.untrusted }) };
      },
    };
    const state = call.sessionId ? peekSessionEnvironment(call.sessionId) : undefined;
    const resolve = (key) => {
      if (key === "SAME" || key === "SAME_PLAIN") {
        return `environment:${sha16(state)}${key === "SAME" && call.untrusted ? ":untrusted" : ""}`;
      }
      return key;
    };
    const base = call.base === true;
    const ctxHas = call.ctxHas ?? base;
    const lastSnapshot = base ? { metadata: { state: { cacheKey: resolve(call.meta) } } } : undefined;
    const tracking = "tracking" in call ? { currentCacheKey: resolve(call.tracking) } : undefined;
    resolvedCalls.push({ ...call, base, ctxHas, tracking: "tracking" in call ? resolve(call.tracking) : undefined, meta: call.meta === undefined ? undefined : resolve(call.meta) });
    try {
      const signal = await processor.computeStateSignal({
        requestContext,
        lastSnapshot,
        contextWindow: { hasSnapshot: ctxHas },
        tracking,
      });
      signals.push(signal === undefined ? null : JSON.parse(JSON.stringify(signal)));
    } catch (error) {
      signals.push({ threw: true });
    }
  }
  const peeked = {};
  for (const sid of c.peek ?? []) peeked[sid] = peekSessionEnvironment(sid) ?? null;
  const teardown = {};
  for (const sid of c.teardown ?? []) teardown[sid] = peekSessionEnvironmentTeardown(sid);
  results.push({ name: c.name, ops: c.ops, opThrew, calls: resolvedCalls, signals, peeked, teardown });
}
process.stdout.write(JSON.stringify({ source: "@mastra/factory/dist/session/environment-state-processor.js", cases: results }, null, 1) + "\n");
