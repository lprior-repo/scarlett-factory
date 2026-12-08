// Captures `parseReflectorOutput` (no extractors) and the observation-group reconciliation it calls, from the
// pinned @mastra/memory dist, as JSON for `tests/om_reflector_output_replay.rs`:
//   - parseReflectorOutput (src-CHDmfrJu.js 36519) with scripted model responses;
//   - reconcileObservationGroupsFromReflection (31129), deriveObservationGroupProvenance (31110),
//     combineObservationGroupRanges (31066) driven directly.
// generateAnchorId (30989) is random in the original, so crypto.getRandomValues is replaced with a counter
// (bytes 0..7 -> "0001020304050607") in the scratch copy. The pinned dist is never written to.
// Usage: node gen_om_reflector_output.mjs <path-to-@mastra/memory/dist> <out-dir>
import { appendFileSync, cpSync, mkdirSync, mkdtempSync, symlinkSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { pathToFileURL } from "node:url";
import { tmpdir } from "node:os";

const [distArg, outArg] = process.argv.slice(2);
const dist = resolve(distArg);
const out = resolve(outArg);
mkdirSync(out, { recursive: true });

const scratch = mkdtempSync(join(process.env.TMPDIR ?? tmpdir(), "om-reflector-output-"));
cpSync(dist, scratch, { recursive: true });
symlinkSync(resolve(dist, "../../.."), join(scratch, "node_modules"), "dir");
const entry = join(scratch, "src-CHDmfrJu.js");
appendFileSync(
	entry,
	"\nexport { parseReflectorOutput as __parse, reconcileObservationGroupsFromReflection as __reconcile, combineObservationGroupRanges as __combine, deriveObservationGroupProvenance as __derive };\n",
);

// Freeze generateAnchorId: bytes become their index, so the id is always 0001020304050607.
Object.defineProperty(globalThis.crypto, "getRandomValues", {
	configurable: true,
	writable: true,
	value: (array) => {
		for (let i = 0; i < array.length; i++) array[i] = i;
		return array;
	},
});

const { __parse, __reconcile, __combine } = await import(pathToFileURL(entry).href);

const ANCHOR_ID = "0001020304050607";

const group = (id, range, content) => `<observation-group id="${id}" range="${range}">\n${content}\n</observation-group>`;
const SOURCE_TWO = [
	group("O1", "1:4", "* 🔴 (14:00) User prefers tabs over spaces"),
	group("O2", "5:9", "* 🟡 (14:10) Build uses cargo with locked deps"),
].join("\n\n");
const SOURCE_NON_NUMERIC = [
	group("O1", "a:b", "* 🔴 (09:00) Alpha note"),
	group("O2", "5:9", "* 🟡 (09:10) Beta note"),
].join("\n\n");
const SOURCE_NO_RANGES = "<observation-group id=\"O1\">\n* orphan\n</observation-group>";

const repeat = (line, n) => Array.from({ length: n }, () => line).join("\n");

const cases = [
	{
		name: "plain-sections-no-source",
		output:
			"<observations>\n* 🔴 (14:00) User prefers tabs\n* 🟡 (14:05) Build uses cargo\n</observations>\n<current-task>\nFinish the parser\n</current-task>\n<suggested-response>\nContinue with the parser tests\n</suggested-response>",
		source: null,
	},
	{
		name: "ephemeral-anchors-stripped",
		output: "<observations>\n[O1] * 🔴 (14:00) keep this\n[O2-N3] line two\n</observations>",
		source: null,
	},
	{
		name: "list-items-fallback",
		output: "- 🔴 (09:00) first item\n- 🟡 (09:01) second\nnot a list",
		source: null,
	},
	{
		name: "degenerate-repetition",
		output: repeat("* 🟡 (10:00) same line repeated", 40),
		source: null,
	},
	{
		name: "empty-observations-with-source",
		output: "<observations></observations>",
		source: SOURCE_TWO,
	},
	{
		name: "derived-groups-from-headings",
		output:
			"<observations>\n## Group `O1`\n_range: `1:4`_\n\n* 🔴 (14:00) User prefers tabs over spaces\n\n## Group `O2`\n_range: `5:9`_\n\n* 🟡 (14:10) Build uses cargo with locked deps\n</observations>",
		source: SOURCE_TWO,
	},
	{
		name: "derived-group-with-contributing-source",
		output: "## Group `O2`\n\n* line from O1\n* line from O2",
		source: group("O1", "1:4", "* line from O1") + "\n\n" + group("O2", "5:9", "* line from O2"),
	},
	{
		name: "fallback-wrap-numeric-span",
		output: "* 🔴 (15:00) plain bullets",
		source: SOURCE_TWO,
	},
	{
		name: "fallback-wrap-non-numeric-span",
		output: "* 🔴 (15:30) plain bullets again",
		source: SOURCE_NON_NUMERIC,
	},
	{
		name: "source-without-ranges",
		output: "<observations>* z</observations>",
		source: SOURCE_NO_RANGES,
	},
	{
		name: "malformed-extracted-values-json",
		output: '<extracted-values>{"a": </extracted-values>\n<observations>\n* 🔴 (16:00) kept\n</observations>',
		source: null,
	},
	{
		name: "extracted-values-not-object",
		output: "<extracted-values>[1,2]</extracted-values>\n<observations>* x</observations>",
		source: null,
	},
	{
		name: "extracted-values-placeholder-ignored",
		output:
			"<extracted-values>Write only the extracted values JSON object here.</extracted-values>\n<observations>* y</observations>",
		source: null,
	},
	{
		name: "extracted-values-object-accepted",
		output: '<extracted-values>{"k":"v"}</extracted-values>\n<observations>* w</observations>',
		source: null,
	},
];

const results = cases.map((c) => {
	const parsed = __parse(c.output, c.source ?? undefined);
	return {
		...c,
		anchorId: ANCHOR_ID,
		expected: {
			observations: parsed.observations,
			degenerate: parsed.degenerate === true,
			suggestedContinuation: parsed.suggestedContinuation ?? null,
			extractionFailures: (parsed.extractionFailures ?? []).map((failure) => ({
				slug: failure.slug,
				// JSON.parse messages are V8 wording; only the explicit non-object message is compared verbatim.
				error: failure.error === "extracted-values must contain a JSON object." ? failure.error : null,
			})),
		},
	};
});

// Direct reconcile and range-combine probes, kept separate from the parse path.
const reconcileProbes = [
	{ name: "reconcile-no-source-groups", content: "* a", source: SOURCE_NO_RANGES },
	{ name: "reconcile-empty-content", content: "   ", source: SOURCE_TWO },
	{ name: "reconcile-fallback", content: "* b", source: SOURCE_TWO },
];
const reconcileOut = reconcileProbes.map((p) => ({
	...p,
	anchorId: ANCHOR_ID,
	expected: __reconcile(p.content, p.source) ?? null,
}));

const comboProbes = [
	{ name: "combine-numeric", ranges: ["1:4", "5:9"] },
	{ name: "combine-reversed-pair", ranges: ["9:5", "2:3"] },
	{ name: "combine-non-numeric", ranges: ["a:b", "5:9"] },
	{ name: "combine-dedupe-and-empty-segments", ranges: ["1:4, 1:4 ,", "7:8"] },
	{ name: "combine-unsafe-integer", ranges: ["9007199254740993:9007199254740995"] },
];
const comboOut = comboProbes.map((p) => ({ ...p, expected: __combine(p.ranges.map((range) => ({ range }))) }));

writeFileSync(
	join(out, "reflector_output.json"),
	JSON.stringify({ anchorId: ANCHOR_ID, cases: results, reconcile: reconcileOut, combine: comboOut }, null, "\t") + "\n",
);
console.log(`wrote ${results.length} parse cases, ${reconcileOut.length} reconcile probes, ${comboOut.length} combine probes`);
