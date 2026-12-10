// Captures the observe-side buffer activation trigger (`ObservationalMemory.activate`, the
// `checkThreshold` branch) from the pinned @mastra/memory dist as JSON for the Rust replay test.
// The class is reached through its exported `p` (ObservationalMemory). Storage is a mock whose
// head record carries one buffered chunk; the swap returns that chunk's cycle, so the marker the
// dist writes through `writer.custom` reports the `triggeredBy` it chose. Date.now is fixed.
// Usage: node gen_om_observe_activation.mjs <path-to-@mastra/memory/dist> <out-dir>
import { mkdirSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { pathToFileURL } from "node:url";

const [distArg, outArg] = process.argv.slice(2);
const dist = resolve(distArg);
const out = resolve(outArg);
mkdirSync(out, { recursive: true });
const { p: ObservationalMemory } = await import(pathToFileURL(join(dist, "src-CHDmfrJu.js")).href);

const NOW = 1_800_000_000_000;
const MINUTE = 60_000;
const HOUR = 60 * MINUTE;
Date.now = () => NOW;

const OPENAI = { provider: "openai", modelId: "gpt-4o" };
const ANTHROPIC = { provider: "anthropic", modelId: "claude-sonnet" };

const assistant = (createdAt, parts, metadata) => ({
	id: `a-${createdAt}`,
	role: "assistant",
	createdAt,
	content: { format: 2, parts: parts ?? [{ type: "text", text: "reply", createdAt }], metadata },
});
const user = (createdAt) => ({
	id: `u-${createdAt}`,
	role: "user",
	createdAt,
	content: { format: 2, parts: [{ type: "text", text: "question" }] },
});

// `messageTokens` huge keeps the threshold gate closed unless the trigger fires first.
const HIGH = 1e9;
const LOW = 1;
const base = { messageTokens: HIGH, activateAfterIdle: "1h", activateOnProviderChange: false, hasChunks: true, checkThreshold: true, actor: ANTHROPIC, messages: [] };

const cases = [
	{ name: "threshold gate closed", ...base, messages: [user(NOW - MINUTE)] },
	{ name: "threshold passes, no ttl", ...base, messageTokens: LOW, activateAfterIdle: false, messages: [user(NOW - MINUTE)] },
	{ name: "ttl exactly at 1h", ...base, messages: [assistant(NOW - HOUR)] },
	{ name: "ttl one ms short", ...base, messages: [assistant(NOW - HOUR + 1)] },
	{ name: "ttl beats gate closed", ...base, activateAfterIdle: "5m", messages: [assistant(NOW - 6 * MINUTE)] },
	{ name: "map anthropic 1h expired", ...base, activateAfterIdle: { default: "auto", anthropic: "1h" }, actor: ANTHROPIC, messages: [assistant(NOW - 2 * HOUR)] },
	{ name: "map default auto gemini 24h not expired", ...base, activateAfterIdle: { default: "auto", anthropic: "1h" }, actor: { provider: "google", modelId: "gemini-3.5-flash" }, messages: [assistant(NOW - 2 * HOUR)] },
	{ name: "map without default unlisted provider", ...base, activateAfterIdle: { anthropic: "1h" }, actor: { provider: "google", modelId: "g" }, messages: [assistant(NOW - 5 * HOUR)] },
	{ name: "auto anthropic 5m expired", ...base, activateAfterIdle: "auto", actor: ANTHROPIC, messages: [assistant(NOW - 6 * MINUTE)] },
	{ name: "auto openai gpt-5.5 1h boundary", ...base, activateAfterIdle: "auto", actor: { provider: "openai", modelId: "gpt-5.5" }, messages: [assistant(NOW - HOUR)] },
	{ name: "provider change beats ttl", ...base, activateOnProviderChange: true, messages: [assistant(NOW - 2 * HOUR, undefined, OPENAI)] },
	{ name: "provider change flag off, ttl applies", ...base, activateOnProviderChange: false, messages: [assistant(NOW - 2 * HOUR, undefined, OPENAI)] },
	{ name: "same provider new model id", ...base, activateOnProviderChange: true, actor: { provider: "google", modelId: "gemini-b" }, messages: [assistant(NOW - MINUTE, undefined, { provider: "google", modelId: "gemini-a" })] },
	{ name: "bare persisted modelId equals actor", ...base, activateOnProviderChange: true, messages: [assistant(NOW - MINUTE, undefined, { modelId: "claude-sonnet" })] },
	{ name: "step-start model wins over metadata", ...base, activateOnProviderChange: true, messages: [assistant(NOW - MINUTE, [{ type: "step-start", model: "anthropic/claude-sonnet" }, { type: "text", text: "r", createdAt: NOW - MINUTE }], OPENAI)] },
	{ name: "dotted provider base compares equal", ...base, activateOnProviderChange: true, actor: { provider: "openai", modelId: "gpt-5.5" }, messages: [assistant(NOW - MINUTE, [{ type: "step-start", model: "openai.responses/gpt-5.5" }, { type: "text", text: "r" }])] },
	{ name: "data parts skipped for activity", ...base, messages: [assistant(NOW - 2 * HOUR, [{ type: "text", text: "r", createdAt: NOW - 2 * HOUR }, { type: "data-om-status", createdAt: NOW - MINUTE }])] },
	{ name: "createdAt zero is falsy", ...base, messages: [assistant(0, [{ type: "text", text: "r" }])] },
	{ name: "latest assistant wins over stale", ...base, messages: [assistant(NOW - 2 * HOUR), assistant(NOW - MINUTE)] },
	{ name: "user after assistant ignored", ...base, messages: [assistant(NOW - 2 * HOUR), user(NOW - MINUTE)] },
	{ name: "no buffered chunks never activates", ...base, hasChunks: false, activateAfterIdle: "5m", messages: [assistant(NOW - 2 * HOUR)] },
	{ name: "checkThreshold off activates", ...base, checkThreshold: false, messages: [user(NOW - MINUTE)] },
	{ name: "part createdAt null is zero", ...base, messages: [assistant(NOW - MINUTE, [{ type: "text", text: "r", createdAt: null }])] },
	{ name: "part createdAt numeric string coerces", ...base, messages: [assistant(NOW - MINUTE, [{ type: "text", text: "r", createdAt: String(NOW - 2 * HOUR) }])] },
	{ name: "part createdAt padded numeric string", ...base, messages: [assistant(NOW - MINUTE, [{ type: "text", text: "r", createdAt: `  ${NOW - 2 * HOUR}\n` }])] },
	{ name: "part createdAt hex string", ...base, messages: [assistant(NOW - MINUTE, [{ type: "text", text: "r", createdAt: `0x${(NOW - 2 * HOUR).toString(16)}` }])] },
	{ name: "part createdAt non-numeric string is NaN", ...base, messages: [assistant(NOW - 2 * HOUR, [{ type: "text", text: "r", createdAt: "soon" }])] },
	{ name: "part createdAt Infinity string never expires", ...base, messages: [assistant(NOW - 2 * HOUR, [{ type: "text", text: "r", createdAt: "Infinity" }])] },
	{ name: "part createdAt float inside ttl", ...base, messages: [assistant(NOW - 2 * HOUR, [{ type: "text", text: "r", createdAt: NOW - HOUR + 0.5 }])] },
	{ name: "part createdAt true is one", ...base, messages: [assistant(NOW - MINUTE, [{ type: "text", text: "r", createdAt: true }])] },
	{ name: "part createdAt false is zero", ...base, messages: [assistant(NOW - MINUTE, [{ type: "text", text: "r", createdAt: false }])] },
	{ name: "part createdAt empty string is zero", ...base, messages: [assistant(NOW - MINUTE, [{ type: "text", text: "r", createdAt: "" }])] },
	{ name: "part createdAt object is NaN", ...base, messages: [assistant(NOW - 2 * HOUR, [{ type: "text", text: "r", createdAt: { at: NOW - 2 * HOUR } }])] },
	{ name: "part createdAt one-element array unwraps", ...base, messages: [assistant(NOW - MINUTE, [{ type: "text", text: "r", createdAt: [NOW - 2 * HOUR] }])] },
	{ name: "part createdAt two-element array is NaN", ...base, messages: [assistant(NOW - 2 * HOUR, [{ type: "text", text: "r", createdAt: [NOW - 2 * HOUR, 1] }])] },
	{ name: "part createdAt zero is a value", ...base, messages: [assistant(NOW - MINUTE, [{ type: "text", text: "r", createdAt: 0 }])] },
	{ name: "falsy part skipped", ...base, messages: [assistant(NOW - MINUTE, [{ type: "text", text: "r", createdAt: NOW - 2 * HOUR }, false])] },
	{ name: "primitive part skipped", ...base, messages: [assistant(NOW - MINUTE, [{ type: "text", text: "r", createdAt: NOW - 2 * HOUR }, 5])] },
	{ name: "null part type is not data", ...base, messages: [assistant(NOW - MINUTE, [{ type: null, text: "r", createdAt: NOW - 2 * HOUR }])] },
	{ name: "non-string part type throws", ...base, messages: [assistant(NOW - MINUTE, [{ type: 5, text: "r", createdAt: NOW - 2 * HOUR }])] },
	{ name: "string content falls back to message createdAt", ...base, messages: [{ id: "a-str", role: "assistant", createdAt: NOW - 2 * HOUR, content: "hello" }] },
	{ name: "null content falls back to message createdAt", ...base, messages: [{ id: "a-null", role: "assistant", createdAt: NOW - 2 * HOUR, content: null }] },
	{ name: "content without parts throws", ...base, messages: [{ id: "a-noparts", role: "assistant", createdAt: NOW - 2 * HOUR, content: { format: 2 } }] },
	{ name: "string parts fall back to message createdAt", ...base, messages: [{ id: "a-strparts", role: "assistant", createdAt: NOW - 2 * HOUR, content: { format: 2, parts: "ab" } }] },
];

const outputs = [];
for (const c of cases) {
	const observation = { bufferTokens: false, messageTokens: c.messageTokens };
	const om = new ObservationalMemory({
		observation,
		reflection: {},
		scope: "thread",
		activateAfterIdle: c.activateAfterIdle,
		activateOnProviderChange: c.activateOnProviderChange,
	});
	const chunk = { cycleId: "cycle-1", messageTokens: 100, observationTokens: 50, messageCount: 1, observations: "obs" };
	const head = {
		id: "rec-1",
		threadId: "t-1",
		resourceId: "r-1",
		lastBufferedAtTokens: 0,
		pendingMessageTokens: 0,
		observationTokenCount: 0,
		generationCount: 0,
		bufferedObservationChunks: c.hasChunks ? [chunk] : undefined,
	};
	const storage = {
		getObservationalMemory: async () => ({ ...head }),
		getThreadById: async () => null,
		setPendingMessageTokens: async () => undefined,
		setBufferingObservationFlag: async () => undefined,
		swapBufferedToActive: async () => ({
			retired: false,
			activatedCycleIds: ["cycle-1"],
			perChunk: [{ cycleId: "cycle-1", messageTokens: 100, observationTokens: 50, messageCount: 1, observations: "obs" }],
			messageTokensActivated: 100,
			observationTokensActivated: 50,
			messagesActivated: 1,
			observations: "obs",
		}),
	};
	om.storage = storage;
	let marker;
	const writer = { custom: (m) => { marker = m; return Promise.resolve(); } };
	let status;
	const getStatus = om.getStatus.bind(om);
	om.getStatus = async (o) => {
		const s = await getStatus(o);
		status = { pendingTokens: s.pendingTokens, threshold: s.threshold };
		return s;
	};
	let result;
	try {
		result = await om.activate({
			threadId: "t-1",
			resourceId: "r-1",
			record: { ...head },
			messages: c.messages,
			checkThreshold: c.checkThreshold,
			currentModel: c.actor,
			writer,
		});
	} catch (error) {
		result = { activated: false, error };
	}
	outputs.push({
		name: c.name,
		config: {
			activateAfterIdle: c.activateAfterIdle,
			activateOnProviderChange: c.activateOnProviderChange,
			messageTokens: c.messageTokens,
			hasChunks: c.hasChunks,
			checkThreshold: c.checkThreshold,
		},
		actor: c.actor,
		messages: c.messages,
		now: NOW,
		status: status ?? null,
		expected: {
			activated: result.activated === true,
			triggeredBy: marker?.data?.triggeredBy ?? null,
			error: result.error !== undefined,
		},
	});
}

writeFileSync(join(out, "observe_activation.json"), `${JSON.stringify(outputs, null, 1)}\n`);
console.log(`wrote ${outputs.length} activation cases`);
