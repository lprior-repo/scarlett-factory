// Capture driver: runs whole approval turns through the installed @mastra/core
// AgentController (Node 20) against an in-process stub of the chat endpoint, and prints
// the turn fixture JSON (`fixtures/approval_turns.json`).
//
// Determinism: the clock advances one millisecond per read from a fixed base, and ids
// come from a counter in place of `globalThis.crypto.randomUUID`. The chat endpoint is
// a stub `fetch` that serves the scripted SSE chunks, so no socket I/O is involved.
// Two runs print byte-identical output.
//
// Run:
//   MASTRA_LAB=/home/lewis/.cache/scarlett-VelvetIntegrate-lab/node_modules \
//     /home/lewis/.local/share/mise/installs/node/20.20.2/bin/node approval_turns_capture.mjs \
//     > ../fixtures/approval_turns.json
const LAB = process.env.MASTRA_LAB ?? "/home/lewis/.cache/scarlett-VelvetIntegrate-lab/node_modules";
const { AgentController } = await import(`${LAB}/@mastra/core/dist/agent-controller/index.js`);
const { Agent } = await import(`${LAB}/@mastra/core/dist/agent/index.js`);
const { createTool } = await import(`${LAB}/@mastra/core/dist/tools/index.js`);
const { Memory } = await import(`${LAB}/@mastra/memory/dist/index.js`);
const { InMemoryStore } = await import(`${LAB}/@mastra/core/dist/storage/index.js`);

// ---- deterministic clock and ids -------------------------------------------------------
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
function resetIds() {
  idCounter = 0;
  idLog = [];
}
globalThis.crypto.randomUUID = () => {
  idCounter += 1;
  const id = `00000000-0000-4000-8000-${String(idCounter).padStart(12, "0")}`;
  idLog.push(id);
  return id;
};

// ---- scripted chat endpoint ------------------------------------------------------------
const BASE_URL = "http://stub.invalid/v1";
const CHUNK_BASE = { object: "chat.completion.chunk", created: 0, model: "stub-model" };
const chunk = (delta, finish_reason = null) => ({
  id: "resp-1",
  ...CHUNK_BASE,
  choices: [{ index: 0, delta, finish_reason }],
});
const TOOL_CALL_STEP = [
  chunk({ role: "assistant", tool_calls: [{ index: 0, id: "call_1", type: "function", function: { name: "echo", arguments: "" } }] }),
  chunk({ tool_calls: [{ index: 0, function: { arguments: '{"text":"hi"}' } }] }),
  chunk({}, "tool_calls"),
];
const TEXT_STEP = [chunk({ role: "assistant", content: "done" }), chunk({}, "stop")];
let scripted = [];
let requests = [];

globalThis.fetch = async (url, init) => {
  if (!String(url).startsWith(BASE_URL)) throw new Error(`unexpected fetch ${url}`);
  const body = JSON.parse(String(init.body));
  requests.push({ body });
  const chunks = scripted[requests.length - 1];
  if (!chunks) throw new Error(`no scripted step ${requests.length}`);
  const sse = chunks.map((c) => `data: ${JSON.stringify(c)}\n\n`).join("") + "data: [DONE]\n\n";
  return new Response(sse, { status: 200, headers: { "content-type": "text/event-stream" } });
};

// ---- cases -----------------------------------------------------------------------------
const CASES = [
  { name: "approve", decision: "approve", reason: "no thanks" },
  { name: "decline", decision: "decline", reason: "no thanks" },
  { name: "suspend", decision: "approve", reason: "no thanks", suspend: true },
];
const INPUT = "say hi";
const INSTRUCTIONS = "be brief";
const RESOURCE_ID = "ctrl";

// The suspended gate answers once its parked row is listed, never on a wall-clock timer.
async function answerOnceParked(session, answer) {
  for (let i = 0; i < 1000 && session.approval.list().length === 0; i++) {
    await new Promise((r) => setImmediate(r));
  }
  answer();
}

const sanitize = (v) => JSON.parse(JSON.stringify(v));

async function runCase(sc) {
  resetIds();
  clockTicks = 0;
  requests = [];
  scripted = [TOOL_CALL_STEP, TEXT_STEP];
  const storage = new InMemoryStore();
  const memory = new Memory({ storage });
  const echo = createTool({
    id: "echo",
    description: "Echo the text back.",
    inputSchema: { type: "object", properties: { text: { type: "string" } }, required: ["text"], additionalProperties: false },
    execute: async ({ text }) => ({ echoed: text }),
  });
  const agent = new Agent({
    id: "a",
    name: "a",
    instructions: INSTRUCTIONS,
    model: { id: "stub.chat/stub-model", url: BASE_URL, apiKey: "stub" },
    memory,
    tools: { echo },
  });
  const controller = new AgentController({ id: "x", modes: [{ id: "default", name: "Default", agent }] });
  await controller.init();
  const session = await controller.createSession({ resourceId: RESOURCE_ID, createInitialThread: true });
  const threadId = session.thread.getId();
  const resourceId = session.identity.getResourceId();
  const events = [];
  let answered = false;
  const answer = () => {
    session.respondToToolApproval({
      decision: sc.decision,
      toolCallId: "call_1",
      declineContext: sc.decision === "decline" ? { reason: sc.reason } : undefined,
    });
  };
  session.subscribe((e) => {
    if (e.type !== "display_state_changed") events.push(sanitize(e));
    if (e.type === "tool_approval_required" && !answered) {
      answered = true;
      if (sc.suspend) void answerOnceParked(session, answer);
      else answer();
    }
  });
  await session.sendMessage({ content: INPUT, untilIdle: true });
  await controller.stopIntervals();
  const memoryStore = await storage.getStore("memory");
  const rows = (await memoryStore.listMessages({ threadId, resourceId, perPage: false })).messages;
  return {
    name: sc.name,
    decision: sc.decision,
    input: INPUT,
    yolo: false,
    maxSteps: null,
    maskIds: true,
    steps: [{ kind: "stream", chunks: TOOL_CALL_STEP }, { kind: "stream", chunks: TEXT_STEP }],
    ids: [...idLog],
    requests: requests.map((r) => ({ body: r.body })),
    events,
    messages: rows.map(sanitize),
    reason: sc.reason,
    threadId,
    resourceId,
  };
}

const cases = [];
for (const sc of CASES) cases.push(await runCase(sc));
const first = cases[0].requests[0].body;
const config = { model: "stub-model", provider: "stub.chat", instructions: INSTRUCTIONS, threadId: cases[0].threadId, resourceId: cases[0].resourceId, baseUrl: "<stub>/v1" };
console.log(
  JSON.stringify(
    {
      _note: "Captured from the installed @mastra/core AgentController (Node 20) by tests/capture/approval_turns_capture.mjs: fake clock and id counter, stubbed chat endpoint.",
      config,
      tools: first.tools,
      cases: cases.map(({ threadId, resourceId, ...c }) => c),
    },
    null,
    2,
  ),
);
