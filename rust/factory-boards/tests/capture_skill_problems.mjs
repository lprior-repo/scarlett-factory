// Capture driver: runs the installed `findBoardSkillProblems`
// (`dist/skills/app-skills.js`) and `resolveLocalFactorySkillsPath` (`dist/workspace.js`) over a
// scripted layout of local `factory-skills` folders and writes
// `tests/fixtures/skill_problems_capture.json`.
//
//   MASTRA_LAB=/home/lewis/.cache/scarlett-VelvetIntegrate-lab/node_modules \
//     /home/lewis/.local/share/mise/installs/node/24.14.0/bin/node tests/capture_skill_problems.mjs
//
// Path markers: "__pkg__" = the package root, "__bundled__" = BUNDLED_FACTORY_SKILLS_PATH,
// "__resolved__" = resolveLocalFactorySkillsPath(base), any other string = a path under the
// scripted temp root, null = no path. The Rust replay rebuilds the layout and compares.
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { homedir, tmpdir } from "node:os";
import { dirname, join, relative } from "node:path";
import { pathToFileURL } from "node:url";

const LAB = process.env.MASTRA_LAB ?? join(homedir(), ".cache/scarlett-VelvetIntegrate-lab/node_modules");
const PKG = join(LAB, "@mastra", "factory");
const { defineBoard } = await import(pathToFileURL(join(PKG, "dist/boards/define-board.js")).href);
const { findBoardSkillProblems } = await import(pathToFileURL(join(PKG, "dist/skills/app-skills.js")).href);
const { BUNDLED_FACTORY_SKILLS_PATH, FACTORY_SKILL_NAMES, resolveLocalFactorySkillsPath } =
  await import(pathToFileURL(join(PKG, "dist/workspace.js")).href);
const pkgVersion = JSON.parse(readFileSync(join(PKG, "package.json"), "utf8")).version;
if (BUNDLED_FACTORY_SKILLS_PATH !== join(PKG, "factory-skills")) {
  throw new Error(`bundled skills path moved: ${BUNDLED_FACTORY_SKILLS_PATH}`);
}
if (!FACTORY_SKILL_NAMES.has("factory-plan") || !FACTORY_SKILL_NAMES.has("factory-review")) {
  throw new Error("bundled skill names moved");
}

// Each entry is created under the scripted temp root: "dir" is a directory, "file" is a file
// (parents created), "dirfile" is a directory (existsSync counts it, like SKILL.md as a dir).
const LAYOUT = [
  { path: "app/src/mastra/factory-skills/first-root-skill/SKILL.md", type: "file" },
  { path: "app/src/mastra/factory-skills/local-skill/SKILL.md", type: "file" },
  { path: "app/src/mastra/factory-skills/no-skill-md", type: "dir" },
  { path: "app/src/mastra/factory-skills/dir-skill-md/SKILL.md", type: "dirfile" },
  { path: "app/factory-skills/second-root-skill/SKILL.md", type: "file" },
  { path: "app/output/factory-skills/output-only-skill/SKILL.md", type: "file" },
  { path: "only-second/factory-skills/second-only-skill/SKILL.md", type: "file" },
  { path: "legacy/src/mastra/public/factory-skills/legacy-skill/SKILL.md", type: "file" },
  { path: "factory-skills/public-parent-skill/SKILL.md", type: "file" },
  { path: "public/public/factory-skills/public-cwd-skill/SKILL.md", type: "file" },
  { path: "public/factory-skills/own-pub-skill/SKILL.md", type: "file" },
  { path: "empty", type: "dir" },
  { path: "excl/factory-skills/excluded-skill/SKILL.md", type: "file" },
];

// One working phase per discovery edge: missing, found by each source, a folder without
// SKILL.md, SKILL.md as a directory, a bundled skill, a review-only skill in the wrong context,
// and a working phase with a runner but no skill.
const BOARD_PHASES = [
  { key: "a", name: "A", kind: "resting" },
  { key: "ghost", name: "Ghost", kind: "working", runner: { skill: "ghost-skill" } },
  { key: "local", name: "Local", kind: "working", runner: { skill: "local-skill" } },
  { key: "code", name: "Code", kind: "working", runner: { skill: "code-skill" } },
  { key: "proj", name: "Proj", kind: "working", runner: { skill: "proj-skill" } },
  { key: "dirless", name: "Dirless", kind: "working", runner: { skill: "no-skill-md" } },
  { key: "weird", name: "Weird", kind: "working", runner: { skill: "dir-skill-md" } },
  { key: "bundled", name: "Bundled", kind: "working", runner: { skill: "factory-plan" } },
  { key: "reviewseat", name: "Reviewseat", kind: "working", runner: { skill: "factory-review", context: "work" } },
  { key: "first", name: "First", kind: "working", runner: { skill: "first-root-skill" } },
  { key: "second", name: "Second", kind: "working", runner: { skill: "second-root-skill" } },
  { key: "output", name: "Output", kind: "working", runner: { skill: "output-only-skill" } },
  { key: "secondonly", name: "Secondonly", kind: "working", runner: { skill: "second-only-skill" } },
  { key: "pubparent", name: "Pubparent", kind: "working", runner: { skill: "public-parent-skill" } },
  { key: "pubcwd", name: "Pubcwd", kind: "working", runner: { skill: "public-cwd-skill" } },
  { key: "ownpub", name: "Ownpub", kind: "working", runner: { skill: "own-pub-skill" } },
  { key: "legacy", name: "Legacy", kind: "working", runner: { skill: "legacy-skill" } },
  { key: "noseat", name: "Noseat", kind: "working", runner: { context: "work" } },
  { key: "done", name: "Done", kind: "terminal" },
];
const BOARD = { id: "skillcheck", name: "Skill Check", initialPhase: "a", phases: BOARD_PHASES };
const CODE_SKILLS = ["code-skill"];
const PROJECT_SKILLS = ["proj-skill"];

