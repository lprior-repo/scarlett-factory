import { join } from "node:path";
import { pathToFileURL } from "node:url";

const [dist] = process.argv.slice(2);
if (!dist) throw new Error("usage: capture_controller_events.mjs <@mastra/core dist>");
const { Session } = await import(pathToFileURL(join(dist, "agent-controller", "index.js")).href);

async function capture(machinery, chunks) {
	const events = [];
	const session = new Session({ resourceId: "res-1", id: "sess-1", ownerId: "owner-1" });
	session.setMachinery(machinery);
	session.subscribe((event) => events.push(JSON.parse(JSON.stringify(event))));
	const engine = session.runEngine;
	const state = engine.createStreamState("thread-1", "res-1");
	const context = new Map();
	for (const chunk of chunks) await engine.processStreamChunk(state, chunk, context);
	return { session, engine, events };
}

let generated = 0;
const first = await capture({
	generateId: () => `msg-${++generated}`,
	buildRequestContext: async () => new Map(),
	getAgent: () => ({}),
}, [
	{ type: "step-start", payload: { messageId: "msg-99", modelId: "m", provider: "p" } },
	{ type: "text-start", payload: { id: "span-1" } },
	{ type: "text-delta", payload: { id: "span-1", text: "Hel" } },
	{ type: "reasoning-start", payload: { id: "rspan-1" } },
	{ type: "reasoning-delta", payload: { id: "rspan-1", text: "think" } },
	{ type: "tool-call-input-streaming-start", payload: { toolCallId: "call-1", toolName: "view", title: "View file" } },
	{ type: "tool-call-delta", payload: { toolCallId: "call-1", argsTextDelta: '{"pa', toolName: "view" } },
	{ type: "tool-call-input-streaming-end", payload: { toolCallId: "call-1" } },
	{ type: "tool-call", payload: { toolCallId: "call-1", toolName: "view", args: { path: "a.txt" }, title: "View a.txt" } },
	{ type: "tool-result", payload: { toolCallId: "call-1", toolName: "view", result: "contents", providerMetadata: { attn: 1 } } },
	{ type: "tool-call", payload: { toolCallId: "call-2", toolName: "write_file", args: { path: "b.txt" } } },
	{ type: "tool-error", payload: { toolCallId: "call-2", toolName: "write_file", error: new Error("disk full") } },
	{ type: "tool-output-denied", payload: { toolCallId: "call-3", toolName: "rm", args: {}, approval: { id: "ap-1", reason: "nope" } } },
]);

const second = await capture({
	generateId: () => "m",
	buildRequestContext: async () => new Map(),
	getAgent: () => ({}),
}, [
	{ type: "tool-call", payload: { toolCallId: "c1", toolName: "view", args: { path: "x" } } },
	{ type: "tool-call-suspended", payload: { toolCallId: "c1", toolName: "view", args: { path: "x" }, suspendPayload: { kind: "ask" }, resumeSchema: "s" } },
]);
second.session.run.reset();
await second.session.finishAgentRun("suspended");
await second.engine.emitSuspensionCancelled({ resourceId: "res-1", threadId: "thread-1", runId: "r1", toolCallId: "c1", toolName: "view" }, "aborted by user");
second.session.run.reset();
await second.session.finishAgentRun("complete");

for (const event of [...first.events, ...second.events]) {
	process.stdout.write(JSON.stringify(event).replace(/"createdAt":"[^"]*"/g, '"createdAt":"<ts>"') + "\n");
}
