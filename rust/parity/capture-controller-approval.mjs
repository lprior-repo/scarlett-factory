import assert from "node:assert/strict";

const base = "http://127.0.0.1:4127";
const sessions = "/api/agent-controller/code/sessions";
const origin = { origin: base };
const frameDeadline = AbortSignal.timeout(25_000);
const kind = process.argv[2] ?? "original";
const native = kind === "native";

const requests = [];
const events = [];
const storedRows = [];

function mask(value) {
  return typeof value === "string" && value.startsWith("call_") ? "call_<masked>" : value;
}

function record(name, method, path, status, body, response) {
  requests.push({
    name,
    method,
    path,
    status,
    body: mask(body) ?? null,
    response: response ?? null,
  });
}

async function json(name, path, body, method) {
  const httpMethod = method ?? (body === undefined ? "GET" : "POST");
  const response = await fetch(`${base}${path}`, {
    method: httpMethod,
    body: body === undefined ? undefined : JSON.stringify(body),
    headers: body === undefined ? origin : { ...origin, "content-type": "application/json" },
    signal: AbortSignal.timeout(10_000),
  });
  const text = await response.text();
  const parsed = text ? JSON.parse(text) : null;
  record(name, httpMethod, path, response.status, body, parsed);
  return { status: response.status, body: parsed };
}

async function connect(sessionPath, query) {
  const response = await fetch(`${base}${sessionPath}/stream${query}`, {
    headers: { ...origin, accept: "text/event-stream" },
    signal: frameDeadline,
  });
  assert.equal(response.status, 200, `${sessionPath}/stream status`);
  const reader = response.body.pipeThrough(new TextDecoderStream()).getReader();
  let pending = "";
  return {
    async frame() {
      while (true) {
        const end = pending.indexOf("\n\n");
        if (end >= 0) {
          const frame = pending.slice(0, end);
          pending = pending.slice(end + 2);
          if (frame.startsWith(":")) return frame;
          assert.ok(frame.startsWith("data: "), frame);
          return JSON.parse(frame.slice(6));
        }
        const next = await reader.read();
        assert.equal(next.done, false, "SSE ended before the expected frame");
        pending += next.value;
      }
    },
    close: () => reader.cancel(),
  };
}

async function registerProvider(name, url) {
  const { status, body } = await json("registerProvider", "/web/config/custom-providers", {
    name,
    url,
    apiKey: "synthetic-fixture-key",
    models: ["echo"],
    check: false,
  });
  assert.equal(status, 200);
  assert.equal(body.ok, true);
  return body.provider;
}

async function openSession(sessionId, provider, tags) {
  const sessionPath = `${sessions}/${sessionId}`;
  const created = await json("createSession", sessions, {
    resourceId: "local",
    sessionId,
    threadId: sessionId,
    tags,
  });
  assert.equal(created.status, 200, JSON.stringify(created));
  const selected = await json("selectModel", `${sessionPath}/model`, {
    modelId: `${provider.id}/echo`,
  });
  assert.equal(selected.status, 200, JSON.stringify(selected));
  return { sessionPath };
}

async function send(sessionPath, message) {
  const sent = await json("sendMessage", `${sessionPath}/messages`, { message });
  assert.equal(sent.status, 200, JSON.stringify(sent));
}

async function readUntil(stream, terminalTypes, maxFrames = 120) {
  const frames = [];
  let terminal = null;
  for (let i = 0; i < maxFrames; i += 1) {
    const event = await stream.frame();
    if (typeof event === "string") continue;
    frames.push(event);
    events.push(event.type);
    if (event.type === "error") {
      terminal = event;
      break;
    }
    if (terminalTypes.includes(event.type)) {
      terminal = event;
      break;
    }
  }
  return { frames, terminal };
}

function log(label, value) {
  process.stderr.write(`capture ${label}: ${JSON.stringify(value)}\n`);
}

