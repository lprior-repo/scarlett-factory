// Scenario generator for the differential fuzz of ProjectBoardCache ordering (preload, forProject,
// describe, load, invalidate with random gates and failures). Used by capture_board_cache.mjs when
// FUZZ_COUNT is set: the generated scenarios are captured from the real JS like any other.
//   FUZZ_SEED=1 FUZZ_COUNT=500 node tests/capture_board_cache.mjs > fuzz.json
//   FUZZ_FIXTURE=fuzz.json cargo test --locked --test project_board_cache_replay
const mulberry = (seed) => () => {
  seed = (seed + 0x6d2b79f5) | 0;
  let t = Math.imul(seed ^ (seed >>> 15), 1 | seed);
  t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
  return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
};

const FORCE = process.env.FUZZ_PROFILE === undefined ? -1 : Number(process.env.FUZZ_PROFILE);

export function generate(seed, count) {
  const rand = mulberry(seed);
  const int = (n) => Math.floor(rand() * n);
  const pick = (items) => items[int(items.length)];
  const chance = (p) => rand() < p;
  const out = [];
  for (let index = 0; index < count; index++) {
    // Profiles (3 = one or two projects, nearly every response gated, many failures: calls that land in each other's microtask windows); 0 = many projects, mixed gates; 1 = failure-heavy with duplicate project ids; 2 = few projects, few gates.
    const profile = FORCE >= 0 ? FORCE : int(7);
    const projectCount = profile >= 4 ? 2 + int(11) : profile === 3 ? 1 + int(2) : profile === 2 ? 1 + int(4) : 1 + int(14);
    const failRate = profile === 1 || profile === 3 ? 0.45 : 0.2;
    const gateRate = profile === 2 ? 0.3 : profile === 3 ? 0.9 : 0.6;
    const gates = ["g", "h"].slice(0, 1 + int(2));
    const response = (good, extra) => {
      const gated = chance(gateRate) ? { gate: pick(gates) } : {};
      return chance(failRate) ? { error: `e${int(100)}`, ...gated } : { value: good, ...gated, ...extra };
    };
    const used = new Set();
    const list = (good) => Array.from({ length: 1 + int(8) }, () => {
      const r = response(good);
      if (r.gate) used.add(r.gate);
      return r;
    });
    const withSkills = chance(0.3);
    const ports = {
      listAll: [{ value: Array.from({ length: profile === 1 ? projectCount + int(8) : projectCount }, (_, i) => ({ orgId: "o1", id: `p${profile === 1 ? 1 + int(projectCount) : i + 1}` })) }],
      seededBoardKeys: [chance(0.7) ? { value: ["work"] } : { value: [] }],
      readVersion: list("v1"),
    };
    if (chance(0.3)) ports.snapshot = list({ version: "v1", boards: [] });
    if (withSkills) {
      ports.revision = list(3);
      ports.names = list(["a"]);
    }
    const migrating = chance(0.3);
    if (migrating) {
      ports.retiredAutomationSettings = list({ a: 1 });
      ports.occupiedPhases = list([["work", ["intake"]]]);
      ports.applyBoardMigrations = list([{ boardKey: "work", filled: ["runner"] }]);
    }
    if (chance(0.3)) ports.seedBoards = list(null);
    if (chance(0.2)) ports.adoptSeed = list(null);
    if (chance(0.2)) ports.seededBoardKeys = list(["work"]);
    const scope = () => ({ orgId: "o1", factoryProjectId: `p${1 + int(projectCount)}` });
    const steps = [];
    const started = [];
    const length = 2 + int(9);
    for (let s = 0; s < length; s++) {
      const kind = pick(profile === 3 ? ["start", "start", "start", "start", "release", "flush", "invalidate", "forProject"] : ["start", "start", "start", "forProject", "forProject", "flush", "flush", "release", "invalidate", "advance", "pending", "remember"]);
      if (kind === "start") {
        const call = pick(["describe", "load", "preload", "preload", "seedNewProject", ...(withSkills ? ["projectSkillNames"] : [])]);
        const id = `t${started.length}`;
        started.push(id);
        steps.push(call === "preload" ? { op: "start", id, call } : { op: "start", id, call, scope: scope() });
      } else if (kind === "remember") steps.push({ op: "remember", board: "work" });
      else if (kind === "forProject" || kind === "invalidate") steps.push({ op: kind, scope: scope() });
      else if (kind === "release") steps.push({ op: "release", gate: pick(gates) });
      else if (kind === "advance") steps.push({ op: "advance", ms: pick([1, 1000, 60000]) });
      else steps.push({ op: kind });
    }
    for (const gate of gates) steps.push({ op: "release", gate });
    steps.push({ op: "flush" });
    const order = started.slice().sort(() => rand() - 0.5);
    for (const id of order) steps.push({ op: "settle", id });
    if (profile === 6) {
      // Tiny and exhaustive-ish: two or three projects, every port one to three responses, one shared gate, all
      // setup flags that lengthen a load's chain; calls from different starts land in one drain at nearby depths.
      const tiny = (good) => Array.from({ length: 1 + int(3) }, () => {
        const r = chance(0.15) ? { error: `e${int(100)}` } : { value: good };
        return chance(0.5) ? { ...r, gate: "g" } : r;
      });
      const flags = { projects: true, projectSkills: chance(0.7), reviewBoardInUse: chance(0.5), retiredAutomationSettings: chance(0.4), occupiedPhases: chance(0.4), recheckMs: pick([null, 0]) };
      const tports = {
        listAll: [{ value: Array.from({ length: 2 + int(2) }, (_, i) => ({ orgId: "o1", id: `p${i + 1}` })) }],
        seededBoardKeys: tiny(["work"]), seedBoards: tiny(null), adoptSeed: tiny(null), readVersion: tiny("v1"), snapshot: tiny({ version: "v1", boards: [] }),
        reviewBoardInUse: tiny(false), revision: tiny(3), names: tiny(["a"]), applyBoardMigrations: tiny([]),
        retiredAutomationSettings: tiny({ a: 1 }), occupiedPhases: tiny([["work", ["intake"]]]),
      };
      const tsteps = [];
      const ids = [];
      for (let k = 0; k < 1 + int(3); k++) {
        const call = pick(["preload", "describe", "load", "seedNewProject", "seedNewProject"]);
        const id = `t${ids.length}`;
        ids.push(id);
        tsteps.push(call === "preload" ? { op: "start", id, call } : { op: "start", id, call, scope: { orgId: "o1", factoryProjectId: `p${1 + int(2)}` } });
        if (chance(0.4)) tsteps.push({ op: "flush" });
      }
      tsteps.push({ op: "flush" }, { op: "release", gate: "g" }, { op: "flush" });
      for (const id of ids) tsteps.push({ op: "settle", id });
      out.push({ name: `fuzz-${seed}-${index}`, spec: { setup: flags, ports: tports, steps: tsteps } });
      continue;
    }
    if (profile === 4 || profile === 5) {
      // Dense preload: every port answers from a random gated/failing list; gates open one at a time so chains
      // of different lengths land in the same macrotask at different depths.
      // Profile 5 runs the preload twice with a zero recheck window, so the second pass takes the short path
      // (version, review flag and skills revision unchanged) in some projects and the long one in others.
      const dense = (good) => Array.from({ length: profile === 5 ? 20 + int(30) : 3 + int(10) }, () => {
        const r = chance(profile === 5 ? 0.08 : 0.3) ? { error: `e${int(100)}` } : { value: good };
        return chance(0.55) ? { ...r, gate: pick(["g", "h", "i"]) } : r;
      });
      ports.readVersion = dense("v1");
      ports.snapshot = dense({ version: "v1", boards: [] });
      ports.seededBoardKeys = dense(["work"]);
      ports.seedBoards = dense(null);
      ports.reviewBoardInUse = dense(false);
      ports.revision = dense(3);
      ports.names = dense(["a"]);
      ports.applyBoardMigrations = dense([]);
      const dsteps = [{ op: "start", id: "t0", call: "preload" }];
      for (const gate of ["g", "h", "i"].sort(() => rand() - 0.5)) dsteps.push({ op: "flush" }, { op: "release", gate });
      dsteps.push({ op: "flush" }, { op: "settle", id: "t0" });
      if (profile === 5) {
        dsteps.push({ op: "start", id: "t1", call: "preload" });
        for (const gate of ["g", "h", "i"].sort(() => rand() - 0.5)) dsteps.push({ op: "flush" }, { op: "release", gate });
        dsteps.push({ op: "flush" }, { op: "settle", id: "t1" });
      }
      out.push({
        name: `fuzz-${seed}-${index}`,
        spec: { setup: { projects: true, projectSkills: true, reviewBoardInUse: true, retiredAutomationSettings: false, ...(profile === 5 ? { recheckMs: 0 } : {}) }, ports, steps: dsteps },
      });
      continue;
    }
    out.push({
      name: `fuzz-${seed}-${index}`,
      spec: { setup: { projects: true, recheckMs: pick([null, 0, 500]), projectSkills: withSkills, retiredAutomationSettings: migrating, occupiedPhases: migrating }, ports, steps },
    });
  }
  return out;
}
