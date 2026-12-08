// Generator for tests/fixtures/kickoff.json.
//
// Drives the shipped `FactoryDecisionDispatcher` (`@mastra/factory/dist/rules/dispatcher.js`) through its
// public `start()` loop, so the kickoff leg (`#dispatchPendingStart`, `awaitNotification`, `watchRun`) runs
// unmodified. Storage, controller and session are scripted fakes with no network. Every call that crosses
// the session/storage seam is recorded as a trace entry; the terminal storage write is the outcome.
//
// Run: MASTRA_FACTORY_DIST=<.../@mastra/factory/dist> node capture-kickoff.mjs > ../fixtures/kickoff.json

import { readFileSync } from "node:fs";
import { join } from "node:path";
import { pathToFileURL } from "node:url";

const dist = process.env.MASTRA_FACTORY_DIST;
if (!dist) throw new Error("set MASTRA_FACTORY_DIST to the @mastra/factory dist directory");
const { FactoryDecisionDispatcher } = await import(pathToFileURL(join(dist, "rules/dispatcher.js")).href);
const { FactoryDispatchError } = await import(pathToFileURL(join(dist, "rules/dispatch-errors.js")).href);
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

const COMPLETE = [{ type: "agent_start" }, { type: "agent_end", reason: "complete" }];

// `sends[i]` scripts the reply to the i-th `sendNotificationSignal`. `events` are emitted to subscribers
// synchronously during that send (the run's stream), after the send has been recorded.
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
    name: "aborted_with_stop_requested",
    stopRequested: true,
    sends: [{ reply: "wake", output: true, events: [{ type: "agent_end", reason: "aborted" }] }],
  },
  {
    name: "aborted_without_stop",
    sends: [{ reply: "wake", output: true, events: [{ type: "agent_end", reason: "aborted" }] }],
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
];

async function runScenario(scenario) {
  const trace = [];
  let sendIndex = 0;
  let listener;
  const stopState = { requested: scenario.stopRequested ?? false };

  const session = {
    identity: { getId: () => "s1", getOwnerId: () => "user_1" },
    state: { get: () => ({}) },
    model: { get: () => "fake-model" },
    getWorkspace: () => undefined,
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
      });
      for (const event of step.events) {
        listener?.(
          event.type === "error"
            ? { type: "error", error: Object.assign(new Error(event.errorMessage), { statusCode: event.statusCode }) }
            : event,
        );
      }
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
    async respondToToolSuspension({ toolCallId }) {
      trace.push({ op: "respond", toolCallId });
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
      stages: [],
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
        // retryAt uses the cycle clock, not the write clock: round to whole seconds so the fixture is stable.
        availableAtDeltaMs: Math.round((args.availableAt.getTime() - args.now.getTime()) / 1000) * 1000,
      });
    },
  };

  const dispatcher = new FactoryDecisionDispatcher({
    controller,
    storage,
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
  return { name, input, trace, outcome };
}

const cases = [];
for (const scenario of SCENARIOS) cases.push(await runScenario(scenario));

process.stdout.write(
  JSON.stringify({ source: { package: "@mastra/factory", version: pkgVersion, node: process.version }, cases }, null, 2) +
    "\n",
);
