// Records the mounted original plan-file route over real HTTP, one workspace filesystem config per run.
// Usage: bun record-http.mjs <shipped-h2 dir> <local|sandbox> <seeded root (seed.sh ROOT)> <out.json>
// The route is served by createHonoServer from the pinned Mastra install; nothing here copies its logic.
// Bodies over 64 KiB keep length and sha256 of the exact bytes. Workspace and outside paths become @WS@ and @OUTSIDE@.
import { createRequire } from "node:module";
import { pathToFileURL } from "node:url";
import { createHash } from "node:crypto";
import { writeFileSync } from "node:fs";
import { dirname } from "node:path";

const [shipped, mode, root, outFile] = process.argv.slice(2);
if (mode !== "local" && mode !== "sandbox") throw new Error("mode must be local or sandbox");
const req = createRequire(`${shipped}/package.json`);
const load = (spec) => import(pathToFileURL(req.resolve(spec)).href);
const { Agent } = await load("@mastra/core/agent");
const { Mastra } = await load("@mastra/core");
const { Workspace, LocalFilesystem, LocalSandbox } = await load("@mastra/core/workspace");
const { submitPlanTool } = await load("@mastra/core/tools");
const { createHonoServer } = await load("@mastra/deployer/server");

const ws = `${root}/ws`;
const outside = `${root}/outside`;
let workspace;
let sandbox;
if (mode === "local") {
	workspace = new Workspace({ id: "lab", name: "lab", filesystem: new LocalFilesystem({ basePath: ws }) });
} else {
	// The package exports map does not expose this subpath, so load the installed file it ships.
	const codeSdk = dirname(req.resolve("@mastra/code-sdk/package.json"));
	const { SandboxFilesystem } = await import(pathToFileURL(`${codeSdk}/dist/agents/sandbox-filesystem.js`).href);
	sandbox = new LocalSandbox({ workingDirectory: ws, isolation: "bwrap", nativeSandbox: { readOnly: false } });
	await sandbox.start();
	const filesystem = new SandboxFilesystem({ id: "sb-fs", sandbox, workdir: ws });
	workspace = new Workspace({ id: "sb", name: "sb", filesystem, sandbox });
}
const agent = new Agent({
	id: "code-agent",
	name: "code-agent",
	instructions: "lab",
	model: "openai/gpt-4o-mini",
	tools: { submit_plan: submitPlanTool },
	workspace,
});
const mastra = new Mastra({ agents: { "code-agent": agent }, workspace, logger: false });
const app = await createHonoServer(mastra, { tools: {} });
const server = Bun.serve({ port: 0, fetch: app.fetch });

// The request paths, each sent as ?path=<encoded>. `null` sends no query at all.
const PATHS = [
	".mastracode/plans/feature.md",
	".mastracode/plans/sub/deep.md",
	".mastracode/plans/utf8.md",
	".mastracode/plans/latin1.md",
	".mastracode/plans/empty.md",
	".mastracode/plans/big.md",
	".mastracode/plans/nope.md",
	".mastracode/plans/deep/nope/x.md",
	".mastracode/plans/dir.md",
	".mastracode/plans/dirlink.md",
	".mastracode/plans/feature.md/x.md",
	".mastracode/plans/absin.md",
	".mastracode/plans/absdir/deep.md",
	".mastracode/plans/linkdir/deep.md",
	".mastracode/plans/alias.md",
	".mastracode/plans/chain1.md",
	".mastracode/plans/toroot.md",
	".mastracode/plans/dangle.md",
	".mastracode/plans/absdang.md",
	".mastracode/plans/absnowhere.md",
	".mastracode/plans/escape.md",
	".mastracode/plans/escdir/secret.md",
	".mastracode/plans/dangout.md",
	".mastracode/plans/absout.md",
	".mastracode/plans/loop.md",
	".mastracode/plans/ping.md",
	".mastracode/plans/noperm.md",
	"../outside/secret.md",
	"/etc/passwd.md",
	".mastracode/plans/feature.txt",
	".mastracode/plans/a\\b.md",
	".mastracode/plans/x\0.md",
	".mastracode/plans//feature.md",
	".mastracode/plans/./feature.md",
	".mastracode/plans/../plans/feature.md",
	".mastracode/plans/sub/",
	".artifacts/plans/feature.md",
];
const requests = [
	...PATHS.map((path) => ({ agent: "code-agent", path })),
	{ agent: "code-agent", path: null },
	{ agent: "missing-agent", path: ".mastracode/plans/feature.md" },
];

const scrub = (text) => text.split(root).join("@ROOT@");
const cases = [];
for (const { agent: agentId, path } of requests) {
	const query = path === null ? "" : `?path=${encodeURIComponent(path)}`;
	const response = await fetch(`http://127.0.0.1:${server.port}/api/agents/${agentId}/plans/file${query}`);
	const bytes = Buffer.from(await response.arrayBuffer());
	const rec = {
		agent: agentId,
		query,
		status: response.status,
		contentType: response.headers.get("content-type"),
	};
	if (bytes.length > 65536) {
		rec.bodyDigest = { length: bytes.length, sha256: createHash("sha256").update(bytes).digest("hex") };
	} else {
		rec.body = scrub(bytes.toString("utf8"));
	}
	cases.push(rec);
}

server.stop(true);
await sandbox?.stop?.();
writeFileSync(outFile, JSON.stringify({ mode, cases }, null, 1) + "\n");
