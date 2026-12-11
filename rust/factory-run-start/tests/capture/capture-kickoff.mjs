import { readFileSync } from "node:fs";
import { join } from "node:path";
import { pathToFileURL } from "node:url";

const dist = process.env.MASTRA_FACTORY_DIST;
if (!dist) throw new Error("set MASTRA_FACTORY_DIST to the @mastra/factory dist directory");
const at = (file) => pathToFileURL(join(dist, file)).href;
const { FactoryDecisionDispatcher } = await import(at("rules/dispatcher.js"));
const { FactoryDispatchError } = await import(at("rules/dispatch-errors.js"));
const { defineBoard } = await import(at("boards/define-board.js"));
const { createBoardRegistry } = await import(at("boards/registry.js"));
const pkgVersion = JSON.parse(readFileSync(join(dist, "../package.json"), "utf8")).version;

const BINDING = {
  id: "b1",
  status: "active",
  workItemId: "w1",
  role: "developer",
  threadId: "t1",
  sessionId: "s1",
  resourceId: "r1",
  orgId: "o1",
  factoryProjectId: "p1",
};

const RECORD = {
  id: "ps1",
  orgId: "o1",
  factoryProjectId: "p1",
  bindingId: "b1",
  message: "Start the work",
  kickoffKey: "k1",
};

const CONTEXT = {
  userId: "user_1",
  orgId: "o1",
  sessionId: "s1",
  threadId: "t1",
  resourceId: "r1",
  state: {},
  identityId: "s1",
  ownerId: "user_1",
  modelId: "fake-model",
  workspace: null,
};

const AUTO_BOARD = "auto-board";
const board = defineBoard({
  id: AUTO_BOARD,
  name: "Auto",
  initialPhase: "queue",
  phases: {
    queue: { name: "Queue", kind: "resting", nextPhases: ["exec"] },
    exec: {
      name: "Exec",
      kind: "working",
      runner: { skill: "factory-build", context: "work" },
      nextPhases: ["done"],
      exitTool: { id: "submit", autoApprove: true },
      outcomes: [{ key: "done", label: "Done", to: "done" }],
    },
    done: { name: "Done", kind: "terminal" },
  },
});
const boards = createBoardRegistry({ boards: [board] });

const COMPLETE = [{ type: "agent_start" }, { type: "agent_end", reason: "complete" }];
const SUSPEND_SUBMIT = [{ type: "tool_suspended", toolName: "submit", toolCallId: "tc1" }];

