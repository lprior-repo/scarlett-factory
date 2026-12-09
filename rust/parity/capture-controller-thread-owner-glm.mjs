const base = "http://127.0.0.1:4127";
const sessions = "/api/agent-controller/code/sessions";
const owner = (session, thread) => `${sessions}/${session}/threads/${thread}/owner`;
const rows = [];
async function record(name, path, init) {
  const response = await fetch(base + path, {signal:AbortSignal.timeout(5000), ...init});
  const text = await response.text();
  const json = response.headers.get("content-type")?.startsWith("application/json");
  rows.push({name, status: response.status, contentType: response.headers.get("content-type"),
    body: json ? JSON.parse(text) : text, raw: json ? null : text});
}
const json = {"content-type": "application/json"};
await record("owner_setup_live_session", sessions,
  {method:"POST", headers:json, body:JSON.stringify({resourceId:"local", sessionId:"owner-glm-live", threadId:"owner-glm-live"})});
await record("owner_same_org", owner("owner-glm-live", "owner-glm-t-same-org"), {method:"POST", headers:json, body:"{}"});
await record("owner_other_org", owner("owner-glm-live", "owner-glm-t-other-org"), {method:"POST", headers:json, body:"{}"});
await record("owner_unknown_owner", owner("owner-glm-live", "owner-glm-t-no-meta"), {method:"POST", headers:json, body:"{}"});
await record("owner_empty_metadata", owner("owner-glm-live", "owner-glm-t-empty-meta"), {method:"POST", headers:json, body:"{}"});
await record("owner_already_local", owner("owner-glm-live", "owner-glm-t-already-local"), {method:"POST", headers:json, body:"{}"});
await record("owner_foreign_thread", owner("owner-glm-live", "owner-glm-t-foreign"), {method:"POST", headers:json, body:"{}"});
await record("owner_unknown_thread", owner("owner-glm-live", "owner-glm-t-nonexistent"), {method:"POST", headers:json, body:"{}"});
await record("owner_never_started", owner("owner-glm-t-never", "owner-glm-t-never-thread"), {method:"POST", headers:json, body:"{}"});
await record("owner_unknown_controller", "/api/agent-controller/unknown/sessions/owner-glm-live/threads/owner-glm-t-same-org/owner",
  {method:"POST", headers:json, body:"{}"});
await record("owner_missing_body", owner("owner-glm-live", "owner-glm-t-missing-body"), {method:"POST", headers:json});
await record("owner_malformed_body", owner("owner-glm-live", "owner-glm-t-malformed"), {method:"POST", headers:json, body:"{"});
await record("owner_malformed_unknown_controller", "/api/agent-controller/unknown/sessions/owner-glm-live/threads/owner-glm-t-nonexistent/owner",
  {method:"POST", headers:json, body:"{"});
await record("owner_plain_content_type", owner("owner-glm-live", "owner-glm-t-plain"),
  {method:"POST", headers:{"content-type":"text/plain"}, body:"{"});
await record("owner_empty_body", owner("owner-glm-live", "owner-glm-t-empty"), {method:"POST", headers:json, body:""});
await record("owner_wellformed_body_ignored", owner("owner-glm-live", "owner-glm-t-wellformed"),
  {method:"POST", headers:json, body:JSON.stringify({ownerId:"ignored"})});
await record("owner_removed_scope", `${owner("owner-glm-live", "owner-glm-t-scope")}?sessionScope=retired`,
  {method:"POST", headers:json, body:"{}"});
await record("owner_remote_origin", owner("owner-glm-live", "owner-glm-t-origin"),
  {method:"POST", headers:{...json, origin:"http://evil.example"}, body:"{}"});
await record("owner_resume_thread", owner("owner-glm-t-resume-sess", "owner-glm-t-resume-sess"), {method:"POST", headers:json, body:"{}"});
process.stdout.write(JSON.stringify(rows));