// `base` and `localSkillsPath`/`bundled` are markers; `__resolved__` runs the original resolver.
const FIND_CASES = [
  { name: "first-candidate-wins-over-later-candidates", base: "app", localSkillsPath: "__resolved__" },
  { name: "second-root-when-first-missing", base: "only-second", localSkillsPath: "__resolved__" },
  { name: "legacy-public-src-cwd", base: "legacy", localSkillsPath: "__resolved__" },
  { name: "public-parent-wins-over-own-and-root-folders", base: "public", localSkillsPath: "__resolved__" },
  { name: "no-candidate-resolves-to-nothing", base: "empty", localSkillsPath: "__resolved__" },
  { name: "explicit-root-is-consulted", base: "app", localSkillsPath: "app/factory-skills" },
  { name: "no-root-names-nothing-local", base: "empty", localSkillsPath: null },
];

const RESOLVER_CASES = [
  { name: "first-existing-candidate-wins", base: "app", bundled: null },
  { name: "second-root-when-first-missing", base: "only-second", bundled: null },
  { name: "legacy-public-src-cwd", base: "legacy", bundled: null },
  { name: "public-parent-wins-over-own-folders", base: "public", bundled: null },
  { name: "no-candidate-is-nothing", base: "empty", bundled: null },
  { name: "bundled-folder-is-excluded-not-the-app-folders", base: "excl", bundled: "__bundled__" },
  { name: "bundled-package-root-excludes-its-own-skills-folder", base: "__pkg__", bundled: "__bundled__" },
];

const ROOT = mkdtempSync(join(tmpdir(), "factory-skills-capture-"));
const resolveMarker = (marker) => {
  if (marker === null || marker === void 0) return void 0;
  if (marker === "__pkg__") return PKG;
  if (marker === "__bundled__") return BUNDLED_FACTORY_SKILLS_PATH;
  return join(ROOT, marker);
};

for (const entry of LAYOUT) {
  const path = join(ROOT, entry.path);
  if (entry.type === "file") {
    mkdirSync(dirname(path), { recursive: true });
    writeFileSync(path, "");
  } else {
    mkdirSync(path, { recursive: true });
  }
}

const boardPhases = {};
for (const phase of BOARD_PHASES) {
  boardPhases[phase.key] = phase.runner === void 0
    ? { name: phase.name, kind: phase.kind }
    : { name: phase.name, kind: phase.kind, runner: phase.runner };
}
const board = defineBoard({
  id: BOARD.id,
  name: BOARD.name,
  initialPhase: BOARD.initialPhase,
  phases: boardPhases,
});

const findCases = FIND_CASES.map((testCase) => {
  const base = resolveMarker(testCase.base);
  const localSkillsPath = testCase.localSkillsPath === "__resolved__"
    ? resolveLocalFactorySkillsPath(base)
    : resolveMarker(testCase.localSkillsPath);
  const problems = findBoardSkillProblems(
    new Map([[board.id, board]]),
    CODE_SKILLS.map((name) => ({ name })),
    localSkillsPath,
    new Set(PROJECT_SKILLS),
  );
  return {
    name: testCase.name,
    base: testCase.base,
    localSkillsPath: testCase.localSkillsPath,
    resolvedRoot: localSkillsPath === void 0 ? null : relative(ROOT, localSkillsPath),
    problems,
  };
});

const resolverCases = RESOLVER_CASES.map((testCase) => {
  const base = resolveMarker(testCase.base);
  const bundled = resolveMarker(testCase.bundled);
  const resolved = resolveLocalFactorySkillsPath(base, bundled);
  return {
    name: testCase.name,
    base: testCase.base,
    bundled: testCase.bundled,
    resolvedRoot: resolved === void 0 ? null : relative(ROOT, resolved),
  };
});

if (findCases[0].resolvedRoot !== "app/src/mastra/factory-skills") {
  throw new Error(`layout drift: first candidate resolved to ${findCases[0].resolvedRoot}`);
}
if (resolverCases.at(-1).resolvedRoot !== null) {
  throw new Error("the bundled package root must resolve to nothing");
}

writeFileSync(
  new URL("./fixtures/skill_problems_capture.json", import.meta.url),
  JSON.stringify(
    {
      capturedFrom: {
        driver: "tests/capture_skill_problems.mjs",
        node: process.version,
        package: `@mastra/factory ${pkgVersion}`,
      },
      pkgRoot: PKG,
      bundledPath: BUNDLED_FACTORY_SKILLS_PATH,
      layout: LAYOUT,
      board: BOARD,
      codeSkills: CODE_SKILLS,
      projectSkills: PROJECT_SKILLS,
      findCases,
      resolverCases,
    },
    null,
    2,
  ) + "\n",
);
rmSync(ROOT, { recursive: true, force: true });
console.log(`wrote tests/fixtures/skill_problems_capture.json (${findCases.length} find, ${resolverCases.length} resolver cases)`);