if (!native) {
  const providerA = await registerProvider("Approval Capture A", "http://127.0.0.1:4131/v1");
  const providerB = await registerProvider("Approval Capture B", "http://127.0.0.1:4132/v1");
  log("providers", { a: providerA.id, b: providerB.id });

  {
    const { sessionPath } = await openSession(
      "approval-capture-create-workflow",
      providerA,
      undefined
    );

    const yoloFlip = await json(
      "setYoloFalse",
      `${sessionPath}/state`,
      { state: { yolo: false } },
      "PUT"
    );
    assert.equal(yoloFlip.status, 200, JSON.stringify(yoloFlip));

    const state = await json("getState", sessionPath);
    assert.equal(state.status, 200, JSON.stringify(state));
    assert.equal(state.body.settings.yolo, false);

    const live = await connect(sessionPath, "?displayState=true");
    assert.equal(await live.frame(), ": connected");

    await send(sessionPath, "[tool] create a workflow");
    const { frames, terminal } = await readUntil(live, [
      "tool_approval_required",
      "tool_suspended",
      "agent_end",
    ]);
    assert.equal(terminal.type, "tool_approval_required");
    log("create_workflow_parked", {
      terminal: {
        type: terminal.type,
        toolCallId: terminal.toolCallId,
        toolName: terminal.toolName,
        frameTypes: frames.map((frame) => frame.type),
      },
    });

    let storedRow = null;
    for (let i = 0; i < 30; i += 1) {
      const event = await live.frame();
      if (typeof event === "string") continue;
      events.push(event.type);
      if (event.type === "display_state_changed") {
        storedRow = event.displayState.pendingApprovals;
        break;
      }
    }
    log("create_workflow_stored_row", { storedRow });
    if (storedRow) storedRows.push({ name: "create_workflow", storedRow });

    const approve = await json("toolApprovalApprove", `${sessionPath}/tool-approval`, {
      toolCallId: terminal.toolCallId,
      approved: true,
    });
    log("tool_approval_approve", { status: approve.status, body: approve.body });

    const unknown = await json("toolApprovalUnknown", `${sessionPath}/tool-approval`, {
      toolCallId: "call_unknown",
      approved: true,
    });
    log("tool_approval_unknown", { status: unknown.status, body: unknown.body });
    await live.close();
  }

  {
    const { sessionPath } = await openSession("approval-capture-ask-user", providerB, undefined);

    const live = await connect(sessionPath, "?displayState=true");
    assert.equal(await live.frame(), ": connected");

    await send(sessionPath, "[tool] ask the user");
    const armed = await readUntil(live, [
      "tool_approval_required",
      "tool_suspended",
      "agent_end",
    ]);
    assert.equal(armed.terminal.type, "tool_approval_required");
    log("ask_user_parked", {
      terminal: {
        type: armed.terminal.type,
        toolCallId: armed.terminal.toolCallId,
        toolName: armed.terminal.toolName,
        frameTypes: armed.frames.map((frame) => frame.type),
      },
    });

    const approve = await json("toolApprovalApproveAskUser", `${sessionPath}/tool-approval`, {
      toolCallId: armed.terminal.toolCallId,
      approved: true,
    });
    log("ask_user_approval_approve", { status: approve.status, body: approve.body });

    const { frames, terminal } = await readUntil(live, ["tool_suspended", "agent_end"]);
    assert.equal(terminal.type, "tool_suspended");
    log("ask_user_suspended", {
      terminal: {
        type: terminal.type,
        toolCallId: terminal.toolCallId,
        toolName: terminal.toolName,
        runId: terminal.runId,
        frameTypes: frames.map((frame) => frame.type),
      },
    });

    const resume = await json("toolSuspensionResume", `${sessionPath}/tool-suspension`, {
      toolCallId: terminal.toolCallId,
      runId: terminal.runId,
      resumeData: "yes",
    });
    log("tool_suspension_resume", { status: resume.status, body: resume.body });

    const unknown = await json("toolSuspensionUnknown", `${sessionPath}/tool-suspension`, {
      toolCallId: "call_unknown",
      resumeData: {},
    });
    log("tool_suspension_unknown", { status: unknown.status, body: unknown.body });
    await live.close();
  }
}

{
  const sessionId = `approval-capture-not-pending-${kind}`;
  const sessionPath = `${sessions}/${sessionId}`;
  const created = await json("notPendingCreateSession", sessions, {
    resourceId: "local",
    sessionId,
    threadId: sessionId,
    tags: {},
  });
  assert.equal(created.status, 200, JSON.stringify(created));

  const approval = await json("notPendingToolApproval", `${sessionPath}/tool-approval`, {
    toolCallId: "call_not_pending",
    approved: true,
  });
  assert.equal(approval.status, 200, JSON.stringify(approval));

  const suspension = await json("notPendingToolSuspension", `${sessionPath}/tool-suspension`, {
    toolCallId: "call_not_pending",
    resumeData: "not-pending",
  });
  assert.equal(suspension.status, 200, JSON.stringify(suspension));

  log("not_pending", {
    approval: { status: approval.status, body: approval.body },
    suspension: { status: suspension.status, body: suspension.body },
  });
}

process.stdout.write(JSON.stringify({ kind, requests, events, storedRows }));