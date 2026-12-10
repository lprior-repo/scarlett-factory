import assert from "node:assert/strict";
import { writeFileSync } from "node:fs";

const base = "http://127.0.0.1:4127";
const sessions = "/api/agent-controller/code/sessions";
const rows = [];

async function call(path, { body, method = "POST" } = {}) {
  const started = Date.now();
  let response;
  try {
    response = await fetch(base + path, {
      signal: AbortSignal.timeout(120000),
      method,
      headers: { origin: base, ...(body === undefined ? {} : { "content-type": "application/json" }) },
      ...(body === undefined ? {} : { body: JSON.stringify(body) }),
    });
  } catch (error) {
    process.stderr.write(`${method} ${path} failed after ${Date.now() - started}ms: ${error}\n`);
    throw error;
  }
  const text = await response.text();
  const json = response.headers.get("content-type")?.startsWith("application/json") ? JSON.parse(text) : undefined;
  return { status: response.status, body: json ?? text, ms: Date.now() - started };
}

async function record(name, path, body) {
  const { status, body: parsed, ms } = await call(path, { body });
  rows.push({ name, input: body, status, body: parsed });
}

function subscribe(url) {
  let pending = "";
  let reader;
  const connected = fetch(`${base}${url}`, {
    headers: { origin: base, accept: "text/event-stream" },
    signal: AbortSignal.timeout(120000),
  }).then(async (response) => {
    assert.equal(response.status, 200, `${url} status`);
    reader = response.body.pipeThrough(new TextDecoderStream()).getReader();
  });
  return {
    async frame() {
      await connected;
      for (;;) {
        const end = pending.indexOf("\n\n");
        if (end >= 0) {
          const frame = pending.slice(0, end);
          pending = pending.slice(end + 2);
          return frame.startsWith("data: ") ? JSON.parse(frame.slice(6)) : frame;
        }
        const next = await reader.read();
        assert.equal(next.done, false, "SSE ended before the expected frame");
        pending += next.value;
      }
    },
    close: () => reader?.cancel(),
  };
}

const notification = (summary, extra = {}) => ({ source: "glm-synthetic", kind: "synthetic", summary, ...extra });
const path = (session) => `${sessions}/${session}/notifications`;

async function idleCaseSet() {
  await record("cold_missing_session", path("glm-notif-cold"), notification("cold"));

  const malformed = [
    ["empty_object", {}],
    ["missing_summary", { source: "s", kind: "k" }],
    ["summary_number", { source: "s", kind: "k", summary: 5 }],
    ["summary_null", { source: "s", kind: "k", summary: null }],
    ["priority_invalid", { source: "s", kind: "k", summary: "s", priority: "critical" }],
    ["priority_null", { source: "s", kind: "k", summary: "s", priority: null }],
    ["priority_number", { source: "s", kind: "k", summary: "s", priority: 3 }],
    ["priority_empty", { source: "s", kind: "k", summary: "s", priority: "" }],
    ["source_number", { source: 5, kind: "k", summary: "s" }],
    ["kind_boolean", { source: "s", kind: true, summary: "s" }],
    ["attributes_array", { source: "s", kind: "k", summary: "s", attributes: [] }],
    ["attributes_number_value", { source: "s", kind: "k", summary: "s", attributes: { n: 1 } }],
    ["attributes_nested_value", { source: "s", kind: "k", summary: "s", attributes: { n: { deep: true } } }],
    ["metadata_array", { source: "s", kind: "k", summary: "s", metadata: [] }],
    ["source_id_number", { source: "s", kind: "k", summary: "s", sourceId: 7 }],
    ["dedupe_key_number", { source: "s", kind: "k", summary: "s", dedupeKey: 7 }],
    ["coalesce_key_number", { source: "s", kind: "k", summary: "s", coalesceKey: 7 }],
    ["payload_string", { source: "s", kind: "k", summary: "s", payload: "anything" }],
    ["unknown_field", { source: "s", kind: "k", summary: "s", ignore: "synthetic" }],
  ];
  for (const [name, body] of malformed) {
    await record("malformed_" + name, path("glm-notif-absent"), body);
  }
  const raw = async (name, bodyText) => {
    const response = await fetch(base + path("glm-notif-absent"), {
      method: "POST",
      headers: { origin: base, "content-type": "application/json" },
      body: bodyText,
      signal: AbortSignal.timeout(20000),
    });
    rows.push({ name, input: bodyText, status: response.status, body: await response.json() });
  };
  await raw("malformed_invalid_json", "{not json");
  await raw("malformed_array_body", '["s"]');
  await raw("malformed_string_body", '"s"');
  await raw("malformed_empty_body", "");

  await record("create_attached", sessions, { sessionId: "glm-notif-host", resourceId: "local", threadId: "glm-notif-thread" });
  await record("attached_idle_urgent", path("glm-notif-host"), notification("urgent synthetic", { priority: "urgent" }));
  await record("attached_idle_medium_default", path("glm-notif-host"), notification("default priority synthetic"));
  await record("attached_idle_high", path("glm-notif-host"), notification("high synthetic", { priority: "high" }));
  await record("attached_idle_low", path("glm-notif-host"), notification("low synthetic", { priority: "low" }));
  await record("dedupe_first", path("glm-notif-host"), notification("dedupe first", { dedupeKey: "glm-dedupe" }));
  await record("dedupe_second_same_key", path("glm-notif-host"), notification("dedupe second", { dedupeKey: "glm-dedupe" }));
  await record("coalesce_first", path("glm-notif-host"), notification("coalesce first", { coalesceKey: "glm-coalesce" }));
  await record("coalesce_second", path("glm-notif-host"), notification("coalesce second", { coalesceKey: "glm-coalesce" }));
  await record("full_shape", path("glm-notif-host"), notification("full shape", {
    priority: "low", payload: { synthetic: true }, sourceId: "glm-source", dedupeKey: "glm-full", coalesceKey: "glm-full-c",
    attributes: { flag: true, count: 2 }, metadata: { note: "synthetic" },
  }));
  await record("reserved_routing_metadata", path("glm-notif-host"), notification("routing spoof", {
    priority: "low", metadata: { __mastraNotificationRouting: { requireClaimedOwner: true, scopes: ["admin"] } },
  }));
  await record("unknown_controller", "/api/agent-controller/unknown/sessions/glm-notif-host/notifications", notification("unknown"));
  await record("query_scope_removed", path("glm-notif-host") + "?sessionScope=retired", notification("scoped"));
  await record("foreign_thread_session", path("glm-notif-foreign"), notification("foreign"));
  await record("unknown_session_after_valid", path("glm-notif-unknown"), notification("unknown session"));
}

