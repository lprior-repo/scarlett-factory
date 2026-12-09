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
async function stream(name, url, frames, afterConnect) {
  const response = await fetch(base + url, {
    headers:{accept:"text/event-stream",origin:base},
    signal:AbortSignal.timeout(5000),
  });
  if (response.status !== 200) {
    const body = await response.json();
    rows.push({name,status:response.status,body});
    return;
  }
  const reader = response.body.pipeThrough(new TextDecoderStream()).getReader();
  const headers = Object.fromEntries(["content-type","cache-control","connection","x-accel-buffering"]
    .map((key) => [key,response.headers.get(key)]));
  let pending = "";
  const body = [];
  try {
    while (body.length < frames) {
      const end = pending.indexOf("\n\n");
      if (end === -1) {
        const {done,value} = await reader.read();
        if (done) throw new Error(`${name}: stream ended before ${frames} frames`);
        pending += value;
        continue;
      }
      const frame = pending.slice(0,end);
      pending = pending.slice(end+2);
      body.push(frame.startsWith("data: ") ? JSON.parse(frame.slice(6)) : frame);
      if (body.length === 1 && afterConnect) await afterConnect();
    }
  } finally {
    await reader.cancel();
  }
  rows.push({name,status:response.status,headers,body});
}
const json = {"content-type": "application/json"};
await record("delete_setup_live", sessions,
  {method:"POST", headers:json, body:JSON.stringify({resourceId:"local", sessionId:"td-glm-live", threadId:"td-glm-live"})});
await record("delete_setup_multi", sessions,
  {method:"POST", headers:json, body:JSON.stringify({resourceId:"local", sessionId:"td-glm-multi", threadId:"td-glm-multi"})});
await stream("delete_bound_stream", `${sessions}/td-glm-live/stream`, 3, async () => {
  await record("delete_bound", `${sessions}/td-glm-live/threads/td-glm-live`, {method:"DELETE"});
});
await stream("delete_unbound_stream", `${sessions}/td-glm-multi/stream`, 3, async () => {
  await record("delete_unbound", `${sessions}/td-glm-multi/threads/td-glm-extra`, {method:"DELETE"});
});
await record("delete_unknown_thread", `${sessions}/td-glm-live/threads/td-glm-nope`, {method:"DELETE"});
await record("delete_foreign", `${sessions}/td-glm-foreign/threads/td-glm-foreign`, {method:"DELETE"});
await record("delete_owned_resource_mismatch", `${sessions}/td-glm-live/threads/td-glm-foreign`, {method:"DELETE"});
await record("delete_never_started", `${sessions}/td-glm-never/threads/td-glm-live`, {method:"DELETE"});
await record("delete_resume", `${sessions}/td-glm-resume/threads/td-glm-resume`, {method:"DELETE"});
await record("delete_unknown_controller", "/api/agent-controller/unknown/sessions/td-glm-multi/threads/td-glm-multi", {method:"DELETE"});
await record("delete_removed_scope", `${sessions}/td-glm-multi/threads/td-glm-multi?sessionScope=retired`, {method:"DELETE"});
await record("delete_remote_origin", `${sessions}/td-glm-multi/threads/td-glm-multi`, {method:"DELETE", headers:{origin:"http://evil.example"}});
await record("delete_empty_thread", `${sessions}/td-glm-live/threads/`, {method:"DELETE"});
await record("delete_active_setup", sessions,
  {method:"POST", headers:json, body:JSON.stringify({resourceId:"local", sessionId:"td-glm-active", threadId:"td-glm-active"})});
await record("delete_active_messages", `${sessions}/td-glm-active/messages`,
  {method:"POST", headers:json, body:JSON.stringify({message:"Synthetic active message"})});
await new Promise((resolve) => setTimeout(resolve, 800));
await record("delete_active_thread", `${sessions}/td-glm-active/threads/td-glm-active`, {method:"DELETE"});
await record("delete_active_redelete", `${sessions}/td-glm-active/threads/td-glm-active`, {method:"DELETE"});
process.stdout.write(JSON.stringify(rows));