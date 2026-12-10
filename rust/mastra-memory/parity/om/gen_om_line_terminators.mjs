// Captures the degenerate-repetition helpers and the observation-group scanner of the pinned @mastra/memory dist
// as JSON for `tests/om_line_terminator_replay.rs`. Inputs mix `\n`, `\r`, `\r\n`, U+2028, U+2029, BOM, U+0085,
// no-break spaces and a seeded fuzz corpus, because the dist's line-start checks differ from JS `^` with the `m`
// flag: they look only at `\n`.
//   - analyzeDegenerateRepetition / detectDegenerateRepetition / sanitizeObservationLines / stripEphemeralAnchorIds
//     (dist src-CHDmfrJu.js: 27665-27832, 25455, 25875);
//   - parseObservationGroups / stripObservationGroups (dist src-CHDmfrJu.js: 31021-31041).
// Usage: node gen_om_line_terminators.mjs <path-to-@mastra/memory/dist> <out-file>
import { appendFileSync, cpSync, mkdtempSync, symlinkSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { pathToFileURL } from "node:url";
import { tmpdir } from "node:os";

const [distArg, outArg] = process.argv.slice(2);
const dist = resolve(distArg);
const outFile = resolve(outArg);

const scratch = mkdtempSync(join(process.env.TMPDIR ?? tmpdir(), "om-line-terminators-"));
cpSync(dist, scratch, { recursive: true });
symlinkSync(resolve(dist, "../../.."), join(scratch, "node_modules"), "dir");
const entry = join(scratch, "src-CHDmfrJu.js");
appendFileSync(
	entry,
	"\nexport { analyzeDegenerateRepetition as __analyze, detectDegenerateRepetition as __detect, sanitizeObservationLines as __sanitize, stripEphemeralAnchorIds as __strip, parseObservationGroups as __parseGroups, stripObservationGroups as __stripGroups };\n",
);
const { __analyze, __detect, __sanitize, __strip, __parseGroups, __stripGroups } = await import(pathToFileURL(entry).href);

// Deterministic PRNG (mulberry32) so the corpus is reproducible.
let seed = 0x5eed1234;
const rand = () => {
	seed = (seed + 0x6d2b79f5) | 0;
	let t = Math.imul(seed ^ (seed >>> 15), 1 | seed);
	t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
	return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
};
const pick = (items) => items[Math.floor(rand() * items.length)];

const TERMINATORS = ["\n", "\r\n", "\r", "\u2028", "\u2029", "\n\n", "\n\n\n", "\u2028\n", "\r\n\r\n", " \n", "\t\n", "\n\r"];
const PIECES = [
	"<observation-group",
	'<observation-group id="O1" range="1:2">',
	'<observation-group id="O2" range="3:4" kind="reflection">',
	"</observation-group>",
	'<observation-group id="" range="x">',
	'<observation-group\tid="O3" range="5:6">',
	'<observation-group\u00a0id="O4" range="7:8">',
	'<observation-group id="O5" range="9:9"',
	'<observation-group id="O6" range="1:1" kind="">',
	">",
	"[O1]",
	" [O2-N3] ",
	"[O10-N12]\t",
	"[O1]\u2028",
	"\u2028[O7]",
	"\u00a0[O8]",
	"\u0085[O9]",
	"\ufeff",
	"\ufeffBOM ",
	"\u0085",
	"Date: 2024-01-01",
	"Date:",
	"<div>",
	'<p class="x">',
	"</p>",
	"* 🔴 (14:00) observation text here",
	"- short",
	"1. item",
	"_range: `1:2`_",
	"## Group `x`",
	"##  Group ",
	"  ",
	"\t",
	"a",
	"é",
	"😀",
	"x".repeat(40),
	"<observations>",
	"</observations>",
	"<current-task>",
	'<OBSERVATION-GROUP id="O1" range="1">',
	'\u2028<observation-group id="O7" range="1:1">\u2028',
	'\r<observation-group id="O8" range="2:2">',
	'\u2029<observation-group id="O9" range="2:2">',
	'<observation-group id="O10" range="2:2">',
	'id="O11" range="1:1"',
	'"',
];

const randomText = () => {
	const count = 1 + Math.floor(rand() * 40);
	let text = "";
	for (let i = 0; i < count; i++) {
		text += pick(PIECES);
		if (i + 1 < count) text += pick(TERMINATORS);
	}
	return text;
};

// Repetition inputs: a few lines repeated under mixed terminators, long enough to reach the detectors.
const repeatedText = () => {
	const lines = Array.from({ length: 2 + Math.floor(rand() * 3) }, () => pick(PIECES.filter((p) => p.length > 1)).repeat(1 + Math.floor(rand() * 2)));
	const reps = 30 + Math.floor(rand() * 90);
	const parts = [];
	for (let i = 0; i < reps; i++) {
		parts.push(lines[Math.floor(rand() * lines.length)]);
	}
	return parts.map((line, i) => (i + 1 < parts.length ? line + pick(TERMINATORS) : line)).join("");
};

const fixed = {
	bomGroup: '\uFEFF<observation-group id="O1" range="1:2">\nbody\n</observation-group>',
	bomOnly: "\uFEFF",
	crBeforeOpen: 'text\r<observation-group id="O1" range="1:2">\nbody\n</observation-group>',
	crlfGroups: '<observation-group id="O1" range="1:2">\r\nfirst\r\n</observation-group>\r\n\r\n\r\n<observation-group id="O2" range="3:4">\r\nsecond\r\n</observation-group>',
	lsOpenUnclosed: 'a\u2028<observation-group id="O1" range="1:2">\nbody',
	lineStartUnclosed: 'a\n<observation-group id="O1" range="1:2">\nbody\n\n\n\nafter',
	nestedAfterCr: '<observation-group id="O1" range="1:2">\r<observation-group id="O2" range="3:4">\nx\n</observation-group>\n</observation-group>',
	nestedAfterLs: '<observation-group id="O1" range="1:2">\u2028\n<observation-group id="O2" range="3:4">\nx\n</observation-group>\n</observation-group>',
	nestedAfterLf: '<observation-group id="O1" range="1:2">\n<observation-group id="O2" range="3:4">\nx\n</observation-group>\n</observation-group>',
	anchorsAfterCr: "\r[O1] text\r[O2-N3] more\n[O4] line\u2028[O5] ls\u2029[O6] ps",
	anchorsAfterLs: "a\u2028[O1] keeps\n\u2028[O2-N2] keeps\n [O3]\n\t[O4-N5]\t\nend",
	anchorNbsp: "\u00a0[O1] nbsp\n\u0085[O2] nel\n\ufeff[O3] bom",
	anchorsCrLf: "[O1] one\r\n[O2-N3]\r\n  [O4]  \r\n",
	crInsideWindowRepeat: Array.from({ length: 60 }, (_, i) => `* 🔴 (14:0${i % 3}) repeated observation text line\r${i % 2 === 0 ? "" : "\u2028"}`).join("\n"),
	lsLinesNotSplit: Array.from({ length: 80 }, () => "short observation line\u2028").join("\n"),
	crLines: Array.from({ length: 80 }, (_, i) => `distinct line number ${i} with padding\r`).join(""),
	longLineCr: `${"L".repeat(9999)}\r${"M".repeat(12)}\n${"N".repeat(10_005)}`,
	longLineSurrogate: `${"a".repeat(9999)}🙂🙂\nafter`,
	emptyText: "",
	shortTags: "<p>\r</p>\n<p>\u2028</p>\n<Date: x>\n</p>",
	alternatingShort: Array.from({ length: 4000 }, (_, i) => (i % 2 ? "no" : "ok")).join("\n") + "\n" + "tail line long enough to count for the windowing logic here",
};

const fuzzTexts = [];
for (let i = 0; i < 300; i++) fuzzTexts.push(randomText());
for (let i = 0; i < 60; i++) fuzzTexts.push(repeatedText());

const inputs = [...Object.entries(fixed).map(([name, input]) => ({ name, input })), ...fuzzTexts.map((input, i) => ({ name: `fuzz-${i}`, input }))];

const utf16 = (text) => Array.from({ length: text.length }, (_, i) => text.charCodeAt(i));

const cases = inputs.map(({ name, input }) => {
	const a = __analyze(input);
	const groups = __parseGroups(input);
	return {
		name,
		input,
		analysis: {
			windowText: a.windowText,
			totalWindows: a.totalWindows,
			duplicateWindows: a.duplicateWindows,
			topWindow: utf16(a.topWindow),
			topWindowCount: a.topWindowCount,
			totalCountedLines: a.totalCountedLines,
			duplicateLines: a.duplicateLines,
			windowFired: a.windowFired,
			lineFired: a.lineFired,
			shortLineFired: a.shortLineFired,
		},
		detect: __detect(input),
		sanitize: __sanitize(input),
		anchorStrip: __strip(input),
		groupStrip: __stripGroups(input),
		groupParse: groups.map((group) => ({
			id: group.id,
			range: group.range,
			kind: group.kind ?? null,
			content: group.content,
		})),
	};
});

writeFileSync(outFile, JSON.stringify(cases, null, "\t") + "\n");
console.log(`wrote ${cases.length} cases to ${outFile}`);
