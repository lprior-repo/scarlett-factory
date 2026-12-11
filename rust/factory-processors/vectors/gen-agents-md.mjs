// Generates vectors/agents-md-vectors.json by executing the shipped @mastra/core dist code.
//
// The injector (`AgentsMDInjector`), its path helpers, the token estimator (`estimateTokenCount`)
// and the signal XML helper (`signalToXmlMarkup`) are copied verbatim from three dist chunks, with
// boundary lines checked, into a temp module that imports only node builtins. Each case then runs
// `processInputStep` against a virtual filesystem, so no host path is read.
//
// Usage: node gen-agents-md.mjs   (MASTRA_CORE_DIST overrides the dist directory)

import { readFileSync, writeFileSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir, homedir } from "node:os";
import { join, dirname } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const DIST = process.env.MASTRA_CORE_DIST ?? join(homedir(), ".cache/tmp/core-orig/package/dist");
const OUT = join(here, "agents-md-vectors.json");

function load(file) {
	return readFileSync(join(DIST, file), "utf8").split("\n");
}

function indexOfLine(lines, predicate, from = 0) {
	for (let i = from; i < lines.length; i++) if (predicate(lines[i])) return i;
	throw new Error("boundary line not found");
}

// First `}` line at or after `start`: the end of a top-level function.
function functionEnd(lines, start) {
	return indexOfLine(lines, (line) => line === "}", start);
}

// Returns the verbatim lines [start, end] (inclusive, 0-based), asserting the boundary text.
function block(lines, startPredicate, endIndex) {
	const start = indexOfLine(lines, startPredicate);
	return lines.slice(start, endIndex + 1).join("\n");
}

const workspace = load("workspace-DFqhWFet.js");
const estimatorStart = indexOfLine(workspace, (line) => line === "const PATTERNS = {");
const extractIndex = indexOfLine(workspace, (line) => line.startsWith("* Extracts a portion of text"));
const estimatorEnd = extractIndex - 2;
if (workspace[estimatorEnd] !== "}" || !workspace[estimatorEnd - 1].startsWith("\treturn tokenCount")) {
	throw new Error("estimator end boundary moved");
}
const estimator = workspace.slice(estimatorStart, estimatorEnd + 1).join("\n");

const signals = load("signals-CqR_iWkg.js");
const normalizeType = block(
	signals,
	(line) => line === "function normalizeSignalType(input) {",
	functionEnd(signals, indexOfLine(signals, (line) => line === "function normalizeSignalType(input) {")),
);
const xmlStart = indexOfLine(signals, (line) => line === "function escapeXml(value) {");
const xmlEnd = functionEnd(signals, indexOfLine(signals, (line) => line === "function signalToXmlMarkup(signal) {"));
const xml = signals.slice(xmlStart, xmlEnd + 1).join("\n");

const registry = load("run-registry-CCh16a_c.js");
const injectorStart = indexOfLine(registry, (line) => line === "// src/processors/tool-result-reminder.ts");
const injectorEnd = indexOfLine(registry, (line) => line === "// src/processors/processors/tool-search-stores.ts") - 1;
if (registry[injectorEnd] !== "};" || !registry[injectorEnd - 1].startsWith("\t}")) {
	throw new Error("injector end boundary moved");
}
const injector = registry.slice(injectorStart, injectorEnd + 1).join("\n");

const moduleSource = [
	`import { stat, readFile, realpath } from "fs/promises";`,
	`import { normalize, resolve, isAbsolute, posix, win32 } from "node:path";`,
	estimator,
	normalizeType,
	xml,
	injector,
	`export { AgentsMDInjector, estimateTokenCount, signalToXmlMarkup };`,
	"",
].join("\n");

const workDir = mkdtempSync(join(process.env.TMPDIR ?? tmpdir(), "agents-md-gen-"));
const modulePath = join(workDir, "agents-md-core.mjs");
writeFileSync(modulePath, moduleSource);
const core = await import(pathToFileURL(modulePath).href);
rmSync(workDir, { recursive: true, force: true });

// Virtual filesystem: `{ "<abs path>": { kind: "dir" } | { kind: "file", text } }`.
const FILE = (text) => ({ kind: "file", text });
const DIR = { kind: "dir" };

