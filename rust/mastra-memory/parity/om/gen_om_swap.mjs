// Captures `swapBufferedToActive` and `appendBufferedObservations` from the pinned @mastra/pg dist
// against a disposable Postgres, as JSON for the Rust replay test. The store is the real
// `PostgresStore`; each case seeds one observational-memory row, drives the swap or append, and
// records the row before and after, plus the swap result.
// Usage: node gen_om_swap.mjs <path-to-@mastra/pg/dist/index.js> <connection-string> <out-dir>
import { mkdirSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { pathToFileURL } from "node:url";

const [pgArg, connArg, outArg] = process.argv.slice(2);
const out = resolve(outArg);
mkdirSync(out, { recursive: true });

// Freeze the clock the dist reads (`new Date()` with no arguments) so the no-timestamp fallback
// is reproducible. Only the no-argument constructor and `now` are pinned; parsing is unchanged.
const FIXED_NOW = "2026-12-01T12:00:00.000Z";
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

const { PostgresStore } = await import(pathToFileURL(resolve(pgArg)).href);

const store = new PostgresStore({ id: "om-swap-capture", connectionString: connArg, schemaName: "public" });
await store.init();
const memory = await store.getStore("memory");

let THREAD = "";
let RESOURCE = "";
const POLICY = { messageTokensThreshold: 1000, activationRatio: 0.6 };
const T0 = "2026-12-01T10:00:00.000Z";

function chunk(id, cycleId, messageTokens, tokenCount, observations, lastObservedAt, extra = {}) {
	return {
		id,
		cycleId,
		observations,
		tokenCount,
		messageIds: extra.messageIds ?? [`m-${id}`],
		messageTokens,
		lastObservedAt,
		createdAt: T0,
		suggestedContinuation: extra.suggestedContinuation,
		currentTask: extra.currentTask,
	};
}

// Each scenario seeds a record, then runs one operation. `kind` is "swap" or "append".
const scenarios = [
	{
		name: "swap: over-boundary chunk accepted within overshoot",
		kind: "swap",
		chunks: [chunk("c1", "cy1", 500, 40, "obs one", "2026-12-01T09:00:00.000Z"), chunk("c2", "cy2", 300, 30, "obs two", "2026-12-01T09:05:00.000Z")],
		pending: 1000,
		force: false,
	},
	{
		name: "swap: force max activation takes the over-boundary chunk",
		kind: "swap",
		chunks: [chunk("c1", "cy1", 700, 50, "forced", "2026-12-01T09:00:00.000Z"), chunk("c2", "cy2", 200, 20, "tail", "2026-12-01T09:05:00.000Z")],
		pending: 900,
		force: true,
	},
	{
		name: "swap: caller lastObservedAt overrides chunk boundary",
		kind: "swap",
		chunks: [chunk("c1", "cy1", 600, 45, "caller", "2026-12-01T09:00:00.000Z")],
		pending: 800,
		force: false,
		lastObservedAt: "2026-12-01T09:30:00.000Z",
	},
	{
		name: "swap: latest chunk without lastObservedAt falls back to the clock",
		kind: "swap",
		chunks: [chunk("c1", "cy1", 600, 45, "no timestamp", undefined)],
		pending: 800,
		force: false,
	},
	{
		name: "swap: no chunks is empty",
		kind: "swap",
		chunks: [],
		pending: 500,
		force: false,
	},
	{
		name: "append: new chunk stored and cursor advanced",
		kind: "append",
		chunks: [],
		chunkToAppend: { cycleId: "cy-new", observations: "appended", tokenCount: 12.4, messageIds: ["m-a"], messageTokens: 88.6, lastObservedAt: "2026-12-01T09:10:00.000Z", suggestedContinuation: "next", currentTask: "task" },
	},
	{
		name: "append: duplicate cycleId is deduped",
		kind: "append",
		chunks: [chunk("c1", "cy-dup", 100, 10, "orig", "2026-12-01T09:00:00.000Z")],
		chunkToAppend: { cycleId: "cy-dup", observations: "again", tokenCount: 10, messageIds: ["m-b"], messageTokens: 100, lastObservedAt: "2026-12-01T09:20:00.000Z" },
	},
];

async function seed(scenario, index) {
	const id = `om-swap-${index}`;
	const record = {
		id,
		scope: "thread",
		threadId: THREAD,
		resourceId: RESOURCE,
		activeObservations: "",
		originType: "initial",
		config: "{}",
		generationCount: 0,
		pendingMessageTokens: scenario.pending ?? 0,
		totalTokensObserved: 0,
		observationTokenCount: 0,
		observedMessageIds: [],
		bufferedObservationChunks: scenario.chunks,
		isObserving: false,
		isReflecting: false,
		isBufferingObservation: false,
		isBufferingReflection: false,
		lastBufferedAtTokens: 0,
		metadata: {},
		createdAt: new Date(T0),
		updatedAt: new Date(T0),
	};
	await memory.insertObservationalMemoryRecord(record);
	return id;
}

async function readRow(id) {
	const row = await memory.getObservationalMemory(THREAD, RESOURCE);
	return row && row.id === id ? row : null;
}

const outputs = [];
for (const [index, scenario] of scenarios.entries()) {
	// The store returns the earliest row at equal generation, so each scenario gets its own key.
	THREAD = `thread-swap-${index}`;
	RESOURCE = `resource-swap-${index}`;
	const id = await seed(scenario, index);
	const before = await readRow(id);
	let result;
	if (scenario.kind === "swap") {
		result = await memory.swapBufferedToActive({
			id,
			messageTokensThreshold: POLICY.messageTokensThreshold,
			activationRatio: POLICY.activationRatio,
			currentPendingTokens: scenario.pending,
			forceMaxActivation: scenario.force,
			lastObservedAt: scenario.lastObservedAt ? new Date(scenario.lastObservedAt) : undefined,
			bufferedChunks: scenario.chunks.map((c) => ({ id: c.id, messageTokens: c.messageTokens })),
		});
	} else {
		result = { appended: await memory.appendBufferedObservations({ id, chunk: scenario.chunkToAppend }) };
	}
	const after = await readRow(id);
	const pick = (row) =>
		row && {
			activeObservations: row.activeObservations,
			observationTokenCount: row.observationTokenCount,
			pendingMessageTokens: row.pendingMessageTokens,
			bufferedObservationChunks: row.bufferedObservationChunks,
			lastObservedAt: row.lastObservedAt,
		};
	outputs.push({
		name: scenario.name,
		kind: scenario.kind,
		input: {
			pendingMessageTokens: scenario.pending ?? null,
			forceMaxActivation: scenario.force ?? null,
			lastObservedAt: scenario.lastObservedAt ?? null,
			chunk: scenario.chunkToAppend ?? null,
		},
		before: pick(before),
		result,
		after: pick(after),
	});
}

writeFileSync(join(out, "swap.json"), `${JSON.stringify(outputs, null, 1)}\n`);
console.log(`wrote ${outputs.length} swap/append cases`);
await store.close?.();
