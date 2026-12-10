// Records the shipped AgentController.createSession outcome for an existing session
// re-created with resourceId omitted while its resource differs from the controller's
// effective default. Run inside run-harness-session-create-oracle.sh:
//   HARNESS_DIST=<pinned dist> node record-session-create.mjs <out.json>
import { writeFileSync } from "node:fs";

const [, , outPath] = process.argv;
const DIST = process.env.HARNESS_DIST;
if (!DIST) throw new Error("HARNESS_DIST is required");
const { AgentController } = await import(`${DIST}/agent-controller/index.js`);
const { Agent } = await import(`${DIST}/agent/index.js`);
const { InMemoryStore } = await import(`${DIST}/storage/index.js`);
const { Memory } = await import(`${DIST}/../../memory/dist/index.js`);

const storage = new InMemoryStore();
const agent = new Agent({ id: "oracle-agent", name: "oracle", instructions: "Be helpful", model: "openai/gpt-4o-mini", memory: new Memory({ storage }) });
const controller = new AgentController({ id: "oracle", storage, modes: [{ id: "build", name: "Build", agent }], defaultModeId: "build" });
await controller.init();

const explicit = await controller.createSession({ resourceId: "r1", ownerId: "u1", id: "s1", createInitialThread: true });
const omitted = await controller.createSession({ ownerId: "u1", id: "s1" });

const describe = (session) => ({
	resourceId: session.identity.getResourceId(),
	hasThread: session.thread.getId() !== null,
});
const result = {
	name: "existing-session-omitted-resource-differs-from-default",
	effectiveDefaultResourceId: controller.config.resourceId ?? controller.config.id,
	firstCreate: describe(explicit),
	secondCreate: { ...describe(omitted), sameObject: omitted === explicit },
	sameThread: omitted.thread.getId() === explicit.thread.getId(),
};
await Promise.race([controller.destroy(), new Promise((r) => setTimeout(r, 2000))]);
writeFileSync(outPath, JSON.stringify({ generator: "rust/parity/harness-recorder/record-session-create.mjs", cases: [result] }, null, 1) + "\n");
console.log(`wrote 1 case to ${outPath}`);
