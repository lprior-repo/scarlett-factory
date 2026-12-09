import assert from "node:assert/strict";

const base = "http://127.0.0.1:4127";
const sessions = "/api/agent-controller/code/sessions";
const origin = { origin: base };
const rows = [];
const phase = process.argv[2] ?? "semantics";

async function call(name, method, path) {
  const response = await fetch(base + path, {
    method,
    headers: origin,
    signal: AbortSignal.timeout(5000),
  });
  const text = await response.text();
  const type = response.headers.get("content-type") ?? "";
  const body = type.startsWith("application/json") ? JSON.parse(text) : text;
  rows.push({ name, status: response.status, body });
}

async function post(name, path, body) {
  const response = await fetch(base + path, {
    method: "POST",
    headers: { ...origin, "content-type": "application/json" },
    body: JSON.stringify(body),
    signal: AbortSignal.timeout(10_000),
  });
  const text = await response.text();
  assert.equal(response.status, 200, `${name}: ${response.status} ${text}`);
  return JSON.parse(text);
}

const created = (sessionId, threadId) =>
  post(`create_${sessionId}_${threadId}`, sessions, { sessionId, resourceId: "local", threadId });
const thread = (sessionId, threadId) => `${sessions}/${sessionId}/threads/${threadId}`;
const remove = (name, sessionId, threadId) => call(name, "DELETE", thread(sessionId, threadId));

if (phase === "vector-setup") {
  await created("d7-vector", "d7-vector-thread");
}

if (phase === "semantics") {
  await created("d7-active", "d7-active-thread");
  await created("d7-active", "d7-spare-thread");
  await created("d7-idle", "d7-idle-thread");

  await call("active_thread_list_before", "GET", `${sessions}/d7-active/threads`);
  await remove("delete_spare_thread", "d7-active", "d7-spare-thread");
  await call("active_thread_list_after_spare", "GET", `${sessions}/d7-active/threads`);
  await remove("delete_active_thread", "d7-active", "d7-active-thread");
  await call("active_thread_list_after_active", "GET", `${sessions}/d7-active/threads`);
  await call("session_state_after_active_delete", "GET", `${sessions}/d7-active`);
  await remove("delete_active_thread_again", "d7-active", "d7-active-thread");

  await remove("delete_idle_session_thread", "d7-idle", "d7-idle-thread");
  await remove("delete_idle_session_thread_again", "d7-idle", "d7-idle-thread");

  await created("d7-foreign", "d7-foreign-owned");
  await remove("delete_foreign_resource_thread", "d7-foreign", "d7-foreign-thread");
  await remove("delete_missing_thread", "d7-foreign", "d7-absent-thread");
  await remove("delete_absent_session", "d7-never-started", "d7-never-started-thread");
  await call(
    "delete_unknown_controller",
    "DELETE",
    "/api/agent-controller/unknown/sessions/d7-active/threads/d7-gone-thread",
  );
  await call(
    "delete_removed_scope",
    "DELETE",
    `${thread("d7-active", "d7-gone-thread")}?sessionScope=retired`,
  );
}

if (phase === "vector-delete") {
  await call("vector_thread_list_before", "GET", `${sessions}/d7-vector/threads`);
  await remove("delete_vector_thread", "d7-vector", "d7-vector-thread");
}

process.stdout.write(JSON.stringify(rows));
