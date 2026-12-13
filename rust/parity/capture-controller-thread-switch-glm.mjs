const mode = process.argv[2] || "switch";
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
if (mode === "setup") {
  await record("switch_setup_live_session", sessions,
    {method:"POST", headers:json, body:JSON.stringify({resourceId:"local", sessionId:"switch-glm-session", threadId:"switch-glm-thread"})});
} else {
  await record("switch_success", `${sessions}/switch-glm-session/thread`,
    {method:"POST", headers:json, body:JSON.stringify({threadId:"switch-glm-target"})});
  await record("switch_already_bound", `${sessions}/switch-glm-session/thread`,
    {method:"POST", headers:json, body:JSON.stringify({threadId:"switch-glm-target"})});
  await record("switch_foreign_thread", `${sessions}/switch-glm-session/thread`,
    {method:"POST", headers:json, body:JSON.stringify({threadId:"switch-glm-foreign"})});
  await record("switch_unknown_thread", `${sessions}/switch-glm-session/thread`,
    {method:"POST", headers:json, body:JSON.stringify({threadId:"switch-glm-unknown"})});
  await record("switch_never_started", `${sessions}/switch-glm-never/thread`,
    {method:"POST", headers:json, body:JSON.stringify({threadId:"switch-glm-target"})});
  await record("switch_unknown_controller", "/api/agent-controller/unknown/sessions/switch-glm-session/thread",
    {method:"POST", headers:json, body:JSON.stringify({threadId:"switch-glm-target"})});
  await record("switch_malformed_body", `${sessions}/switch-glm-session/thread`,
    {method:"POST", headers:json, body:"{"});
  await record("switch_removed_scope", `${sessions}/switch-glm-session/thread?sessionScope=retired`,
    {method:"POST", headers:json, body:JSON.stringify({threadId:"switch-glm-target"})});
  await record("switch_remote_origin", `${sessions}/switch-glm-session/thread`,
    {method:"POST", headers:{...json, origin:"http://evil.example"}, body:JSON.stringify({threadId:"switch-glm-target"})});
}
process.stdout.write(JSON.stringify(rows));