const SCENARIOS = [
  {
    name: "deliver_then_wake_completes",
    sends: [
      { reply: "deliver", events: COMPLETE },
      { reply: "wake", output: true, events: COMPLETE },
    ],
  },
  { name: "wake_completes", sends: [{ reply: "wake", output: true, events: COMPLETE }] },
  { name: "wake_without_output", sends: [{ reply: "wake", output: false, events: [] }] },
  {
    name: "wake_output_stream_fails",
    sends: [{ reply: "wake", output: true, consumeError: "stream broke", events: [] }],
  },
  { name: "persisted_without_delivery", sends: [{ reply: "persisted-false", events: [] }] },
  { name: "send_rejects", sends: [{ reply: "throw", message: "upstream down", events: [] }] },
  { name: "send_dispatch_error", sends: [{ reply: "throw_factory", code: "session_unavailable", message: "gone", events: [] }] },
  { name: "unexpected_action", sends: [{ reply: "other", action: "queued", events: [] }] },
  {
    name: "run_error_terminal",
    sends: [
      {
        reply: "wake",
        output: true,
        events: [
          { type: "agent_start" },
          { type: "error", errorMessage: "bad model", statusCode: 400 },
          { type: "agent_end", reason: "error" },
        ],
      },
    ],
  },
  {
    name: "run_error_unauthorized",
    sends: [
      {
        reply: "wake",
        output: true,
        events: [
          { type: "agent_start" },
          { type: "error", errorMessage: "Provider rejected the key", statusCode: 401 },
          { type: "agent_end", reason: "error" },
        ],
      },
    ],
  },
  {
    name: "run_error_no_user_credentials",
    sends: [
      {
        reply: "wake",
        output: true,
        events: [
          { type: "agent_start" },
          {
            type: "error",
            errorMessage: "Tenant model credential policy could not be resolved: the request has no authenticated user",
          },
          { type: "agent_end", reason: "error" },
        ],
      },
    ],
  },
  {
    name: "aborted_with_stop_requested",
    stopRequested: true,
    sends: [{ reply: "wake", output: true, events: [{ type: "agent_end", reason: "aborted" }] }],
  },
  {
    name: "aborted_without_stop",
    sends: [{ reply: "wake", output: true, events: [{ type: "agent_end", reason: "aborted" }] }],
  },
  {
    name: "aborted_after_permanent_om_failure",
    sends: [
      {
        reply: "wake",
        output: true,
        events: [
          { type: "om_observation_failed", error: "HTTP 400 Bad Request" },
          { type: "agent_end", reason: "aborted" },
        ],
      },
    ],
  },
  {
    name: "aborted_after_transient_om_failure",
    sends: [
      {
        reply: "wake",
        output: true,
        events: [
          { type: "om_observation_failed", error: "rate limit exceeded (429)" },
          { type: "agent_end", reason: "aborted" },
        ],
      },
    ],
  },
  {
    name: "stop_requested_during_redelivery_loop",
    stopRequested: true,
    sends: [{ reply: "deliver", events: COMPLETE }],
  },
  { name: "run_overdue", timeoutMs: 50, runStillActive: true, sends: [{ reply: "deliver", events: [] }] },
  { name: "run_not_ended", timeoutMs: 50, sends: [{ reply: "deliver", events: [] }] },
  { name: "session_missing", sessionMissing: true, sends: [] },
  { name: "binding_missing", bindingMissing: true, sends: [] },
  { name: "no_owner", noOwner: true, sends: [] },
  { name: "wake_without_output_on_retry", attempts: 3, sends: [{ reply: "wake", output: false, events: [] }] },
  {
    name: "exit_plan_approval_limit",
    stages: ["exec"],
    timeoutMs: 50,
    sends: [{ reply: "wake", output: true, events: SUSPEND_SUBMIT }],
    responds: [{ events: SUSPEND_SUBMIT }, { events: SUSPEND_SUBMIT }, { events: SUSPEND_SUBMIT }],
  },
  {
    name: "exit_auto_approved",
    stages: ["exec"],
    timeoutMs: 50,
    sends: [{ reply: "wake", output: true, events: SUSPEND_SUBMIT }],
    responds: [{ events: COMPLETE }],
  },
  {
    name: "exit_resume_claimed_then_completes",
    stages: ["exec"],
    timeoutMs: 50,
    sends: [{ reply: "wake", output: true, events: SUSPEND_SUBMIT }],
    responds: [
      { events: [{ type: "error", errorMessage: "run already claimed", errorId: "AGENT_RESUME_ALREADY_CLAIMED" }] },
      { events: COMPLETE },
    ],
  },
  {
    name: "exit_resume_fails_terminal",
    stages: ["exec"],
    timeoutMs: 50,
    sends: [{ reply: "wake", output: true, events: SUSPEND_SUBMIT }],
    responds: [{ events: [{ type: "error", errorMessage: "bad model", statusCode: 400 }] }],
  },
];

function contextOf(requestContext) {
  return Object.fromEntries(requestContext.registry);
}

function toWatchEvent(event) {
  if (event.type !== "error") return event;
  return {
    type: "error",
    error: Object.assign(new Error(event.errorMessage), { statusCode: event.statusCode, id: event.errorId }),
  };
}