function virtualReader(fs) {
	const has = (path) => Object.prototype.hasOwnProperty.call(fs, path);
	return {
		pathExists: (path) => has(path),
		isDirectory: (path) => has(path) && fs[path].kind === "dir",
		readFile: (path) => {
			if (!has(path) || fs[path].kind !== "file") {
				throw Object.assign(new Error(`ENOENT: ${path}`), { code: "ENOENT" });
			}
			return fs[path].text;
		},
	};
}

const call = (id, args, state = "result") => ({
	id,
	role: "assistant",
	content: {
		format: 2,
		parts: [
			{
				type: "tool-invocation",
				toolInvocation: {
					state,
					toolCallId: id,
					toolName: "view",
					args,
					...(state === "result" ? { result: "ok" } : {}),
				},
			},
		],
	},
});

const textMessage = (id, role, text) => ({
	id,
	role,
	content: { format: 2, parts: [{ type: "text", text }] },
});

const signalMessage = (id, path) => ({
	id,
	role: "signal",
	content: { format: 2, parts: [], metadata: { systemReminder: { path, type: "dynamic-agents-md" } } },
});

const lorem = Array.from({ length: 200 }, (_, i) => `line ${i}: lorem ipsum dolor sit amet consectetur`).join("\n");
const cjk = Array.from({ length: 30 }, (_, i) => `日本語のテキスト${i} 🚀 中文说明 emoji 🎉 Ｆｕｌｌ`).join("\n");

