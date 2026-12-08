// Captures the pinned original @mastra/memory OM helpers as JSONL for the Rust replay tests.
// Usage: node gen_om_capture.mjs <path-to-@mastra/memory/dist> <out-dir>
// The installed bundle keeps the token estimator and reflector prompt private, so a temporary
// copy of the bundle is written next to it with the private helpers re-exported; it is deleted after use.
import { copyFileSync, readFileSync, writeFileSync, mkdirSync, unlinkSync } from "node:fs";
import { join, resolve } from "node:path";
import { pathToFileURL } from "node:url";

const [distArg, outArg] = process.argv.slice(2);
const dist = resolve(distArg);
const out = resolve(outArg);
mkdirSync(out, { recursive: true });
const bundle = join(dist, "src-CHDmfrJu.js");
const tmp = join(dist, "__om_capture_tmp.js");
const src = readFileSync(bundle, "utf8");
const privateNames = [
	"estimateTokenCount",
	"validateCompression",
	"buildReflectorSystemPrompt",
	"buildReflectorPrompt",
	"parseReflectorOutput",
	"formatObserverMessage",
	"buildObserverRequestMessage",
	"calculateDynamicThreshold",
	"resolveBufferTokens",
	"resolveBlockAfter",
	"resolveRetentionFloor",
	"resolveActivationRatio",
	"buildObserverOutputFormat",
	"OBSERVER_EXTRACTION_INSTRUCTIONS",
	"OBSERVER_GUIDELINES",
	"COMPRESSION_GUIDANCE",
	"stripObservationGroups",
	"parseObservationGroups",
	"wrapInObservationGroup",
];
writeFileSync(tmp, `${src}\nexport { ${privateNames.join(", ")} };\n`);
let m;
try {
	m = await import(pathToFileURL(tmp).href);
} finally {
	unlinkSync(tmp);
}

const tokenInputs = [
	"",
	"hello",
	"Hello, world!",
	"  indented line\n    second line\n\nthird",
	"The quick brown fox jumps over the lazy dog.",
	"user_id=42 retries:3 ratio=0.75",
	"12345678901234567890",
	"日本語のテキストです。カタカナ",
	"中文字符测试",
	"Größe Äpfel Öl Übung",
	"Éléphant ça été à Łódź",
	"Привет, мир! Это тест.",
	"Καλημέρα κόσμε",
	"emoji 🙂🙂 and text",
	"a\tb\u00a0c\u3000d",
	"```ts\nconst x = foo(bar, { a: 1 });\n```",
	"https://example.com/path?query=1&b=2",
	"x".repeat(200),
];
const tokens = tokenInputs.map((input) => ({ input, tokens: m.estimateTokenCount(input) }));

const toolCases = [];
const reflectorCases = [];
const reflectorOpts = [
	{ observations: "* 🔴 (2026-01-01) user likes tea\n", manualPrompt: undefined, level: 0, skipHints: false },
	{ observations: "* 🟡 (2026-01-02) plan deploy\n", manualPrompt: "focus on deploy", level: 1, skipHints: true },
	{ observations: "", manualPrompt: undefined, level: 2, skipHints: false },
];
for (const c of reflectorOpts) {
	reflectorCases.push({
		name: `system:${c.level}`,
		output: m.buildReflectorSystemPrompt(undefined, []),
	});
	reflectorCases.push({
		name: `user:${c.level}:${c.skipHints}`,
		output: m.buildReflectorPrompt(c.observations, c.manualPrompt, c.level, c.skipHints, [], undefined),
	});
}
const compressionCases = [0, 1, 2, 3, 4, 5, 6, 7, 8].map((_, i) => {
	const reflected = [100, 4000, 40000, 40001, 51200, 1, 0, 3, 2][i];
	return { reflectedTokens: reflected, targetThreshold: 40000, output: m.validateCompression(reflected, 40000) };
});