async function runScenario(scenario) {
  const trace = [];
  let sendIndex = 0;
  let respondIndex = 0;
  let listener;
  const stopState = { requested: scenario.stopRequested ?? false };
  const emit = (events) => {
    for (const event of events) listener?.(toWatchEvent(event));
  };

  const session = {
    identity: { getId: () => "s1", getOwnerId: () => "user_1" },
    state: { get: () => ({}) },
    model: { get: () => "fake-model" },
    getWorkspace: () => null,
    thread: { requireId: () => "t1", switch: async () => {} },
    subscribe(fn) {
      listener = fn;
      return () => {
        listener = undefined;
      };
    },
    sendNotificationSignal(input, options) {
      const step = scenario.sends[sendIndex];
      sendIndex += 1;
      if (!step) throw new Error(`unscripted send #${sendIndex}`);
      trace.push({
        op: "send",
        sourceId: input.sourceId,
        dedupeKey: input.dedupeKey,
        ifActive: options.ifActive.behavior,
        ifIdle: options.ifIdle.behavior,
        requestContext: contextOf(options.requestContext),
      });
      emit(step.events);
      switch (step.reply) {
        case "throw":
          return Promise.reject(new Error(step.message));
        case "throw_factory":
          return Promise.reject(new FactoryDispatchError(step.code, step.message));
        case "persisted-false":
          return { persisted: Promise.resolve(), accepted: Promise.resolve(undefined) };
        case "other":
          return { persisted: Promise.resolve(), accepted: Promise.resolve({ action: step.action }) };
        case "deliver":
          return { persisted: Promise.resolve(), accepted: Promise.resolve({ action: "deliver" }) };
        case "wake":
          return {
            persisted: Promise.resolve(),
            accepted: Promise.resolve(
              step.output
                ? {
                    action: "wake",
                    output: {
                      consumeStream: async () => {
                        trace.push({ op: "consume_stream" });
                        if (step.consumeError) throw new Error(step.consumeError);
                      },
                    },
                  }
                : { action: "wake" },
            ),
          };
        default:
          throw new Error(`unknown reply ${step.reply}`);
      }
    },
    respondToToolSuspension({ toolCallId, requestContext }) {
      trace.push({ op: "respond", toolCallId, requestContext: contextOf(requestContext) });
      const step = scenario.responds?.[respondIndex];
      respondIndex += 1;
      if (!step) throw new Error(`unscripted respond #${respondIndex}`);
      emit(step.events);
      return Promise.resolve();
    },
    abort() {
      trace.push({ op: "abort" });
    },
  };

  const controller = {
    async getSession(sessionId) {
      if (scenario.sessionMissing || sessionId !== "s1") return undefined;
      return session;
    },
    listActiveThreadRuns() {
      return scenario.runStillActive ? [{ threadId: "t1", runId: "r1" }] : [];
    },
  };

  let resolveOutcome;
  const outcomeP = new Promise((resolve) => {
    resolveOutcome = resolve;
  });

  let claimed = false;
  const storage = {
    onClaimableWork: () => () => {},
    renewPendingStartLease: async () => true,
    listRunBindings: async () => (scenario.bindingMissing ? [] : [BINDING]),
    get: async () => ({
      id: "w1",
      title: "Item",
      board: AUTO_BOARD,
      stages: scenario.stages ?? [],
      sessions: scenario.noOwner ? {} : { developer: { startedBy: "user_1" } },
    }),
    clearRunBindingStopRequest: async () => {
      trace.push({ op: "clear_stop_request" });
    },
    runBindingStopRequested: async () => {
      trace.push({ op: "stop_requested", value: stopState.requested });
      return stopState.requested;
    },
    claimPendingStarts: async () => {
      if (claimed) return [];
      claimed = true;
      return [{ ...RECORD, attempts: scenario.attempts ?? 0 }];
    },
    claimDeferredDecisions: async () => [],
    nextClaimableAt: async () => null,
    completePendingStart: async () => {
      resolveOutcome({ outcome: "complete" });
      return true;
    },
    failPendingStart: async (args) => {
      resolveOutcome({
        outcome: "fail",
        failureCode: args.failureCode,
        terminal: args.terminal,
        lastError: args.lastError,
        availableAtDeltaMs: Math.round((args.availableAt.getTime() - args.now.getTime()) / 1000) * 1000,
      });
    },
  };

  const dispatcher = new FactoryDecisionDispatcher({
    controller,
    storage,
    boards,
    ownerId: "dispatcher-test",
    maxInFlight: 1,
    maxInteractiveInFlight: 0,
    skillCompletionObservationTimeoutMs: scenario.timeoutMs ?? 60_000,
  });
  dispatcher.start();
  const guard = setTimeout(() => resolveOutcome({ outcome: "no-outcome" }), 5000);
  const outcome = await outcomeP;
  clearTimeout(guard);
  await dispatcher.stop();
  const { name, ...input } = scenario;
  return { name, input: { ...input, context: CONTEXT }, trace, outcome };
}

const cases = [];
for (const scenario of SCENARIOS) cases.push(await runScenario(scenario));

process.stdout.write(
  JSON.stringify({ source: { package: "@mastra/factory", version: pkgVersion, node: process.version }, cases }, null, 2) +
    "\n",
);
