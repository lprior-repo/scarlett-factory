import assert from "node:assert/strict";

const base = "http://127.0.0.1:4127";
const sessions = "/api/agent-controller/code/sessions";
const parked = "/web/user-sessions/usw-parked/parked-approval";
const start = (id) => `/web/user-sessions/${id}/sandbox/start`;
const origin = { origin: base };
const frameDeadline = AbortSignal.timeout(25_000);
const kind = process.argv[2] ?? "original";
const native = kind === "native";

const requests = [];

async function call(name, method, path, body, headers) {
  const init = {
    method,
    headers: { ...(headers ?? { ...origin, "content-type": "application/json" }) },
    signal: AbortSignal.timeout(20_000),
  };
  if (body !== undefined) init.body = typeof body === "string" ? body : JSON.stringify(body);
  const response = await fetch(`${base}${path}`, init);
  const text = await response.text();
  let parsed = null;
  try {
    parsed = text ? JSON.parse(text) : null;
  } catch {
    parsed = { raw: text };
  }
  requests.push({ name, method, path, status: response.status, response: parsed });
  return { status: response.status, body: parsed };
}

const post = (name, path, body, headers) => call(name, "POST", path, body, headers);

async function registerProvider(name, url) {
  const { status, body } = await post("registerProvider", "/web/config/custom-providers", {
    name,
    url,
    apiKey: "synthetic-fixture-key",
    models: ["echo"],
    check: false,
  });
  assert.equal(status, 200, JSON.stringify(body));
  assert.equal(body.ok, true);
  return body.provider;
}

async function openSession(sessionId, provider) {
  const sessionPath = `${sessions}/${sessionId}`;
  const created = await post("createSession", sessions, {
    resourceId: "local",
    sessionId,
    threadId: sessionId,
    tags: {},
  });
  assert.equal(created.status, 200, JSON.stringify(created));
  const selected = await post("selectModel", `${sessionPath}/model`, {
    modelId: `${provider.id}/echo`,
  });
  assert.equal(selected.status, 200, JSON.stringify(selected));
  return sessionPath;
}

async function connect(sessionPath) {
  const response = await fetch(`${base}${sessionPath}/stream?displayState=true`, {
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

async function parkApproval(sessionPath) {
  const live = await connect(sessionPath);
  assert.equal(await live.frame(), ": connected");
  const sent = await post("sendMessage", `${sessionPath}/messages`, {
    message: "[tool] create a workflow",
  });
  assert.equal(sent.status, 200, JSON.stringify(sent));
  let terminal = null;
  for (let i = 0; i < 120 && !terminal; i += 1) {
    const event = await live.frame();
    if (typeof event === "string") continue;
    if (["tool_approval_required", "tool_suspended", "agent_end", "error"].includes(event.type)) {
      terminal = event;
    }
  }
  assert.equal(terminal?.type, "tool_approval_required", JSON.stringify(terminal));
  live.close();
  return terminal;
}

const parkedCases = [
  ["parkedMalformedJson", "{not json", undefined],
  ["parkedNotJson", "synthetic", undefined],
  ["parkedEmptyObject", {}, undefined],
  ["parkedUnknownDecision", { decision: "yes" }, undefined],
  ["parkedUnknownField", { decision: "approve", extra: true }, undefined],
  ["parkedBlankReason", { decision: "decline", reason: "  " }, undefined],
  ["parkedBlankToolCallId", { decision: "approve", toolCallId: " " }, undefined],
  ["parkedNumericDecision", { decision: 1 }, undefined],
  ["parkedNullBody", null, undefined],
  ["parkedMissingSession", { decision: "approve" }, "usw-missing"],
  ["parkedForeignOrg", { decision: "approve" }, "usw-other-org"],
  ["parkedPrivateForeign", { decision: "approve" }, "usw-private-peer"],
  ["parkedPeerNoBinding", { decision: "approve" }, "usw-peer"],
  ["parkedLiveNoWaiting", { decision: "approve" }, "usw-idle"],
  ["parkedLiveUnknownToolCall", { decision: "approve", toolCallId: "call_unknown" }, "usw-parked"],
  ["parkedOffsiteOrigin", { decision: "approve" }, "usw-idle", { origin: "http://example.com", "content-type": "application/json" }],
  ["parkedEmptyBody", undefined, "usw-idle"],
];

const LIVE_ONLY = new Set(["parkedLiveUnknownToolCall"]);
const startCases = [
  ["startMissingSession", "usw-missing", undefined],
  ["startForeignOrg", "usw-other-org", undefined],
  ["startPrivateForeign", "usw-private-peer", undefined],
  ["startPeerSession", "usw-peer", undefined],
  ["startColdWithProject", "usw-cold", undefined],
  ["startColdPrivate", "usw-cold-private", undefined],
  ["startColdAgain", "usw-cold", undefined],
  ["startLiveSession", "usw-idle", undefined],
  ["startOffsiteOrigin", "usw-cold-private", { origin: "http://example.com", "content-type": "application/json" }],
  ["startWrongMethodGet", "usw-cold", undefined],
];

if (!native) {
  const provider = await registerProvider("User Session Writes Capture", "http://127.0.0.1:4131/v1");
  const parkedPath = await openSession("usw-parked", provider);
  const yolo = await call(
    "setYoloFalse",
    "PUT",
    `${parkedPath}/state`,
    { state: { yolo: false } },
    { ...origin, "content-type": "application/json" }
  );
  assert.equal(yolo.status, 200, JSON.stringify(yolo));
  requests.pop();
  await openSession("usw-idle", provider);
  const terminal = await parkApproval(parkedPath);
  requests.push({
    name: "parkedTerminal",
    method: "SSE",
    path: `${parkedPath}/stream`,
    status: 200,
    response: { type: terminal.type, toolName: terminal.toolName },
  });
  await call("parkedWrongMethodGet", "GET", parked, undefined, origin);
  for (const [name, body, session, headers] of parkedCases) {
    await post(name, session ? `/web/user-sessions/${session}/parked-approval` : parked, body, headers);
  }
  await post("parkedLiveApprove", parked, { decision: "approve" });
  await post("parkedLiveApproveAgain", parked, { decision: "approve" });
} else {
  await call("parkedWrongMethodGet", "GET", parked, undefined, origin);
  for (const [name, body, session, headers] of parkedCases) {
    if (LIVE_ONLY.has(name)) continue;
    await post(name, session ? `/web/user-sessions/${session}/parked-approval` : parked, body, headers);
  }
}

if (!native) {
  for (const [name, session, headers] of startCases) {
    if (name === "startWrongMethodGet") {
      await call(name, "GET", start(session), undefined, { ...origin, "content-type": "application/json" });
    } else {
      await post(name, start(session), {}, headers);
    }
  }
}

process.stdout.write(JSON.stringify({ kind, requests }));
