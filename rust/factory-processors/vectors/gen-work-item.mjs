// Generates work-item-vectors.json by executing the shipped @mastra/factory
// `session/work-item-state-processor.js` against fake storage built from each case's world.
// Usage: node gen-work-item.mjs <lab-factory-package-dir> <cases.json>  (run under bwrap --unshare-net)
//
// A case is { name, world, calls }. A world holds `runBindings` and `workItems`. A call holds
// `controller` (null: no session address), `steps`, and `hasBase`; `hasBase` says the harness holds
// a previous snapshot, whose cacheKey is the last one this case emitted (undefined before any).
// A silent processor is recorded as null.
import { pathToFileURL } from "node:url";
import { join } from "node:path";
import { readFileSync } from "node:fs";

const lab = process.argv[2];
if (!lab) throw new Error("usage: gen-work-item.mjs <lab-factory-package-dir> <cases.json>");
const dist = (rel) => pathToFileURL(join(lab, "dist", rel)).href;
const { FactoryWorkItemStateProcessor } = await import(dist("session/work-item-state-processor.js"));
const { boardRegistryOf } = await import(dist("boards/registry.js"));
const { workBoard } = await import(dist("boards/work.js"));

const boards = boardRegistryOf([workBoard]);

function storage(world) {
  const bindings = world.runBindings ?? [];
  const items = world.workItems ?? [];
  return {
    findRunBindingBySession: async ({ sessionId, threadId }) =>
      bindings.find((b) => b.sessionId === sessionId && b.threadId === threadId) ?? null,
    get: async ({ orgId, id }) => items.find((i) => i.orgId === orgId && i.id === id) ?? null,
  };
}

function requestContext(controller) {
  if (controller === null) return { get: () => undefined };
  const state = { factoryProjectId: controller.factoryProjectId };
  const ctx = {
    threadId: controller.threadId,
    resourceId: controller.resourceId,
    sessionId: controller.sessionId,
    getState: () => state,
  };
  return { get: (key) => (key === "controller" ? ctx : undefined) };
}

const input = JSON.parse(readFileSync(process.argv[3], "utf8"));
const results = [];
for (const c of input.cases) {
  const calls = [];
  let lastKey;
  for (const call of c.calls) {
    const proc = new FactoryWorkItemStateProcessor({ storage: storage(c.world), boards });
    const hasBase = Boolean(call.hasBase);
    const args = {
      requestContext: requestContext(call.controller ?? null),
      lastSnapshot: hasBase ? { metadata: { state: { cacheKey: lastKey } } } : undefined,
      contextWindow: { hasSnapshot: hasBase },
      tracking: undefined,
      steps: call.steps ?? [],
    };
    let signal;
    try {
      signal = (await proc.computeStateSignal(args)) ?? null;
    } catch (error) {
      signal = { threw: true };
    }
    if (signal && !signal.threw) lastKey = signal.cacheKey;
    calls.push({ ...call, previous: hasBase ? lastKey ?? null : undefined, signal: signal ? JSON.parse(JSON.stringify(signal)) : null });
  }
  results.push({ name: c.name, world: c.world, calls });
}
process.stdout.write(JSON.stringify({ cases: results }, null, 2) + "\n");