const cases = [
	{
		name: "reads an ancestor instruction file for a file path",
		fs: { "/proj": DIR, "/proj/src": DIR, "/proj/AGENTS.md": FILE("Use tabs."), "/proj/src/index.ts": FILE("x") },
		messages: [call("c1", { path: "/proj/src/index.ts" })],
	},
	{
		name: "emits nothing when no instruction file exists",
		fs: { "/proj": DIR, "/proj/src/index.ts": FILE("x") },
		messages: [call("c1", { path: "/proj/src/index.ts" })],
	},
	{
		name: "candidate that is itself an instruction file is used",
		fs: { "/proj": DIR, "/proj/CLAUDE.md": FILE("Claude rules.") },
		messages: [call("c1", { path: "/proj/CLAUDE.md" })],
	},
	{
		name: "instruction file name match is case-insensitive and falls back to reminderText",
		fs: { "/proj": DIR },
		reminderText: "Fallback reminder.",
		messages: [call("c1", { path: "/proj/agents.md" })],
	},
	{
		name: "AGENTS.md wins over CLAUDE.md in the same directory",
		fs: { "/proj": DIR, "/proj/AGENTS.md": FILE("agents"), "/proj/CLAUDE.md": FILE("claude") },
		messages: [call("c1", { path: "/proj/x.ts" })],
	},
	{
		name: "CONTEXT.md is found when the others are absent",
		fs: { "/proj": DIR, "/proj/CONTEXT.md": FILE("context") },
		messages: [call("c1", { path: "/proj/x.ts" })],
	},
	{
		name: "a directory argument starts its own search",
		fs: { "/proj": DIR, "/proj/AGENTS.md": FILE("root"), "/proj/src": DIR, "/proj/src/AGENTS.md": FILE("src") },
		messages: [call("c1", { path: "/proj/src" })],
	},
	{
		name: "nearest ancestor instruction file wins",
		fs: {
			"/proj": DIR,
			"/proj/AGENTS.md": FILE("root"),
			"/proj/a": DIR,
			"/proj/a/AGENTS.md": FILE("near"),
			"/proj/a/b": DIR,
		},
		messages: [call("c1", { path: "/proj/a/b/c.ts" })],
	},
	{
		name: "the latest completed tool call is considered first",
		fs: {
			"/proj": DIR,
			"/proj/a": DIR,
			"/proj/a/AGENTS.md": FILE("A"),
			"/proj/b": DIR,
			"/proj/b/AGENTS.md": FILE("B"),
		},
		messages: [call("c1", { path: "/proj/a/x.ts" }), call("c2", { path: "/proj/b/y.ts" })],
	},
	{
		name: "tool calls that have not completed are ignored",
		fs: { "/proj": DIR, "/proj/AGENTS.md": FILE("root") },
		messages: [call("c1", { path: "/proj/x.ts" }, "call")],
	},
	{
		name: "string args are parsed as JSON",
		fs: { "/proj": DIR, "/proj/src": DIR, "/proj/AGENTS.md": FILE("root") },
		messages: [call("c1", '{"path":"/proj/src/index.ts"}')],
	},
	{
		name: "malformed string args are ignored",
		fs: { "/proj": DIR, "/proj/AGENTS.md": FILE("root") },
		messages: [call("c1", "{bad json")],
	},
	{
		name: "destination is a recognised path field",
		fs: { "/proj": DIR, "/proj/out": DIR, "/proj/out/AGENTS.md": FILE("out rules") },
		messages: [call("c1", { destination: "/proj/out/new.ts" })],
	},
	{
		name: "blank and non-string path fields are skipped",
		fs: { "/proj": DIR, "/proj/AGENTS.md": FILE("root") },
		messages: [call("c1", { path: "   ", file: 5 })],
	},
	{
		name: "a user message already carrying the reminder suppresses it",
		fs: { "/proj": DIR, "/proj/AGENTS.md": FILE("Use tabs.") },
		messages: [
			textMessage(
				"u0",
				"user",
				`<system-reminder path="/proj/AGENTS.md" type="dynamic-agents-md">Use tabs.</system-reminder>`,
			),
			call("c1", { path: "/proj/x.ts" }),
		],
	},
	{
		name: "a signal message with the same metadata path suppresses it",
		fs: { "/proj": DIR, "/proj/AGENTS.md": FILE("Use tabs.") },
		messages: [signalMessage("s0", "/proj/AGENTS.md"), call("c1", { path: "/proj/x.ts" })],
	},
	{
		name: "a differently spelled path to the same file is deduplicated",
		fs: { "/proj": DIR, "/proj/src": DIR, "/proj/AGENTS.md": FILE("Use tabs.") },
		messages: [signalMessage("s0", "/proj/src/../AGENTS.md"), call("c1", { path: "/proj/src/x.ts" })],
	},
	{
		name: "assistant messages do not suppress the reminder",
		fs: { "/proj": DIR, "/proj/AGENTS.md": FILE("Use tabs.") },
		messages: [
			textMessage(
				"a0",
				"assistant",
				`<system-reminder path="/proj/AGENTS.md" type="dynamic-agents-md">Use tabs.</system-reminder>`,
			),
			call("c1", { path: "/proj/x.ts" }),
		],
	},
	{
		name: "an ignored instruction path emits nothing and does not search further",
		fs: { "/proj": DIR, "/proj/a": DIR, "/proj/a/AGENTS.md": FILE("near"), "/proj/AGENTS.md": FILE("root") },
		ignored: ["/proj/a/AGENTS.md"],
		messages: [call("c1", { path: "/proj/a/x.ts" })],
	},
	{
		name: "a long instruction file is truncated at a line break within maxTokens",
		fs: { "/proj": DIR, "/proj/AGENTS.md": FILE(lorem) },
		maxTokens: 40,
		messages: [call("c1", { path: "/proj/x.ts" })],
	},
	{
		name: "CJK and emoji content is truncated by the token estimator",
		fs: { "/proj": DIR, "/proj/AGENTS.md": FILE(cjk) },
		maxTokens: 60,
		messages: [call("c1", { path: "/proj/x.ts" })],
	},
	{
		name: "a whitespace-only instruction file falls back to reminderText",
		fs: { "/proj": DIR, "/proj/AGENTS.md": FILE("  \n\t ") },
		reminderText: "Use the fallback.",
		messages: [call("c1", { path: "/proj/x.ts" })],
	},
	{
		name: "a whitespace-only instruction file with no reminderText emits nothing",
		fs: { "/proj": DIR, "/proj/AGENTS.md": FILE("  \n") },
		messages: [call("c1", { path: "/proj/x.ts" })],
	},
	{
		name: "the search does not leave basePath for a path outside the root",
		fs: { "/proj": DIR, "/other": DIR, "/other/AGENTS.md": FILE("other") },
		basePath: "/proj",
		messages: [call("c1", { path: "/other/x.ts" })],
	},
	{
		name: "the search stops at basePath and never reads ancestors above it",
		fs: { "/AGENTS.md": FILE("root"), "/proj": DIR, "/proj/src": DIR },
		basePath: "/proj",
		messages: [call("c1", { path: "/proj/src/x.ts" })],
	},
	{
		name: "a relative path resolves against basePath",
		fs: { "/proj": DIR, "/proj/src": DIR, "/proj/AGENTS.md": FILE("Use tabs.") },
		basePath: "/proj",
		messages: [call("c1", { path: "src/x.ts" })],
	},
	{
		name: "a Windows drive path is searched with Windows path semantics",
		fs: { "C:/proj": DIR, "C:/proj/src": DIR, "C:/proj/AGENTS.md": FILE("win") },
		messages: [call("c1", { path: "C:/proj/src/index.ts" })],
	},
	{
		name: "the same instruction file from two calls is emitted once",
		fs: { "/proj": DIR, "/proj/src": DIR, "/proj/AGENTS.md": FILE("Use tabs.") },
		messages: [call("c1", { path: "/proj/src/a.ts" }), call("c2", { path: "/proj/src/b.ts" })],
	},
];

