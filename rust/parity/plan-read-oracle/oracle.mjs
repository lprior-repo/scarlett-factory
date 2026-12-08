// Records the shipped plan-read behaviour: the real LocalFilesystem from the pinned Mastra install
// plus the route's own gate, error-to-status mapping and body shape (routes-*.mjs READ_AGENT_PLAN_ROUTE).
// Usage: node oracle.mjs <shipped-h2 dir> <workspace dir> <outside-dir> <out.json>
import { createRequire } from "node:module";
import { createHash } from "node:crypto";
import { readFileSync, writeFileSync } from "node:fs";
import { pathToFileURL } from "node:url";

const [shipped, ws, outside, outFile] = process.argv.slice(2);
const req = createRequire(`${shipped}/package.json`);
const core = await import(pathToFileURL(req.resolve("@mastra/core/workspace")).href);
const { LocalFilesystem } = core;

// Verbatim from the shipped route (routes-BZIBhu2P.mjs, isPlanPath).
const PLANS_DIRECTORY = ".mastracode/plans/";
function isPlanPath(path) {
	if (!path.startsWith(PLANS_DIRECTORY)) return false;
	if (!path.endsWith(".md")) return false;
	if (path.includes("\\") || path.includes("\0")) return false;
	return path.slice(18).split("/").every((segment) => segment.length > 0 && segment !== "." && segment !== "..");
}

const CASES = [
	// valid
	".mastracode/plans/feature.md",
	".mastracode/plans/sub/deep.md",
	".mastracode/plans/utf8.md",
	".mastracode/plans/latin1.md",
	".mastracode/plans/empty.md",
	".mastracode/plans/big.md",
	// missing and wrong type
	".mastracode/plans/nope.md",
	".mastracode/plans/deep/nope/x.md",
	".mastracode/plans/dir.md",
	".mastracode/plans/dirlink.md",
	".mastracode/plans/feature.md/x.md",
	// internal links (must resolve)
	".mastracode/plans/absin.md",
	".mastracode/plans/absdir/deep.md",
	".mastracode/plans/linkdir/deep.md",
	".mastracode/plans/alias.md",
	".mastracode/plans/chain1.md",
	".mastracode/plans/toroot.md",
	// dangling
	".mastracode/plans/dangle.md",
	".mastracode/plans/absdang.md",
	".mastracode/plans/absnowhere.md",
	// escapes
	".mastracode/plans/escape.md",
	".mastracode/plans/escdir/secret.md",
	".mastracode/plans/dangout.md",
	".mastracode/plans/absout.md",
	// loops
	".mastracode/plans/loop.md",
	".mastracode/plans/ping.md",
	// permissions
	".mastracode/plans/noperm.md",
	// route gate rejections
	"../outside/secret.md",
	"/etc/passwd.md",
	".mastracode/plans/feature.txt",
	".mastracode/plans/a\\b.md",
	".mastracode/plans/x\0.md",
	".mastracode/plans//feature.md",
	".mastracode/plans/./feature.md",
	".mastracode/plans/../plans/feature.md",
	".mastracode/plans/sub/",
];

function errInfo(e) {
	return { name: e?.name ?? typeof e, code: e?.code ?? null, message: e?.message ?? String(e), status: e?.status ?? e?.details?.status ?? null };
}

// handleError (routes-BZIBhu2P.mjs): status = apiError.status || details.status || 500; message = apiError.message.
function routeError(e) {
	return { status: e.status || e.details?.status || 500, body: { error: e.message } };
}

function digest(text) {
	return { length: Buffer.byteLength(text, "utf8"), sha256: createHash("sha256").update(text).digest("hex") };
}

const fs = new LocalFilesystem({ basePath: ws });
const results = [];
for (const path of CASES) {
	const rec = { path, planPath: isPlanPath(path) };
	if (!rec.planPath) {
		rec.route = { status: 400, body: { error: "Invalid plan path" } };
		results.push(rec);
		continue;
	}
	let exists;
	try {
		exists = { value: await fs.exists(path) };
	} catch (e) {
		exists = { error: errInfo(e) };
	}
	rec.exists = exists;
	if (exists.error) {
		rec.route = routeError(exists.error);
	} else if (!exists.value) {
		rec.route = { status: 404, body: { error: `Plan file "${path}" not found` } };
	} else {
		try {
			const content = await fs.readFile(path, { encoding: "utf-8" });
			const text = typeof content === "string" ? content : content.toString("utf-8");
			rec.read = digest(text);
			rec.route = { status: 200, body: { path, content: text } };
		} catch (e) {
			rec.read = { error: errInfo(e) };
			rec.route = routeError(e);
		}
	}
	results.push(rec);
}

// Route-level cases that do not reach LocalFilesystem.
const noFilesystem = { path: ".mastracode/plans/feature.md", planPath: true, route: { status: 404, body: { error: "No workspace filesystem configured" } } };
let noBase;
try {
	new LocalFilesystem({});
	noBase = { constructed: true };
} catch (e) {
	noBase = { constructed: false, error: errInfo(e) };
}

writeFileSync(outFile, JSON.stringify({ workspace: ws, outside, cases: results, noFilesystem, noBasePath: noBase }, null, 1) + "\n");
