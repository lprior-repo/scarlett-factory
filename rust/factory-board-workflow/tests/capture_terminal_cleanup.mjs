import { resolve } from "node:path";
import { pathToFileURL } from "node:url";

const FACTORY_DIST = process.env.FACTORY_DIST;
if (!FACTORY_DIST) throw new Error("FACTORY_DIST must point to @mastra/factory/dist");
const terminalCleanupUrl = pathToFileURL(resolve(FACTORY_DIST, "rules", "terminal-cleanup.js")).href;
const { createTerminalStageCleanup } = await import(terminalCleanupUrl);
const NativeDate = globalThis.Date;
const stamp = "2024-01-01T00:00:00.000Z";
const binding = (id, status, sessionId, workItemId = "wi-1") => ({
  id,
  orgId: "org-1",
  factoryProjectId: "project-1",
  workItemId,
  role: "agent",
  threadId: `thread-${id}`,
  resourceId: `resource-${id}`,
  sessionId,
  branch: "main",
  status,
  createdAt: stamp,
  revokedAt: status === "revoked" ? "2024-01-02T00:00:00.000Z" : null,
});
const error = (message, name = "Error") => ({ name, message });
const scenarios = [
  {
    name: "given_a_terminal_transition_when_cleanup_runs_then_active_bindings_are_reconciled_and_only_unowned_runs_are_aborted",
    input: {
      args: {
        orgId: "org-1",
        factoryProjectId: "project-1",
        workItemId: "wi-1",
        revision: 7,
        initiatingBindingId: "initiating",
      },
      item: { id: "wi-1", revision: 7 },
      bindings: [
        binding("moved", "active", "moved-session"),
        binding("revoked", "revoked", "revoked-session"),
        binding("initiating", "active", "initiating-session"),
        binding("free", "active", "free-session"),
        binding("same", "active", "same-session"),
        binding("stale", "active", "stale-session"),
        binding("lookup-error", "active", "lookup-error-session"),
        binding("after-lookup-error", "active", "after-lookup-error-session"),
      ],
      sessions: {
        "moved-session": binding("current-moved", "active", "moved-session", "wi-2"),
        "free-session": null,
        "same-session": binding("current-same", "active", "same-session", "wi-1"),
        "stale-session": binding("current-stale", "revoked", "stale-session", "wi-2"),
      },
      callbacks: { reconcile: true, abort: true, release: true },
      clock: ["2024-02-01T00:00:00.000Z", "2024-02-01T00:00:01.000Z"],
      revokeResult: 6,
      releaseResult: { released: true },
      failures: {
        "reconcileBinding#1": error("reconcile failed"),
        "workItems.findRunBindingBySession#5": error("session lookup failed"),
        "abortSession#2": error("abort failed"),
      },
    },
  },
  {
    name: "given_a_revision_mismatch_when_cleanup_runs_then_the_revision_gate_stops_later_effects",
    input: {
      args: {
        orgId: "org-1",
        factoryProjectId: "project-1",
        workItemId: "wi-1",
        revision: 7,
      },
      item: { id: "wi-1", revision: 8 },
      bindings: [binding("active", "active", "active-session"), binding("revoked", "revoked", "revoked-session")],
      sessions: {},
      callbacks: { reconcile: true, abort: true, release: true },
      clock: ["2024-02-01T00:00:00.000Z", "2024-02-01T00:00:01.000Z"],
      revokeResult: 1,
      failures: {},
    },
  },
  {
    name: "given_best_effort_effect_failures_and_no_revision_when_cleanup_runs_then_later_effects_are_attempted",
    input: {
      args: { orgId: "org-1", factoryProjectId: "project-1", workItemId: "wi-1" },
      item: null,
      bindings: [binding("active", "active", "active-session")],
      sessions: {},
      callbacks: { reconcile: true, abort: true, release: true },
      clock: ["2024-02-01T00:00:00.000Z", "2024-02-01T00:00:01.000Z"],
      revokeResult: 0,
      failures: {
        "workItems.listRunBindings#1": error("initial listing failed"),
        "workItems.get#1": error("work item lookup failed"),
        "workItems.listRunBindings#2": error("abort listing failed"),
        "workItems.revokeRunBindingsForWorkItem#1": error("revoke failed"),
        "workItems.supersedeTerminalDecisionsForWorkItem#1": error("supersede failed"),
        "releaseSandboxes#1": error("release failed"),
      },
    },
  },
  {
    name: "given_a_revisioned_cleanup_when_work_item_lookup_fails_then_initial_ingest_is_kept_and_cleanup_stops",
    input: {
      args: {
        orgId: "org-1",
        factoryProjectId: "project-1",
        workItemId: "wi-1",
        revision: 7,
      },
      item: null,
      bindings: [binding("active", "active", "active-session")],
      sessions: {},
      callbacks: { reconcile: true, abort: true, release: true },
      clock: ["2024-02-01T00:00:00.000Z", "2024-02-01T00:00:01.000Z"],
      revokeResult: 0,
      failures: { "workItems.get#1": error("work item lookup failed") },
    },
  },
  {
    name: "given_optional_callbacks_are_absent_when_cleanup_runs_then_only_storage_effects_run",
    input: {
      args: { orgId: "org-1", factoryProjectId: "project-1", workItemId: "wi-1" },
      item: { id: "wi-1", revision: 3 },
      bindings: [binding("active", "active", "active-session")],
      sessions: {},
      callbacks: { reconcile: false, abort: false, release: false },
      clock: ["2024-02-01T00:00:00.000Z", "2024-02-01T00:00:01.000Z"],
      revokeResult: 1,
      failures: {},
    },
  },
];