async function ownedCaseSet() {
  await record("owned_create", sessions, { sessionId: "glm-notif-owned", resourceId: "glm-notif-factory", threadId: "glm-notif-owned" });
  await record("owned_idle_urgent", path("glm-notif-owned"), notification("owned urgent", { priority: "urgent" }));
  await new Promise((resolve) => setTimeout(resolve, 4000));
  await record("owned_idle_low", path("glm-notif-owned"), notification("owned low", { priority: "low" }));
  await record("owned_idle_medium", path("glm-notif-owned"), notification("owned medium", { priority: "medium" }));
  await new Promise((resolve) => setTimeout(resolve, 4000));
}

async function activeCaseSet() {
  const registered = await call("/web/config/custom-providers", {
    body: {
      name: "GLM Notification Oracle",
      url: "http://127.0.0.1:4132/v1",
      apiKey: "synthetic-fixture-key",
      models: ["echo"],
      check: false,
    },
  });
  assert.equal(registered.status, 200, JSON.stringify(registered.body));
  const model = `${registered.body.provider.id}/echo`;
  const session = "glm-notif-active";
  const sessionPath = path(session);
  await record("active_create", sessions, { sessionId: session, resourceId: "local", threadId: session });
  await record("active_select_model", `${sessions}/${session}/model`, { modelId: model });
  const events = subscribe(`${sessions}/${session}/stream?displayState=false`);
  assert.equal(await events.frame(), ": connected");
  await record("active_send_message", `${sessions}/${session}/messages`, { message: "synthetic active run" });
  const until = async (wanted) => {
    for (;;) {
      const event = await events.frame();
      assert.notEqual(event.type, "error", JSON.stringify(event));
      if (event !== ": heartbeat" && event.type !== "message_update") rows.push({ name: "active_frame", status: 200, body: event });
      if (wanted(event)) return;
    }
  };
  await until((event) => event.type === "agent_start");
  const during = [
    ["active_during_run_low", "active low", { priority: "low" }],
    ["active_during_run_medium", "active medium", { priority: "medium" }],
    ["active_during_run_high", "active high", { priority: "high" }],
    ["active_during_run_urgent", "active urgent", { priority: "urgent" }],
  ].map(async ([name, summary, extra]) => {
    const { status, body, ms } = await call(sessionPath, { body: notification(summary, extra) });
    rows.push({ name, status, body, ms });
  });
  await until((event) => event.type === "agent_end");
  const settledAt = Date.now();
  await Promise.all(during);
  rows.push({ name: "active_mid_run_settled_after_agent_end_ms", status: 200, body: Date.now() - settledAt });
  await new Promise((resolve) => setTimeout(resolve, 2000));
  await record("active_after_run_idle_urgent", sessionPath, notification("after run urgent", { priority: "urgent" }));
  await new Promise((resolve) => setTimeout(resolve, 2000));
  events.close();
}

try {
  if (process.argv[2] === "active") {
    await activeCaseSet();
  } else if (process.argv[2] === "owned") {
    await ownedCaseSet();
  } else {
    await idleCaseSet();
  }
  process.stdout.write(JSON.stringify(rows));
} catch (error) {
  process.stderr.write(`${error}\n`);
  process.stdout.write(JSON.stringify(rows));
  process.exitCode = 1;
}
