// Records the ordered AgentController session event stream, thread messages and
// provider requests from the shipped @mastra/core dist, driven by the Rust fake
// provider with a scripted step list. Run: node record.mjs <fake-provider-binary> <out.json>
import { spawn } from "node:child_process";
import { mkdtempSync, writeFileSync, readFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const [, , providerBin, outPath] = process.argv;
const DIST = process.env.HARNESS_DIST ?? "/tmp/scarlett-rust-anything.DigTexDv/node_modules/@mastra/core/dist";
const { AgentController } = await import(`${DIST}/agent-controller/index.js`);
const { Agent } = await import(`${DIST}/agent/index.js`);
const { InMemoryStore } = await import(`${DIST}/storage/index.js`);
const { Memory } = await import(`${DIST}/../../memory/dist/index.js`);

const PORT = Number(process.env.FAKE_PROVIDER_PORT ?? 4250);
const SCENARIOS = JSON.parse(readFileSync(new URL("./scenarios.json", import.meta.url), "utf8"));

// Ids and times: ids become ordinals and timestamps are fixed per position, so the
// Rust replay can compare the stream byte for byte.
const ID_RE = /[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}/g;
const TS_RE = /\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}\.\d{3}Z/g;
const EPOCH_MS_RE = /"(createdAt|updatedAt|timestamp)": \d{13}/g;
const PORT_RE = /127\.0\.0\.1:\d+/g;
const HTTP_DATE_RE = /"date": "[^"]*GMT"/g;
function normalize(value) {
	const ids = new Map();
	const text = JSON.stringify(value, null, 1)
		.replace(ID_RE, (id) => {
			if (!ids.has(id)) ids.set(id, `id-${ids.size + 1}`);
			return ids.get(id);
		})
		.replace(TS_RE, "<ts>")
		.replace(EPOCH_MS_RE, '"$1": "<ts>"')
		.replace(PORT_RE, "127.0.0.1:<port>")
		.replace(HTTP_DATE_RE, '"date": "<http-date>"');
	return JSON.parse(text);
}

function startProvider(scriptPath, logPath) {
	const child = spawn(providerBin, [], {
		env: { ...process.env, FAKE_PROVIDER_PORT: String(PORT), FAKE_PROVIDER_SCRIPT: scriptPath, FAKE_PROVIDER_LOG: logPath },
		stdio: ["ignore", "ignore", "inherit"],
	});
	return child;
}

async function waitForPort() {
	for (let i = 0; i < 100; i++) {
		try {
			await fetch(`http://127.0.0.1:${PORT}/`);
			return;
		} catch {
			await new Promise((r) => setTimeout(r, 50));
		}
	}
	throw new Error("fake provider did not start");
}

function settle(events, from, timeoutMs) {
	const parked = (ev) => ev.type === "display_state_changed" && !ev.displayState.isRunning && Object.keys(ev.displayState.pendingSuspensions ?? {}).length > 0;
	return new Promise((resolve) => {
		const started = Date.now();
		const tick = setInterval(() => {
			const fresh = events.slice(from);
			const done = fresh.some((e) => e.type === "agent_end") || fresh.some(parked) || Date.now() - started > timeoutMs;
			if (done) {
				clearInterval(tick);
				resolve();
			}
		}, 25);
	});
}

// Workflow snapshot rows as the storage holds them: the suspended agentic loop and its execution.
async function workflowRows(storage) {
	const store = await storage.getStore("workflows");
	const { runs } = await store.listWorkflowRuns({});
	return runs.map((run) => ({ workflowName: run.workflowName, runId: run.runId, status: run.status, snapshot: run.snapshot }));
}

