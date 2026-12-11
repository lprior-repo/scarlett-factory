// Captures the generation-rollover decision and the buffered-activation text from the pinned @mastra/memory dist
// as JSON for `tests/om_reflection_apply_replay.rs`: `isReflectionApplied` (src-CHDmfrJu.js 36652) and
// `bufferedActivationText` (36659). Both functions are module-private, so their source is sliced out of the dist
// verbatim and evaluated; nothing is re-typed. The dist is read-only.
// Usage: node gen_om_reflection_apply.mjs <path-to-@mastra/memory/dist> <out-file>
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";

const [distArg, outArg] = process.argv.slice(2);
const dist = resolve(distArg);
const out = resolve(outArg);
mkdirSync(dirname(out), { recursive: true });

const source = readFileSync(join(dist, "src-CHDmfrJu.js"), "utf8");

// Slice `function name(...) {...}` from its header to the first closing brace at column 0.
function extractFunction(name) {
	const start = source.indexOf(`function ${name}(`);
	if (start < 0) throw new Error(`${name} not found in dist`);
	const end = source.indexOf("\n}\n", start);
	if (end < 0) throw new Error(`${name} has no closing brace`);
	return source.slice(start, end + 2);
}

const isReflectionApplied = new Function(`${extractFunction("isReflectionApplied")}; return isReflectionApplied;`)();
const bufferedActivationText = new Function(`${extractFunction("bufferedActivationText")}; return bufferedActivationText;`)();

// `returned.supersededBy` has three observable states to the original: absent (undefined), null and a string.
// Only absent-versus-present matters to the rollover check, so each case records which one it used.
function returnedRecord(id, supersededBy) {
	const record = { id };
	if (supersededBy !== "absent") record.supersededBy = supersededBy;
	return record;
}

const applyCases = [
	{ name: "returned-is-new-record", returned: returnedRecord("rec-new", "absent"), newRecordId: "rec-new", reflectedRecordId: "rec-old" },
	{ name: "legacy-adapter-new-generation", returned: returnedRecord("rec-gen2", "absent"), newRecordId: "rec-new", reflectedRecordId: "rec-old" },
	{ name: "legacy-adapter-same-record", returned: returnedRecord("rec-old", "absent"), newRecordId: "rec-new", reflectedRecordId: "rec-old" },
	{ name: "superseded-null-not-applied", returned: returnedRecord("rec-gen2", null), newRecordId: "rec-new", reflectedRecordId: "rec-old" },
	{ name: "superseded-string-not-applied", returned: returnedRecord("rec-gen2", "rec-gen3"), newRecordId: "rec-new", reflectedRecordId: "rec-old" },
];
for (const c of applyCases) {
	c.applied = isReflectionApplied(c.returned, c.newRecordId, c.reflectedRecordId);
}

const activationInputs = [
	{ name: "remainder-follows-blank-line", bufferedReflection: "* 🔴 (14:00) Reflected", observations: "* 🟡 (10:00) A\n* 🟡 (10:01) B\n* 🟢 (10:02) C", reflectedLineCount: 1 },
	{ name: "whole-observations-reflected", bufferedReflection: "* 🔴 (14:00) Reflected", observations: "* 🟡 (10:00) A\n* 🟡 (10:01) B", reflectedLineCount: 2 },
	{ name: "whitespace-remainder-dropped", bufferedReflection: "* 🔴 (14:00) Reflected", observations: "* 🟡 (10:00) A\n   \n\t", reflectedLineCount: 1 },
	{ name: "zero-lines-reflected", bufferedReflection: "* 🔴 (14:00) Reflected", observations: "* 🟡 (10:00) A\n* 🟡 (10:01) B", reflectedLineCount: 0 },
];
for (const c of activationInputs) {
	c.text = bufferedActivationText({
		bufferedReflection: c.bufferedReflection,
		observations: c.observations,
		reflectedLineCount: c.reflectedLineCount,
	});
}

writeFileSync(out, `${JSON.stringify({ applyCases, activationInputs }, null, "\t")}\n`);
for (const c of applyCases) console.log(`${c.name}: applied=${c.applied}`);
for (const c of activationInputs) console.log(`${c.name}: ${JSON.stringify(c.text)}`);
