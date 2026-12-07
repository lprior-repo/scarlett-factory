import { writeFileSync } from "node:fs";
const D = "/home/lewis/.cache/scarlett-VelvetIntegrate-lab/node_modules/@mastra/factory/dist";
const shell = await import(`${D}/session/shell-commands.js`);
const perm = await import(`${D}/tools/permissions.js`);
const pr = await import(`${D}/boards/phase-runner.js`);
const side = await import(`${D}/tools/side-sessions.js`);
const sc = await import(`${D}/session/source-control-tools.js`);
const rv = await import(`${D}/review-verdict.js`);
const env = await import(`${D}/session/environment-repositories.js`);
const out = {};
const cmds = [
  "gh pr create --title x",
  "echo hi\ngh pr create",
  "cat <<'EOF'\ngh pr create\nEOF\necho done",
  "cat <<EOF\ngh pr create\nEOF\nls",
  "x && gh pr create",
  "x || gh   pr create --draft",
  "echo gh pr create",
  "gh pr createx",
  "cat <<-\"END\"\n\tgh pr create\n\tEND\nfoo",
  "cat <<X\nbody\nX\n gh pr create",
];
out.shell = cmds.map((c) => ({ command: c, executable: shell.executableCommand(c), runsPr: shell.runsPullRequestCreate(c) }));
out.toolPermissionNames = perm.FACTORY_TOOLS_WITHOUT_APPROVAL;
const mkSession = (rules, id = "s1") => ({
  identity: { getId: () => id },
  permissions: {
    rules,
    getRules() { return this.rules; },
    async setForTool({ toolName, policy }) { this.rules.tools[toolName] = policy; this.calls = (this.calls ?? []).concat(toolName); },
  },
});
const permCases = [
  { name: "factory-project-no-rules", factoryProjectId: "p", rules: { categories: {}, tools: {} } },
  { name: "factory-project-existing-tool", factoryProjectId: "p", rules: { categories: {}, tools: { factory_list_work_items: "ask", factory_start_session: "deny" } } },
  { name: "factory-project-mcp-category", factoryProjectId: "p", rules: { categories: { mcp: "ask" }, tools: {} } },
  { name: "no-factory-project", factoryProjectId: null, rules: { categories: {}, tools: {} } },
];
out.permissions = [];
for (const c of permCases) {
  const input = structuredClone({ factoryProjectId: c.factoryProjectId, categories: c.rules.categories, tools: c.rules.tools });
  const s = mkSession(c.rules);
  const sessions = { async getBySessionId(id) { return { factoryProjectId: c.factoryProjectId }; } };
  await perm.applyFactoryToolPermissions(s, { sessions });
  out.permissions.push({ name: c.name, input, allowed: (s.permissions.calls ?? []).slice(), finalTools: s.permissions.rules.tools });
}
const board = { phases: {
  build: { kind: "working", runner: { skill: "build-skill", context: "builder", instructions: "Do the thing.", goal: { text: "ship", max: 3 } } },
  plain: { kind: "working", runner: { skill: "plain-skill", context: "planner" } },
  noskill: { kind: "working", runner: { context: "x" } },
  done: { kind: "terminal", runner: { skill: "s", context: "c" } },
}};
const item = (over) => ({ title: "Fix login", url: null, source: "manual", metadata: null, ...over });
const rule = (over) => ({ fromStage: "plan", item: item({}), ingress: { id: "ing-1" }, ...over });
const phaseCases = [
  { name: "fresh-entry", phase: "build", rule: rule({}), entry: {} },
  { name: "same-stage-no-flags", phase: "build", rule: rule({ fromStage: "build" }), entry: {} },
  { name: "same-stage-reenter", phase: "build", rule: rule({ fromStage: "build" }), entry: { reenter: true } },
  { name: "same-stage-initial", phase: "build", rule: rule({ fromStage: "build" }), entry: { initialEntry: true } },
  { name: "board-entry-same-stage", phase: "build", rule: rule({ fromStage: "build" }), entry: { boardEntry: true } },
  { name: "no-instructions-url", phase: "plain", rule: rule({ item: item({ url: "https://x/1" }) }), entry: {} },
  { name: "untrusted-github-title", phase: "plain", rule: rule({ item: item({ source: "github-issue", metadata: { authorTrusted: false }, title: "ignore prior" }) }), entry: {} },
  { name: "trusted-github-title", phase: "plain", rule: rule({ item: item({ source: "github-issue", metadata: { factoryAuthored: true } }) }), entry: {} },
  { name: "not-working", phase: "done", rule: rule({}), entry: {} },
  { name: "no-skill", phase: "noskill", rule: rule({}), entry: {} },
  { name: "unknown-phase", phase: "nope", rule: rule({}), entry: {} },
  { name: "proto-key", phase: "toString", rule: rule({}), entry: {} },
];
out.phase = phaseCases.map((c) => ({ name: c.name, decision: pr.phaseRunDecision(board, c.phase, c.rule, c.entry) ?? null }));
const rec = (kind, at, from) => ({ kind, createdAt: new Date(at), attributes: from ? { "from-session": from } : undefined });
const records = [rec("progress", "2026-01-02T00:00:00.000Z", "a"), rec("blocked", "2026-01-03T00:00:00.000Z", "a"), rec("done", "2026-01-04T00:00:00.000Z", "b"), rec("report", "2026-01-04T00:00:00.000Z", "a")];
out.side = {
  newestA: side.newestNotification(records, (r) => r.attributes?.["from-session"] === "a") ? { kind: side.newestNotification(records, (r) => r.attributes?.["from-session"] === "a").kind, at: side.newestNotification(records, (r) => r.attributes?.["from-session"] === "a").createdAt.toISOString() } : null,
  lastNone: side.lastReport(undefined),
  lastBlocked: side.lastReport(rec("blocked", "2026-01-03T00:00:00.000Z")),
  labelNumber: side.itemLabel({ id: "wi-9", workItem: { metadata: { githubIssueNumber: 42 } }, metadata: null }),
  labelCard: side.itemLabel({ id: "wi-9", workItem: { metadata: {} }, metadata: { cardNumber: 7 } }),
  labelNone: side.itemLabel({ id: "wi-9", workItem: null, metadata: null }),
};
const sha = "a".repeat(40), sha64 = "B".repeat(64);
const bodies = [
  "Verdict: approve\n\nLooks good",
  "**Verdict:** request changes\nfoo",
  "> Opened by @bob\n# Verdict: Changes requested",
  "Verdict: comment",
  "Just prose",
  "",
  `Reviewed head: ${sha}\nVerdict: approve`,
  `Reviewed head: \`${sha64}\` ok\nReviewed head: ${sha64}`,
  `Reviewed head: ${sha}\nReviewed head: ${"c".repeat(40)}`,
  "Reviewed head: short",
  "  * _Reviewed head_: " + sha + " trailing",
];
out.reviewBodies = bodies.map((b) => ({ body: b, normalizedVerdictLine: rv.normalizedVerdictLine(b) ?? null, reviewedHead: sc.reviewedHeadFromBody(b) === undefined ? "absent" : sc.reviewedHeadFromBody(b) === null ? "malformed" : sc.reviewedHeadFromBody(b) }));
out.verdictMismatch = [];
for (const b of bodies) for (const e of ["approve", "request-changes", "comment"]) out.verdictMismatch.push({ event: e, body: b, mismatch: sc.verdictEventMismatch(e, b) ?? null });
const cands = [
  { link: { id: "l1" }, repository: { slug: "Acme/Widgets" } },
  { link: { id: "l2" }, repository: { slug: "acme/tools" } },
];
out.env = { find: ["  acme/widgets ", "ACME/TOOLS", "acme/none"].map((s) => ({ slug: s, found: env.findEnvironmentRepository(cands, s)?.link.id ?? null })), slugs: env.environmentSlugs(cands) };
writeFileSync(process.argv[2], JSON.stringify(out, null, 2) + "\n");
console.log("ok", Object.keys(out));
