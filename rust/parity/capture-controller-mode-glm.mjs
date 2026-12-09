const base = "http://127.0.0.1:4127";
const sessions = "/api/agent-controller/code/sessions";
const phase = process.argv[2];
const rows = [];
const json = (response, data) => response.headers.get("content-type")?.startsWith("application/json") ? JSON.parse(data) : data;
async function record(name, path, body) {
  const response = await fetch(base + path, {signal:AbortSignal.timeout(5000), ...(body === undefined ? {} : {method:"POST",headers:{"content-type":"application/json",origin:base},body:JSON.stringify(body)})});
  rows.push({name, status:response.status, body:json(response, await response.text())});
}
async function stream(name, url, frames, afterConnect) {
  const response = await fetch(base + url, {headers:{accept:"text/event-stream",origin:base}, signal:AbortSignal.timeout(5000)});
  if (response.status !== 200) {
    rows.push({name, status:response.status, body:json(response, await response.text())});
    return;
  }
  const reader = response.body.pipeThrough(new TextDecoderStream()).getReader();
  let pending = "";
  const body = [];
  const comments = [];
  let armed = false;
  const deadline = new Promise((_, reject) => setTimeout(() => reject(new Error("read deadline")), 2500).unref?.());
  try {
    for (;;) {
      const end = pending.indexOf("\n\n");
      if (end === -1) {
        const {done,value} = await (armed ? Promise.race([reader.read(), deadline]) : reader.read());
        if (done) break;
        pending += value;
        continue;
      }
      const frame = pending.slice(0,end);
      pending = pending.slice(end+2);
      if (frame.startsWith("data: ")) body.push(JSON.parse(frame.slice(6)));
      else comments.push(frame);
      if (!armed) {
        armed = true;
        if (afterConnect) await afterConnect();
      } else if (body.length >= frames) break;
    }
  } catch (error) {
    body.push({uncaught:String(error)});
  } finally {
    await reader.cancel().catch(() => {});
  }
  rows.push({name, status:response.status, comments, body});
}

if (phase === "cold") {
  await record("modes_catalog", "/api/agent-controller/code/modes");
  await record("mode_absent_session", sessions+"/modeglm-missing/mode", {modeId:"build"});
  await record("mode_foreign_thread", "/api/agent-controller/code/sessions/modeglm-foreign/mode", {modeId:"build"});
  await record("mode_unknown_controller", "/api/agent-controller/unknown/sessions/modeglm-missing/mode", {modeId:"build"});
}
if (phase === "create") {
  await record("create_live", sessions, {sessionId:"modeglm-live",resourceId:"local",threadId:"modeglm-live"});
  for (const id of ["modeglm-legacy-build", "modeglm-legacy-stale-mode", "modeglm-legacy-unmarked-single", "modeglm-legacy-only-mode-key", "modeglm-legacy-other-mode-key", "modeglm-v2-marked-with-legacy", "modeglm-v3-newer-format", "modeglm-empty-metadata", "modeglm-stale-saved-mode"]) {
    await record(`create_${id}`, sessions, {sessionId:id, threadId:id});
  }
}
if (phase === "live") {
  await record("mode_live_build", sessions+"/modeglm-live/mode", {modeId:"build"});
  await record("mode_unknown_on_live", sessions+"/modeglm-live/mode", {modeId:"plan"});
  await stream("mode_live_stream", sessions+"/modeglm-live/stream?displayState=false", 3, async () => {
    await record("mode_stream_same_mode", sessions+"/modeglm-live/mode", {modeId:"build"});
  });
  await stream("mode_full_stream", sessions+"/modeglm-live/stream", 3, async () => {
    await record("mode_full_stream_switch", sessions+"/modeglm-live/mode", {modeId:"build"});
  });
  await record("mode_after_stream_unknown", sessions+"/modeglm-live/mode", {modeId:"wat"});
  await record("mode_empty_mode_id", sessions+"/modeglm-live/mode", {modeId:""});
  await record("mode_missing_mode_id", sessions+"/modeglm-live/mode", {});
  await record("mode_number_mode_id", sessions+"/modeglm-live/mode", {modeId:7});
  await record("mode_null_mode_id", sessions+"/modeglm-live/mode", {modeId:null});
  await record("mode_array_mode_id", sessions+"/modeglm-live/mode", {modeId:["build"]});
  await record("mode_array_body", sessions+"/modeglm-live/mode", ["build"]);
  await record("mode_removed_query_scope", sessions+"/modeglm-live/mode?sessionScope=retired", {modeId:"build"});
  await record("mode_unknown_field_kept", sessions+"/modeglm-live/mode", {modeId:"build",extra:"ignored"});
}
if (phase === "resume") {
  for (const id of ["modeglm-legacy-build", "modeglm-legacy-stale-mode", "modeglm-legacy-unmarked-single", "modeglm-legacy-only-mode-key", "modeglm-legacy-other-mode-key", "modeglm-v2-marked-with-legacy", "modeglm-v3-newer-format", "modeglm-empty-metadata", "modeglm-stale-saved-mode"]) {
    await record(`mode_on_${id}`, sessions+`/${id}/mode`, {modeId:"build"});
  }
  await record("mode_unknown_on_resume", sessions+"/modeglm-legacy-build/mode", {modeId:"plan"});
}
if (phase === "state") {
  for (const id of ["modeglm-live", "modeglm-legacy-build", "modeglm-legacy-stale-mode", "modeglm-legacy-unmarked-single", "modeglm-legacy-only-mode-key", "modeglm-legacy-other-mode-key", "modeglm-v2-marked-with-legacy", "modeglm-v3-newer-format", "modeglm-empty-metadata", "modeglm-stale-saved-mode"]) {
    await stream(`stream_after_${id}`, sessions+`/${id}/stream?displayState=false`, 1);
  }
}
process.stdout.write(JSON.stringify(rows));