async function runScenario(scenario) {
	const model = scenario.model ?? "openai/gpt-4o-mini";
	const anthropic = model.startsWith("anthropic/");
	const dir = mkdtempSync(join(tmpdir(), "harness-rec-"));
	const scriptPath = join(dir, "script.json");
	const logPath = join(dir, "requests.jsonl");
	writeFileSync(scriptPath, JSON.stringify(scenario.script));
	const provider = startProvider(scriptPath, logPath);
	await waitForPort();
	// The dist reads each provider's base URL from `<PROVIDER>_BASE_URL`; the fake serves both wires under /v1.
	process.env.OPENAI_BASE_URL = `http://127.0.0.1:${PORT}/v1`;
	process.env.OPENAI_API_KEY = "test";
	process.env.ANTHROPIC_BASE_URL = `http://127.0.0.1:${PORT}/v1`;
	process.env.ANTHROPIC_API_KEY = "test";
	try {
		const storage = new InMemoryStore();
		const agent = new Agent({ id: "oracle-agent", name: "oracle", instructions: "Be helpful", model, memory: new Memory({ storage }) });
		const controller = new AgentController({ id: "oracle", storage, modes: [{ id: "build", name: "Build", agent }], defaultModeId: "build" });
		await controller.init();
		const session = await controller.createSession({ resourceId: "r1", ownerId: "u1", createInitialThread: true });
		const events = [];
		session.subscribe((ev) => events.push(ev));
		let sendError = null;
		const send = session.sendMessage({ content: scenario.prompt }).catch((error) => {
			sendError = String(error?.message ?? error);
		});
		// A suspension (ask_user) never idles, so settle on agent_end or a parked suspension.
		await settle(events, 0, 15000);
		// Rows as the first park left them, then after each resume step (approval, then answer).
		const parkedRows = await workflowRows(storage);
		const steps = [];
		let live = session;
		for (const step of scenario.resume ?? []) {
			// `restart` rebuilds the controller over the same storage, as a server restart does; the gate is then cold.
			if (step.restart) {
				const fresh = new AgentController({ id: "oracle", storage, modes: [{ id: "build", name: "Build", agent }], defaultModeId: "build" });
				await fresh.init();
				live = await fresh.createSession({ id: session.identity.getId(), resourceId: "r1", ownerId: "u1", threadId: session.thread.getId(), resumeOnly: true });
				live.subscribe((ev) => events.push(ev));
			}
			const from = events.length;
			let path = null;
			let stepError = null;
			try {
				if (step.action === "approve" || step.action === "decline") {
					// Mirror the controller route: an armed in-memory gate is answered live, otherwise the persisted row is.
					const toolCallId = events.filter((e) => e.type === "tool_approval_required").at(-1)?.toolCallId;
					const approved = step.action === "approve";
					path = live.approval.isArmed({ toolCallId }) ? "live" : "persisted";
					if (path === "live") {
						const result = live.respondToToolApproval({ toolCallId, decision: approved ? "approve" : "decline" });
						if (!result.accepted) stepError = `not accepted: ${result.reason}`;
					} else await live.respondToPersistedToolApproval({ toolCallId, approved });
				} else await live.respondToToolSuspension({ resumeData: step.resumeData });
			} catch (error) {
				stepError = String(error?.message ?? error);
			}
			await settle(events, from, 15000);
			steps.push({ action: step.action, path, error: stepError, workflowRows: await workflowRows(storage) });
		}
		void send;
		const threadId = session.thread.getId() ?? undefined;
		const memory = await storage.getStore("memory");
		const messages = threadId ? (await memory.listMessages({ threadId })).messages ?? [] : [];
		const exchanges = readFileSync(logPath, "utf8").trim().split("\n").filter(Boolean).map((l) => JSON.parse(l)).filter((r) => r.body?.input || r.body?.messages);
		await Promise.race([controller.destroy(), new Promise((r) => setTimeout(r, 2000))]);
		// Stack traces name dist line numbers and the request body repeats every tool schema;
		// both are checked elsewhere, so the replay compares the rest of the error verbatim.
		const scrub = (e) => (e.type === "error" && e.error ? { ...e, error: { ...e.error, stack: "<stack>", requestBodyValues: "<request-body>" } } : e);
		return normalize({
			name: scenario.name,
			prompt: scenario.prompt,
			sendError,
			parkedRows,
			steps,
			events: events.filter((e) => e.type !== "display_state_changed").map(scrub),
			messages,
			providerRequests: exchanges.map((r) => ({ method: r.method, path: r.path, model: r.body?.model, stream: r.body?.stream ?? false, input: r.body?.input, messages: r.body?.messages, tools: (r.body?.tools ?? []).map((t) => t.name) })),
			exchanges,
		});
	} finally {
		provider.kill();
	}
}

const cases = [];
for (const scenario of SCENARIOS) {
	cases.push(await runScenario(scenario));
}
writeFileSync(outPath, JSON.stringify({ generator: "rust/parity/harness-recorder/record.mjs", cases }, null, 1) + "\n");
console.log(`wrote ${cases.length} cases to ${outPath}`);
