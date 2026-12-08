// Capture driver: runs the installed @mastra/core AgentController (Node 20) through
// approval-gate and suspension scenarios and prints the op-level fixture JSON.
//
// Run (Node 20 from mise; MASTRA_LAB points at a node_modules holding @mastra/core):
//   MASTRA_LAB=/home/lewis/.cache/scarlett-VelvetIntegrate-lab/node_modules \
//     /home/lewis/.local/share/mise/installs/node/20.20.2/bin/node approval_capture.mjs \
//     > ../fixtures/approval_controller.json
// Real ids (thread, resource) are masked to <thread>/<resource>. The fake seams are the
// suspended-run index (no storage module in the lab) and sendStreamResume (the spy that
// records what the real resume path delivers).
const LAB = process.env.MASTRA_LAB ?? "/home/lewis/.cache/scarlett-VelvetIntegrate-lab/node_modules";
const { AgentController } = await import(`${LAB}/@mastra/core/dist/agent-controller/index.js`);
const { Agent } = await import(`${LAB}/@mastra/core/dist/agent/index.js`);

const OTHER_THREAD = "<other-thread>";
const SCENARIOS = [
  { name: "approve-matching", arm: [["call-1", "run-1"]], ops: [["ctrlRespond", { decision: "approve", toolCallId: "call-1" }]] },
  { name: "decline-matching", arm: [["call-1", "run-1"]], ops: [["ctrlRespond", { decision: "decline", toolCallId: "call-1" }]] },
  { name: "always-allow-matching", arm: [["call-1", "run-1"]], ops: [["ctrlRespond", { decision: "always_allow_category", toolCallId: "call-1" }]] },
  { name: "unknown-decision-approves", arm: [["call-1", "run-1"]], ops: [["ctrlRespond", { decision: "maybe", toolCallId: "call-1" }]] },
  { name: "absent-decision-approves", arm: [["call-1", "run-1"]], ops: [["ctrlRespond", { toolCallId: "call-1" }]] },
  { name: "duplicate-response-not-pending", arm: [["call-1", "run-1"]], ops: [["ctrlRespond", { decision: "approve", toolCallId: "call-1" }], ["ctrlRespond", { decision: "decline", toolCallId: "call-1" }]] },
  { name: "stale-id-with-gate-parked", arm: [["call-1", "run-1"]], ops: [["ctrlRespond", { decision: "approve", toolCallId: "other" }], ["list", {}]] },
  { name: "not-pending-when-empty", arm: [], ops: [["ctrlRespond", { decision: "approve", toolCallId: "call-1" }]] },
  { name: "run-filter-mismatch-stale", arm: [["call-1", "run-1"]], ops: [["respond", { decision: "approve", toolCallId: "call-1", runId: "run-2" }], ["isArmed", { toolCallId: "call-1", runId: "run-2" }], ["isArmed", { toolCallId: "call-1" }]] },
  { name: "run-filter-match", arm: [["call-1", "run-1"]], ops: [["respond", { decision: "approve", toolCallId: "call-1", runId: "run-1" }]] },
  { name: "thread-filter-mismatch-stale", arm: [["call-1", "run-1"]], ops: [["respond", { decision: "decline", toolCallId: "call-1", threadId: OTHER_THREAD }], ["isArmed", { toolCallId: "call-1", threadId: OTHER_THREAD }], ["isArmed", { toolCallId: "call-1" }]] },
  { name: "ambiguous-two-runs-stale", arm: [["call-1", "run-1"], ["call-1", "run-2"]], ops: [["respond", { decision: "approve", toolCallId: "call-1" }], ["list", {}]] },
  { name: "arm-idempotent", arm: [["call-1", "run-1"], ["call-1", "run-1"]], ops: [["list", {}], ["respond", { decision: "approve", toolCallId: "call-1" }], ["list", {}]] },
  { name: "two-gates-respond-one", arm: [["call-1", "run-1"], ["call-2", "run-1"]], ops: [["respond", { decision: "decline", toolCallId: "call-2" }], ["list", {}]] },
  { name: "suspension-claim-twice", susp: [["call-1", "run-1"]], ops: [["claim", { toolCallId: "call-1", runId: "run-1" }], ["claim", { toolCallId: "call-1", runId: "run-1" }]] },
  { name: "suspension-claim-unknown", susp: [], ops: [["claim", { toolCallId: "call-1" }]] },
  { name: "suspension-claim-by-run", susp: [["call-1", "run-1"], ["call-1", "run-2"]], ops: [["claim", { toolCallId: "call-1", runId: "run-2" }]] },
  { name: "suspension-claim-two-calls", susp: [["call-1", "run-1"], ["call-2", "run-1"]], ops: [["claim", { toolCallId: "call-2", runId: "run-1" }]] },
  { name: "resume-unknown-is-noop", susp: [], ops: [["resume", { resumeData: { action: "approved" }, toolCallId: "call-1" }]] },
  { name: "resume-deletes-suspension", susp: [["call-1", "run-1"]], ops: [["resume", { resumeData: { action: "approved" }, toolCallId: "call-1", runId: "run-1" }], ["hasSusp", { toolCallId: "call-1", runId: "run-1" }]] },
  { name: "resume-without-selector-two-pending", susp: [["call-1", "run-1"], ["call-2", "run-1"]], ops: [["resume", { resumeData: { action: "approved" } }], ["hasSusp", { toolCallId: "call-1", runId: "run-1" }]] },
  { name: "resume-after-claim-still-delivers", susp: [["call-1", "run-1"]], ops: [["claim", { toolCallId: "call-1", runId: "run-1" }], ["resume", { resumeData: { action: "declined" }, toolCallId: "call-1", runId: "run-1" }], ["hasSusp", { toolCallId: "call-1", runId: "run-1" }]] },
  { name: "no-id-one-gate-declines", arm: [["call-1", "run-1"]], ops: [["ctrlRespond", { decision: "decline" }], ["list", {}]] },
  { name: "no-id-two-gates-stale", arm: [["call-1", "run-1"], ["call-2", "run-1"]], ops: [["ctrlRespond", { decision: "approve" }], ["list", {}]] },
];

