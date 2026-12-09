const base = "http://127.0.0.1:4127";
const sessions = "/api/agent-controller/code/sessions";
const rows = [];
async function record(name, path, body, project = (value) => value) {
  const response = await fetch(base + path, {signal:AbortSignal.timeout(5000), ...(body === undefined ? {} : {method:"POST",headers:{"content-type":"application/json",origin:base},body:JSON.stringify(body)})});
  const data = await response.text();
  const responseBody = response.headers.get("content-type")?.startsWith("application/json") ? JSON.parse(data) : data;
  rows.push({name, status:response.status, body:project(responseBody)});
}
await record("cold_state", sessions+"/lifecycle-missing/state");
await record("create_explicit", sessions, {sessionId:"lifecycle-host",resourceId:"local",threadId:"lifecycle-first",tags:{team:"synthetic",currentModeId:"ignored",ownerId:"ignored"}});
await record("idempotent_host", sessions, {sessionId:"lifecycle-host"});
await record("explicit_state", sessions+"/lifecycle-host/state");
await record("explicit_resource", sessions+"/lifecycle-host/resource");
await record("switch_exact_thread", sessions, {sessionId:"lifecycle-host",threadId:"lifecycle-second"});
await record("resume_by_thread", sessions, {sessionId:"lifecycle-first"});
await record("reuse_resource", sessions, {resourceId:"local"});
await record("mismatched_resource", sessions, {sessionId:"lifecycle-host",resourceId:"foreign-synthetic"});
await record("unauthorized_explicit_resource", sessions, {sessionId:"lifecycle-other",resourceId:"foreign-synthetic"});
await record("malformed_fields", sessions, {sessionId:5,resourceId:false,threadId:[],tags:{team:5}});
await record("body_scope_removed", sessions, {resourceId:"local",sessionScope:"retired"});
await record("query_scope_removed", sessions+"?sessionScope=retired", {resourceId:"local"});
await record("missing_ids", sessions, {threadId:"synthetic"});
await record("collision_foreign_thread", sessions, {sessionId:"lifecycle-collision",resourceId:"local",threadId:"lifecycle-foreign-thread"});
await record("session_only_new_resource", sessions, {sessionId:"lifecycle-new",threadId:"lifecycle-new-thread"});
await record("existing_own_thread_keeps_tags", sessions, {sessionId:"lifecycle-host",threadId:"lifecycle-first",tags:{team:"different"}});
await record("empty_session_id", sessions, {sessionId:"",resourceId:"local",threadId:"lifecycle-empty-session"});
await record("empty_resource_id", sessions, {resourceId:"",threadId:"lifecycle-empty-resource"});
await record("non_object_tags", sessions, {resourceId:"local",tags:["synthetic"]});
await record("unknown_fields", sessions, {resourceId:"local",ignore:"synthetic"});
await record("both_scopes", sessions+"?sessionScope=retired", {resourceId:"local",sessionScope:null});
await record("bad_body_and_foreign_resource", sessions, {resourceId:"foreign-synthetic",threadId:[]});
if (process.argv[2] === "thread-lists") {
  const withoutDates = (value) => ({
    ...value,
    ...(Array.isArray(value.threads) && {threads:value.threads.map(({createdAt, updatedAt, ...thread}) => thread)}),
  });
  await record("aliased_thread_list", sessions+"/lifecycle-host/threads", undefined, withoutDates);
  await record("resource_thread_list", sessions+"/local/threads", undefined, withoutDates);
  await record("foreign_thread_list", sessions+"/lifecycle-foreign-thread/threads", undefined);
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
          if (done) throw new Error(`${name}: stream ended before bootstrap`);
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
if (process.argv[2] === "model-selection") {
  const modelPath = sessions+"/lifecycle-host/model";
  await stream("model_live_stream", sessions+"/lifecycle-host/stream?displayState=false", 5, async () => {
    await record("model_undeclared_custom", modelPath, {modelId:"custom/synthetic/not-declared"});
    await record("model_with_thinking_level", modelPath, {modelId:"synthetic/next",thinkingLevel:"high"});
    await record("model_preserves_thinking_level", modelPath, {modelId:"synthetic/keep-high"});
  });
  await stream("model_alias_stream", sessions+"/lifecycle-first/stream?displayState=false", 2, async () => {
    await record("model_other_alias", sessions+"/lifecycle-first/model", {modelId:"synthetic/other-alias"});
  });
  await record("model_cold_exact", sessions+"/lifecycle-model-cold/model", {modelId:"synthetic/cold"});
  await record("model_invalid_level", modelPath, {modelId:"unused/invalid",thinkingLevel:"impossible"});
  await record("model_invalid_type", modelPath, {modelId:"unused/invalid",thinkingLevel:7});
  await record("model_null_level", modelPath, {modelId:"unused/invalid",thinkingLevel:null});
  await record("model_missing_fields", modelPath, {});
  await record("model_multiple_issues", modelPath, {modelId:false,thinkingLevel:7});
  await record("model_absent", sessions+"/lifecycle-missing/model", {modelId:"synthetic/absent"});
  await record("model_foreign", sessions+"/lifecycle-foreign-thread/model", {modelId:"synthetic/foreign"});
  await record("model_unknown_controller", "/api/agent-controller/unknown/sessions/lifecycle-host/model", {modelId:"synthetic/unknown"});
}
if (process.argv[2] === "streams") {
  const path = sessions+"/lifecycle-host/stream";
  await stream("stream_default", path, 2);
  await stream("stream_full", path+"?displayState=true", 2);
  await stream("stream_lean", path+"?displayState=false", 1);
  await stream("stream_duplicate", path+"?displayState=false&displayState=true", 1);
  await stream("stream_invalid", path+"?displayState=wat", 1);
  await stream("stream_removed_scope", path+"?sessionScope=retired", 1);
  await stream("stream_cold_exact_thread", sessions+"/lifecycle-recovery/stream", 2);
  await stream("stream_restored_full", sessions+"/lifecycle-retained/stream", 2);
  await stream("stream_restored_lean", sessions+"/lifecycle-retained/stream?displayState=false", 2);
  await stream("stream_cold_absent", sessions+"/lifecycle-missing/stream", 1);
  await stream("stream_foreign", sessions+"/lifecycle-foreign-thread/stream", 1);
  await stream("stream_unknown_controller", "/api/agent-controller/unknown/sessions/lifecycle-host/stream", 1);
  if (process.env.SCARLETT_SSE_LAB_PID) {
    const connect = async () => {
      const response = await fetch(base+path+"?displayState=false", {signal:AbortSignal.timeout(5000)});
      if (response.status !== 200) throw new Error(`shutdown stream rejected: ${response.status}`);
      const reader = response.body.pipeThrough(new TextDecoderStream()).getReader();
      let pending = "";
      while (!pending.includes("\n\n")) {
        const {done,value} = await reader.read();
        if (done) throw new Error("shutdown stream did not start");
        pending += value;
      }
      return async () => {
        let received = pending;
        for (;;) {
          const {done,value} = await reader.read();
          if (done) break;
          received += value;
        }
        if (received !== ": connected\n\ndata: [DONE]\n\n") {
          throw new Error(`unexpected shutdown stream: ${JSON.stringify(received)}`);
        }
      };
    };
    const finish = await Promise.all([connect(),connect()]);
    process.kill(Number(process.env.SCARLETT_SSE_LAB_PID), "SIGTERM");
    await Promise.all(finish.map((read) => read()));
    process.stderr.write("Native SIGTERM drained both live SSE connections through [DONE] and EOF\n");
  }
}
process.stdout.write(JSON.stringify(rows));
