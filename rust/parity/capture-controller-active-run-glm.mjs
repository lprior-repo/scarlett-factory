const base = `http://127.0.0.1:${process.env.CAPTURE_HTTP_PORT ?? "4127"}`;
const sessions = "/api/agent-controller/code/sessions";
const live = `${sessions}/active-run-glm-live`;
const rows = [];
async function record(name, path, init) {
  const response = await fetch(base + path, {signal:AbortSignal.timeout(5000), ...init});
  const text = await response.text();
  const json = response.headers.get("content-type")?.startsWith("application/json");
  const row = {name, status: response.status, contentType: response.headers.get("content-type"),
    body: json ? JSON.parse(text) : text, raw: json ? null : text};
  rows.push(row);
  return row;
}
async function recordSetup(name, path, init) {
  const response = await fetch(base + path, {signal:AbortSignal.timeout(5000), ...init});
  const text = await response.text();
  const json = response.headers.get("content-type")?.startsWith("application/json");
  return {name, status: response.status, contentType: response.headers.get("content-type"),
    body: json ? JSON.parse(text) : text, raw: json ? null : text};
}
const json = {"content-type": "application/json"};
await record("active_setup_live", sessions,
  {method:"POST", headers:json, body:JSON.stringify({resourceId:"local", sessionId:"active-run-glm-live", threadId:"active-run-glm-live"})});
await record("active_live", `${live}/active`, {method:"GET"});
const message = await recordSetup("run_setup_message", `${live}/messages`,
  {method:"POST", headers:json, body:JSON.stringify({message:"active run probe"})});
const state = await recordSetup("run_setup_state", live, {method:"GET"});
await record("active_recorded_run", `${live}/active`, {method:"GET"});
await record("active_cold", `${sessions}/active-run-glm-cold/active`, {method:"GET"});
await record("active_never", `${sessions}/active-run-glm-never/active`, {method:"GET"});
await record("active_unknown_controller", "/api/agent-controller/unknown/sessions/active-run-glm-never/active", {method:"GET"});
await record("active_empty_session", `${sessions}//active`, {method:"GET"});
await record("active_removed_scope", `${live}/active?sessionScope=retired`, {method:"GET"});
await record("active_removed_scope_write", `${live}/active?sessionScope=retired`,
  {method:"POST", headers:json, body:"{}"});
await record("active_remote_origin", `${live}/active`,
  {method:"GET", headers:{...json, origin:"http://evil.example"}});
await record("active_remote_origin_write", `${live}/active`,
  {method:"POST", headers:{...json, origin:"http://evil.example"}, body:"{}"});
await record("active_write_invalid_body_post", `${live}/active`, {method:"POST", headers:json, body:"{"});
await record("active_write_invalid_body_put", `${live}/active`, {method:"PUT", headers:json, body:"{"});
await record("active_write_invalid_body_delete", `${live}/active`, {method:"DELETE", headers:json, body:"{"});
await record("active_write_invalid_body_patch", `${live}/active`, {method:"PATCH", headers:json, body:"{"});
await record("active_write_valid_body", `${live}/active`,
  {method:"POST", headers:json, body:JSON.stringify({note:"ignored"})});
await record("active_write_empty_body", `${live}/active`, {method:"POST", headers:json, body:""});
await record("active_write_unknown_controller", "/api/agent-controller/unknown/sessions/active-run-glm-never/active",
  {method:"POST", headers:json, body:"{}"});
process.stdout.write(JSON.stringify({requests: rows, run_setup: {message, state}}));
