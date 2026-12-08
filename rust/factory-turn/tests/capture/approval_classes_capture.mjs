// Class-level capture of the controller's approval gates and suspension registry.
//
// The full AgentController is timer-driven (abort deadlines, stream-idle timers), so the
// abort/cancel-on-teardown wiring is not replayed here. These classes are pure: they hold
// promises and maps and never arm timers, so driving them directly is deterministic. Their
// source is cut out of the installed controller chunk (no edits) and evaluated as a module.
//
// Prints one JSON document: { scenarios: { <name>: { steps: [...] } } }.
import { readFileSync, writeFileSync, mkdirSync } from "node:fs";
import { join } from "node:path";
import { homedir } from "node:os";

const LAB = process.env.MASTRA_LAB ?? join(homedir(), ".cache/scarlett-VelvetIntegrate-lab/node_modules");
const CHUNK = join(LAB, "@mastra/core/dist/agent-controller-uT4kW9LT.js");

function extractClasses() {
  const lines = readFileSync(CHUNK, "utf8").split("\n");
  const start = lines.findIndex((l) => l.startsWith("function getSuspensionAddressKey("));
  const end = lines.findIndex((l) => l.startsWith("var SessionRun = class {"));
  if (start < 0 || end < 0) throw new Error("controller chunk markers moved; re-locate the classes");
  const dir = join(homedir(), ".cache/ah-rework");
  mkdirSync(dir, { recursive: true });
  const file = join(dir, "approval-classes.mjs");
  const body = lines.slice(start, end).join("\n");
  writeFileSync(file, `${body}\nexport { SessionApproval, SessionSuspensions, getSuspensionAddressKey };\n`);
  return file;
}

const { SessionApproval, SessionSuspensions } = await import(extractClasses());

// Resolves each promise with a tag so a scenario records how every waiter was released.
function watch(name, promise, steps) {
  promise.then((value) => steps.push({ waiter: name, released: value }));
}

const scenarios = {};

function scenario(name, run) {
  const steps = [];
  run(steps);
  scenarios[name] = steps;
}

// Promise callbacks run on microtasks, so a fixed number of microtask turns after the last
// scenario is enough for every release to reach its recorded step.
async function settle() {
  for (let i = 0; i < 5; i++) await Promise.resolve();
}

const approvalScenarios = {
  approve_then_second_stale: (steps) => {
    const gates = new SessionApproval();
    const p = gates.arm({ toolName: "write", toolCallId: "c1", threadId: "t1", runId: "r1" });
    steps.push({ op: "respond", result: gates.respond({ decision: "approve", toolCallId: "c1", threadId: "t1", runId: "r1" }) });
    steps.push({ op: "respond", result: gates.respond({ decision: "approve", toolCallId: "c1", threadId: "t1", runId: "r1" }) });
    watch("c1", p, steps);
    return steps;
  },
  respond_unknown_when_empty: (steps) => {
    const gates = new SessionApproval();
    steps.push({ op: "respond", result: gates.respond({ decision: "approve", toolCallId: "nope" }) });
    return steps;
  },
  respond_unknown_when_other_parked: (steps) => {
    const gates = new SessionApproval();
    gates.arm({ toolName: "write", toolCallId: "c1", threadId: "t1", runId: "r1" });
    steps.push({ op: "respond", result: gates.respond({ decision: "approve", toolCallId: "nope" }) });
    return steps;
  },
  decline_with_context: (steps) => {
    const gates = new SessionApproval();
    const p = gates.arm({ toolName: "write", toolCallId: "c1", threadId: "t1", runId: "r1" });
    steps.push({ op: "respond", result: gates.respond({ decision: "decline", toolCallId: "c1", threadId: "t1", runId: "r1", declineContext: "no" }) });
    watch("c1", p, steps);
    return steps;
  },
  duplicate_arm_shares_promise: (steps) => {
    const gates = new SessionApproval();
    const a = gates.arm({ toolName: "write", toolCallId: "c1", threadId: "t1", runId: "r1" });
    const b = gates.arm({ toolName: "write", toolCallId: "c1", threadId: "t1", runId: "r1" });
    steps.push({ op: "same_promise", same: a === b, armed: gates.list() });
    steps.push({ op: "respond", result: gates.respond({ decision: "approve", toolCallId: "c1", threadId: "t1", runId: "r1" }) });
    watch("c1", a, steps);
    return steps;
  },
  always_allow_grants_thread: (steps) => {
    const gates = new SessionApproval();
    const p = gates.arm({ toolName: "write", toolCallId: "c1", threadId: "t1", runId: "r1" });
    const grants = [];
    steps.push({ op: "respond", result: gates.respond({ decision: "always_allow_category", toolCallId: "c1", threadId: "t1", runId: "r1", onAlwaysAllow: (tool, thread) => grants.push([tool, thread]) }) });
    steps.push({ op: "grants", grants });
    watch("c1", p, steps);
    return steps;
  },
  cancel_one_thread_only: (steps) => {
    const gates = new SessionApproval();
    const pa = gates.arm({ toolName: "write", toolCallId: "c1", threadId: "t1", runId: "r1" });
    const pb = gates.arm({ toolName: "write", toolCallId: "c2", threadId: "t2", runId: "r2" });
    steps.push({ op: "cancel", released: gates.cancel({ threadId: "t1", runId: "r1" }), armed: gates.list() });
    watch("c1", pa, steps);
    watch("c2", pb, steps);
    return steps;
  },
  cancel_untagged_filter_skips_tagged: (steps) => {
    const gates = new SessionApproval();
    const pa = gates.arm({ toolName: "write", toolCallId: "c1", threadId: "t1", runId: "r1" });
    const pb = gates.arm({ toolName: "write", toolCallId: "c2", threadId: undefined, runId: undefined });
    steps.push({ op: "cancel", released: gates.cancel({ threadId: undefined }), armed: gates.list() });
    watch("c1", pa, steps);
    watch("c2", pb, steps);
    return steps;
  },
  detach_keeps_run_parked: (steps) => {
    const gates = new SessionApproval();
    const p = gates.arm({ toolName: "write", toolCallId: "c1", threadId: "t1", runId: "r1" });
    steps.push({ op: "detach", released: gates.detach({ threadId: "t1" }), armed: gates.isArmed() });
    watch("c1", p, steps);
    return steps;
  },
  cancel_no_filter_releases_all: (steps) => {
    const gates = new SessionApproval();
    const pa = gates.arm({ toolName: "write", toolCallId: "c1", threadId: "t1", runId: "r1" });
    const pb = gates.arm({ toolName: "write", toolCallId: "c2", threadId: "t2", runId: "r2" });
    steps.push({ op: "cancel", released: gates.cancel(), armed: gates.isArmed() });
    watch("c1", pa, steps);
    watch("c2", pb, steps);
    return steps;
  },
};

