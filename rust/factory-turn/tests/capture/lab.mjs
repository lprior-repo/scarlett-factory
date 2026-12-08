// Shared lab for the capture drivers: a fake clock and id counter, a stubbed chat endpoint
// that serves scripted SSE steps, and a fresh AgentController per case. Importing this
// module installs the clock, the id source and the fetch stub.
export const LAB = process.env.MASTRA_LAB ?? "/home/lewis/.cache/scarlett-VelvetIntegrate-lab/node_modules";
export const { AgentController } = await import(`${LAB}/@mastra/core/dist/agent-controller/index.js`);
export const { Agent } = await import(`${LAB}/@mastra/core/dist/agent/index.js`);
export const { createTool } = await import(`${LAB}/@mastra/core/dist/tools/index.js`);
export const { Memory } = await import(`${LAB}/@mastra/memory/dist/index.js`);
export const { InMemoryStore } = await import(`${LAB}/@mastra/core/dist/storage/index.js`);

const BASE_MS = Date.parse("2026-12-07T22:51:19.000Z");
const RealDate = Date;
let clockTicks = 0;
class FrozenDate extends RealDate {
  constructor(...args) {
    if (args.length === 0) super(BASE_MS + clockTicks++);
    else super(...args);
  }
  static now() {
    return BASE_MS + clockTicks++;
  }
}
globalThis.Date = FrozenDate;

let idCounter = 0;
let idLog = [];
export function resetIds() {
  idCounter = 0;
  idLog = [];
}
export const ids = () => [...idLog];
export function resetClock() {
  clockTicks = 0;
}
globalThis.crypto.randomUUID = () => {
  idCounter += 1;
  const id = `00000000-0000-4000-8000-${String(idCounter).padStart(12, "0")}`;
  idLog.push(id);
  return id;
};

export const BASE_URL = "http://stub.invalid/v1";
const CHUNK_BASE = { object: "chat.completion.chunk", created: 0, model: "stub-model" };
export const chunk = (delta, finish_reason = null) => ({
  id: "resp-1",
  ...CHUNK_BASE,
  choices: [{ index: 0, delta, finish_reason }],
});
export const toolCallStep = (callId, text) => [
  chunk({ role: "assistant", tool_calls: [{ index: 0, id: callId, type: "function", function: { name: "echo", arguments: "" } }] }),
  chunk({ tool_calls: [{ index: 0, function: { arguments: JSON.stringify({ text }) } }] }),
  chunk({}, "tool_calls"),
];
export const TOOL_CALL_STEP = toolCallStep("call_1", "hi");
export const TEXT_STEP = [chunk({ role: "assistant", content: "done" }), chunk({}, "stop")];

let scripted = [];
export let requests = [];
export function script(steps) {
  scripted = steps;
  requests = [];
}
globalThis.fetch = async (url, init) => {
  if (!String(url).startsWith(BASE_URL)) throw new Error(`unexpected fetch ${url}`);
  const body = JSON.parse(String(init.body));
  requests.push({ body });
  const chunks = scripted[requests.length - 1];
  if (!chunks) throw new Error(`no scripted step ${requests.length}`);
  const sse = chunks.map((c) => `data: ${JSON.stringify(c)}\n\n`).join("") + "data: [DONE]\n\n";
  return new Response(sse, { status: 200, headers: { "content-type": "text/event-stream" } });
};

export const sanitize = (v) => (v === undefined ? null : JSON.parse(JSON.stringify(v)));
export const INSTRUCTIONS = "be brief";
export const echoSchema = { type: "object", properties: { text: { type: "string" } }, required: ["text"], additionalProperties: false };

// A fresh controller and session for one case. `tools` is a map of tool name to tool.
export async function openSession(tools, resourceId) {
  const storage = new InMemoryStore();
  const memory = new Memory({ storage });
  const agent = new Agent({
    id: "a",
    name: "a",
    instructions: INSTRUCTIONS,
    model: { id: "stub.chat/stub-model", url: BASE_URL, apiKey: "stub" },
    memory,
    tools,
  });
  const controller = new AgentController({ id: "x", modes: [{ id: "default", name: "Default", agent }] });
  await controller.init();
  const session = await controller.createSession({ resourceId, createInitialThread: true });
  return { controller, session, storage };
}

export async function storedRows(storage, session) {
  const memoryStore = await storage.getStore("memory");
  return (await memoryStore.listMessages({ threadId: session.thread.getId(), resourceId: session.identity.getResourceId(), perPage: false })).messages;
}

export function echoTool() {
  return createTool({
    id: "echo",
    description: "Echo the text back.",
    inputSchema: echoSchema,
    execute: async ({ text }) => ({ echoed: text }),
  });
}
