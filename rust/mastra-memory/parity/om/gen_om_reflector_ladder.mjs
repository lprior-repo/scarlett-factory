// Captures `ReflectorRunner.call` (the escalating compression ladder, src-CHDmfrJu.js 36784-36950) from the
// pinned @mastra/memory dist as JSON for `tests/om_reflector_ladder_replay.rs`.
//
// The real `call` runs unchanged. Only the agent is replaced: `createAgent` returns a scripted fake whose
// `stream(prompt)` records the prompt it was given and replays the next scripted reply. Every prompt the
// original sends is therefore captured byte-for-byte, along with the level it was built for.
// Streaming markers are not exercised (`streamContext` is undefined), matching the Rust port's scope.
// generateAnchorId (30989) is random in the original, so crypto.getRandomValues is frozen as in
// gen_om_reflector_output.mjs. The pinned dist is never written to.
// Usage: node gen_om_reflector_ladder.mjs <path-to-@mastra/memory/dist> <out-file>
import { appendFileSync, cpSync, mkdirSync, mkdtempSync, symlinkSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { pathToFileURL } from "node:url";
import { tmpdir } from "node:os";

const [distArg, outArg] = process.argv.slice(2);
const dist = resolve(distArg);
const out = resolve(outArg);
mkdirSync(dirname(out), { recursive: true });

const scratch = mkdtempSync(join(process.env.TMPDIR ?? tmpdir(), "om-reflector-ladder-"));
cpSync(dist, scratch, { recursive: true });
symlinkSync(resolve(dist, "../../.."), join(scratch, "node_modules"), "dir");
const entry = join(scratch, "src-CHDmfrJu.js");
appendFileSync(
	entry,
	"\nexport { ReflectorRunner as __RR, TokenCounter as __TC };\n",
);

Object.defineProperty(globalThis.crypto, "getRandomValues", {
	configurable: true,
	writable: true,
	value: (array) => {
		for (let i = 0; i < array.length; i++) array[i] = i;
		return array;
	},
});

const { __RR: ReflectorRunner, __TC: TokenCounter } = await import(pathToFileURL(entry).href);

const usage = (inputTokens, outputTokens) => ({
	inputTokens,
	outputTokens,
	totalTokens: inputTokens + outputTokens,
});

const observationsSmall = [
	"* 🔴 (14:00) User prefers tabs over spaces",
	"* 🟡 (14:05) Build uses cargo with locked deps",
	"* 🟢 (14:10) Deploy target is the staging cluster",
].join("\n");

const observationsLarge = Array.from({ length: 40 }, (_, i) =>
	`* 🟡 (09:${String(i).padStart(2, "0")}) Investigated module ${i} while tracing the parser regression`,
).join("\n");

const compressed = (observations) =>
	`<observations>\n${observations}\n</observations>\n<current-task>\nFinish the parser\n</current-task>\n<suggested-response>\nContinue with the parser tests\n</suggested-response>`;

const SHORT = compressed("* 🔴 (14:00) User prefers tabs");
const LONG = compressed(
	Array.from({ length: 12 }, (_, i) => `* 🟡 (10:${String(i).padStart(2, "0")}) Long reflection line ${i} with padding words`).join("\n"),
);
const DEGENERATE_PAIR = [
	"* 🟡 (10:00) The user asked about the deployment checklist and the assistant listed steps.",
	"* 🟡 (10:01) Reviewed the migration plan; the rollback window is still open for the team.",
];
const DEGENERATE = `<observations>\n${Array.from({ length: 60 }, () => DEGENERATE_PAIR).flat().join("\n")}\n</observations>`;
const EMPTY = "<observations>\n</observations>";

const cases = [
	{
		name: "first-attempt-under-threshold",
		observations: observationsSmall,
		manualPrompt: null,
		threshold: 10000,
		startLevel: null,
		skipContinuationHints: false,
		replies: [{ text: SHORT, totalUsage: usage(100, 20) }],
	},
	{
		name: "oversized-escalates-to-next-level",
		observations: observationsLarge,
		manualPrompt: null,
		threshold: 60,
		startLevel: null,
		skipContinuationHints: false,
		replies: [
			{ text: LONG, totalUsage: usage(900, 300) },
			{ text: SHORT, totalUsage: usage(950, 40) },
		],
	},
	{
		name: "degenerate-then-valid",
		observations: observationsLarge,
		manualPrompt: null,
		threshold: 10000,
		startLevel: null,
		skipContinuationHints: false,
		replies: [
			{ text: DEGENERATE, totalUsage: usage(900, 800) },
			{ text: SHORT, totalUsage: usage(910, 30) },
		],
	},
	{
		name: "empty-persists-to-max-level",
		observations: observationsSmall,
		manualPrompt: null,
		threshold: 10000,
		startLevel: null,
		skipContinuationHints: false,
		replies: [
			{ text: EMPTY, totalUsage: usage(80, 5) },
			{ text: EMPTY, totalUsage: usage(80, 5) },
			{ text: EMPTY, totalUsage: usage(80, 5) },
			{ text: EMPTY, totalUsage: usage(80, 5) },
		],
	},
	{
		name: "degenerate-from-start-level-two",
		observations: observationsLarge,
		manualPrompt: "Keep the tabs decision",
		threshold: 10000,
		startLevel: 2,
		skipContinuationHints: true,
		replies: [
			{ text: DEGENERATE, totalUsage: usage(700, 600) },
			{ text: DEGENERATE, totalUsage: usage(700, 600) },
			{ text: DEGENERATE, totalUsage: usage(700, 600) },
		],
	},
	{
		name: "never-under-threshold-returns-last-at-max",
		observations: observationsLarge,
		manualPrompt: null,
		threshold: 1,
		startLevel: null,
		skipContinuationHints: false,
		replies: [
			{ text: LONG, totalUsage: usage(900, 300) },
			{ text: LONG, totalUsage: usage(900, 280) },
			{ text: LONG, totalUsage: usage(900, 260) },
			{ text: SHORT, totalUsage: usage(900, 240) },
		],
	},
];

const results = [];
for (const testCase of cases) {
	const prompts = [];
	let index = 0;
	const fakeAgent = {
		id: `reflector-fake-${testCase.name}`,
		stream: async (prompt) => {
			prompts.push(prompt);
			const reply = testCase.replies[index++];
			if (!reply) throw new Error(`script exhausted for ${testCase.name} at attempt ${index}`);
			return {
				getFullOutput: async () => ({
					text: reply.text,
					totalUsage: reply.totalUsage,
					finishReason: "stop",
				}),
			};
		},
	};

	class ScriptedRunner extends ReflectorRunner {
		createAgent() {
			return fakeAgent;
		}
	}

	const runner = new ScriptedRunner({
		reflectionConfig: { maxRetries: 0, modelSettings: {}, providerOptions: undefined, extractors: [] },
		observationConfig: {},
		tokenCounter: new TokenCounter(),
		resolveModel: undefined,
		storage: undefined,
		scope: undefined,
		buffering: undefined,
		emitDebugEvent: () => {},
		persistMarkerToStorage: async () => {},
		persistMarkerToMessage: async () => {},
		getCompressionStartLevel: () => 0,
		mastra: undefined,
		memory: undefined,
		hooks: undefined,
		trackBackgroundWork: (work) => work,
	});

	let expected;
	try {
		const output = await runner.call(
			testCase.observations,
			testCase.manualPrompt,
			undefined,
			testCase.threshold,
			undefined,
			testCase.skipContinuationHints,
			testCase.startLevel ?? undefined,
			undefined,
			undefined,
			undefined,
			"fake-reflector-model",
			undefined,
			undefined,
			undefined,
		);
		expected = {
			result: {
				observations: output.observations,
				suggestedContinuation: output.suggestedContinuation ?? null,
				usage: output.usage ?? null,
			},
		};
	} catch (error) {
		expected = { error: error instanceof Error ? error.message : String(error) };
	}
	expected.prompts = prompts;
	expected.attempts = prompts.length;
	results.push({
		name: testCase.name,
		input: {
			observations: testCase.observations,
			manualPrompt: testCase.manualPrompt,
			threshold: testCase.threshold,
			startLevel: testCase.startLevel,
			skipContinuationHints: testCase.skipContinuationHints,
			replies: testCase.replies,
		},
		expected,
	});
	console.error(`${testCase.name}: attempts=${expected.attempts} ${expected.error ? `error=${expected.error}` : `observations=${JSON.stringify(expected.result.observations)}`}`);
}

writeFileSync(out, `${JSON.stringify({ cases: results }, null, "\t")}\n`);
