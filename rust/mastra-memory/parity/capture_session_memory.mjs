// One-off capture of the pinned original JS for rust/mastra-memory fixtures.
import fs from "node:fs";
const N = "/home/lewis/.cache/scarlett-VelvetIntegrate-lab/node_modules";
const { resolveKnowledgeSessionScopes } = await import(`${N}/@mastra/code-sdk/dist/knowledge-scope.js`);
const { encodeKnowledgeScopeId } = await import(`${N}/@mastra/code-sdk/dist/knowledge-scope-id.js`);
const { hasResolvedOrg, readRequestContextOrgId, seedSessionOrg } = await import(`${N}/@mastra/factory/dist/session/org-seed.js`);
const { hydrateSessionMemorySettings, DEFAULT_OBSERVATION_THRESHOLD, DEFAULT_REFLECTION_THRESHOLD } = await import(`${N}/@mastra/factory/dist/session/memory-settings-hydration.js`);
const { resolveFactoryEmbedder } = await import(`${N}/@mastra/factory/dist/memory-embedder.js`);

const out = [];
const rec = (fn, args, fnRun) => {
  try {
    const ok = fnRun();
    out.push({ fn, args, ok: ok === undefined ? { $undefined: true } : ok });
  } catch (e) {
    out.push({ fn, args, error: e.message, error_type: e.name });
  }
};

// resolveKnowledgeSessionScopes
const stateCases = [
  [{}, []],
  [{ factoryOrgId: "org1", factoryProjectId: "p1" }, []],
  [{ factoryOrgId: "  org1 ", factoryProjectId: " p1\u00a0" }, ["x:1"]],
  [{ factoryOrgId: "acme" }, ["project:other"]],
  [{ factoryOrgId: "acme", factoryProjectId: "p1" }, ["project:p1", "custom"]],
  [{ factoryOrgId: "acme", factoryProjectId: "p1" }, ["project:p2"]],
  [{ factoryOrgId: "acme" }, ["resource:u1"]],
  [{ factoryOrgId: "acme", factoryProjectId: "p1" }, ["thread:t1"]],
  [{ factoryOrgId: "   " }, []],
  [{ factoryOrgUnresolved: true }, ["org:host"]],
  [{ factoryOrgUnresolved: true }, ["org:host", "project:p"]],
  [{ factoryOrgId: "acme", factoryProjectId: "p1" }, ["org:host", "custom"]],
  [{ factoryOrgId: "acme", factoryProjectId: "p1" }, ["org:host", "project:x"]],
  [{ factoryOrgId: "a/b:c#%", factoryProjectId: "p/1" }, []],
  [{ factoryOrgId: "", factoryProjectId: "" }, ["org:h", "resource:u"]],
  [{ factoryProjectId: "p1" }, ["x"]],
  [{}, ["resource:u1", "org:h"]],
  [{ factoryOrgId: "org1" }, ["org:org1"]],
  [{ factoryOrgId: "org1", factoryProjectId: "p1" }, ["org:org1", "project:p1"]],
  [null, ["x"]],
];
for (const [s, h] of stateCases) rec("resolveKnowledgeSessionScopes", [s, h], () => resolveKnowledgeSessionScopes(s, h));
rec("resolveKnowledgeSessionScopes", [{ factoryOrgId: "o" }], () => resolveKnowledgeSessionScopes({ factoryOrgId: "o" }));

for (const id of ["plain", "a%b", "a/b", "a#b", "a:b", "%2F", "héllo", ""]) rec("encodeKnowledgeScopeId", [id], () => encodeKnowledgeScopeId(id));

for (const v of [undefined, null, "", "  ", " org ", "\u00a0\u00a0", "\ufeffacme\ufeff", "\u0085", 5]) rec("hasResolvedOrg", [v], () => hasResolvedOrg(v));

const ctx = (user) => ({ get: (k) => (k === "user" ? user : undefined) });
rec("readRequestContextOrgId", [null], () => readRequestContextOrgId(null));
rec("readRequestContextOrgId", [{ get: () => undefined }], () => readRequestContextOrgId(ctx(undefined)));
rec("readRequestContextOrgId", [{ user: { organizationId: "o1" } }], () => readRequestContextOrgId(ctx({ organizationId: "o1" })));
rec("readRequestContextOrgId", [{ user: { organizationId: 3 } }], () => readRequestContextOrgId(ctx({ organizationId: 3 })));
rec("readRequestContextOrgId", [{ user: "str" }], () => readRequestContextOrgId(ctx("str")));
rec("readRequestContextOrgId", [{ user: { organizationId: null } }], () => readRequestContextOrgId(ctx({ organizationId: null })));

