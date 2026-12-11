// Captures `BufferingCoordinator.shouldTriggerAsyncObservation` from the pinned @mastra/memory dist
// as JSON for the Rust replay test. The class is reached through a constructed `ObservationalMemory`
// (exported as `p` from the bundle), so no private names are re-exported.
// Usage: node gen_om_async.mjs <path-to-@mastra/memory/dist> <out-dir>
import { mkdirSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { pathToFileURL } from "node:url";

const [distArg, outArg] = process.argv.slice(2);
const dist = resolve(distArg);
const out = resolve(outArg);
mkdirSync(out, { recursive: true });
const { p: ObservationalMemory } = await import(pathToFileURL(join(dist, "src-CHDmfrJu.js")).href);

// Each case: observation bufferTokens (absent, 0 or a number), the threshold passed as the last
// argument (absent for none), and the record boundary / in-process boundary the trigger reads.
const cases = [
	{ name: "below first interval", current: 199, buffer: 200, threshold: undefined, db: 0, mem: 0 },
	{ name: "crosses first interval", current: 200, buffer: 200, threshold: undefined, db: 0, mem: 0 },
	{ name: "same interval as db boundary", current: 399, buffer: 200, threshold: undefined, db: 200, mem: 0 },
	{ name: "next interval past db boundary", current: 400, buffer: 200, threshold: undefined, db: 200, mem: 0 },
	{ name: "in-process boundary dominates db", current: 450, buffer: 200, threshold: undefined, db: 0, mem: 400 },
	{ name: "in-process boundary crossed", current: 600, buffer: 200, threshold: undefined, db: 0, mem: 400 },
	{ name: "ramp not reached keeps full interval", current: 779, buffer: 200, threshold: 1000, db: 700, mem: 0 },
	{ name: "ramp reached, halved interval, same slot", current: 780, buffer: 200, threshold: 1000, db: 700, mem: 0 },
	{ name: "ramp halved crosses half interval", current: 800, buffer: 200, threshold: 1000, db: 700, mem: 0 },
	{ name: "zero threshold disables ramp", current: 200, buffer: 200, threshold: 0, db: 0, mem: 0 },
	{ name: "buffer disabled with false", current: 10000, buffer: false, threshold: undefined, db: 0, mem: 0 },
	{ name: "buffer absent", current: 10000, buffer: undefined, threshold: undefined, db: 0, mem: 0 },
	{ name: "fractional buffer", current: 100.5, buffer: 33.5, threshold: undefined, db: 67, mem: 0 },
];

const outputs = [];
for (const c of cases) {
	const observation = c.buffer === undefined ? { messageTokens: 1000 } : { messageTokens: 1000, bufferTokens: c.buffer };
	const om = new ObservationalMemory({ observation, reflection: {} });
	const coordinator = om.buffering;
	const lockKey = coordinator.getLockKey("thread-1", "resource-1");
	const bufKey = coordinator.getObservationBufferKey(lockKey);
	coordinator.constructor.setObservationBoundary(bufKey, c.mem);
	const record = { id: "rec-1", lastBufferedAtTokens: c.db, isBufferingObservation: false };
	const output = coordinator.shouldTriggerAsyncObservation(c.current, lockKey, record, undefined, c.threshold);
	outputs.push({
		name: c.name,
		input: {
			currentTokens: c.current,
			bufferTokens: om.observationConfig.bufferTokens ?? null,
			messageTokensThreshold: c.threshold ?? null,
			dbBoundaryTokens: c.db,
			memBoundaryTokens: c.mem,
		},
		output,
	});
}

writeFileSync(join(out, "async_trigger.json"), `${JSON.stringify(outputs, null, 1)}\n`);
console.log(`wrote ${outputs.length} trigger cases`);
