// Capture driver: runs the installed `@mastra/factory` ProjectBoardCache
// (`dist/boards/project-boards.js`) through scripted scenarios and prints the fixture
// `tests/fixtures/project_board_cache_capture.json`.
//
// Run (MASTRA_LAB points at a node_modules holding @mastra/factory; cwd must hold none of the
// `factory-skills` folders `resolveLocalFactorySkillsPath` looks for, which the driver checks):
//   MASTRA_LAB=/home/lewis/.cache/scarlett-VelvetIntegrate-lab/node_modules \
//     /home/lewis/.local/share/mise/installs/node/24.14.0/bin/node tests/capture_board_cache.mjs \
//     > tests/fixtures/project_board_cache_capture.json
//
// Every port the cache calls (storage, projects, project skills, review hooks) is a fake that
// records the call and its arguments in a journal, then answers from the scenario's scripted
// responses. Each fake yields one macrotask before answering and may park on a named gate that a
// `release` step opens, so concurrency and generation cases are deterministic. The clock is
// scripted (`advance`). The console and the `warn` option are recorded in the same journal.
// A scenario's recorded `events` are the only expected values; the Rust replay feeds `setup`,
// `ports` and `steps` verbatim to the port and compares the journal exactly.
import { readFileSync } from "node:fs";
import { homedir } from "node:os";
import { join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const LAB = process.env.MASTRA_LAB ?? join(homedir(), ".cache/scarlett-VelvetIntegrate-lab/node_modules");
const DIST = join(LAB, "@mastra/factory/dist");
const load = (path) => import(pathToFileURL(join(DIST, path)).href);

const { ProjectBoardCache } = await load("boards/project-boards.js");
const { boardRegistryOf } = await load("boards/registry.js");
const { boardDefinitionOf } = await load("boards/stored-board.js");
const { compileBoardDefinition } = await load("boards/define-board.js");
const { workBoard } = await load("boards/work.js");
const { reviewBoard } = await load("boards/review.js");
const { workSeedWithTriage } = await load("boards/work-seeds.js");
const { BOARD_MIGRATIONS } = await load("boards/work-migrations.js");
const { resolveLocalFactorySkillsPath } = await load("workspace.js");
if (resolveLocalFactorySkillsPath() !== undefined) {
  throw new Error("run from a directory without a factory-skills folder: local skills would change the problems");
}
const factoryPackage = JSON.parse(readFileSync(join(LAB, "@mastra/factory/package.json"), "utf8"));

// ---------------------------------------------------------------------------------------------
// The code boards scenarios register, and their definitions.
// ---------------------------------------------------------------------------------------------
const appBoard = compileBoardDefinition({
  id: "app",
  name: "App",
  initialPhase: "todo",
  sourceClosed: { completed: "done", canceled: "dropped" },
  phases: {
    todo: { name: "Todo", kind: "resting", nextPhases: ["doing", "done"] },
    doing: { name: "Doing", kind: "working", runner: { skill: "app-skill", context: "work" }, autoStart: true, exitTool: { id: "app_exit", autoApprove: true }, nextPhases: ["done", "todo"] },
    done: { name: "Done", kind: "terminal" },
    dropped: { name: "Dropped", kind: "terminal" },
  },
  tools: { app_tool: { onResult() {} } },
  events: { github: { issueOpened() {} } },
  transitionPolicy() {},
});
const skillBoard = compileBoardDefinition({
  id: "skilly",
  name: "Skilly",
  initialPhase: "a",
  phases: {
    a: { name: "A", kind: "resting" },
    ghost: { name: "Ghost", kind: "working", runner: { skill: "ghost-skill", context: "work" } },
    wrongSeat: { name: "Wrong seat", kind: "working", runner: { skill: "factory-review", context: "work" } },
    builtin: { name: "Builtin", kind: "working", runner: { skill: "factory-plan", context: "work" } },
    code: { name: "Code", kind: "working", runner: { skill: "code-skill", context: "work" } },
    project: { name: "Project", kind: "working", runner: { skill: "proj-skill", context: "work" } },
    done: { name: "Done", kind: "terminal" },
  },
});
const skillfulBoard = compileBoardDefinition({
  id: "skillful",
  name: "Skillful",
  initialPhase: "a",
  phases: {
    a: { name: "A", kind: "resting" },
    triage: { name: "Triage", kind: "working", runner: { skill: "factory-triage", context: "work" } },
    plan: { name: "Plan", kind: "working", runner: { skill: "factory-plan", context: "work" } },
    build: { name: "Build", kind: "working", runner: { skill: "factory-build", context: "work" } },
    rules: { name: "Rules", kind: "working", runner: { skill: "configure-factory-rules", context: "work" } },
    gitlabReview: { name: "GitLab review", kind: "working", runner: { skill: "factory-gitlab-review", context: "work" } },
    gitlabRereview: { name: "GitLab rereview", kind: "working", runner: { skill: "factory-gitlab-rereview", context: "work" } },
    rereview: { name: "Rereview", kind: "working", runner: { skill: "factory-rereview", context: "work" } },
    review: { name: "Review", kind: "working", runner: { skill: "factory-review", context: "work" } },
    selfReview: { name: "Self review", kind: "working", runner: { skill: "factory-self-review", context: "work" } },
    reviewSeat: { name: "Review seat", kind: "working", runner: { skill: "factory-review", context: "review" } },
    selfSeat: { name: "Self seat", kind: "working", runner: { skill: "factory-self-review", context: "review" } },
    nope: { name: "Nope", kind: "working", runner: { skill: "factory-nope", context: "work" } },
    noSkill: { name: "No skill", kind: "working", runner: { context: "work" } },
    done: { name: "Done", kind: "terminal" },
  },
});
const ownWork = compileBoardDefinition({
  id: "work",
  name: "Own work",
  initialPhase: "todo",
  phases: { todo: { name: "Todo", kind: "resting" }, done: { name: "Done", kind: "terminal" } },
});
const LIBRARY = { work: workBoard, review: reviewBoard, app: appBoard, skilly: skillBoard, skillful: skillfulBoard, ownWork };

const codeBehaviourOf = (board) => ({
  tools: Object.keys(board.tools ?? {}),
  events: Object.entries(board.events ?? {}).map(([integration, handlers]) => ({
    integration,
    events: Object.keys(handlers),
  })),
  transitionPolicy: typeof board.transitionPolicy === "function",
  sourceClosed: board.sourceClosed ?? null,
});

const DEFINITIONS = Object.fromEntries(Object.entries(LIBRARY).map(([name, board]) => [name, boardDefinitionOf(board)]));
DEFINITIONS["work-triage"] = workSeedWithTriage();
for (const [name, definition] of Object.entries(DEFINITIONS)) {
  for (const phase of definition.phases) {
    if (phase.autoStartWhen !== undefined || phase.exitTool?.autoApproveWhen !== undefined) {
      throw new Error(`${name}: rule groups are not modelled by the Rust port`);
    }
  }
}

function canonical(value) {
  if (Array.isArray(value)) return `[${value.map(canonical).join(",")}]`;
  if (value !== null && typeof value === "object") {
    return `{${Object.keys(value).filter((k) => value[k] !== undefined).sort().map((k) => `${JSON.stringify(k)}:${canonical(value[k])}`).join(",")}}`;
  }
  return JSON.stringify(value);
}
const REF_BY_CANONICAL = new Map(Object.entries(DEFINITIONS).map(([name, definition]) => [canonical(definition), name]));
/** Replaces any value equal to a library definition with `{ "$ref": name }` (keeps the fixture small). */
function compact(value) {
  if (value === null || typeof value !== "object") return value;
  const ref = REF_BY_CANONICAL.get(canonical(value));
  if (ref !== undefined) return { $ref: ref };
  return Array.isArray(value) ? value.map(compact) : Object.fromEntries(Object.entries(value).map(([k, v]) => [k, compact(v)]));
}

// ---------------------------------------------------------------------------------------------
// Scenario builders.
// ---------------------------------------------------------------------------------------------
const ok = (value, extra = {}) => ({ value, ...extra });
const err = (error, extra = {}) => ({ error, ...extra });
const S1 = { orgId: "o1", factoryProjectId: "p1" };
const S2 = { orgId: "o1", factoryProjectId: "p2" };

const PORT_DEFAULTS = {
  seededBoardKeys: [ok([])],
  seedBoards: [ok(null)],
  adoptSeed: [ok(null)],
  readVersion: [ok("v1")],
  snapshot: [ok({ version: "v1", boards: [] })],
  applyBoardMigrations: [ok([])],
  listAll: [ok([])],
  retiredAutomationSettings: [ok(null)],
  names: [ok([])],
  revision: [ok(0)],
  reviewBoardInUse: [ok(false)],
  releaseReviewCards: [ok(null)],
  occupiedPhases: [ok(null)],
};
const SETUP_DEFAULTS = {
  boards: ["work"],
  codeSkills: [],
  recheckMs: null,
  customWarn: true,
  projects: false,
  retiredAutomationSettings: false,
  projectSkills: false,
  reviewBoardInUse: false,
  releaseReviewCards: false,
  occupiedPhases: false,
};

/** A stored row: the code board's definition as a project stores it, with row metadata. */
function row(boardName, over = {}) {
  const definition = typeof boardName === "string" ? DEFINITIONS[boardName] : boardName;
  return {
    key: definition.key,
    name: definition.name,
    revision: 1,
    createdBy: "factory",
    updatedBy: "factory",
    ...over,
    phases: (over.phases ?? definition.phases).map((phase, position) => ({ position, ...phase })),
  };
}
const snapshot = (boards, version = "v1", extra = {}) => ok({ version, boards }, extra);
const rowWithout = (boardName, ...keys) => row(boardName, { phases: DEFINITIONS[boardName].phases.filter((p) => !keys.includes(p.key)) });

/** describe/load/... as start + flush + settle. */
let autoId = 0;
const run = (call, scope = S1, id = `t${++autoId}`) => [
  { op: "start", id, call, scope },
  { op: "flush" },
  { op: "settle", id },
];
const describeOnce = (scope = S1) => run("describe", scope);

const SCENARIOS = [];
const scenario = (name, spec) => SCENARIOS.push({ name, spec });

// --- first loads and seeding -------------------------------------------------------------------
scenario("first-load-empty-registry-stores-nothing", {
  setup: { boards: [] },
  steps: [...describeOnce()],
});
scenario("first-load-work-seeds-triage-into-empty-project", {
  ports: { seededBoardKeys: [ok([])] },
  steps: [...describeOnce()],
});
scenario("first-load-project-with-stored-work-hands-storage-the-migration-descriptors", {
  ports: {
    seededBoardKeys: [ok(["work"])],
    snapshot: [snapshot([row("work")])],
  },
  steps: [...describeOnce()],
});
scenario("seeded-keys-null-leaves-migrations-unwrapped", {
  ports: { seededBoardKeys: [ok(null)], snapshot: [snapshot([row("work")])] },
  steps: [...describeOnce()],
});
scenario("app-board-for-all-projects-wraps-work-migrations-and-fills-empty", {
  ports: { seededBoardKeys: [ok(["work"])] },
  steps: [{ op: "remember", board: "app" }, { op: "remember", board: "ownWork" }, ...describeOnce()],
});
scenario("app-owned-work-is-not-factory-work", {
  setup: { boards: ["ownWork", "app"] },
  ports: { snapshot: [snapshot([row("ownWork"), row("app")])] },
  steps: [...describeOnce(), { op: "seeds" }, { op: "seedFor", key: "work" }],
});
scenario("seed-failure-warns-once-and-retries-on-next-load", {
  ports: { seedBoards: [err("db down"), err("db down"), ok(null)] },
  steps: [
    ...describeOnce(),
    { op: "advance", ms: 1000 },
    ...describeOnce(),
    { op: "advance", ms: 1000 },
    ...describeOnce(),
  ],
});
scenario("seed-failure-reports-unstored-board-problem", {
  ports: { seedBoards: [err("db down")] },
  steps: [...describeOnce()],
});
scenario("adopt-seed-and-review-release-hooks", {
  setup: { boards: ["work", "review"], releaseReviewCards: true },
  ports: {
    seedBoards: [ok(null, { hooks: [{ name: "before", ops: "tx1", board: "work" }, { name: "before", ops: "tx1", board: "review" }] })],
    adoptSeed: [ok(null, { hooks: [{ name: "when", row: row("review") }, { name: "when", row: row("review", { revision: 2 }) }, { name: "before", ops: "tx2" }] })],
  },
  steps: [...describeOnce()],
});
scenario("adopt-seed-without-release-hook", {
  setup: { boards: ["work", "review"] },
  ports: { adoptSeed: [ok(null, { hooks: [{ name: "before", ops: "tx2" }] })] },
  steps: [...describeOnce()],
});
scenario("release-hook-failure-fails-the-seed", {
  setup: { boards: ["review"], releaseReviewCards: true },
  ports: {
    seedBoards: [ok(null, { hooks: [{ name: "before", ops: "tx1", board: "review" }] })],
    releaseReviewCards: [err("cards locked")],
  },
  steps: [...describeOnce()],
});
scenario("migration-failure-warns-and-leaves-project-unseeded", {
  ports: { applyBoardMigrations: [err("migration locked"), ok([])] },
  steps: [...describeOnce(), { op: "advance", ms: 1000 }, ...describeOnce()],
});

// --- migrations ------------------------------------------------------------------------------
scenario("migrations-report-what-they-filled", {
  ports: {
    seededBoardKeys: [ok(["work"])],
    applyBoardMigrations: [ok([{ boardKey: "work", filled: ["runner", "tools"] }, { boardKey: "other", filled: ["autoStart"] }])],
  },
  steps: [...describeOnce()],
});
scenario("migrations-skip-work-ones-for-app-owned-work", {
  setup: { boards: ["ownWork"] },
  ports: { seededBoardKeys: [ok(["work"])] },
  steps: [...describeOnce()],
});
scenario("migration-context-without-projects", {
  setup: { projects: false, occupiedPhases: true },
  ports: {
    applyBoardMigrations: [ok([], { hooks: [{ name: "context", ops: "tx1", codePhases: ["work", "nope"], warn: ["move cards", "move cards", "other"] }] })],
  },
  steps: [...describeOnce()],
});
scenario("migration-context-retired-settings-and-occupied-phases", {
  setup: { projects: true, retiredAutomationSettings: true, occupiedPhases: true },
  ports: {
    retiredAutomationSettings: [ok({ autoRun: true })],
    occupiedPhases: [ok([["work", ["intake", "planning"]], ["other", ["x"]]])],
    applyBoardMigrations: [ok([], { hooks: [{ name: "context", ops: "tx1", codePhases: ["work", "review"], warn: ["old setting"] }] })],
  },
  steps: [...describeOnce()],
});
scenario("migration-context-occupied-phases-are-sets-in-first-seen-order", {
  setup: { projects: true, retiredAutomationSettings: true, occupiedPhases: true },
  ports: {
    retiredAutomationSettings: [ok({ autoRun: true })],
    occupiedPhases: [ok([["work", ["planning", "intake", "planning"]], ["other", ["x", "x"]], ["work", ["z", "a", "z"]]])],
    applyBoardMigrations: [ok([], { hooks: [{ name: "context", ops: "tx1", codePhases: [], warn: [] }] })],
  },
  steps: [...describeOnce()],
});
scenario("migration-context-without-retired-settings-skips-occupied-phases", {
  setup: { projects: true, retiredAutomationSettings: true, occupiedPhases: true },
  ports: {
    retiredAutomationSettings: [ok(null)],
    applyBoardMigrations: [ok([], { hooks: [{ name: "context", ops: "tx1", codePhases: ["work"], warn: [] }] })],
  },
  steps: [...describeOnce()],
});
scenario("migration-context-projects-without-retired-method", {
  setup: { projects: true, retiredAutomationSettings: false, occupiedPhases: true },
  ports: { applyBoardMigrations: [ok([], { hooks: [{ name: "context", ops: "tx1", codePhases: [], warn: [] }] })] },
  steps: [...describeOnce()],
});
scenario("migration-context-retired-settings-without-occupied-hook", {
  setup: { projects: true, retiredAutomationSettings: true, occupiedPhases: false },
  ports: {
    retiredAutomationSettings: [ok({ autoRun: false })],
    applyBoardMigrations: [ok([], { hooks: [{ name: "context", ops: "tx1", codePhases: [], warn: [] }] })],
  },
  steps: [...describeOnce()],
});
scenario("migration-context-failure-fails-the-seed", {
  setup: { projects: true, retiredAutomationSettings: true },
  ports: {
    retiredAutomationSettings: [err("settings unreadable")],
    applyBoardMigrations: [ok([], { hooks: [{ name: "context", ops: "tx1", codePhases: [], warn: [] }] })],
  },
  steps: [...describeOnce()],
});

// --- compiling a project's boards ------------------------------------------------------------
scenario("compile-stored-work-and-app-boards-in-code-order", {
  setup: { boards: ["work", "app"] },
  ports: { seededBoardKeys: [ok(["work", "app"])], snapshot: [snapshot([row("app"), row("work")])] },
  steps: [...describeOnce()],
});
scenario("compile-reports-row-problems-and-warns-once-per-revision", {
  setup: { boards: ["work", "app"] },
  ports: {
    seededBoardKeys: [ok(["work", "app"])],
    readVersion: [ok("v1"), ok("v2"), ok("v3"), ok("v4")],
    snapshot: [
      snapshot([rowWithout("work", "done", "canceled"), rowWithout("app", "doing")], "v1"),
      snapshot([rowWithout("work", "done", "canceled"), rowWithout("app", "doing")], "v2"),
      snapshot([row("work", { revision: 2, phases: DEFINITIONS.work.phases.filter((p) => p.key !== "done" && p.key !== "canceled") }), rowWithout("app", "doing")], "v3"),
      snapshot([rowWithout("work", "done", "canceled"), rowWithout("app", "doing")], "v4"),
    ],
  },
  steps: [...describeOnce(), { op: "advance", ms: 1000 }, ...describeOnce(), { op: "advance", ms: 1000 }, ...describeOnce(), { op: "advance", ms: 1000 }, ...describeOnce()],
});
scenario("compile-code-board-row-that-cannot-load-keeps-code-details", {
  setup: { boards: ["work", "app"] },
  ports: {
    seededBoardKeys: [ok(["work", "app"])],
    snapshot: [snapshot([row("work", { phases: [] }), row("app")])],
  },
  steps: [...describeOnce()],
});
scenario("compile-stored-only-boards-with-skill-problems", {
  setup: { codeSkills: ["code-skill"], projectSkills: true },
  ports: {
    names: [ok(["proj-skill"])],
    snapshot: [snapshot([row("skilly"), row("work")])],
    seededBoardKeys: [ok(["work"])],
  },
  steps: [...describeOnce()],
});
scenario("compile-stored-board-names-every-bundled-skill-and-seat", {
  ports: { seededBoardKeys: [ok(["work"])], snapshot: [snapshot([row("work"), row("skillful")])] },
  steps: [...describeOnce()],
});
scenario("compile-code-board-row-missing-phases-reports-every-problem", {
  setup: { boards: ["work", "app"] },
  ports: {
    seededBoardKeys: [ok(["work", "app"])],
    snapshot: [snapshot([row("work"), rowWithout("app", "dropped")])],
  },
  steps: [...describeOnce()],
});
scenario("compile-untouched-review-row-of-a-code-review-board-when-not-in-use", {
  setup: { boards: ["work", "review"], reviewBoardInUse: true },
  ports: {
    seededBoardKeys: [ok(["work", "review"])],
    snapshot: [snapshot([row("work"), row("review")])],
    reviewBoardInUse: [ok(false)],
  },
  steps: [...describeOnce()],
});
scenario("compile-code-board-with-skill-problems-merges-them", {
  setup: { boards: ["work", "skilly"], codeSkills: ["code-skill"], projectSkills: true },
  ports: {
    seededBoardKeys: [ok(["work", "skilly"])],
    names: [ok([])],
    snapshot: [snapshot([row("work"), row("skilly", { phases: DEFINITIONS.skilly.phases.filter((p) => p.key !== "builtin") })])],
  },
  steps: [...describeOnce()],
});
scenario("local-skills-apply-to-code-fallback-and-project-compilation", {
  setup: { boards: ["work", "app", "skilly"], localSkills: true },
  ports: {
    seededBoardKeys: [ok(["work", "app", "skilly"])],
    snapshot: [snapshot([row("work"), row("app", { phases: [] }), row("skilly")])],
  },
  steps: run("describe", S1, "local-skills"),
});
scenario("compile-stored-only-row-that-cannot-load", {
  ports: {
    seededBoardKeys: [ok(["work"])],
    snapshot: [snapshot([row("work"), { key: "broken", name: "Broken", revision: 1, createdBy: "u", updatedBy: "u", phases: [] }, row("skilly")])],
  },
  steps: [...describeOnce()],
});
scenario("compile-duplicate-stored-rows-fail-the-load", {
  ports: { snapshot: [snapshot([row("skilly"), row("skilly")])], seededBoardKeys: [ok(["work"])] },
  steps: [...describeOnce()],
});
scenario("compile-review-seed-row-is-not-an-own-board", {
  setup: { boards: ["work", "review"], reviewBoardInUse: true },
  ports: {
    seededBoardKeys: [ok(["work", "review"])],
    snapshot: [snapshot([row("work"), row("review")])],
    reviewBoardInUse: [ok(true)],
  },
  steps: [...describeOnce()],
});
scenario("compile-edited-review-row-is-the-projects-own-board", {
  setup: { boards: ["work", "review"], reviewBoardInUse: true },
  ports: {
    seededBoardKeys: [ok(["work", "review"])],
    snapshot: [snapshot([row("work"), row("review", { revision: 2, updatedBy: "u1" })])],
    reviewBoardInUse: [ok(true)],
  },
  steps: [...describeOnce()],
});
for (const [name, over] of [
  ["revised", { revision: 2 }],
  ["created-by-a-person", { createdBy: "u1" }],
  ["edited-by-a-person", { updatedBy: "u1" }],
  ["renamed", { name: "Reviews" }],
]) {
  scenario(`compile-review-row-${name}-alone-is-the-projects-own-board`, {
    setup: { reviewBoardInUse: true },
    ports: {
      seededBoardKeys: [ok(["work"])],
      snapshot: [snapshot([row("work"), row("review", over)])],
      reviewBoardInUse: [ok(true)],
    },
    steps: [...describeOnce()],
  });
}
scenario("compile-review-seed-shape-needs-the-seed-phases", {
  setup: { boards: ["work", "review"] },
  ports: {
    seededBoardKeys: [ok(["work", "review"])],
    snapshot: [snapshot([row("work"), row("review", { phases: DEFINITIONS.review.phases.map((p) => (p.key === "done" ? { ...p, name: "Finished" } : p)) })])],
  },
  steps: [...describeOnce()],
});
scenario("compile-stored-review-row-without-code-board", {
  setup: { reviewBoardInUse: true },
  ports: {
    seededBoardKeys: [ok(["work"])],
    snapshot: [snapshot([row("work"), row("review", { revision: 3, updatedBy: "u1" })])],
    reviewBoardInUse: [ok(true)],
  },
  steps: [...describeOnce()],
});
scenario("compile-retired-review-board-served-from-code-when-in-use", {
  setup: { reviewBoardInUse: true },
  ports: {
    seededBoardKeys: [ok(["work"])],
    snapshot: [snapshot([row("work"), row("review")])],
    reviewBoardInUse: [ok(true)],
  },
  steps: [...describeOnce()],
});
scenario("compile-untouched-review-seed-row-is-hidden-when-not-in-use", {
  setup: { reviewBoardInUse: true },
  ports: {
    seededBoardKeys: [ok(["work"])],
    snapshot: [snapshot([row("work"), row("review")])],
    reviewBoardInUse: [ok(false)],
  },
  steps: [...describeOnce()],
});

// --- skills ----------------------------------------------------------------------------------
scenario("project-skills-unreadable-flags-skills-and-is-not-cached", {
  setup: { boards: ["work", "skilly"], projectSkills: true },
  ports: {
    seededBoardKeys: [ok(["work", "skilly"])],
    snapshot: [snapshot([row("work"), row("skilly")])],
    names: [err("skills table gone")],
    revision: [ok(4)],
  },
  steps: [...describeOnce(), { op: "advance", ms: 1000 }, ...describeOnce()],
});
scenario("skills-revision-change-recompiles-and-same-revision-reuses", {
  setup: { projectSkills: true },
  ports: {
    seededBoardKeys: [ok(["work"])],
    snapshot: [snapshot([row("work"), row("skilly")])],
    revision: [ok(1), ok(1), ok(2)],
    names: [ok([]), ok(["ghost-skill"])],
  },
  steps: [...describeOnce(), { op: "advance", ms: 1000 }, ...describeOnce(), { op: "advance", ms: 1000 }, ...describeOnce()],
});
scenario("skills-revision-error-forces-a-reread-every-load", {
  setup: { projectSkills: true },
  ports: { revision: [err("revision unreadable")], names: [ok(["x"])] },
  steps: [...describeOnce(), { op: "advance", ms: 1000 }, ...describeOnce()],
});
scenario("project-skill-names-read-or-empty", {
  setup: { projectSkills: true },
  ports: { names: [ok(["a", "b"]), err("no table")] },
  steps: [...run("projectSkillNames"), ...run("projectSkillNames")],
});
scenario("project-skill-names-without-source-are-empty", {
  steps: [...run("projectSkillNames"), { op: "codeSkills" }],
  setup: { codeSkills: ["s1", "s2"] },
});

scenario("project-skill-names-are-a-set", {
  setup: { projectSkills: true },
  ports: { names: [ok(["b", "a", "b", "a"])] },
  steps: [...run("projectSkillNames")],
});
scenario("remember-twice-keeps-the-later-board", {
  steps: [
    { op: "remember", board: "app" },
    { op: "remember", board: "app", name: "Renamed app" },
    { op: "seedFor", key: "app" },
    { op: "seeds" },
  ],
});
scenario("duplicate-stored-rows-of-a-code-board-the-later-wins", {
  setup: { boards: ["work", "app"] },
  ports: {
    seededBoardKeys: [ok(["work", "app"])],
    snapshot: [snapshot([row("app", { name: "First app" }), row("work"), row("app", { revision: 2, name: "Second app" })])],
  },
  steps: [...describeOnce()],
});
scenario("a-finished-load-leaves-the-load-that-replaced-it-running", {
  ports: {
    readVersion: [ok("v1")],
    snapshot: [snapshot([], "v1", { gate: "g1" }), snapshot([row("app")], "v2", { gate: "g2" })],
  },
  steps: [
    { op: "start", id: "a", call: "describe", scope: S1 },
    { op: "flush" },
    { op: "invalidate", scope: S1 },
    { op: "start", id: "b", call: "describe", scope: S1 },
    { op: "flush" },
    { op: "release", gate: "g1" },
    { op: "flush" },
    { op: "settle", id: "a" },
    { op: "start", id: "c", call: "describe", scope: S1 },
    { op: "flush" },
    { op: "pending" },
    { op: "release", gate: "g2" },
    { op: "flush" },
    { op: "settle", id: "b" },
    { op: "settle", id: "c" },
  ],
});
scenario("migration-warnings-are-per-project", {
  setup: { projects: false, occupiedPhases: true },
  ports: {
    applyBoardMigrations: [
      ok([], { hooks: [{ name: "context", ops: "tx1", codePhases: [], warn: ["move cards"] }] }),
      ok([], { hooks: [{ name: "context", ops: "tx2", codePhases: [], warn: ["move cards"] }] }),
    ],
  },
  steps: [...describeOnce(S1), ...describeOnce(S2)],
});

scenario("load-and-describe-waiters-on-one-load-complete-in-promise-order", {
  ports: { readVersion: [ok("v1", { gate: "g" })] },
  steps: [
    { op: "start", id: "a", call: "load", scope: S1 },
    { op: "start", id: "b", call: "describe", scope: S1 },
    { op: "start", id: "c", call: "load", scope: S1 },
    { op: "start", id: "d", call: "describe", scope: S1 },
    { op: "flush" },
    { op: "release", gate: "g" },
    { op: "flush" },
    { op: "settle", id: "a" },
    { op: "settle", id: "b" },
    { op: "settle", id: "c" },
    { op: "settle", id: "d" },
  ],
});
scenario("load-of-a-fresh-entry-and-describe-of-it", {
  steps: [
    ...describeOnce(),
    { op: "start", id: "a", call: "load", scope: S1 },
    { op: "start", id: "b", call: "describe", scope: S1 },
    { op: "flush" },
    { op: "settle", id: "a" },
    { op: "settle", id: "b" },
  ],
});

// --- cache timing and reuse ------------------------------------------------------------------
scenario("cache-serves-within-recheck-and-reuses-unchanged-version", {
  steps: [
    ...describeOnce(),
    { op: "advance", ms: 999 },
    ...describeOnce(),
    { op: "advance", ms: 1 },
    ...describeOnce(),
    ...describeOnce(),
  ],
});
scenario("cache-recompiles-when-the-version-changes", {
  ports: {
    seededBoardKeys: [ok(["work"])],
    readVersion: [ok("v1"), ok("v2")],
    snapshot: [snapshot([row("work")], "v1"), snapshot([row("app")], "v2")],
  },
  steps: [...describeOnce(), { op: "advance", ms: 1000 }, ...describeOnce()],
});
scenario("cache-recompiles-when-review-use-changes", {
  setup: { reviewBoardInUse: true },
  ports: {
    seededBoardKeys: [ok(["work"])],
    snapshot: [snapshot([row("work")])],
    reviewBoardInUse: [ok(false), ok(false), ok(true)],
  },
  steps: [...describeOnce(), { op: "advance", ms: 1000 }, ...describeOnce(), { op: "advance", ms: 1000 }, ...describeOnce()],
});
scenario("custom-recheck-interval", {
  setup: { recheckMs: 5000 },
  steps: [...describeOnce(), { op: "advance", ms: 4999 }, ...describeOnce(), { op: "advance", ms: 1 }, ...describeOnce()],
});
scenario("zero-recheck-interval-checks-every-load", {
  setup: { recheckMs: 0 },
  steps: [...describeOnce(), ...describeOnce()],
});
scenario("snapshot-retries-until-the-version-settles", {
  ports: {
    readVersion: [ok("v1"), ok("v2"), ok("v2"), ok("v2")],
    snapshot: [snapshot([], "v1"), snapshot([row("app")], "v2")],
    seededBoardKeys: [ok(["work"])],
  },
  steps: [...describeOnce()],
});
scenario("snapshot-gives-up-after-three-attempts", {
  ports: {
    readVersion: [ok("v1"), ok("v2"), ok("v3"), ok("v4"), ok("v5"), ok("v6")],
    snapshot: [snapshot([], "s1"), snapshot([], "s2"), snapshot([], "s3"), snapshot([row("app")], "s4")],
    seededBoardKeys: [ok(["work"])],
  },
  steps: [...describeOnce()],
});
scenario("read-version-failure-rejects-and-clears-the-load", {
  ports: { readVersion: [err("version unreadable"), ok("v1")] },
  steps: [...describeOnce(), ...describeOnce()],
});
scenario("review-in-use-failure-rejects", {
  setup: { reviewBoardInUse: true },
  ports: { reviewBoardInUse: [err("cards unreadable")] },
  steps: [...describeOnce()],
});
scenario("snapshot-failure-rejects", {
  ports: { snapshot: [err("snapshot failed")] },
  steps: [...describeOnce()],
});
scenario("load-returns-the-registry", {
  ports: { seededBoardKeys: [ok(["work"])], snapshot: [snapshot([row("work")])] },
  steps: [...run("load"), ...run("load")],
});

// --- concurrency and generations ------------------------------------------------------------
scenario("concurrent-describes-share-one-refresh", {
  ports: { readVersion: [ok("v1", { gate: "g" })] },
  steps: [
    { op: "start", id: "a", call: "describe", scope: S1 },
    { op: "start", id: "b", call: "describe", scope: S1 },
    { op: "flush" },
    { op: "pending" },
    { op: "release", gate: "g" },
    { op: "flush" },
    { op: "settle", id: "a" },
    { op: "settle", id: "b" },
    ...describeOnce(),
  ],
});
scenario("concurrent-describes-share-a-failure-then-retry", {
  ports: { snapshot: [err("snapshot failed", { gate: "g" }), snapshot([])] },
  steps: [
    { op: "start", id: "a", call: "describe", scope: S1 },
    { op: "start", id: "b", call: "describe", scope: S1 },
    { op: "release", gate: "g" },
    { op: "flush" },
    { op: "settle", id: "a" },
    { op: "settle", id: "b" },
    ...describeOnce(),
  ],
});
scenario("describes-of-different-projects-refresh-separately", {
  steps: [
    { op: "start", id: "a", call: "describe", scope: S1 },
    { op: "start", id: "b", call: "describe", scope: S2 },
    { op: "flush" },
    { op: "settle", id: "a" },
    { op: "settle", id: "b" },
  ],
});
scenario("invalidate-during-a-load-keeps-it-from-repopulating", {
  ports: {
    readVersion: [ok("v1")],
    snapshot: [snapshot([], "v1", { gate: "g1" }), snapshot([row("app")], "v2")],
  },
  steps: [
    { op: "start", id: "a", call: "describe", scope: S1 },
    { op: "flush" },
    { op: "invalidate", scope: S1 },
    { op: "start", id: "b", call: "describe", scope: S1 },
    { op: "flush" },
    { op: "pending" },
    { op: "release", gate: "g1" },
    { op: "flush" },
    { op: "settle", id: "a" },
    { op: "settle", id: "b" },
    ...describeOnce(),
  ],
});
scenario("invalidate-during-a-load-then-nothing-else-loads", {
  ports: { snapshot: [snapshot([row("app")], "v1", { gate: "g1" })] },
  steps: [
    { op: "start", id: "a", call: "describe", scope: S1 },
    { op: "flush" },
    { op: "invalidate", scope: S1 },
    { op: "release", gate: "g1" },
    { op: "flush" },
    { op: "settle", id: "a" },
    ...describeOnce(),
  ],
});
scenario("reuse-of-an-entry-is-generation-gated", {
  ports: {
    seededBoardKeys: [ok(["work"])],
    readVersion: [ok("v1"), ok("v1"), ok("v1", { gate: "g" })],
  },
  steps: [
    ...describeOnce(),
    { op: "advance", ms: 1000 },
    { op: "start", id: "a", call: "describe", scope: S1 },
    { op: "flush" },
    { op: "invalidate", scope: S1 },
    { op: "release", gate: "g" },
    { op: "flush" },
    { op: "settle", id: "a" },
    ...describeOnce(),
  ],
});
scenario("invalidate-makes-the-next-load-recheck", {
  steps: [...describeOnce(), { op: "invalidate", scope: S1 }, ...describeOnce(), { op: "invalidate", scope: S2 }, ...describeOnce()],
});
scenario("invalidate-before-any-load-is-harmless", {
  steps: [{ op: "invalidate", scope: S1 }, ...describeOnce(), ...describeOnce()],
});

// --- seeding a new project ------------------------------------------------------------------
scenario("seed-new-project-stores-todays-boards-then-describes", {
  steps: [...run("seedNewProject")],
});
scenario("seed-new-project-with-app-boards", {
  setup: { boards: ["work", "app"] },
  steps: [{ op: "remember", board: "app" }, ...run("seedNewProject")],
});
scenario("seed-new-project-with-nothing-to-store", {
  setup: { boards: [] },
  steps: [...run("seedNewProject")],
});
scenario("seed-new-project-failure-rejects", {
  ports: { seedBoards: [err("insert failed")] },
  steps: [...run("seedNewProject"), ...describeOnce()],
});
scenario("seed-new-project-for-app-owned-work", {
  setup: { boards: ["ownWork"] },
  steps: [...run("seedNewProject")],
});

// --- preload -------------------------------------------------------------------------------
const PROJECTS = (count) => Array.from({ length: count }, (_, index) => ({ orgId: "o1", id: `p${index + 1}` }));
scenario("preload-without-projects-source-does-nothing", {
  steps: [...run("preload", null)],
});
scenario("preload-loads-every-project-eight-at-a-time", {
  setup: { projects: true },
  ports: { listAll: [ok(PROJECTS(11))], seededBoardKeys: [ok(["work"])] },
  steps: [...run("preload", null)],
});
scenario("preload-of-a-project-that-is-already-fresh", {
  setup: { projects: true },
  ports: { listAll: [ok(PROJECTS(2))], seededBoardKeys: [ok(["work"])] },
  steps: [...describeOnce(), ...run("preload", null)],
});
scenario("preload-warns-for-failed-projects-and-continues", {
  setup: { projects: true },
  ports: {
    listAll: [ok(PROJECTS(3))],
    readVersion: [ok("v1"), err("version unreadable"), ok("v1")],
  },
  steps: [...run("preload", null)],
});
scenario("preload-list-failure-rejects", {
  setup: { projects: true },
  ports: { listAll: [err("projects unreadable")] },
  steps: [...run("preload", null)],
});
scenario("preload-with-no-projects", {
  setup: { projects: true },
  ports: { listAll: [ok([])] },
  steps: [...run("preload", null)],
});
scenario("preload-gated-projects-interleave", {
  setup: { projects: true },
  ports: { listAll: [ok(PROJECTS(10))], snapshot: [snapshot([])], readVersion: [ok("v1", { gate: "g" })] },
  steps: [{ op: "start", id: "p", call: "preload" }, { op: "flush" }, { op: "pending" }, { op: "release", gate: "g" }, { op: "flush" }, { op: "settle", id: "p" }],
});

// --- sync reads ----------------------------------------------------------------------------
scenario("for-project-without-ids-serves-code-boards", {
  steps: [{ op: "forProject", scope: { orgId: "", factoryProjectId: "p1" } }, { op: "forProject", scope: { orgId: "o1", factoryProjectId: "" } }, { op: "pending" }],
});
scenario("for-project-cold-starts-a-load-and-debug-warns-once", {
  steps: [{ op: "forProject", scope: S1 }, { op: "forProject", scope: S1 }, { op: "flush" }, { op: "forProject", scope: S1 }],
});
scenario("for-project-cold-load-failure-is-swallowed", {
  ports: { readVersion: [err("version unreadable")] },
  steps: [{ op: "forProject", scope: S1 }, { op: "flush" }, { op: "forProject", scope: S1 }, { op: "flush" }],
});
scenario("for-project-warm-serves-the-loaded-registry", {
  ports: { seededBoardKeys: [ok(["work"])], snapshot: [snapshot([row("work"), row("skilly")])] },
  steps: [...describeOnce(), { op: "forProject", scope: S1 }, { op: "invalidate", scope: S1 }, { op: "forProject", scope: S1 }],
});
scenario("seeds-and-seed-for", {
  setup: { boards: ["work", "app", "review"] },
  steps: [
    { op: "seeds" },
    { op: "seedFor", key: "work" },
    { op: "seedFor", key: "work", row: { createdBy: "factory:new-project" } },
    { op: "seedFor", key: "work", row: { createdBy: "factory" } },
    { op: "seedFor", key: "app", row: { createdBy: "factory" } },
    { op: "seedFor", key: "missing" },
    { op: "remember", board: "ownWork" },
    { op: "seedFor", key: "work" },
    { op: "seeds" },
  ],
});
scenario("default-warn-goes-to-the-console", {
  setup: { customWarn: false },
  ports: { seedBoards: [err("db down")] },
  steps: [...describeOnce()],
});

// --- the order of overlapping preload and project loads ------------------------------------------------
// Scenarios whose journals depend on which promise continuation runs first: gates shared by many
// projects, failures among workers, and loads a project's own reads or `describe` started first.
const projectScope = (index) => ({ orgId: "o1", factoryProjectId: `p${index}` });
scenario("order-three-gated-first-fails", {
  setup: { projects: true },
  ports: { listAll: [ok(PROJECTS(3))], seededBoardKeys: [ok(["work"])], readVersion: [err("e1", { gate: "g" }), ok("v1", { gate: "g" })] },
  steps: [{ op: "start", id: "p", call: "preload" }, { op: "flush" }, { op: "release", gate: "g" }, { op: "flush" }, { op: "settle", id: "p" }],
});
scenario("order-three-gated-last-fails", {
  setup: { projects: true },
  ports: { listAll: [ok(PROJECTS(3))], seededBoardKeys: [ok(["work"])], readVersion: [ok("v1", { gate: "g" }), ok("v1", { gate: "g" }), err("e3", { gate: "g" })] },
  steps: [{ op: "start", id: "p", call: "preload" }, { op: "flush" }, { op: "release", gate: "g" }, { op: "flush" }, { op: "settle", id: "p" }],
});
scenario("order-three-gated-ok", {
  setup: { projects: true },
  ports: { listAll: [ok(PROJECTS(3))], seededBoardKeys: [ok(["work"])], readVersion: [ok("v1", { gate: "g" })] },
  steps: [{ op: "start", id: "p", call: "preload" }, { op: "flush" }, { op: "release", gate: "g" }, { op: "flush" }, { op: "settle", id: "p" }],
});
scenario("order-cold-p2-then-preload-3", {
  setup: { projects: true },
  ports: { listAll: [ok(PROJECTS(3))], seededBoardKeys: [ok(["work"])], readVersion: [ok("v1", { gate: "g" })] },
  steps: [{ op: "forProject", scope: projectScope(2) }, { op: "start", id: "p", call: "preload" }, { op: "flush" }, { op: "release", gate: "g" }, { op: "flush" }, { op: "settle", id: "p" }],
});
scenario("order-describe-p2-then-preload-3", {
  setup: { projects: true },
  ports: { listAll: [ok(PROJECTS(3))], seededBoardKeys: [ok(["work"])], readVersion: [ok("v1", { gate: "g" })] },
  steps: [{ op: "start", id: "d", call: "describe", scope: projectScope(2) }, { op: "start", id: "p", call: "preload" }, { op: "flush" }, { op: "release", gate: "g" }, { op: "flush" }, { op: "settle", id: "p" }, { op: "settle", id: "d" }],
});
scenario("order-load-then-describe-p3-then-preload-3", {
  setup: { projects: true },
  ports: { listAll: [ok(PROJECTS(3))], seededBoardKeys: [ok(["work"])], readVersion: [ok("v1", { gate: "g" })] },
  steps: [{ op: "start", id: "d", call: "load", scope: projectScope(3) }, { op: "start", id: "p", call: "preload" }, { op: "flush" }, { op: "release", gate: "g" }, { op: "flush" }, { op: "settle", id: "p" }, { op: "settle", id: "d" }],
});
scenario("order-preload-fail-third-among-eleven", {
  setup: { projects: true },
  ports: { listAll: [ok(PROJECTS(11))], seededBoardKeys: [ok(["work"])], readVersion: [ok("v1"), ok("v1"), err("boom"), ok("v1")] },
  steps: [...run("preload", null)],
});
scenario("order-preload-fail-first-and-sixth-gated", {
  setup: { projects: true },
  ports: { listAll: [ok(PROJECTS(12))], seededBoardKeys: [ok(["work"])], readVersion: [err("e1", { gate: "g" }), ok("v1", { gate: "g" }), ok("v1", { gate: "g" }), ok("v1", { gate: "g" }), ok("v1", { gate: "g" }), err("e6", { gate: "g" }), ok("v1", { gate: "g" })] },
  steps: [{ op: "start", id: "p", call: "preload" }, { op: "flush" }, { op: "pending" }, { op: "release", gate: "g" }, { op: "flush" }, { op: "settle", id: "p" }],
});
scenario("order-preload-first-three-already-fresh", {
  setup: { projects: true },
  ports: { listAll: [ok(PROJECTS(12))], seededBoardKeys: [ok(["work"])] },
  steps: [...run("describe", projectScope(1)), ...run("describe", projectScope(2)), ...run("describe", projectScope(3)), ...run("preload", null)],
});
scenario("order-preload-while-first-projects-in-flight", {
  setup: { projects: true },
  ports: { listAll: [ok(PROJECTS(11))], seededBoardKeys: [ok(["work"])], readVersion: [ok("v1", { gate: "g" })] },
  steps: [
    { op: "start", id: "d1", call: "describe", scope: projectScope(1) },
    { op: "start", id: "d2", call: "load", scope: projectScope(2) },
    { op: "flush" },
    { op: "start", id: "p", call: "preload" },
    { op: "flush" },
    { op: "pending" },
    { op: "release", gate: "g" },
    { op: "flush" },
    { op: "settle", id: "d1" }, { op: "settle", id: "d2" }, { op: "settle", id: "p" },
  ],
});
scenario("order-preload-duplicate-project-ids", {
  setup: { projects: true },
  ports: { listAll: [ok([...PROJECTS(4), ...PROJECTS(4), ...PROJECTS(4)])], seededBoardKeys: [ok(["work"])], readVersion: [ok("v1", { gate: "g" })] },
  steps: [{ op: "start", id: "p", call: "preload" }, { op: "flush" }, { op: "pending" }, { op: "release", gate: "g" }, { op: "flush" }, { op: "settle", id: "p" }],
});
scenario("order-preload-seed-failures-lengthen-some-chains", {
  setup: { projects: true },
  ports: { listAll: [ok(PROJECTS(11))], seededBoardKeys: [ok([]), ok([]), ok(["work"]), ok([])], seedBoards: [ok(null), err("s2"), ok(null), err("s4"), ok(null)] },
  steps: [...run("preload", null)],
});
scenario("order-preload-twice-second-after-expiry-skips-seeding", {
  setup: { projects: true },
  ports: { listAll: [ok(PROJECTS(10))], seededBoardKeys: [ok(["work"])] },
  steps: [...run("preload", null), { op: "advance", ms: 5000 }, ...run("preload", null)],
});
scenario("order-two-concurrent-preloads", {
  setup: { projects: true },
  ports: { listAll: [ok(PROJECTS(10))], seededBoardKeys: [ok(["work"])], readVersion: [ok("v1", { gate: "g" })] },
  steps: [{ op: "start", id: "a", call: "preload" }, { op: "start", id: "b", call: "preload" }, { op: "flush" }, { op: "release", gate: "g" }, { op: "flush" }, { op: "settle", id: "a" }, { op: "settle", id: "b" }],
});
scenario("order-preload-with-invalidate-mid-flight", {
  setup: { projects: true },
  ports: { listAll: [ok(PROJECTS(10))], seededBoardKeys: [ok(["work"])], readVersion: [ok("v1", { gate: "g" })] },
  steps: [
    { op: "start", id: "p", call: "preload" }, { op: "flush" },
    { op: "invalidate", scope: projectScope(2) }, { op: "start", id: "d", call: "describe", scope: projectScope(2) }, { op: "flush" },
    { op: "release", gate: "g" }, { op: "flush" }, { op: "settle", id: "p" }, { op: "settle", id: "d" },
  ],
});
scenario("order-preload-review-in-use-failure-some", {
  setup: { projects: true, reviewBoardInUse: true },
  ports: { listAll: [ok(PROJECTS(11))], seededBoardKeys: [ok(["work"])], reviewBoardInUse: [ok(false), err("r2"), ok(true), err("r4"), ok(false)] },
  steps: [...run("preload", null)],
});
scenario("order-preload-project-skills-revision-error-and-names-error", {
  setup: { projects: true, projectSkills: true },
  ports: { listAll: [ok(PROJECTS(10))], seededBoardKeys: [ok(["work"])], revision: [ok(3), err("rev"), ok(3)], names: [ok(["a"]), err("n2"), ok([])] },
  steps: [...run("preload", null)],
});
scenario("order-for-project-cold-many-then-preload", {
  setup: { projects: true },
  ports: { listAll: [ok(PROJECTS(10))], seededBoardKeys: [ok(["work"])], readVersion: [ok("v1", { gate: "g" })] },
  steps: [
    { op: "forProject", scope: projectScope(1) }, { op: "forProject", scope: projectScope(5) },
    { op: "start", id: "p", call: "preload" }, { op: "flush" }, { op: "pending" },
    { op: "release", gate: "g" }, { op: "flush" }, { op: "settle", id: "p" },
    { op: "forProject", scope: projectScope(1) }, { op: "forProject", scope: projectScope(9) },
  ],
});
scenario("order-preload-migration-failure-and-hooks", {
  setup: { projects: true, retiredAutomationSettings: true, occupiedPhases: true },
  ports: {
    listAll: [ok(PROJECTS(10))],
    seededBoardKeys: [ok(["work"])],
    retiredAutomationSettings: [ok({ a: 1 }), err("ras"), ok(null)],
    occupiedPhases: [ok([["work", ["intake"]]]), ok(null)],
    applyBoardMigrations: [ok([], { hooks: [{ name: "context", ops: "tx", codePhases: ["work"], warn: ["w"] }] }), err("mig"), ok([{ boardKey: "work", filled: ["runner"] }])],
  },
  steps: [...run("preload", null)],
});
scenario("order-load-fails-then-describe-retries-and-load-joins", {
  ports: { readVersion: [err("v1 down", { gate: "g" }), ok("v1")] },
  steps: [
    { op: "start", id: "a", call: "load", scope: S1 }, { op: "start", id: "b", call: "describe", scope: S1 }, { op: "flush" },
    { op: "release", gate: "g" }, { op: "flush" }, { op: "settle", id: "a" }, { op: "settle", id: "b" },
    { op: "start", id: "c", call: "load", scope: S1 }, { op: "start", id: "d", call: "describe", scope: S1 }, { op: "flush" }, { op: "settle", id: "c" }, { op: "settle", id: "d" },
  ],
});
scenario("order-preload-with-recheck-zero", {
  setup: { projects: true, recheckMs: 0 },
  ports: { listAll: [ok(PROJECTS(10))], seededBoardKeys: [ok(["work"])] },
  steps: [...run("preload", null), ...run("preload", null)],
});


const gatedPreload = (extraSetup, ports, count = 4, releases = ["g"]) => ({
  setup: { projects: true, ...extraSetup },
  ports: { listAll: [ok(PROJECTS(count))], seededBoardKeys: [ok(["work"])], ...ports },
  steps: [
    { op: "start", id: "p", call: "preload" }, { op: "flush" }, { op: "pending" },
    ...releases.flatMap((gate) => [{ op: "release", gate }, { op: "flush" }]),
    { op: "settle", id: "p" },
  ],
});
scenario("order-gated-seed-reads-first-project-fails", gatedPreload({}, {
  seededBoardKeys: [err("seed read down", { gate: "g" }), ok(["work"], { gate: "g" }), ok(["work"], { gate: "g" })],
}, 3));
scenario("order-gated-review-hook-second-project-fails", gatedPreload({ reviewBoardInUse: true }, {
  reviewBoardInUse: [ok(false, { gate: "g" }), err("hook down", { gate: "g" }), ok(true, { gate: "g" }), ok(false, { gate: "g" })],
}));
scenario("order-gated-skills-revision-and-names-fail", gatedPreload({ projectSkills: true }, {
  revision: [ok(1, { gate: "g" }), err("rev down", { gate: "g" }), ok(2, { gate: "g" })],
  names: [ok(["a"], { gate: "h" }), err("names down", { gate: "h" }), ok([], { gate: "h" })],
}, 3, ["g", "h"]));
scenario("order-gated-snapshot-last-project-fails", gatedPreload({}, {
  snapshot: [snapshot([row("work")], "v1", { gate: "g" }), snapshot([row("work")], "v1", { gate: "g" }), err("snapshot down", { gate: "g" })],
}, 3));
scenario("order-gated-two-stage-version-then-snapshot-failures", gatedPreload({}, {
  readVersion: [ok("v1", { gate: "g" }), err("v2 down", { gate: "g" }), ok("v1", { gate: "g" }), ok("v1", { gate: "g" })],
  snapshot: [snapshot([row("work")], "v1", { gate: "h" }), err("s down", { gate: "h" })],
}, 4, ["g", "h"]));
scenario("order-gated-seeding-failure-and-version-failure", gatedPreload({}, {
  seededBoardKeys: [ok([]), ok([]), ok(["work"])],
  seedBoards: [err("seed down", { gate: "g" }), ok(null, { gate: "g" })],
  readVersion: [ok("v1", { gate: "h" }), err("rv down", { gate: "h" })],
}, 3, ["g", "h"]));
scenario("order-gated-migrations-fail-for-one-project", gatedPreload({ retiredAutomationSettings: true }, {
  seededBoardKeys: [ok([]), ok([])],
  applyBoardMigrations: [ok([], { gate: "g" }), err("mig down", { gate: "g" })],
}, 2));
scenario("order-twelve-projects-gates-open-in-two-waves", gatedPreload({}, {
  readVersion: [ok("v1", { gate: "g" }), ok("v1", { gate: "g" }), err("e3", { gate: "g" }), ok("v1", { gate: "g" }), ok("v1", { gate: "g" }), ok("v1", { gate: "g" }), ok("v1", { gate: "g" }), ok("v1", { gate: "g" }), ok("v1", { gate: "h" }), err("e10", { gate: "h" }), ok("v1", { gate: "h" }), ok("v1", { gate: "h" })],
}, 12, ["g", "h"]));
scenario("order-failing-load-joined-by-describe-load-and-preload", {
  setup: { projects: true },
  ports: { listAll: [ok(PROJECTS(3))], seededBoardKeys: [ok(["work"])], readVersion: [err("down", { gate: "g" }), ok("v1", { gate: "g" })] },
  steps: [
    { op: "start", id: "l", call: "load", scope: projectScope(1) },
    { op: "start", id: "d", call: "describe", scope: projectScope(1) },
    { op: "start", id: "p", call: "preload" }, { op: "flush" },
    { op: "release", gate: "g" }, { op: "flush" },
    { op: "settle", id: "l" }, { op: "settle", id: "d" }, { op: "settle", id: "p" },
  ],
});
scenario("order-cold-reads-of-two-projects-one-failing-then-preload", {
  setup: { projects: true },
  ports: { listAll: [ok(PROJECTS(4))], seededBoardKeys: [ok(["work"])], readVersion: [err("down", { gate: "g" }), ok("v1", { gate: "g" })] },
  steps: [
    { op: "forProject", scope: projectScope(3) }, { op: "forProject", scope: projectScope(1) },
    { op: "start", id: "p", call: "preload" }, { op: "flush" },
    { op: "release", gate: "g" }, { op: "flush" }, { op: "settle", id: "p" },
    { op: "forProject", scope: projectScope(3) }, { op: "forProject", scope: projectScope(1) },
  ],
});

// Found by a randomized search over gated preloads (thousands of random scenarios captured from
// the original and replayed): the ones whose order the port first got wrong. Kept as written by the search.
scenario("order-public-describes-resume-in-the-order-their-loads-finish", { setup: {"projects":true,"reviewBoardInUse":false,"projectSkills":true,"retiredAutomationSettings":false}, ports: { listAll: [ok([{ orgId: "o1", id: "p1" }, { orgId: "o1", id: "p2" }, { orgId: "o1", id: "p3" }, { orgId: "o1", id: "p4" }, { orgId: "o1", id: "p5" }, { orgId: "o1", id: "p6" }, { orgId: "o1", id: "p1" }])], seededBoardKeys: [ok(["work"], { gate: "g" }), ok([]), ok([], { gate: "g" }), ok([], { gate: "g" }), ok([]), err("sk", { gate: "g" })], seedBoards: [ok(null, { gate: "g" })], readVersion: [ok("v1", { gate: "h" }), ok("v1", { gate: "g" }), ok("v1", { gate: "g" }), ok("v1", { gate: "g" }), ok("v1", { gate: "h" }), ok("v1"), ok("v1")], snapshot: [ok({ version: "v1", boards: [row("work")] })], revision: [ok(1), ok(1, { gate: "g" }), ok(1), ok(1, { gate: "h" })], names: [ok(["a"], { gate: "h" }), ok(["a"], { gate: "g" }), ok(["a"], { gate: "h" }), ok(["a"]), err("nm"), ok(["a"]), ok(["a"], { gate: "g" })] }, steps: [{ op: "start", id: "a0", call: "describe", scope: projectScope(6) }, { op: "start", id: "a1", call: "describe", scope: projectScope(2) }, { op: "flush" }, { op: "start", id: "p", call: "preload" }, { op: "start", id: "q", call: "preload" }, { op: "flush" }, { op: "release", gate: "g" }, { op: "flush" }, { op: "release", gate: "g" }, { op: "flush" }, { op: "release", gate: "h" }, { op: "flush" }, { op: "release", gate: "g" }, { op: "release", gate: "h" }, { op: "flush" }, { op: "settle", id: "a0" }, { op: "settle", id: "a1" }, { op: "settle", id: "p" }, { op: "advance", ms: 5000 }, { op: "forProject", scope: projectScope(2) }, { op: "invalidate", scope: projectScope(6) }, { op: "forProject", scope: projectScope(6) }, { op: "flush" }, { op: "release", gate: "g" }, { op: "release", gate: "h" }, { op: "flush" }, { op: "settle", id: "q" }] });
scenario("order-failed-names-read-warns-after-two-turns-amid-nine-projects", { setup: {"projects":true,"reviewBoardInUse":true,"projectSkills":true,"retiredAutomationSettings":false}, ports: { listAll: [ok([{ orgId: "o1", id: "p1" }, { orgId: "o1", id: "p2" }, { orgId: "o1", id: "p3" }, { orgId: "o1", id: "p4" }, { orgId: "o1", id: "p5" }, { orgId: "o1", id: "p6" }, { orgId: "o1", id: "p7" }, { orgId: "o1", id: "p8" }, { orgId: "o1", id: "p9" }])], seededBoardKeys: [ok(["work"], { gate: "g" }), ok(["work"], { gate: "g" }), ok([], { gate: "g" }), ok(["work"], { gate: "h" })], seedBoards: [ok(null), ok(null), ok(null, { gate: "g" }), ok(null), ok(null, { gate: "g" }), ok(null)], readVersion: [ok("v1"), ok("v1"), ok("v1", { gate: "g" })], reviewBoardInUse: [ok(false), ok(false)], revision: [ok(1, { gate: "g" }), ok(1), ok(1, { gate: "g" }), ok(1, { gate: "g" }), ok(1, { gate: "g" }), ok(1, { gate: "g" }), ok(1, { gate: "g" }), ok(1)], names: [err("nm", { gate: "h" }), err("nm", { gate: "h" })], applyBoardMigrations: [ok([]), ok([], { gate: "g" }), ok([], { gate: "h" }), ok([], { gate: "h" })] }, steps: [{ op: "start", id: "a0", call: "describe", scope: projectScope(6) }, { op: "start", id: "p", call: "preload" }, { op: "flush" }, { op: "release", gate: "g" }, { op: "flush" }, { op: "release", gate: "g" }, { op: "flush" }, { op: "release", gate: "h" }, { op: "flush" }, { op: "release", gate: "g" }, { op: "release", gate: "h" }, { op: "flush" }, { op: "settle", id: "a0" }, { op: "settle", id: "p" }, { op: "advance", ms: 5000 }, { op: "start", id: "b1", call: "preload" }, { op: "flush" }, { op: "release", gate: "g" }, { op: "release", gate: "h" }, { op: "flush" }, { op: "settle", id: "b1" }] });
scenario("order-failed-names-read-warns-after-two-turns-amid-dups", { setup: {"projects":true,"reviewBoardInUse":true,"projectSkills":true,"retiredAutomationSettings":false}, ports: { listAll: [ok([{ orgId: "o1", id: "p1" }, { orgId: "o1", id: "p2" }, { orgId: "o1", id: "p3" }])], seededBoardKeys: [ok(["work"]), err("sk"), ok([])], readVersion: [err("rv"), err("rv"), ok("v1")], reviewBoardInUse: [ok(false), ok(false, { gate: "g" }), ok(false, { gate: "g" })], revision: [err("rev")], names: [err("nm", { gate: "g" }), ok(["a"], { gate: "g" }), err("nm")], applyBoardMigrations: [ok([]), ok([], { gate: "g" }), ok([], { gate: "g" })] }, steps: [{ op: "start", id: "a0", call: "load", scope: projectScope(2) }, { op: "flush" }, { op: "start", id: "a1", call: "describe", scope: projectScope(1) }, { op: "flush" }, { op: "start", id: "a2", call: "load", scope: projectScope(2) }, { op: "start", id: "p", call: "preload" }, { op: "flush" }, { op: "release", gate: "g" }, { op: "flush" }, { op: "release", gate: "g" }, { op: "flush" }, { op: "release", gate: "h" }, { op: "flush" }, { op: "release", gate: "g" }, { op: "release", gate: "h" }, { op: "flush" }, { op: "settle", id: "a0" }, { op: "settle", id: "a1" }, { op: "settle", id: "a2" }, { op: "settle", id: "p" }, { op: "advance", ms: 5000 }, { op: "forProject", scope: projectScope(2) }, { op: "start", id: "b3", call: "describe", scope: projectScope(3) }, { op: "flush" }, { op: "release", gate: "g" }, { op: "release", gate: "h" }, { op: "flush" }, { op: "settle", id: "b3" }] });
// Own differential probes (AtFinish): public call layers (seedNewProject/load/describe) sharing one flight, invalidate mid-flight,
// forProject warm-ups against preload, recheck windows, mixed failures.
const PGATE = { setup: { projects: true }, ports: { seededBoardKeys: [ok(["work"])] } };
const gated = (n, over = {}) => ({ setup: { projects: true, ...(over.setup ?? {}) }, ports: { listAll: [ok(PROJECTS(n))], seededBoardKeys: [ok(["work"])], readVersion: [ok("v1", { gate: "g" })], ...(over.ports ?? {}) } });
const fin = [{ op: "flush" }, { op: "release", gate: "g" }, { op: "flush" }];
scenario("probe-seed-new-project-joins-load-flight-then-load-order", {
  ports: { readVersion: [ok("v1", { gate: "g" })] },
  steps: [{ op: "start", id: "a", call: "load", scope: S1 }, { op: "start", id: "b", call: "seedNewProject", scope: S1 }, { op: "start", id: "c", call: "describe", scope: S1 }, ...fin, { op: "settle", id: "c" }, { op: "settle", id: "b" }, { op: "settle", id: "a" }],
});
scenario("probe-seed-new-project-first-then-describe-and-load", {
  ports: { readVersion: [ok("v1", { gate: "g" })], seedBoards: [ok(null, { gate: "g" })] },
  steps: [{ op: "start", id: "a", call: "seedNewProject", scope: S1 }, { op: "start", id: "b", call: "describe", scope: S1 }, { op: "start", id: "c", call: "load", scope: S1 }, ...fin, { op: "settle", id: "a" }, { op: "settle", id: "b" }, { op: "settle", id: "c" }],
});
scenario("probe-seed-new-project-on-fresh-project-after-load", {
  steps: [...run("load", S1), { op: "start", id: "a", call: "seedNewProject", scope: S1 }, { op: "start", id: "b", call: "load", scope: S1 }, { op: "flush" }, { op: "settle", id: "a" }, { op: "settle", id: "b" }],
});
scenario("probe-seed-new-project-failing-flight", {
  ports: { readVersion: [err("rv", { gate: "g" })] },
  steps: [{ op: "start", id: "a", call: "load", scope: S1 }, { op: "start", id: "b", call: "seedNewProject", scope: S1 }, ...fin, { op: "settle", id: "b" }, { op: "settle", id: "a" }],
});
scenario("probe-invalidate-mid-flight-then-describe-starts-second-flight", {
  ports: { readVersion: [ok("v1", { gate: "g" }), ok("v2", { gate: "h" })] },
  steps: [{ op: "start", id: "a", call: "describe", scope: S1 }, { op: "flush" }, { op: "invalidate", scope: S1 }, { op: "start", id: "b", call: "load", scope: S1 }, { op: "start", id: "c", call: "describe", scope: S1 }, { op: "flush" }, { op: "release", gate: "h" }, { op: "flush" }, { op: "release", gate: "g" }, { op: "flush" }, { op: "settle", id: "c" }, { op: "settle", id: "b" }, { op: "settle", id: "a" }],
});
scenario("probe-invalidate-during-preload-of-six", {
  ...gated(6),
  steps: [{ op: "start", id: "p", call: "preload" }, { op: "flush" }, { op: "invalidate", scope: projectScope(2) }, { op: "invalidate", scope: projectScope(5) }, { op: "start", id: "d", call: "load", scope: projectScope(2) }, ...fin, { op: "settle", id: "d" }, { op: "settle", id: "p" }],
});
scenario("probe-two-preloads-overlap-twelve-gated", {
  ...gated(12),
  steps: [{ op: "start", id: "p", call: "preload" }, { op: "start", id: "q", call: "preload" }, ...fin, { op: "settle", id: "q" }, { op: "settle", id: "p" }],
});
scenario("probe-preload-fail-every-other-gated", {
  ...gated(9, { ports: { readVersion: [err("a", { gate: "g" }), ok("v1", { gate: "g" }), err("c", { gate: "g" }), ok("v1", { gate: "g" })] } }),
  steps: [{ op: "start", id: "p", call: "preload" }, ...fin, { op: "settle", id: "p" }],
});
scenario("probe-preload-fail-last-worker-chain-ninth-and-tenth", {
  ...gated(10, { ports: { readVersion: [ok("v1", { gate: "g" }), ok("v1", { gate: "g" }), ok("v1", { gate: "g" }), ok("v1", { gate: "g" }), ok("v1", { gate: "g" }), ok("v1", { gate: "g" }), ok("v1", { gate: "g" }), ok("v1", { gate: "g" }), err("e9", { gate: "g" }), err("e10", { gate: "g" })] } }),
  steps: [{ op: "start", id: "p", call: "preload" }, ...fin, { op: "settle", id: "p" }],
});
scenario("probe-for-project-cold-then-describe-same-project-then-preload", {
  ...gated(4),
  steps: [{ op: "forProject", scope: projectScope(3) }, { op: "start", id: "d", call: "describe", scope: projectScope(3) }, { op: "start", id: "p", call: "preload" }, ...fin, { op: "settle", id: "d" }, { op: "settle", id: "p" }, { op: "forProject", scope: projectScope(3) }],
});
scenario("probe-for-project-cold-all-after-preload-started", {
  ...gated(5),
  steps: [{ op: "start", id: "p", call: "preload" }, { op: "flush" }, { op: "forProject", scope: projectScope(1) }, { op: "forProject", scope: projectScope(5) }, ...fin, { op: "settle", id: "p" }, { op: "forProject", scope: projectScope(5) }],
});
scenario("probe-preload-recheck-zero-refreshes-already-loaded", {
  ...gated(3, { setup: { recheckMs: 0 } }),
  steps: [{ op: "start", id: "a", call: "describe", scope: projectScope(2) }, ...fin, { op: "settle", id: "a" }, { op: "start", id: "p", call: "preload" }, { op: "flush" }, { op: "settle", id: "p" }],
});
scenario("probe-preload-after-advance-past-recheck", {
  ...gated(3, { setup: { recheckMs: 1000 } }),
  steps: [{ op: "start", id: "a", call: "describe", scope: projectScope(2) }, ...fin, { op: "settle", id: "a" }, { op: "advance", ms: 2000 }, { op: "start", id: "p", call: "preload" }, { op: "flush" }, { op: "settle", id: "p" }],
});
scenario("probe-preload-list-all-fails-then-retry", {
  ...gated(3, { ports: { listAll: [err("la"), ok(PROJECTS(3))] } }),
  steps: [{ op: "start", id: "p", call: "preload" }, { op: "flush" }, { op: "settle", id: "p" }, { op: "start", id: "q", call: "preload" }, ...fin, { op: "settle", id: "q" }],
});
scenario("probe-describe-fresh-and-running-mix-resume-order", {
  ...gated(2),
  steps: [...run("describe", projectScope(1)).slice(0, 1), { op: "start", id: "x", call: "load", scope: projectScope(1) }, { op: "start", id: "y", call: "describe", scope: projectScope(2) }, ...fin, { op: "start", id: "z", call: "load", scope: projectScope(1) }, { op: "start", id: "w", call: "seedNewProject", scope: projectScope(1) }, { op: "flush" }, { op: "settle", id: "w" }, { op: "settle", id: "z" }, { op: "settle", id: "y" }, { op: "settle", id: "x" }],
});
scenario("probe-names-and-revision-failures-amid-preload-of-five", {
  ...gated(5, { setup: { projectSkills: true }, ports: { revision: [err("r1", { gate: "g" }), ok(2, { gate: "g" })], names: [ok(["a"], { gate: "g" }), err("n2", { gate: "g" })] } }),
  steps: [{ op: "start", id: "p", call: "preload" }, { op: "start", id: "n", call: "projectSkillNames", scope: projectScope(2) }, ...fin, { op: "settle", id: "p" }, { op: "settle", id: "n" }],
});

// ---------------------------------------------------------------------------------------------
// The runner.
// ---------------------------------------------------------------------------------------------
const tick = () => new Promise((resolve) => setImmediate(resolve));
/** Lets every pending microtask run (not a macrotask): what a step's synchronous effects trigger. */
const drainMicrotasks = async () => {
  for (let round = 0; round < MICROTASK_ROUNDS; round++) await Promise.resolve();
};
const MICROTASK_ROUNDS = 200;
const FLUSH_ROUNDS = 40;
const SETTLE_ROUNDS = 400;

function deferred() {
  let resolve;
  const promise = new Promise((r) => (resolve = r));
  return { promise, resolve };
}

function normalize({ setup = {}, ports = {}, steps }) {
  const merged = { ...SETUP_DEFAULTS, ...setup };
  return {
    setup: merged,
    ports: { ...PORT_DEFAULTS, ...ports },
    steps,
  };
}

const migrationSummary = (migrations) =>
  migrations.map((migration) => ({
    key: migration.key,
    boardKey: migration.boardKey,
    noop: migration.migrate !== BOARD_MIGRATIONS.find((original) => original.key === migration.key).migrate,
  }));

const NO_STORAGE_ERROR = (name) => new Error(`scenario has no response for ${name}`);

async function runScenario({ name, spec }) {
  const sc = normalize(spec);
  const events = [];
  const rec = (event) => events.push(event);
  let clock = 0;
  const gates = new Map();
  const gate = (gateName) => {
    if (!gates.has(gateName)) gates.set(gateName, deferred());
    return gates.get(gateName);
  };
  const counters = {};
  const json = (value) => JSON.parse(JSON.stringify(value, (_k, v) => (typeof v === "function" ? "<fn>" : v)) ?? "null");

  /** One port call: journal it, yield a macrotask, honour a gate, answer from the script. */
  async function port(portName, args, hooks = {}) {
    rec({ t: "call", port: portName, args: json(args) });
    const responses = sc.ports[portName];
    if (!responses) throw NO_STORAGE_ERROR(portName);
    const index = (counters[portName] = (counters[portName] ?? -1) + 1);
    const response = responses[Math.min(index, responses.length - 1)];
    await tick();
    if (response.gate !== undefined) await gate(response.gate).promise;
    for (const hook of response.hooks ?? []) {
      try {
        const result = await hooks[hook.name](hook);
        rec({ t: "hook", name: hook.name, result: json(result ?? null) });
      } catch (error) {
        rec({ t: "hook", name: hook.name, error: error.message });
        throw error;
      }
    }
    if (response.error !== undefined) throw new Error(response.error);
    return response.value;
  }

  const boards = sc.setup.boards.map((boardName) => LIBRARY[boardName]);
  const storage = {
    seededBoardKeys: (scope) => port("seededBoardKeys", [scope]),
    seedBoards: (scope, seeds, options) =>
      port("seedBoards", [scope, seeds, options], {
        before: (hook) => options.before({ tx: hook.ops }, hook.board),
      }),
    adoptSeed: (scope, seed, options) =>
      port("adoptSeed", [scope, seed, options], {
        when: (hook) => options.when(hook.row),
        before: (hook) => options.before({ tx: hook.ops }),
      }),
    readVersion: (scope) => port("readVersion", [scope]),
    snapshot: (scope) => port("snapshot", [scope]),
    applyBoardMigrations: (scope, migrations, context) =>
      port("applyBoardMigrations", [scope, migrationSummary(migrations), context], {
        context: async (hook) => {
          const ctx = await context({ tx: hook.ops });
          const codePhases = Object.fromEntries(
            hook.codePhases.map((key) => {
              const phases = ctx.codePhases(key);
              return [key, phases === undefined ? null : [...phases]];
            }),
          );
          const result = {
            retiredSettings: ctx.retiredSettings,
            occupiedPhases: ctx.occupiedPhases ? [...ctx.occupiedPhases].map(([board, phases]) => [board, [...phases]]) : null,
            codePhases,
          };
          events.push({ t: "hook", name: "context", result: json(result) });
          for (const message of hook.warn) ctx.warn(message);
          return undefined;
        },
      }),
  };
  const options = {
    codeRegistry: boardRegistryOf(boards),
    codeSkills: sc.setup.codeSkills.map((skill) => ({ name: skill })),
    storage,
    now: () => clock,
  };
  if (sc.setup.recheckMs !== null) options.recheckMs = sc.setup.recheckMs;
  if (sc.setup.customWarn) options.warn = (message) => rec({ t: "warn", msg: message });
  if (sc.setup.projects) {
    options.projects = { listAll: () => port("listAll", []) };
    if (sc.setup.retiredAutomationSettings) {
      options.projects.retiredAutomationSettings = (project, ops) => port("retiredAutomationSettings", [project, ops]);
    }
  }
  if (sc.setup.projectSkills) {
    options.projectSkills = {
      names: async (scope) => new Set(await port("names", [scope])),
      revision: (scope) => port("revision", [scope]),
    };
  }
  if (sc.setup.reviewBoardInUse) options.reviewBoardInUse = (scope) => port("reviewBoardInUse", [scope]);
  if (sc.setup.releaseReviewCards) options.releaseReviewCards = (ops, scope) => port("releaseReviewCards", [ops, scope]);
  if (sc.setup.occupiedPhases) {
    options.occupiedPhases = async (scope, ops) => {
      const value = await port("occupiedPhases", [scope, ops]);
      return value === null ? null : new Map(value.map(([board, phases]) => [board, new Set(phases)]));
    };
  }

  const consoleSaved = { info: console.info, debug: console.debug, warn: console.warn };
  console.info = (message) => rec({ t: "console.info", msg: message });
  console.debug = (message) => rec({ t: "console.debug", msg: message });
  console.warn = (message) => rec({ t: "console.warn", msg: message });

  const ids = new WeakMap();
  let nextId = 1;
  const objectId = (value) => {
    if (!ids.has(value)) ids.set(value, nextId++);
    return ids.get(value);
  };
  const registryJson = (registry) => ({ obj: objectId(registry), boards: [...registry.values()].map(boardDefinitionOf) });
  const descriptionJson = (description) => ({
    obj: objectId(description),
    registry: registryJson(description.registry),
    details: [...description.details].map(([key, d]) => [key, { source: d.source, editable: d.editable, problems: d.problems }]),
    problems: description.problems,
  });

  let cache;
  try {
    cache = new ProjectBoardCache(options);
    objectId(cache.codeRegistry);
    const tasks = new Map();
    const startTask = (id, fn) => {
      const task = { done: false };
      task.promise = fn().then(
        (value) => Object.assign(task, { done: true, value }),
        (error) => Object.assign(task, { done: true, error }),
      );
      tasks.set(id, task);
    };
    const calls = {
      describe: (step) => async () => descriptionJson(await cache.describe(step.scope)),
      load: (step) => async () => registryJson(await cache.load(step.scope)),
      seedNewProject: (step) => async () => descriptionJson(await cache.seedNewProject(step.scope)),
      preload: () => async () => {
        await cache.preload();
        return null;
      },
      projectSkillNames: (step) => async () => [...(await cache.projectSkillNames(step.scope))],
    };
    for (const step of sc.steps) {
      await drainMicrotasks();
      switch (step.op) {
        case "start":
          startTask(step.id, calls[step.call](step));
          break;
        case "flush":
          for (let round = 0; round < FLUSH_ROUNDS; round++) await tick();
          break;
        case "settle": {
          const task = tasks.get(step.id);
          for (let round = 0; round < SETTLE_ROUNDS && !task.done; round++) await tick();
          if (!task.done) throw new Error(`${name}: task ${step.id} never settled`);
          rec(task.error === undefined ? { t: "result", id: step.id, ok: task.value } : { t: "result", id: step.id, error: task.error.message });
          break;
        }
        case "release":
          gate(step.gate).resolve();
          break;
        case "advance":
          clock += step.ms;
          break;
        case "invalidate":
          cache.invalidate(step.scope);
          break;
        case "remember":
          cache.rememberBoardForAllProjects(step.name === undefined ? DEFINITIONS[step.board] : { ...DEFINITIONS[step.board], name: step.name });
          rec({ t: "sync", op: "remember", out: step.board });
          break;
        case "seeds":
          rec({ t: "sync", op: "seeds", out: json(cache.seeds()) });
          break;
        case "seedFor":
          rec({ t: "sync", op: "seedFor", out: json(cache.seedFor(step.key, step.row) ?? null) });
          break;
        case "forProject": {
          const registry = cache.forProject(step.scope);
          rec({ t: "sync", op: "forProject", out: { ...registryJson(registry), code: registry === cache.codeRegistry } });
          break;
        }
        case "codeSkills":
          rec({ t: "sync", op: "codeSkills", out: cache.codeSkills.map((skill) => skill.name) });
          break;
        case "pending":
          rec({ t: "pending", ids: [...tasks].filter(([, task]) => !task.done).map(([id]) => id) });
          break;
        default:
          throw new Error(`unknown step ${step.op}`);
      }
    }
    await drainMicrotasks();
    for (const [id, task] of tasks) if (!task.done) throw new Error(`${name}: task ${id} left running`);
  } finally {
    Object.assign(console, consoleSaved);
  }
  return {
    name,
    setup: sc.setup,
    ports: sc.ports,
    steps: sc.steps,
    events: compact(events),
  };
}

const scenarios = [];
// Generated scenarios (tests/fuzz_board_cache.mjs) kept because they separate a flight's `finally` window from a
// call that lands in it; captured from the real class like every other scenario.
const KEPT = JSON.parse(readFileSync(new URL("./fuzz_kept.json", import.meta.url), "utf8"));
if (process.env.FUZZ_COUNT) {
  const { generate } = await import("./fuzz_board_cache.mjs");
  for (const entry of generate(Number(process.env.FUZZ_SEED ?? 1), Number(process.env.FUZZ_COUNT))) {
    try {
      scenarios.push(await runScenario(entry));
    } catch (error) {
      process.stderr.write(`fuzz scenario ${entry.name} skipped: ${error.message}\n`);
    }
  }
} else for (const entry of [...SCENARIOS, ...KEPT]) {
  if (!entry.spec.setup?.localSkills) {
    scenarios.push(await runScenario(entry));
    continue;
  }
  const cwd = process.cwd();
  process.chdir(fileURLToPath(new URL("./fixtures/cache-local-skills/", import.meta.url)));
  try {
    scenarios.push(await runScenario(entry));
  } finally {
    process.chdir(cwd);
  }
}
if (new Set(scenarios.map((s) => s.name)).size !== scenarios.length) throw new Error("duplicate scenario names");

const behaviours = Object.fromEntries(Object.entries(LIBRARY).map(([name, board]) => [name, { builtin: board === workBoard, behaviour: codeBehaviourOf(board) }]));
const header = {
  capturedFrom: {
    package: "@mastra/factory",
    version: factoryPackage.version,
    file: "dist/boards/project-boards.js (ProjectBoardCache) with boards/work-seeds.js, boards/stored-board.js, skills/app-skills.js",
    node: process.version,
    driver: "tests/capture_board_cache.mjs",
    note: "cwd holds no factory-skills folder except for the local-skills scenario; ports are journaled and answer one macrotask later",
  },
  scenarioCount: scenarios.length,
  codeBoards: Object.fromEntries(Object.entries(DEFINITIONS).filter(([n]) => n in LIBRARY).map(([name, definition]) => [name, { definition, ...behaviours[name] }])),
  definitions: DEFINITIONS,
};
const out = [];
out.push("{");
out.push(`"capturedFrom": ${JSON.stringify(header.capturedFrom)},`);
out.push(`"scenarioCount": ${header.scenarioCount},`);
out.push(`"codeBoards": ${JSON.stringify(header.codeBoards)},`);
out.push(`"definitions": ${JSON.stringify(header.definitions)},`);
out.push('"scenarios": [');
out.push(scenarios.map((s) => JSON.stringify(s)).join(",\n"));
out.push("]}");
process.stdout.write(`${out.join("\n")}\n`);