/** Keeps the scenario-visible fields of a claim result; the real thread id is masked away. */
function projectClaim(out) {
  if (!out.accepted) return out;
  return { accepted: true, toolCallId: out.toolCallId, runId: out.address.runId };
}

async function runScenario(sc) {
  const agent = new Agent({ id: "a", name: "a", instructions: "", model: "openai/gpt-4o-mini" });
  const c = new AgentController({ id: "x", modes: [{ id: "default", name: "Default", agent }] });
  await c.init();
  const resumeCalls = [];
  agent.listSuspendedRuns = async ({ threadId, resourceId }) => {
    const byRun = new Map();
    for (const [toolCallId, runId] of sc.susp ?? []) {
      const runs = byRun.get(runId) ?? [];
      runs.push({ toolCallId, toolName: "ask_user" });
      byRun.set(runId, runs);
    }
    const runs = [...byRun].map(([runId, toolCalls]) => ({ runId, threadId, resourceId, toolCalls }));
    return { runs, total: runs.length };
  };
  agent.sendStreamResume = async (o) => {
    resumeCalls.push({ runId: o.runId, toolCallId: o.toolCallId, resumeData: o.resumeData });
  };
  const s = await c.createSession({ createInitialThread: true });
  const threadId = s.thread.getId();
  const resourceId = s.identity.getResourceId();
  const mask = (v) => (typeof v === "string" ? v.split(threadId).join("<thread>").split(resourceId).join("<resource>") : v);
  const resolutions = [];
  for (const [callId, runId] of sc.arm ?? []) {
    const slot = { toolCallId: callId, runId, decision: "pending" };
    resolutions.push(slot);
    s.approval.arm({ toolName: "echo", toolCallId: callId, threadId, runId }).then((r) => {
      slot.decision = r.decision;
    });
  }
  for (const [callId, runId] of sc.susp ?? []) {
    s.suspensions.register({ toolCallId: callId, runId, toolName: "ask_user", threadId, resourceId });
  }
  const errors = [];
  s.subscribe((e) => {
    if (e.type === "error") errors.push(String(e.error?.message ?? e.error));
  });
  const ops = [];
  for (const [op, args] of sc.ops) {
    const rec = { op, args };
    try {
      if (op === "ctrlRespond") rec.out = s.respondToToolApproval(args);
      else if (op === "respond") rec.out = s.approval.respond(args);
      else if (op === "isArmed") rec.out = s.approval.isArmed(filterOf(args, threadId));
      else if (op === "list") rec.out = s.approval.list().map((g) => ({ toolCallId: g.toolCallId, toolName: g.toolName, threadId: mask(g.threadId), runId: g.runId }));
      else if (op === "claim") rec.out = projectClaim(s.claimToolSuspension(args.toolCallId, args.runId));
      else if (op === "resume") {
        // The resumed run cannot finish against the fake model; the call is bounded and the
        // delivery the real resume path made is recorded from the sendStreamResume spy.
        await Promise.race([s.respondToToolSuspension(args), new Promise((r) => setTimeout(r, 300))]);
        rec.out = "returned";
      } else if (op === "hasSusp") rec.out = s.suspensions.has({ toolCallId: args.toolCallId, runId: args.runId, threadId, resourceId });
    } catch (e) {
      rec.error = String(e?.message ?? e);
    }
    ops.push(rec);
  }
  await new Promise((r) => setTimeout(r, 0));
  await c.stopIntervals();
  return { name: sc.name, suspensions: sc.susp ?? [], ops, gates: resolutions, resumeCalls, errors };
}

/** Builds an isArmed filter with only the keys the scenario names (JS treats an
 *  explicit `undefined` key as a filter that matches no parked gate). */
function filterOf(args, threadId) {
  const filter = { toolCallId: args.toolCallId };
  if (args.threadId !== undefined) filter.threadId = args.threadId;
  else filter.threadId = threadId;
  if (args.runId !== undefined) filter.runId = args.runId;
  return filter;
}

const out = [];
for (const sc of SCENARIOS) out.push(await runScenario(sc));
console.log(JSON.stringify({ _note: "Captured from @mastra/core AgentController by tests/capture/approval_capture.mjs; ids masked.", scenarios: out }, null, 2));