// Fake session with recorded set calls.
function fakeSession(initial, { setThrows = false } = {}) {
  const st = { ...initial };
  const sets = [];
  return {
    session: {
      identity: { getId: () => "sess-1" },
      state: {
        get: () => st,
        set: async (u) => { if (setThrows) throw new Error("set failed"); sets.push(u); Object.assign(st, u); },
      },
    },
    st, sets,
  };
}
const seedCases = [
  [{}, "org1"], [{}, "  org1  "], [{}, ""], [{}, "   "], [{}, undefined], [{}, 7],
  [{ factoryOrgId: "org1" }, "org1"], [{ factoryOrgId: "old" }, "new"],
  [{ factoryOrgUnresolved: true }, "org1"], [{ factoryOrgUnresolved: true }, undefined],
  [{ factoryOrgUnresolved: true, factoryOrgId: "x" }, " "], [{ factoryOrgUnresolved: false }, undefined],
  [{ factoryOrgUnresolved: "yes" }, "org9"], [{ factoryOrgId: "org1", factoryOrgUnresolved: true }, "org1"],
];
for (const [init, org] of seedCases) {
  const f = fakeSession(init);
  await seedSessionOrg(f.session, org);
  out.push({ fn: "seedSessionOrg", args: [init, org], ok: { state: f.st, sets: f.sets } });
}
{
  const f = fakeSession({}, { setThrows: true });
  const origWarn = console.warn; const warns = []; console.warn = (...a) => warns.push(a[0]);
  await seedSessionOrg(f.session, "org1");
  console.warn = origWarn;
  out.push({ fn: "seedSessionOrg", args: [{}, "org1", "setThrows"], ok: { state: f.st, sets: f.sets, warned: warns } });
}
{
  const f = fakeSession({}, { setThrows: false });
  const sess = { identity: f.session.identity, state: { get: () => undefined, set: async () => {} } };
  await seedSessionOrg(sess, "o"); out.push({ fn: "seedSessionOrg", args: ["state.get undefined"], ok: { no_throw: true } });
}

// hydrateSessionMemorySettings with a fake source-control lookup.
async function hydrate(init, lookup) {
  const f = fakeSession(init);
  const warns = []; const origWarn = console.warn; console.warn = (...a) => warns.push(a[0]);
  let calls = 0;
  const sourceControl = { sessions: { getBySessionId: async (id) => { calls++; if (id !== "sess-1") throw new Error("bad id"); return lookup(); } } };
  try { await hydrateSessionMemorySettings(f.session, { sourceControl }); }
  finally { console.warn = origWarn; }
  return { state: f.st, sets: f.sets, lookups: calls, warned: warns };
}
const hyd = [
  [{ factoryProjectId: "p1", factoryOrgId: "org1" }, () => ({ orgId: "other" })],
  [{ factoryProjectId: "p1", factoryOrgId: "   " }, () => ({ orgId: "org2" })],
  [{ factoryProjectId: "p1" }, () => ({ orgId: "org2" })],
  [{ factoryOrgId: "org1" }, () => ({ orgId: "org3" })],
  [{}, () => null],
  [{}, () => ({})],
  [{}, () => ({ orgId: 5 })],
  [{ factoryProjectId: "" , factoryOrgId: "x"}, () => ({ orgId: "" })],
  [{ factoryOrgId: "keep" }, () => { throw new Error("db down"); }],
  [{}, () => { throw new Error("db down"); }],
  [{ factoryOrgUnresolved: true }, () => { throw new Error("db down"); }],
];
for (const [init, look] of hyd) {
  const r = await hydrate(init, () => look());
  out.push({ fn: "hydrateSessionMemorySettings", args: [init], ok: r });
}
out.push({ fn: "constants", args: [], ok: { DEFAULT_OBSERVATION_THRESHOLD, DEFAULT_REFLECTION_THRESHOLD } });

// resolveFactoryEmbedder
const emb = (cfg) => { try { const r = resolveFactoryEmbedder(cfg); return r === undefined ? { $undefined: true } : { kind: typeof r, ctor: r?.constructor?.name ?? null, modelId: r?.modelId ?? null, provider: r?.provider ?? null }; } catch (e) { return { thrown: e.message, cause: e.cause ? String(e.cause?.message ?? e.cause) : null }; } };
out.push({ fn: "resolveFactoryEmbedder", args: [{}], ok: emb({}) });
out.push({ fn: "resolveFactoryEmbedder", args: [{ embedder: "openai/text-embedding-3-small" }], ok: emb({ embedder: "openai/text-embedding-3-small" }) });
out.push({ fn: "resolveFactoryEmbedder", args: [{ embedder: "x", vector: null }], ok: emb({ embedder: "x", vector: null }) });
out.push({ fn: "resolveFactoryEmbedder", args: [{ embedder: "openai/x", vector: {} }], ok: emb({ embedder: "openai/x", vector: {} }) });
out.push({ fn: "resolveFactoryEmbedder", args: [{ embedder: "nope", vector: {} }], ok: emb({ embedder: "nope", vector: {} }) });
out.push({ fn: "resolveFactoryEmbedder", args: [{ embedder: "", vector: {} }], ok: emb({ embedder: "", vector: {} }) });
const inst = { specificationVersion: "v2", modelId: "custom" };
const got = resolveFactoryEmbedder({ embedder: inst, vector: {} });
out.push({ fn: "resolveFactoryEmbedder", args: [{ embedder: "<object>", vector: {} }], ok: { same_ref: got === inst } });
out.push({ fn: "resolveFactoryEmbedder", args: [{ embedder: 42, vector: {} }], ok: { value: resolveFactoryEmbedder({ embedder: 42, vector: {} }) } });

fs.writeFileSync(process.argv[2], out.map((r) => JSON.stringify(r)).join("\n") + "\n");
console.log("records", out.length);