function lonelySurrogate(text) {
	return /[\uD800-\uDBFF](?![\uDC00-\uDFFF])|(?<![\uD800-\uDBFF])[\uDC00-\uDFFF]/.test(text);
}

const vectors = [];
for (const testCase of cases) {
	const emitted = [];
	const messages = testCase.messages;
	const processor = new core.AgentsMDInjector({
		...virtualReader(testCase.fs),
		reminderText: testCase.reminderText,
		maxTokens: testCase.maxTokens,
		getIgnoredInstructionPaths: () => testCase.ignored ?? [],
		getBasePath: () => testCase.basePath,
	});
	const messageList = { get: { all: { db: () => messages } } };
	await processor.processInputStep({
		messageList,
		sendSignal: (signal) => emitted.push(signal),
	});
	for (const signal of emitted) {
		if (lonelySurrogate(signal.contents)) {
			throw new Error(`case "${testCase.name}" produced a lone surrogate; keep it out of the vectors`);
		}
	}
	vectors.push({
		name: testCase.name,
		input: {
			fs: testCase.fs,
			messages,
			maxTokens: testCase.maxTokens ?? 1000,
			reminderText: testCase.reminderText ?? null,
			basePath: testCase.basePath ?? null,
			ignored: testCase.ignored ?? [],
		},
		expected: { emitted },
	});
}

const estimatorTexts = [
	"",
	"hello world",
	"  \n  indented",
	"\n\n",
	"a\n\tb",
	"line1\r\nline2",
	"Ärger über Straße",
	"ß ẞ",
	"éèêë łódź",
	"Привет мир Ж",
	"αβγ ς",
	"👍🏽🎉 🚀🚀",
	"日本語のテキスト🚀 中文",
	"ひらがなカタカナ",
	"12345678",
	"a.b.c/d-e_f",
	"x".repeat(100),
	"ＦＵＬＬ ｗｉｄｔｈ",
	"\u00a0\u00a0x",
	"\ufeff a",
	"a\u0085b",
	"a\u2028b",
	"dotless ı",
	"abc😀def",
];
const estimatorVectors = estimatorTexts.map((text) => ({ text, tokens: core.estimateTokenCount(text) }));

const markupCases = [
	{ tagName: "system-reminder", attributes: { type: "dynamic-agents-md", path: "/a&b/\"c\"<d>/AGENTS.md" }, contents: "x" },
	{ tagName: "system-reminder", attributes: { path: "/p", type: "t", skipped: null }, contents: "" },
	{ tagName: "system-reminder", attributes: undefined, contents: "a </System-Reminder > b </system-reminder\n> & <x>" },
	{ tagName: "custom.tag-1", attributes: { "a.b": 1 }, contents: "1 < 2" },
	{ tagName: "1bad", attributes: {}, contents: "x" },
	{ tagName: "ok", attributes: { "bad name": "v" }, contents: "x" },
];
const markupVectors = markupCases.map((input) => {
	try {
		return { input, markup: core.signalToXmlMarkup({ type: "reactive", ...input }) };
	} catch {
		return { input, threw: true };
	}
});

writeFileSync(
	OUT,
	`${JSON.stringify(
		{
			source: "@mastra/core 1.87.0 dist: run-registry-CCh16a_c.js (AgentsMDInjector), workspace-DFqhWFet.js (estimateTokenCount), signals-CqR_iWkg.js (signalToXmlMarkup)",
			estimator: estimatorVectors,
			markup: markupVectors,
			cases: vectors,
		},
		null,
		"\t",
	)}\n`,
);
console.log(`wrote ${vectors.length} cases to ${OUT}`);
