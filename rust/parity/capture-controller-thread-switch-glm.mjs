const base = "http://127.0.0.1:4127";
const sessions = "/api/agent-controller/code/sessions";
const rows = [];
async function record(name, method, path, body, headers = {}) {
  const response = await fetch(base + path, {
    method, signal:AbortSignal.timeout(5000),
    headers:{origin:base, ...(body === undefined ? {} : {"content-type":"application/json"}), ...headers},
    ...(body === undefined ? {} : {body:JSON.stringify(body)}),
  });
  const data = await response.text();
  const parsed = response.headers.get("content-type")?.startsWith("application/json") ? JSON.parse(data) : data;
  rows.push({name, status:response.status, body:parsed});
  return parsed;
}
async function create(sessionId, resourceId, threadId) {
  await record("create_" + sessionId + "_" + threadId, "POST", sessions, {sessionId, resourceId, threadId});
}
const sw = (session) => `${sessions}/${session}/thread`;
async function stream(name, url, frames, afterConnect) {
  const response = await fetch(base + url, {
    headers:{accept:"text/event-stream", origin:base},
    signal:AbortSignal.timeout(5000),
  });
  if (response.status !== 200) {
    rows.push({name, status:response.status, body:await response.json()});
    return;
  }
  const reader = response.body.pipeThrough(new TextDecoderStream()).getReader();
  const body = [];
  let pending = "";
  try {
    while (body.length < frames) {
      const end = pending.indexOf("\n\n");
      if (end === -1) {
        const {done, value} = await reader.read();
        if (done) throw new Error(`${name}: stream ended early`);
        pending += value;
        continue;
      }
      const frame = pending.slice(0, end);
      pending = pending.slice(end + 2);
      body.push(frame.startsWith("data: ") ? JSON.parse(frame.slice(6)) : frame);
      if (body.length === 1 && afterConnect) await afterConnect();
    }
  } finally {
    await reader.cancel();
  }
  rows.push({name, status:response.status, body});
}

await create("switch-glm-live", "local", "switch-glm-live-first");
await record("switch_to_stored", "POST", sw("switch-glm-live"), {threadId:"switch-glm-stored"});
await record("switch_repeat_same", "POST", sw("switch-glm-live"), {threadId:"switch-glm-stored"});
await record("switch_back_first", "POST", sw("switch-glm-live"), {threadId:"switch-glm-live-first"});
await record("switch_missing_thread", "POST", sw("switch-glm-live"), {threadId:"switch-glm-missing"});
await record("switch_foreign_thread", "POST", sw("switch-glm-live"), {threadId:"switch-glm-foreign"});
await record("switch_unreachable_thread", "POST", sw("switch-glm-live"), {threadId:"switch-glm-unreachable"});
await record("switch_absent_session", "POST", sw("switch-glm-absent"), {threadId:"switch-glm-stored"});
await record("switch_cold_session_thread", "POST", sw("switch-glm-bare"), {threadId:"switch-glm-stored"});
await record("switch_cold_session_foreign", "POST", sw("switch-glm-foreign"), {threadId:"switch-glm-stored"});
await record("switch_unknown_controller", "POST", "/api/agent-controller/unknown/sessions/switch-glm-live/thread", {threadId:"switch-glm-stored"});
await record("switch_removed_scope", "POST", sw("switch-glm-live") + "?sessionScope=retired", {threadId:"switch-glm-stored"});
await record("switch_missing_thread_id", "POST", sw("switch-glm-live"), {});
await record("switch_number_thread_id", "POST", sw("switch-glm-live"), {threadId:7});
await record("switch_null_thread_id", "POST", sw("switch-glm-live"), {threadId:null});
await record("switch_empty_thread_id", "POST", sw("switch-glm-live"), {threadId:""});
await record("switch_unknown_fields", "POST", sw("switch-glm-live"), {threadId:"switch-glm-stored", ignore:"synthetic"});
await record("switch_unrelated_origin", "POST", sw("switch-glm-live"), {threadId:"switch-glm-stored"}, {origin:"http://evil.example"});
await record("switch_bearer_token", "POST", sw("switch-glm-live"), {threadId:"switch-glm-stored"}, {authorization:"Bearer synthetic"});
await record("state_after_switch", "GET", `${sessions}/switch-glm-live}`);

await create("switch-glm-events", "local", "switch-glm-events-a");
await create("switch-glm-events-sibling", "local", "switch-glm-events-b");
await record("seed_model_a", "POST", `${sessions}/switch-glm-events/model`, {modelId:"synthetic/before", thinkingLevel:"low"});
await record("switch_a_stored_cold", "POST", sw("switch-glm-events"), {threadId:"switch-glm-stored"});
await record("switch_a_back", "POST", sw("switch-glm-events"), {threadId:"switch-glm-events-a"});
await record("seed_low_again", "POST", `${sessions}/switch-glm-events/model`, {modelId:"synthetic/before", thinkingLevel:"low"});
await stream("stream_switch_full", `${sessions}/switch-glm-events/stream?displayState=false`, 14, async () => {
  await record("switch_b", "POST", sw("switch-glm-events"), {threadId:"switch-glm-events-b"});
  await record("switch_a", "POST", sw("switch-glm-events"), {threadId:"switch-glm-events-a"});
  await record("switch_stored", "POST", sw("switch-glm-events"), {threadId:"switch-glm-stored"});
});
process.stdout.write(JSON.stringify(rows));
