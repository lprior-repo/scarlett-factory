// Capture driver: runs whole approval turns through the installed @mastra/core
// AgentController (Node 20) against the shared lab (`lab.mjs`) and prints the turn
// fixture JSON (`fixtures/approval_turns.json`).
//
// Run:
//   MASTRA_LAB=/home/lewis/.cache/scarlett-VelvetIntegrate-lab/node_modules \
//     /home/lewis/.local/share/mise/installs/node/20.20.2/bin/node approval_turns_capture.mjs \
//     > ../fixtures/approval_turns.json
import { TOOL_CALL_STEP, TEXT_STEP, script, requests, resetIds, resetClock, ids, openSession, sanitize, storedRows, echoTool, INSTRUCTIONS, BASE_URL, LAB } from "./lab.mjs";

const CASES = [
  { name: "approve", decision: "approve", reason: "no thanks" },
  { name: "decline", decision: "decline", reason: "no thanks" },
  { name: "suspend", decision: "approve", reason: "no thanks", suspend: true },
];
const INPUT = "say hi";
const RESOURCE_ID = "ctrl";

// The suspended gate answers once its parked row is listed, never on a wall-clock timer.
async function answerOnceParked(session, answer) {
  for (let i = 0; i < 1000 && session.approval.list().length === 0; i++) {
    await new Promise((r) => setImmediate(r));
  }
  answer();
}

async function runCase(sc) {
  resetIds();
  resetClock();
  script([TOOL_CALL_STEP, TEXT_STEP]);
  const { controller, session, storage } = await openSession({ echo: echoTool() }, RESOURCE_ID);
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
  const rows = await storedRows(storage, session);
  return {
    name: sc.name,
    decision: sc.decision,
    input: INPUT,
    yolo: false,
    maxSteps: null,
    maskIds: true,
    steps: [{ kind: "stream", chunks: TOOL_CALL_STEP }, { kind: "stream", chunks: TEXT_STEP }],
    ids: ids(),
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
