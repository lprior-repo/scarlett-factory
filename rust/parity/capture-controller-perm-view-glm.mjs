import assert from "node:assert/strict";

const base = "http://127.0.0.1:4127";
const sessions = "/api/agent-controller/code/sessions";
const rows = [];
const phase = process.argv[2] ?? "first";

async function call(method, path, body, headers = {}) {
  const response = await fetch(base + path, {
    method,
    signal: AbortSignal.timeout(10_000),
    headers: body === undefined ? headers : { ...headers, "content-type": "application/json", origin: base },
    ...(body === undefined ? {} : { body: JSON.stringify(body) }),
  });
  const text = await response.text();
  const type = response.headers.get("content-type") ?? "";
  const parsed = type.startsWith("application/json") ? JSON.parse(text) : null;
  return {
    status: response.status,
    keys: parsed && typeof parsed === "object" ? Object.keys(parsed) : null,
    body: parsed ?? text,
  };
}

async function record(name, path, headers) {
  rows.push({ name, method: "GET", path, ...(await call("GET", path, undefined, headers)) });
}

const get = (name, id) => record(name, `${sessions}/${id}/permissions`);

if (phase === "first") {
  const created = await call("POST", sessions, { sessionId: "perm-view-glm-live", resourceId: "local", threadId: "perm-view-glm-cold" });
  rows.push({ name: "create_live", method: "POST", path: sessions, ...created });
  const rebound = await call("POST", sessions, { sessionId: "perm-view-glm-live2", resourceId: "local", threadId: "perm-view-glm-custom" });
  rows.push({ name: "create_live_changed_thread", method: "POST", path: sessions, ...rebound });
  await get("live_default", "perm-view-glm-live");
  await get("live_changed_thread", "perm-view-glm-live2");
  await get("cold_default", "perm-view-glm-cold");
  await get("cold_changed", "perm-view-glm-custom");
  await get("stored_key_order", "perm-view-glm-order");
  await get("cold_empty_rules", "perm-view-glm-cold-empty");
  await get("malformed_rules", "perm-view-glm-malformed");
  await get("local_project_scope", "perm-view-glm-project");
  await get("local_project_scope_again", "perm-view-glm-project");
  await get("project_mcp_category_set", "perm-view-glm-project-mcp");
  await get("project_partial_rules", "perm-view-glm-project-partial");
  await get("session_row_without_project", "perm-view-glm-project-no-project");
  await get("foreign_project_scope", "perm-view-glm-foreign-project");
  await get("foreign_resource", "perm-view-glm-foreign");
  await get("private_peer_session", "perm-view-glm-peer-private");
  await get("other_org_session", "perm-view-glm-other-org");
  await get("never_started", "perm-view-glm-never");
  await record("missing_controller", "/api/agent-controller/missing/sessions/perm-view-glm-cold/permissions");
  await record("missing_controller_removed_scope", "/api/agent-controller/missing/sessions/perm-view-glm-cold/permissions?sessionScope=legacy");
  await record("foreign_origin", `${sessions}/perm-view-glm-cold/permissions`, { origin: "https://foreign.example" });
  await get("removed_scope", "perm-view-glm-cold/permissions?sessionScope=legacy");
  await get("peer_thread_as_session", "perm-view-glm-peer");
  await get("encoded_session", "perm-view-glm%2Dcold");
  await get("unknown_query", "perm-view-glm-cold/permissions?ignored=1");
  await get("resource_session", "local");
} else {
  await get("restarted_project_scope", "perm-view-glm-project");
  await get("restarted_project_partial", "perm-view-glm-project-partial");
  await get("restarted_local", "perm-view-glm-custom");
}
process.stdout.write(JSON.stringify({ phase, rows }));
