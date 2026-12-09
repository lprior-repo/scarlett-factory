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
const setup = await fetch(base + sessions, {method:"POST", headers:json, signal:AbortSignal.timeout(5000),
  body:JSON.stringify({resourceId:"local", sessionId:"res-view-live", threadId:"res-view-live"})});
if (setup.status !== 200) {
  throw new Error(`live session setup failed: ${setup.status} ${await setup.text()}`);
}
await record("resources_cold", `${sessions}/res-view-cold/resources`);
await record("resources_live", `${sessions}/res-view-live/resources`);
await record("resources_never", `${sessions}/res-view-never/resources`);
await record("resources_foreign", `${sessions}/res-view-foreign/resources`);
await record("resources_unknown_controller", "/api/agent-controller/unknown/sessions/res-view-cold/resources");
await record("resources_removed_scope", `${sessions}/res-view-cold/resources?sessionScope=retired`);
await record("resources_bad_origin", `${sessions}/res-view-cold/resources`, {headers:{origin:"http://evil.example"}});
process.stdout.write(JSON.stringify(rows));