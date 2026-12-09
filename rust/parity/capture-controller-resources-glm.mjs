import assert from "node:assert/strict";

const base = "http://127.0.0.1:4127";
const sessions = "/api/agent-controller/code/sessions";
const rows = [];
const phase = process.argv[2] ?? "first";

async function call(method, path, body) {
  const response = await fetch(base + path, {
    method,
    signal: AbortSignal.timeout(10_000),
    ...(body === undefined
      ? {}
      : { headers: { "content-type": "application/json", origin: base }, body: JSON.stringify(body) }),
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

async function record(name, method, path, body) {
  const out = await call(method, path, body);
  rows.push({ name, method, path, ...out });
}

const get = (name, path) => record(name, "GET", path);

if (phase === "first") {
  rows.push({ name: "create_live", method: "POST", path: sessions,
    ...(await call("POST", sessions, { sessionId: "res-view-glm-live", resourceId: "res-view-glm-user-a", threadId: "res-view-glm-owner-a" })) });
  await get("live_session", `${sessions}/res-view-glm-live/resources`);
  rows.push({ name: "create_live_local", method: "POST", path: sessions,
    ...(await call("POST", sessions, { sessionId: "res-view-glm-live-local", resourceId: "local", threadId: "res-view-glm-shared" })) });
  await get("live_local_session", `${sessions}/res-view-glm-live-local/resources`);
  await get("cold_same_id_thread", `${sessions}/res-view-glm-owner-a/resources`);
  await get("cold_earlier_thread", `${sessions}/res-view-glm-owner-a-old/resources`);
  await get("cold_other_owner", `${sessions}/res-view-glm-owner-b/resources`);
  await get("cold_shared_local", `${sessions}/res-view-glm-shared/resources`);
  await get("forked_subagent_thread", `${sessions}/res-view-glm-fork/resources`);
  await get("fork_only_resource", `${sessions}/res-view-glm-fork-only/resources`);
  await get("local_project_scope", `${sessions}/res-view-glm-project/resources`);
  await get("visible_peer_session", `${sessions}/res-view-glm-visible-peer/resources`);
  await get("private_peer_session", `${sessions}/res-view-glm-private-peer/resources`);
  await get("other_org_session", `${sessions}/res-view-glm-other-org/resources`);
  await get("session_row_without_project", `${sessions}/res-view-glm-no-project/resources`);
  await get("never_started", `${sessions}/res-view-glm-never/resources`);
  await get("tagged_thread", `${sessions}/res-view-glm-tagged/resources`);
  await get("missing_controller", "/api/agent-controller/missing/sessions/res-view-glm-owner-a/resources");
  await get("removed_scope", `${sessions}/res-view-glm-owner-a/resources?sessionScope=legacy`);
  await get("encoded_session", `${sessions}/res-view-glm%2Downer-a/resources`);
  await get("unknown_query", `${sessions}/res-view-glm-owner-a/resources?ignored=1`);
} else {
  await get("restarted_live_alias", `${sessions}/res-view-glm-live/resources`);
  await get("restarted_local_project", `${sessions}/res-view-glm-project/resources`);
  await get("restarted_owner", `${sessions}/res-view-glm-owner-a/resources`);
}
process.stdout.write(JSON.stringify({ phase, rows }));
