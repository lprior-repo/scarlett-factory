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
await record("abort_setup_live_session", sessions,
  {method:"POST", headers:json, body:JSON.stringify({resourceId:"local", sessionId:"abort-glm-live", threadId:"abort-glm-live"})});
await record("abort_live_idle", `${sessions}/abort-glm-live/abort`, {method:"POST", headers:json, body:"{}"});
await record("abort_thread_resume", `${sessions}/abort-glm-thread/abort`, {method:"POST", headers:json, body:"{}"});
await record("abort_never_started", `${sessions}/abort-glm-never/abort`, {method:"POST", headers:json, body:"{}"});
await record("abort_unknown_controller", "/api/agent-controller/unknown/sessions/abort-glm-never/abort",
  {method:"POST", headers:json, body:"{}"});
await record("abort_removed_scope", `${sessions}/abort-glm-live/abort?sessionScope=retired`,
  {method:"POST", headers:json, body:"{}"});
await record("abort_remote_origin", `${sessions}/abort-glm-live/abort`,
  {method:"POST", headers:{...json, origin:"http://evil.example"}, body:"{}"});
await record("abort_malformed_body", `${sessions}/abort-glm-live/abort`, {method:"POST", headers:json, body:"{"});
await record("abort_malformed_unknown_controller", "/api/agent-controller/unknown/sessions/abort-glm-never/abort",
  {method:"POST", headers:json, body:"{"});
await record("abort_wellformed_body_ignored", `${sessions}/abort-glm-live/abort`,
  {method:"POST", headers:json, body:JSON.stringify({note:"ignored"})});
await record("abort_empty_body", `${sessions}/abort-glm-live/abort`, {method:"POST", headers:json, body:""});
await record("abort_plain_content_type", `${sessions}/abort-glm-live/abort`,
  {method:"POST", headers:{"content-type":"text/plain"}, body:"{"});
await record("abort_empty_session", `${sessions}//abort`, {method:"POST", headers:json, body:"{}"});
process.stdout.write(JSON.stringify(rows));