async function runScenario(scenario) {
  const input = scenario.input;
  const journal = [];
  const counts = new Map();
  const times = [...input.clock];
  let clockIndex = 0;
  globalThis.Date = class extends NativeDate {
    constructor(...values) {
      if (values.length === 0) {
        const value = times[clockIndex] ?? times[times.length - 1] ?? stamp;
        clockIndex += 1;
        super(value);
      } else {
        super(...values);
      }
    }
  };
  const record = async (name, args, result) => {
    const callNumber = (counts.get(name) ?? 0) + 1;
    counts.set(name, callNumber);
    const entry = { call: name, args: JSON.parse(JSON.stringify(args)) };
    const failure = input.failures[`${name}#${callNumber}`];
    if (failure) {
      entry.error = failure;
      journal.push(entry);
      const thrown = new Error(failure.message);
      thrown.name = failure.name;
      throw thrown;
    }
    if (result !== undefined) entry.result = JSON.parse(JSON.stringify(result));
    journal.push(entry);
    return result;
  };
  const workItems = {
    listRunBindings: async (...args) => record("workItems.listRunBindings", args, input.bindings),
    get: async (args) => record("workItems.get", args, input.item ?? null),
    findRunBindingBySession: async (args) =>
      record("workItems.findRunBindingBySession", args, input.sessions[args.sessionId] ?? null),
    revokeRunBindingsForWorkItem: async (args) =>
      record("workItems.revokeRunBindingsForWorkItem", args, input.revokeResult),
    supersedeTerminalDecisionsForWorkItem: async (args) =>
      record("workItems.supersedeTerminalDecisionsForWorkItem", args, undefined),
  };
  const options = { workItems };
  if (input.callbacks.reconcile) {
    options.reconcileBinding = async (bindingRecord) => record("reconcileBinding", bindingRecord, undefined);
  }
  if (input.callbacks.abort) {
    options.abortSession = async (bindingRecord) => record("abortSession", bindingRecord, undefined);
  }
  if (input.callbacks.release) {
    options.releaseSandboxes = async (args) => record("releaseSandboxes", args, input.releaseResult);
  }
  try {
    await createTerminalStageCleanup(options)(input.args);
    return { name: scenario.name, input, outcome: { status: "resolved" }, journal };
  } catch (caught) {
    return {
      name: scenario.name,
      input,
      outcome: { status: "rejected", error: { name: caught.name, message: caught.message } },
      journal,
    };
  } finally {
    globalThis.Date = NativeDate;
  }
}

const captured = [];
for (const scenario of scenarios) captured.push(await runScenario(scenario));
process.stdout.write(`${JSON.stringify({ export: "createTerminalStageCleanup", scenarios: captured }, null, 2)}\n`);