const thresholdCases = [];
const thresholdArgs = [
	[30000, 0], [30000, 10000], [{ min: 30000, max: 70000 }, 0], [{ min: 30000, max: 70000 }, 10000],
	[{ min: 30000, max: 70000 }, 40000], [{ min: 30000, max: 70000 }, 90000], [{ min: 30000, max: 70000 }, 12345.6],
];
for (const [t, cur] of thresholdArgs) thresholdCases.push({ fn: "calculateDynamicThreshold", args: [t, cur], output: m.calculateDynamicThreshold(t, cur) ?? null });
const bufferCases = [[false, 20000], [undefined, 20000], [0.25, 20000], [0.3333, 7], [1, 20000], [0, 20000], [5000, 20000], [0.5, { min: 20000, max: 30000 }], [99.5, 20000], [1.5, 20000]];
for (const [b, t] of bufferCases) thresholdCases.push({ fn: "resolveBufferTokens", args: [b, t], output: m.resolveBufferTokens(b, t) ?? null });
const blockCases = [[undefined, 20000], [1.5, 20000], [1, 20000], [2, { min: 20000, max: 30000 }], [100, 20000], [99.99, 20000], [0.5, 20000], [1.25, 7]];
for (const [b, t] of blockCases) thresholdCases.push({ fn: "resolveBlockAfter", args: [b, t], output: m.resolveBlockAfter(b, t) ?? null });
const floorCases = [[0.5, 20000], [0, 20000], [1, 20000], [2, 20000], [1000, 20000], [999.5, 20000], [-3, 100], [7000, 1]];
for (const [b, t] of floorCases) thresholdCases.push({ fn: "resolveRetentionFloor", args: [b, t], output: m.resolveRetentionFloor(b, t) ?? null });
const ratioCases = [[0.5, 20000], [2, 20000], [1000, 20000], [5000, 4000], [-1, 20000], [1000, 0]];
for (const [b, t] of ratioCases) thresholdCases.push({ fn: "resolveActivationRatio", args: [b, t], output: m.resolveActivationRatio(b, t) ?? null });
writeFileSync(join(out, "thresholds.json"), JSON.stringify(thresholdCases, null, 1) + "\n");

writeFileSync(join(out, "tokens.json"), JSON.stringify(tokens, null, 1) + "\n");
writeFileSync(join(out, "reflector_prompts.json"), JSON.stringify(reflectorCases, null, 1) + "\n");
writeFileSync(join(out, "compression.json"), JSON.stringify(compressionCases, null, 1) + "\n");

// Exact prompt text the Rust reflector and observer prompts include verbatim.
mkdirSync(join(out, "prompts"), { recursive: true });
writeFileSync(join(out, "prompts", "observer-extraction-instructions.txt"), m.OBSERVER_EXTRACTION_INSTRUCTIONS);
writeFileSync(join(out, "prompts", "observer-guidelines.txt"), m.OBSERVER_GUIDELINES);
writeFileSync(join(out, "prompts", "observer-output-format.txt"), m.buildObserverOutputFormat([]));
// Live path: Factory never configures reflectionConfig.extractors, so the reflector gets undefined.
writeFileSync(join(out, "prompts", "observer-output-format-live.txt"), m.buildObserverOutputFormat(undefined));
writeFileSync(join(out, "prompts", "reflector-system-live.txt"), m.buildReflectorSystemPrompt(undefined, undefined));
for (const level of [1, 2, 3, 4]) writeFileSync(join(out, "prompts", `compression-guidance-${level}.txt`), m.COMPRESSION_GUIDANCE[level]);
writeFileSync(join(out, "prompts", "reflector-system-empty.txt"), m.buildReflectorSystemPrompt(undefined, []));

// Observation-group tag handling: stripObservationGroups/parseObservationGroups replay.
const groupInputs = [
	"plain line\n\n\n\nnext",
	'<observation-group id="a1" range="O1-O2">\n* 🔴 one\n</observation-group>\n\n\n\nafter',
	'<observation-group id="a1" range="O1-O2" kind="reflection">\nbody\n</observation-group>\n<observation-group id="b2" range="O3-O4">\n* 🟡 two\n</observation-group>',
	'<observation-group id="outer" range="O1-O5">\nlead\n<observation-group id="inner" range="O2-O3">\nnested\n</observation-group>\n</observation-group>',
	'<observation-group id="open" range="O1-O2">\nunterminated group\n* 🟢 tail',
	'pre\n<observation-group id="x" range="O1">\nno close\n<observation-group id="y" range="O2">\nclosed\n</observation-group>',
	'<observation-groupX id="a" range="O1">\nnot a tag\n</observation-group>',
	'<observation-group id="a" range="O1"\nmissing close bracket</observation-group>',
	'<observation-group id="noRange">\nno range attribute\n</observation-group>\n<observation-group id="ok" range="O9">\nyes\n</observation-group>',
	"",
];
const groupCases = groupInputs.map((input) => ({
	input,
	strip: m.stripObservationGroups(input),
	parse: m.parseObservationGroups(input).map((g) => ({ id: g.id, range: g.range, kind: g.kind ?? null, content: g.content })),
}));
groupCases.push({
	input: "wrapped",
	wrap: m.wrapInObservationGroup("  * 🔴 wrapped body  \n", "O1-O2", "fixedid", [], "reflection"),
});
groupCases.push({
	input: "reflector-with-groups",
	reflector: m.buildReflectorPrompt('<observation-group id="a" range="O1-O2">\n* 🔴 kept\n</observation-group>\n\n\n\n* 🟡 flat', "focus", 1, false, [], undefined),
});
writeFileSync(join(out, "observation_groups.json"), JSON.stringify(groupCases, null, 1) + "\n");

console.log(`tokens=${tokens.length} reflector=${reflectorCases.length} compression=${compressionCases.length}`);
