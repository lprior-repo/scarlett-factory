const base = "http://127.0.0.1:4127";
const sessions = "/api/agent-controller/code/sessions";
const rows = [];
async function record(name, path, init) {
  const response = await fetch(base + path, {signal:AbortSignal.timeout(5000), ...init});
  const text = await response.text();
  const json = response.headers.get("content-type")?.startsWith("application/json");
  rows.push({name, status: response.status, contentType: response.headers.get("content-type"),
    body: json ? JSON.parse(text) : text, raw: json ? null : text});
}
const json = {"content-type": "application/json"};
await record("goal_setup_live_session", sessions,
  {method:"POST", headers:json, body:JSON.stringify({resourceId:"local", sessionId:"goal-glm-live", threadId:"goal-glm-live"})});
await record("goal_live_with_goal", `${sessions}/goal-glm-live/goal`, {method:"GET"});
await record("goal_cold_with_goal", `${sessions}/goal-glm-full/goal`, {method:"GET"});
await record("goal_cold_minimal", `${sessions}/goal-glm-minimal/goal`, {method:"GET"});
await record("goal_cold_no_goal", `${sessions}/goal-glm-nogoal/goal`, {method:"GET"});
await record("goal_never_started", `${sessions}/goal-glm-never/goal`, {method:"GET"});
await record("goal_unknown_controller", "/api/agent-controller/unknown/sessions/goal-glm-live/goal", {method:"GET"});
await record("goal_removed_scope", `${sessions}/goal-glm-live/goal?sessionScope=retired`, {method:"GET"});
await record("goal_remote_origin", `${sessions}/goal-glm-live/goal`,
  {method:"GET", headers:{origin:"http://evil.example"}});
process.stdout.write(JSON.stringify(rows));