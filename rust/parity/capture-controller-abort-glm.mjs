const base = "http://127.0.0.1:4127";
const sessions = "/api/agent-controller/code/sessions";
const rows = [];

async function record(name, path, options = {}) {
  const method = options.method ?? "POST";
  const headers = { origin: base, ...(options.headers ?? {}) };
  if (options.body !== undefined) headers["content-type"] = "application/json";
  const response = await fetch(base + path, {
    method,
    headers,
    body: options.body,
    signal: AbortSignal.timeout(5000),
  });
  const text = await response.text();
  const json = response.headers.get("content-type")?.startsWith("application/json");
  rows.push({ name, status: response.status, contentType: response.headers.get("content-type"),
    body: json ? JSON.parse(text) : text, raw: json ? null : text });
}

await record("session_create_live", sessions, {
  body: JSON.stringify({ resourceId: "local", sessionId: "abort-glm-live" }),
});
await record("abort_live_idle", `${sessions}/abort-glm-live/abort`, { body: "{}" });
await record("abort_live_idle_repeat", `${sessions}/abort-glm-live/abort`);
await record("abort_resumed_thread", `${sessions}/abort-glm-thread/abort`, { body: "{}" });
await record("abort_never_started", `${sessions}/abort-glm-absent/abort`, { body: "{}" });
await record("abort_unknown_controller", "/api/agent-controller/unknown/sessions/abort-glm-thread/abort", {
  body: "{}",
});
await record("abort_removed_scope", `${sessions}/abort-glm-thread/abort?sessionScope=retired`, {
  body: "{}",
});
await record("abort_foreign_origin", `${sessions}/abort-glm-thread/abort`, {
  headers: { origin: "http://evil.example" },
  body: "{}",
});
await record("abort_malformed_body", `${sessions}/abort-glm-thread/abort`, { body: "{" });
await record("abort_unexpected_body", `${sessions}/abort-glm-thread/abort`, {
  body: JSON.stringify({ unexpected: 1 }),
});
await record("abort_empty_session", `${sessions}//abort`, { body: "{}" });
await record("abort_foreign_thread", `${sessions}/abort-glm-foreign/abort`, { body: "{}" });
await record("abort_self_resource_thread", `${sessions}/abort-glm-self/abort`, { body: "{}" });
await record("abort_get", `${sessions}/abort-glm-thread/abort`, { method: "GET" });
await record("abort_options", `${sessions}/abort-glm-thread/abort`, { method: "OPTIONS" });
process.stdout.write(JSON.stringify(rows));