const suspensionScenarios = {
  suspension_register_and_resolve: (steps) => {
    const s = new SessionSuspensions(() => ({ resourceId: "res", threadId: "t1" }));
    s.register({ toolCallId: "c1", runId: "r1", toolName: "ask_user", threadId: "t1", resourceId: "res" });
    steps.push({ op: "resolve", result: s.resolveAddress({ toolCallId: "c1" }) });
    steps.push({ op: "has_pending", value: s.hasPending() });
    return steps;
  },
  suspension_ambiguous_partial_address: (steps) => {
    const s = new SessionSuspensions(() => ({ resourceId: "res", threadId: "t1" }));
    s.register({ toolCallId: "c1", runId: "r1", toolName: "ask_user", threadId: "t1", resourceId: "res" });
    s.register({ toolCallId: "c2", runId: "r1", toolName: "ask_user", threadId: "t1", resourceId: "res" });
    steps.push({ op: "resolve_partial", result: s.resolveAddress({ runId: "r1" }) });
    steps.push({ op: "resolve_exact", result: s.resolveAddress({ toolCallId: "c2" }) });
    return steps;
  },
  suspension_other_thread_invisible: (steps) => {
    const s = new SessionSuspensions(() => ({ resourceId: "res", threadId: "t1" }));
    s.register({ toolCallId: "c9", runId: "r9", toolName: "ask_user", threadId: "t2", resourceId: "res" });
    steps.push({ op: "resolve", result: s.resolveAddress({ toolCallId: "c9" }) });
    steps.push({ op: "clear_active", dropped: s.clear() });
    steps.push({ op: "still_parked_other_thread", has: s.has({ threadId: "t2", resourceId: "res", runId: "r9", toolCallId: "c9" }) });
    return steps;
  },
  suspension_delete_for_run: (steps) => {
    const s = new SessionSuspensions(() => ({ resourceId: "res", threadId: "t1" }));
    s.register({ toolCallId: "c1", runId: "r1", toolName: "ask_user", threadId: "t1", resourceId: "res" });
    s.register({ toolCallId: "c2", runId: "r2", toolName: "ask_user", threadId: "t1", resourceId: "res" });
    steps.push({ op: "delete_for_run", dropped: s.deleteForRun({ resourceId: "res", threadId: "t1", runId: "r1" }) });
    steps.push({ op: "list_run_r2", list: s.listForRun({ resourceId: "res", threadId: "t1", runId: "r2" }) });
    return steps;
  },
  suspension_reregister_keeps_binding: (steps) => {
    const s = new SessionSuspensions(() => ({ resourceId: "res", threadId: "t1" }));
    s.register({ toolCallId: "c1", runId: "r1", toolName: "ask_user", threadId: "t1", resourceId: "res" });
    s.register({ toolCallId: "c1", runId: "r1", toolName: "submit_plan", threadId: "t1", resourceId: "res" });
    steps.push({ op: "get", result: s.get({ threadId: "t1", resourceId: "res", runId: "r1", toolCallId: "c1" }) });
    return steps;
  },
};

for (const [name, run] of Object.entries({ ...approvalScenarios, ...suspensionScenarios })) {
  scenario(name, run);
}

// Let every promise callback run before reporting, so released waiters are in the record.
const pending = Object.entries(scenarios);
await settle();
const out = { scenarios: Object.fromEntries(pending.map(([name, steps]) => [name, steps])) };
process.stdout.write(`${JSON.stringify(out, null, 2)}\n`);
