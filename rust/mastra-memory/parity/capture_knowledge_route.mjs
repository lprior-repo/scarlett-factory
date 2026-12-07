// One-off capture: pure module-level helpers of the original routes/knowledge.js (not exported), evaluated from its source text.
import fs from "node:fs";
const N = "/home/lewis/.cache/scarlett-VelvetIntegrate-lab/node_modules";
const src = fs.readFileSync(`${N}/@mastra/factory/dist/routes/knowledge.js`, "utf8");
const start = src.indexOf("const UUID_RE");
const end = src.indexOf("var KnowledgeRoutes");
const body = src.slice(start, end);
const h = new Function(`${body}; return { UUID_RE, ID_LIMIT, SEARCH_QUERY_LIMIT, MAX_PAGE_LIMIT, MAX_GRAPH_PAGES, boundedId, boundedLimit, visibleChange, withDisplayLabel };`)();
const out = [];
const rec = (fn, args, f) => { try { const ok = f(); out.push({ fn, args, ok: ok === undefined ? { $undefined: true } : ok }); } catch (e) { out.push({ fn, args, error: e.message, error_type: e.name }); } };
out.push({ fn: "constants", args: [], ok: { UUID_RE: h.UUID_RE.source, ID_LIMIT: h.ID_LIMIT, SEARCH_QUERY_LIMIT: h.SEARCH_QUERY_LIMIT, MAX_PAGE_LIMIT: h.MAX_PAGE_LIMIT, MAX_GRAPH_PAGES: h.MAX_GRAPH_PAGES } });
for (const v of [undefined, "", "   ", " abc ", "x".repeat(256), "x".repeat(257), "\u00a0id\u00a0", "\u0085id", "\ufeffid", "é".repeat(200), "😀".repeat(128), "😀".repeat(129)]) rec("boundedId", [v], () => h.boundedId(v));
for (const v of [undefined, "", " ", "1", " 5 ", "0", "-1", "1.0", "1.5", "1e2", "0x10", "+3", "Infinity", "NaN", "abc", "100", "101", "1e308", "0b11", "0o7", " \t7\n", "5 5", ".5e1", "5.", "1_0", "-0"]) rec("boundedLimit", [v, 100], () => h.boundedLimit(v, 100));
rec("boundedLimit", [undefined, 500], () => h.boundedLimit(undefined, 500));
rec("boundedLimit", [" 500", 500], () => h.boundedLimit(" 500", 500));

const at = new Date("2026-03-04T05:06:07.890Z");
const ev = (extra) => ({ kind: "page", op: "update", pageId: "pg1", at, ...extra });
// store reads: visible = set of ids that getPage returns non-null for.
async function visible(event, read, visibleIds) {
  const store = { getPage: async ({ id, read: r }) => (visibleIds.includes(id) && r === read ? { id } : null) };
  const res = await h.visibleChange(store, read, event);
  return res;
}
const cases = [
  [ev({}), "all", []],
  [ev({}), { scope: "s" }, ["pg1"]],
  [ev({}), { scope: "s" }, []],
  [ev({ scopeId: "sc1" }), { scope: "s" }, ["sc1"]],
  [ev({ scopeId: "sc1" }), { scope: "s" }, ["pg1"]],
  [ev({ scopeId: "sc1", fromScopeId: "f1" }), { scope: "s" }, ["f1"]],
  [ev({ scopeId: "sc1", fromScopeId: "f1" }), "all", []],
  [ev({ scopeId: "sc1", fromScopeId: "f1" }), "all", []],
  [{ kind: "scope", op: "delete", scopeId: "sc9", at }, { scope: "s" }, []],
  [{ kind: "scope", op: "delete", scopeId: "sc9", at }, { scope: "s" }, ["sc9"]],
  [{ kind: "scope", op: "delete", scopeId: "sc9", at }, "all", []],
  [ev({ pageId: undefined }), { scope: "s" }, ["pg1"]],
];
for (const [e, read, vis] of cases) {
  const r = await visible(e, read, vis);
  out.push({ fn: "visibleChange", args: [{ ...e, at: e.at.toISOString() }, read, vis], ok: r === null ? null : r });
}
// withDisplayLabel uses knowledge.scopeLabel(address)
const labelKn = (labels) => ({ scopeLabel: (addr) => labels[addr] });
const pages = [
  [{ isScope: false, address: "a", id: "p" }, {}],
  [{ isScope: true, address: undefined, id: "p" }, { a: "L" }],
  [{ isScope: true, address: "org:$orgId", id: "p" }, { "org:$orgId": "acme policy" }],
  [{ isScope: true, address: "org:x", id: "p" }, {}],
  [{ isScope: true, address: "", id: "p" }, { "": "empty" }],
];
for (const [p, labels] of pages) rec("withDisplayLabel", [p, labels], () => h.withDisplayLabel(labelKn(labels), p));
for (const v of ["123e4567-e89b-12d3-a456-426614174000", "123E4567-E89B-12D3-A456-426614174000", "123e4567-E89b-12d3-a456-426614174000", "123e4567-e89b-12d3-a456-42661417400g", " 123e4567-e89b-12d3-a456-426614174000", "123e4567-e89b-12d3-a456-4266141740000", "123e4567e89b12d3a456426614174000", "123e4567-e89b-12d3-a456-42661417400"]) rec("projectUuid", [v], () => h.UUID_RE.test(v));
fs.writeFileSync(process.argv[2], out.map((r) => JSON.stringify(r)).join("\n") + "\n");
console.log("records", out.length);
