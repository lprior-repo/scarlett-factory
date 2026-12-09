const base = "http://127.0.0.1:4127";
const path = "/api/agent-controller/code/sessions";
const rows = [];
const json = (value) => JSON.stringify(value);
async function record(name, request, body, headers = {}) {
  const init = {method:"POST", signal:AbortSignal.timeout(8000)};
  if (body !== undefined) {
    init.headers = {"content-type":"application/json", origin:base, ...headers};
    init.body = typeof body === "string" ? body : json(body);
  }
  const response = await fetch(base + request, init);
  const text = await response.text();
  const parsed = response.headers.get("content-type")?.startsWith("application/json");
  rows.push({name, status:response.status, body:parsed ? JSON.parse(text) : text});
}
const post = (name, request, body, headers) => record(name, request, body, headers);
const follow = (session) => `${path}/${session}/follow-up`;
const idle = follow("follow-up-glm-idle");
await post("unknown_controller", "/api/agent-controller/unknown/sessions/follow-up-glm-idle/follow-up", {message:"synthetic"});
await post("unknown_controller_bad_body", "/api/agent-controller/unknown/sessions/follow-up-glm-idle/follow-up", {message:1});
await post("never_started", follow("follow-up-glm-absent"), {message:"synthetic"});
await post("foreign_thread", follow("follow-up-glm-foreign"), {message:"synthetic"});
await post("removed_scope", idle + "?sessionScope=retired", {message:"synthetic"});
await post("removed_scope_idle_hint", idle + "?sessionScope=", {message:"synthetic"});
await post("empty_message", idle, {message:""});
await post("number_message", idle, {message:1});
await post("null_message", idle, {message:null});
await post("missing_message", idle, {});
await post("array_body", idle, ["synthetic"]);
await post("string_body", idle, "synthetic");
await post("nul_body", idle, "null");
await post("empty_body", idle, "");
await post("empty_body_other", follow("follow-up-glm-other"), "");
await post("malformed_body", idle, "{not json");
await post("files_not_array", idle, {message:"synthetic", files:1});
await post("files_bad_item", idle, {message:"synthetic", files:[{data:1}]});
await post("files_too_many", idle, {message:"synthetic", files:Array.from({length:21}, () => ({data:"a",mediaType:"text/plain"}))});
await post("files_total_limit", idle, {message:"synthetic", files:[
  {data:"a".repeat(14680064), mediaType:"text/plain"},
  {data:"b".repeat(14680064), mediaType:"text/plain"},
]});
await post("files_bad_request_context", idle, {message:"synthetic", requestContext:"synthetic"});
await post("files_bad_request_context_ok", follow("follow-up-glm-ctx"), {message:"synthetic", requestContext:"synthetic"});
await post("unknown_fields", idle, {message:"synthetic", ignore:"synthetic"});
await post("no_origin", idle, {message:"synthetic"}, {origin:""});
async function streamSession(name, request, frames, afterConnect) {
  const response = await fetch(base + request, {
    headers:{accept:"text/event-stream", origin:base},
    signal:AbortSignal.timeout(8000),
  });
  if (response.status !== 200) {
    rows.push({name, status:response.status, body:await response.json()});
    return;
  }
  const reader = response.body.pipeThrough(new TextDecoderStream()).getReader();
  const events = [];
  let pending = "";
  try {
    while (events.length < frames) {
      const end = pending.indexOf("\n\n");
      if (end === -1) {
        const {done, value} = await reader.read();
        if (done) break;
        pending += value;
        follow_name = name;
      }
    }
  } finally {
    await reader.cancel();
  }
  rows.push({name, status:response.status, events});
}
