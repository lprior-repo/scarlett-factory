// Captures the degenerate-repetition detector and observation-text sanitizers of the pinned @mastra/memory
// dist as JSON for `tests/om_degenerate_replay.rs`:
//   - `analyzeDegenerateRepetition` / `detectDegenerateRepetition` (dist src-CHDmfrJu.js: collapseBoundedLineRuns,
//     analyzeDegenerateRepetition, detectDegenerateRepetition);
//   - `sanitizeObservationLines` (truncates lines over MAX_OBSERVATION_LINE_CHARS with the ` … [truncated]` marker);
//   - `stripEphemeralAnchorIds` (removes `[O1]` / `[O1-N2]` anchors at line starts).
// The scratch copy of the dist gets one extra export line appended; the pinned dist is never written to.
// Usage: node gen_om_degenerate.mjs <path-to-@mastra/memory/dist> <out-dir>
import { appendFileSync, cpSync, mkdirSync, mkdtempSync, symlinkSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { pathToFileURL } from "node:url";
import { tmpdir } from "node:os";

const [distArg, outArg] = process.argv.slice(2);
const dist = resolve(distArg);
const out = resolve(outArg);
mkdirSync(out, { recursive: true });

const scratch = mkdtempSync(join(process.env.TMPDIR ?? tmpdir(), "om-degenerate-"));
cpSync(dist, scratch, { recursive: true });
symlinkSync(resolve(dist, "../../.."), join(scratch, "node_modules"), "dir");
const entry = join(scratch, "src-CHDmfrJu.js");
appendFileSync(
	entry,
	"\nexport { analyzeDegenerateRepetition as __analyze, detectDegenerateRepetition as __detect, sanitizeObservationLines as __sanitize, stripEphemeralAnchorIds as __strip };\n",
);
const mod = await import(pathToFileURL(entry).href);
const { __analyze, __detect, __sanitize, __strip } = mod;

const repeatLine = (line, n) => Array.from({ length: n }, () => line).join("\n");
const cycle = (lines, n) => Array.from({ length: n }, (_, i) => lines[i % lines.length]).join("\n");

const LONG = [
	"The user asked about the deployment checklist and the assistant listed steps.",
	"Reviewed the migration plan; the rollback window is still open for the team.",
	"Confirmed the staging database snapshot finished and the checksums matched.",
	"Noted the flaky integration test on the billing path, retry policy unchanged.",
	"Agreed to revisit the observation budget once the reflector threshold settles.",
];

// Analysis inputs. The detector only fires past 2000 chars; below that every flag is forced false.
const analysisTexts = {
	short: "a short observation\nanother line",
	// Distinct long lines: no duplicates, no flag.
	distinct: Array.from({ length: 60 }, (_, i) => `observation number ${String(i).padStart(3, "0")} recorded at step`).join("\n"),
	// One long line repeated consecutively: collapsed to a single line, below the 2000-char eligibility.
	collapsedRun: repeatLine(LONG[0], 60),
	// Five long lines cycled non-consecutively: line detector fires (duplicates > 50%).
	lineCycle: cycle(LONG, 60),
	// Consecutive identical run plus a unique tail: collapse path with window detector quiet.
	collapsible: repeatLine("header line for the collapse case, padded to be long enough", 3) + "\n" + "x".repeat(2100),
	// Alternating short lines past the 10000-char run budget: short-line detector fires.
	shortAlternating: cycle(["ok", "no"], 4000) + "\n" + "tail line that is long enough to count for the windowing logic here",
	// Repeated long line with distinct neighbours, exercising window duplication.
	windowRepeat: Array.from({ length: 50 }, (_, i) => `${LONG[i % 2]} variant ${i % 2}`).join("\n"),
};
const analysisOut = {};
for (const [name, text] of Object.entries(analysisTexts)) {
	const a = __analyze(text);
	analysisOut[name] = {
		input: text,
		windowText: a.windowText,
		totalWindows: a.totalWindows,
		duplicateWindows: a.duplicateWindows,
		topWindow: a.topWindow,
		topWindowCount: a.topWindowCount,
		totalCountedLines: a.totalCountedLines,
		duplicateLines: a.duplicateLines,
		windowFired: a.windowFired,
		lineFired: a.lineFired,
		shortLineFired: a.shortLineFired,
		detect: __detect(text),
	};
}

const longLine = "L".repeat(10_000 + 5);
const surrogateLine = "a".repeat(9999) + "🙂".repeat(3); // index 9999 is a high surrogate: safeSlice backs up one unit.
const sanitizeOut = [
	{ name: "empty", input: "" },
	{ name: "no long lines", input: "one\ntwo" },
	{ name: "long line truncated", input: `short\n${longLine}\nend` },
	{ name: "surrogate boundary", input: `${surrogateLine}\nafter` },
].map((c) => ({ ...c, output: __sanitize(c.input) }));

const stripInputs = [
	"",
	"[O1] first observation\n  [O2-N3] indented\nno anchor here [O4]",
	"text [O1] mid-line stays\n[O10-N12]\tTabbed\n",
];
const stripOut = stripInputs.map((input) => ({ input, output: __strip(input) }));

writeFileSync(
	join(out, "degenerate.json"),
	JSON.stringify({ analysis: analysisOut, sanitize: sanitizeOut, strip: stripOut }, null, "\t") + "\n",
);
console.log("wrote", join(out, "degenerate.json"));
