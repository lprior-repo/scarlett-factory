const base = "http://127.0.0.1:4127";
const sessions = "/api/agent-controller/code/sessions";
const rows = [];
async function record(name, method, path, headers = {}) {
  const started = Date.now();
  const response = await fetch(base + path, {method, signal:AbortSignal.timeout(60000), headers:{origin:base, ...headers}});
  const data = await response.text();
  const body = response.headers.get("content-type")?.startsWith("application/json") ? JSON.parse(data) : data;
  rows.push({name, status:response.status, ms:Date.now() - started, body});
}
async function create(sessionId, resourceId, threadId) {
  const response = await fetch(base + sessions, {
    method:"POST", signal:AbortSignal.timeout(5000),
    headers:{"content-type":"application/json", origin:base},
    body:JSON.stringify({sessionId, resourceId, threadId}),
  });
  const body = await response.text();
  rows.push({name:"create_" + sessionId + "_" + threadId, status:response.status, body});
}
const owner = (session, thread) => `${sessions}/${session}/threads/${thread}/owner`;
await create("owner-glm-host", "local", "owner-glm-first");
await record("transfer_active_thread", "POST", owner("owner-glm-host", "owner-glm-first"));
await record("transfer_repeat_same_owner", "POST", owner("owner-glm-host", "owner-glm-first"));
await record("transfer_unknown_thread", "POST", owner("owner-glm-host", "owner-glm-missing"));
await record("transfer_unknown_session", "POST", owner("owner-glm-absent", "owner-glm-first"));
await record("transfer_unknown_controller", "POST", "/api/agent-controller/unknown/sessions/owner-glm-host/threads/owner-glm-first/owner");
await record("transfer_thread_of_unstarted_session", "POST", owner("owner-glm-unstarted", "owner-glm-unstarted-thread"));
await record("transfer_live_session_unrelated_thread", "POST", owner("owner-glm-host", "owner-glm-unstarted-thread"));
await record("transfer_foreign_thread", "POST", owner("owner-glm-host", "owner-glm-foreign"));
await record("transfer_removed_scope", "POST", owner("owner-glm-host", "owner-glm-first") + "?sessionScope=retired");
await record("transfer_unrelated_origin", "POST", owner("owner-glm-host", "owner-glm-first"), {origin:"http://evil.example"});
await record("transfer_bearer_token", "POST", owner("owner-glm-host", "owner-glm-first"), {authorization:"Bearer synthetic"});
await create("owner-glm-second", "local", "owner-glm-second-thread");
await record("transfer_session_thread", "POST", owner("owner-glm-second", "owner-glm-second-thread"));
await record("transfer_ownerless_thread", "POST", owner("owner-glm-second", "owner-glm-ownerless"));
await create("owner-glm-switch", "local", "owner-glm-switch-first");
await create("owner-glm-switch", "local", "owner-glm-switch-second");
await record("transfer_after_switch", "POST", owner("owner-glm-switch", "owner-glm-switch-second"));
await record("list_after_transfer", "GET", `${sessions}/owner-glm-host/threads`);
process.stdout.write(JSON.stringify(rows));
