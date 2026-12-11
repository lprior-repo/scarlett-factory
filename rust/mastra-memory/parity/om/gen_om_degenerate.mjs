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

const analysisTexts = {
	short: "a short observation\nanother line",
	distinct: Array.from({ length: 60 }, (_, i) => `observation number ${String(i).padStart(3, "0")} recorded at step`).join("\n"),
	collapsedRun: repeatLine(LONG[0], 60),
	lineCycle: cycle(LONG, 60),
	collapsible: repeatLine("header line for the collapse case, padded to be long enough", 3) + "\n" + "x".repeat(2100),
	shortAlternating: cycle(["ok", "no"], 4000) + "\n" + "tail line that is long enough to count for the windowing logic here",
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
const surrogateLine = "a".repeat(9999) + "🙂".repeat(3);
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
