// Generates factory-phase-vectors.json by executing the shipped @mastra/factory
// `rules/processor.js` FactoryPhaseStateProcessor.computeStateSignal against fake storage built
// from each case's world.
// Usage: node gen-factory-phase.mjs <lab-factory-package-dir> <cases.json>
//   (lab dir: ~/src/scarlett-port-lab/rpi-lab-copy/node_modules/@mastra/factory, so its deps resolve)
//
// A case is { name, world, calls }. A world holds `runBindings`, `workItems`, `linked` (keyed by
// item id) and `boardSource` ("work"). A call holds:
//   controller   null (no session address) or { factoryProjectId, threadId, resourceId, sessionId,
//                model? }. `model` is the session model id (null: no selected model).
//   hasBase      whether the harness holds a previous snapshot (lastSnapshot + hasSnapshot).
//   phase        the previous snapshot's `metadata.value.phase` (when hasBase).
//   active       `activeStateSignals`: an array of { phase } records, each a signal's phase.
//   toolsRole    optional `mastra__factoryToolsRole` request-context value.
// The previous cacheKey is the last one this case emitted. A silent processor is recorded as null;
// a throwing one as { threw: true }.
import { pathToFileURL } from "node:url";
import { join } from "node:path";
import { readFileSync } from "node:fs";

const lab = process.argv[2];
if (!lab) throw new Error("usage: gen-factory-phase.mjs <lab-factory-package-dir> <cases.json>");
const dist = (rel) => pathToFileURL(join(lab, "dist", rel)).href;
const { FactoryPhaseStateProcessor } = await import(dist("rules/processor.js"));
const { boardRegistryOf } = await import(dist("boards/registry.js"));
const { workBoard } = await import(dist("boards/work.js"));

const boards = boardRegistryOf([workBoard]);

function storage(world) {
  const bindings = world.runBindings ?? [];
  const items = world.workItems ?? [];
  const linked = world.linked ?? {};
  return {
    findRunBindingBySession: async ({ sessionId, threadId }) =>
      bindings.find((b) => b.sessionId === sessionId && b.threadId === threadId) ?? null,
    get: async ({ orgId, id }) => items.find((i) => i.orgId === orgId && i.id === id) ?? null,
    listLinked: async ({ item, limit }) => (linked[item.id] ?? []).slice(0, limit),
  };
}

function requestContext(call) {
  const controller = call.controller;
  const tools = call.toolsRole;
  if (controller === null) {
    return { get: (key) => (key === "mastra__factoryToolsRole" ? tools : undefined) };
  }
  const state = { factoryProjectId: controller.factoryProjectId };
  const ctx = {
    threadId: controller.threadId,
    resourceId: controller.resourceId,
    sessionId: controller.sessionId,
    getState: () => state,
    session: controller.model === undefined ? undefined : { modelId: controller.model },
    state: controller.state,
  };
  return {
    get: (key) => {
      if (key === "controller") return ctx;
      if (key === "mastra__factoryToolsRole") return tools;
      return undefined;
    },
  };
}

const input = JSON.parse(readFileSync(process.argv[3], "utf8"));
const results = [];
for (const c of input.cases) {
  const calls = [];
  let lastKey;
  for (const call of c.calls) {
    const processor = new FactoryPhaseStateProcessor({
      storage: storage(c.world),
      boards,
      configVersion: "cfg-1",
      defaultThinkingLevel: () => "medium",
    });
    const hasBase = Boolean(call.hasBase);
    const lastSnapshot = hasBase
      ? { metadata: { state: { cacheKey: lastKey }, value: { phase: call.phase ?? undefined } } }
      : undefined;
    const args = {
      requestContext: requestContext(call),
      lastSnapshot,
      contextWindow: { hasSnapshot: hasBase },
      tracking: undefined,
      activeStateSignals: (call.active ?? []).map((phase) => ({ metadata: { value: { phase } } })),
      steps: [],
    };
    let signal;
    try {
      signal = (await processor.computeStateSignal(args)) ?? null;
    } catch (error) {
      signal = { threw: true };
    }
    if (signal && !signal.threw) lastKey = signal.cacheKey;
    calls.push({ ...call, previous: hasBase ? lastKey ?? null : undefined, signal: signal ? JSON.parse(JSON.stringify(signal)) : null });
  }
  results.push({ name: c.name, world: c.world, calls });
}
process.stdout.write(JSON.stringify({ cases: results }, null, 2) + "\n");
