// Captures the two clock-dependent `lastObservedAt` sites of the pinned @mastra/memory dist as JSON
// for the Rust replay test:
//   - `AsyncBufferObservationStrategy.process` (empty observations: `new Date()`; otherwise the newest
//     message `createdAt` plus one millisecond, `getMaxMessageTimestamp` falling back to `new Date()`);
//   - `ObservationalMemory.wrapObservations` in resource scope (`lastObservedAt ?? new Date()`).
// The bundle exports only `p` (ObservationalMemory). The strategy class is reached through a scratch
// copy of the dist with one extra export line appended; the pinned dist is never written to.
// The no-argument `Date` constructor is frozen so the fallback is reproducible.
// Usage: node gen_om_clock.mjs <path-to-@mastra/memory/dist> <out-dir>
import { appendFileSync, cpSync, mkdirSync, mkdtempSync, symlinkSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { pathToFileURL } from "node:url";
import { tmpdir } from "node:os";

const [distArg, outArg] = process.argv.slice(2);
const dist = resolve(distArg);
const out = resolve(outArg);
mkdirSync(out, { recursive: true });

const FIXED_NOW = "2026-12-01T12:00:00.000Z";
const NOW_MS = Date.parse(FIXED_NOW);
const RealDate = Date;
globalThis.Date = class extends RealDate {
	constructor(...args) {
		if (args.length === 0) super(FIXED_NOW);
		else super(...args);
	}
	static now() {
		return new RealDate(FIXED_NOW).getTime();
	}
};

const scratch = mkdtempSync(join(process.env.TMPDIR ?? tmpdir(), "om-clock-"));
cpSync(dist, scratch, { recursive: true });
// The bundle imports its packages by bare name; resolve them through the pinned tree's node_modules.
symlinkSync(resolve(dist, "../../.."), join(scratch, "node_modules"), "dir");
const entry = join(scratch, "src-CHDmfrJu.js");
appendFileSync(entry, "\nexport { ObservationStrategy as __ObservationStrategy };\n");
const { p: ObservationalMemory, __ObservationStrategy: ObservationStrategy } = await import(
	pathToFileURL(entry).href
);

const T0 = "2026-12-01T10:00:00.000Z";
const T1 = "2026-12-01T10:00:05.000Z";
const T0_MS = Date.parse(T0);
const T1_MS = Date.parse(T1);

// Each case: the message `createdAt` values as the dist sees them (a Date, or undefined when absent).
const processCases = [
	{ name: "empty observations stamp now", observations: "", created: [T0_MS] },
	{ name: "newest createdAt plus one ms", observations: "obs", created: [T0_MS, T1_MS] },
	{ name: "no createdAt falls back to now plus one", observations: "obs", created: [undefined] },
	{ name: "epoch createdAt is falsy and skipped", observations: "obs", created: [0, T0_MS] },
	{ name: "all epoch createdAt falls back to now", observations: "obs", created: [0] },
	{ name: "absent createdAt mixed with set", observations: "obs", created: [undefined, T1_MS, undefined] },
];

const processOut = [];
for (const c of processCases) {
	const om = new ObservationalMemory({ observation: { messageTokens: 1000 }, reflection: {} });
	const messages = c.created.map((ms, i) => ({
		id: `m${i + 1}`,
		role: "user",
		content: { format: 2, parts: [{ type: "text", text: "hi" }] },
		createdAt: ms === undefined ? undefined : new Date(ms),
	}));
	const strategy = ObservationStrategy.create(om, {
		cycleId: "cycle-1",
		threadId: "thread-1",
		resourceId: "resource-1",
		messages,
	});
	const result = await strategy.process({ observations: c.observations }, "");
	processOut.push({
		name: c.name,
		input: {
			observations: c.observations,
			createdMs: c.created.map((ms) => ms ?? null),
		},
		lastObservedAtMs: result.lastObservedAt.getTime(),
	});
}

// `wrapObservations` resource scope: the boundary before a new thread section is `lastObservedAt`, or
// the frozen now when absent. The expected value is read back from the boundary text the dist writes.
const resourceCases = [
	{ name: "absent lastObservedAt uses now", lastObservedMs: null },
	{ name: "given lastObservedAt is used", lastObservedMs: T1_MS },
];
const resourceOut = [];
for (const c of resourceCases) {
	const om = new ObservationalMemory({ scope: "resource", observation: { messageTokens: 1000 }, reflection: {} });
	const lastObservedAt = c.lastObservedMs === null ? undefined : new Date(c.lastObservedMs);
	const text = await om.wrapObservations(
		"- 🔴 a fact",
		"<thread id=\"thread-0\">\n- older\n</thread>",
		"thread-1",
		lastObservedAt,
		undefined,
	);
	const match = /--- message boundary \((.+?)\) ---/.exec(text);
	if (!match) throw new Error(`${c.name}: no boundary written`);
	resourceOut.push({
		name: c.name,
		input: { lastObservedMs: c.lastObservedMs },
		boundaryMs: Date.parse(match[1]),
	});
}

const doc = { nowMs: NOW_MS, process: processOut, resourceBoundary: resourceOut };
writeFileSync(join(out, "clock.json"), `${JSON.stringify(doc, null, 1)}\n`);
console.log(`wrote ${processOut.length} process and ${resourceOut.length} boundary cases`);
