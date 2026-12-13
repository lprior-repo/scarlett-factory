const base = "http://127.0.0.1:4127";
const sessions = "/api/agent-controller/code/sessions";
const rows = [];
async function record(name, path, origin = base) {
  const response = await fetch(base + path, {signal: AbortSignal.timeout(5000), headers: {origin}});
  const data = await response.text();
  const contentType = response.headers.get("content-type") ?? "";
  const body = contentType.startsWith("application/json") ? JSON.parse(data) : data;
  const headers = Object.fromEntries(["content-type", "vary"].map((key) => [key, response.headers.get(key)]));
  rows.push({name, status: response.status, headers, body});
}
async function send(name, method, path, data) {
  const response = await fetch(base + path, {
    method,
    signal: AbortSignal.timeout(5000),
    headers: {"content-type": "application/json", origin: base},
    body: data === undefined ? undefined : JSON.stringify(data),
  });
  const text = await response.text();
  const contentType = response.headers.get("content-type") ?? "";
  const body = contentType.startsWith("application/json") ? JSON.parse(text) : text;
  rows.push({name, status: response.status, body});
}
await record("missing", sessions + "/glm-state-missing");
await record("foreign_thread", sessions + "/glm-state-foreign");
await record("requested_thread_missing", sessions + "/glm-state-cold?threadId=glm-state-absent");
await record("requested_thread_foreign", sessions + "/glm-state-cold?threadId=glm-state-foreign");
await record("unknown_controller", "/api/agent-controller/unknown/sessions/glm-state-cold");
await record("cold_nondefault", sessions + "/glm-state-cold");
await record("cold_thresholds", sessions + "/glm-state-thresholds");
await record("cold_legacy_model", sessions + "/glm-state-legacy-model");
await record("cold_legacy_only", sessions + "/glm-state-legacy-only");
await record("cold_null_level", sessions + "/glm-state-null-level");
await record("cold_defaults", sessions + "/glm-state-defaults");
await record("encoded_controller", "/api/agent-controller/c%6Fde/sessions/glm-state-defaults");
await record("encoded_session", sessions.replace("/code/", "/c%6Fde/") + "/glm-state-default%73");
await record("unknown_query_parameter", sessions + "/glm-state-defaults?unrecognized=1");
await record("invalid_tasks", sessions + "/glm-state-invalid-tasks");
await record("requested_thread_same_resource", sessions + "/glm-state-cold?threadId=glm-state-defaults");
await record("requested_thread_empty", sessions + "/glm-state-cold?threadId=");
await record("thread_id_array", sessions + "/glm-state-cold?threadId=a&threadId=b");
await record("session_scope_removed", sessions + "/glm-state-cold?sessionScope=");
await record("session_scope_removed_uc", sessions + "/glm-state-cold?sessionScope");
await send("live_model_switch", "POST", sessions + "/glm-state-live/model", {sessionId: "glm-state-live", modelId: "synthetic/claude", resourceId: "local", threadId: "glm-state-live-thread"});
await send("live_after_model_switch", "GET", sessions + "/glm-state-live");
await send("live_mode_switch", "POST", sessions + "/glm-state-live/mode", {sessionId: "glm-state-live", modeId: "plan", resourceId: "local", threadId: "glm-state-live-thread"});
await send("live_after_mode_switch", "GET", sessions + "/glm-state-live");
await send("live_state_put", "PUT", sessions + "/glm-state-live/state", {sessionId: "glm-state-live", resourceId: "local", threadId: "glm-state-live-thread", state: {tokenUsage: {promptTokens: 10, completionTokens: 4, totalTokens: 14, cachedInputTokens: 1, reasoningTokens: 2}, yolo: false, smartEditing: true, observationThreshold: 1000, reflectionThreshold: 2000}});
await send("live_after_state_put", "GET", sessions + "/glm-state-live");
await send("resume_cold", "POST", sessions, {sessionId: "glm-state-cold"});
await record("resumed_exact_thread", sessions + "/glm-state-cold");
await record("runs_and_messages", sessions + "/glm-state-runs");
await record("non_loopback_origin", sessions + "/glm-state-cold", "http://example.com");
process.stdout.write(JSON.stringify(rows));
