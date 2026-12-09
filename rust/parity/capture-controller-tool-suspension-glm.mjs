const base = process.env.BASE || "http://127.0.0.1:4127";
const sessions = "/api/agent-controller/code/sessions";
const ts = (session) => `${sessions}/${session}/tool-suspension`;
const json = { "content-type": "application/json" };
const rows = [];

async function record(name, path, init = {}) {
  const response = await fetch(`${base}${path}`, init);
  const raw = await response.text();
  let body;
  try {
    body = JSON.parse(raw);
  } catch {
    body = raw;
  }
  rows.push({
    name,
    status: response.status,
    contentType: response.headers.get("content-type") || "",
    body,
    raw,
  });
}

function post(name, path, payload, headers = {}) {
  return record(name, path, {
    method: "POST",
    headers: { ...json, ...headers },
    body: typeof payload === "string" ? payload : JSON.stringify(payload),
  });
}

async function captureStream(name, path, { frames = 8, settleMs = 2500 } = {}) {
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), settleMs);
  let collected = [];
  let status = 0;
  let contentType = "";
  try {
    const response = await fetch(`${base}${path}`, {
      headers: { accept: "text/event-stream" },
      signal: controller.signal,
    });
    status = response.status;
    contentType = response.headers.get("content-type") || "";
    const reader = response.body.getReader();
    const decoder = new TextDecoder();
    let buffer = "";
    while (collected.length < frames) {
      const { done, value } = await reader.read();
      if (done) break;
      buffer += decoder.decode(value, { stream: true });
      let boundary;
      while ((boundary = buffer.indexOf("\n\n")) !== -1) {
        const frame = buffer.slice(0, boundary);
        buffer = buffer.slice(boundary + 2);
        if (frame.trim().length > 0) collected.push(frame);
      }
    }
  } catch {
    // aborted at settleMs
  }
  clearTimeout(timer);
  rows.push({ name, status, contentType, frames: collected });
}

const pad = (n) => "x".repeat(n);

await post("ts_resume_ok", ts("ts-glm-r1"), { toolCallId: "ts-glm-call-1", resumeData: { answer: "yes" } });
await post("ts_runid_match", ts("ts-glm-r2"), { toolCallId: "ts-glm-call-2", runId: "ts-glm-r2-run-1", resumeData: null });
await post("ts_runid_mismatch", ts("ts-glm-mismatch"), { toolCallId: "ts-glm-call-3", runId: "ts-glm-wrong-run", resumeData: null });
await post("ts_foreign_toolcall", ts("ts-glm-foreigntool"), { toolCallId: "ts-glm-call-other", resumeData: null });
await post("ts_none", ts("ts-glm-none"), { toolCallId: "ts-glm-call-1", resumeData: null });
await post("ts_cold", ts("ts-glm-cold"), { toolCallId: "ts-glm-call-1", resumeData: null });

await record("ts_live_session_create", sessions, { method: "POST", headers: json, body: JSON.stringify({ resourceId: "local", sessionId: "ts-glm-live-session", threadId: "ts-glm-live-session" }) });
await post("ts_live_session", ts("ts-glm-live-session"), { toolCallId: "ts-glm-call-1", resumeData: null });

await post("ts_never_started", ts("ts-glm-never"), { toolCallId: "ts-glm-call-1", resumeData: null });
await post("ts_unknown_controller", `/api/agent-controller/unknown/sessions/ts-glm-none/tool-suspension`, { toolCallId: "ts-glm-call-1", resumeData: null });
await post("ts_foreign_thread", ts("ts-glm-foreign"), { toolCallId: "ts-glm-call-1", resumeData: null });
await post("ts_unreachable", ts("ts-glm-unreachable"), { toolCallId: "ts-glm-call-1", resumeData: null });

await post("ts_empty_body", ts("ts-glm-none"), {});
await post("ts_toolcallid_number", ts("ts-glm-none"), { toolCallId: 5, resumeData: null });
await post("ts_toolcallid_empty", ts("ts-glm-none"), { toolCallId: "", resumeData: null });
await post("ts_runid_number", ts("ts-glm-none"), { toolCallId: "ts-glm-call-1", runId: 5, resumeData: null });
await post("ts_runid_empty", ts("ts-glm-none"), { toolCallId: "ts-glm-call-1", runId: "", resumeData: null });
await post("ts_requestcontext_number", ts("ts-glm-none"), { toolCallId: "ts-glm-call-1", resumeData: null, requestContext: 5 });
await post("ts_missing_resumedata", ts("ts-glm-none"), { toolCallId: "ts-glm-call-1" });
await post("ts_malformed", ts("ts-glm-none"), '{"toolCallId":"x"');
await post("ts_garbage", ts("ts-glm-none"), "not json");
await post("ts_root_null", ts("ts-glm-none"), "null");
await post("ts_root_array", ts("ts-glm-none"), "[]");
await post("ts_no_content_type", ts("ts-glm-none"), JSON.stringify({ toolCallId: "ts-glm-call-1", resumeData: null }), { "content-type": "text/plain" });
await post("ts_oversize", ts("ts-glm-none"), { toolCallId: "ts-glm-call-1", resumeData: { pad: pad(5 * 1024 * 1024) } });
await post("ts_2mib", ts("ts-glm-none"), { toolCallId: "ts-glm-call-1", resumeData: { pad: pad(2 * 1024 * 1024) } });
await record("ts_scope", `${ts("ts-glm-none")}?sessionScope=retired`, { method: "POST", headers: json, body: JSON.stringify({ toolCallId: "ts-glm-call-1", resumeData: null }) });
await record("ts_remote_origin", ts("ts-glm-none"), { method: "POST", headers: { ...json, origin: "http://remote.example" }, body: JSON.stringify({ toolCallId: "ts-glm-call-1", resumeData: null }) });

await record("ts_get", ts("ts-glm-none"), { method: "GET" });
await record("ts_put", ts("ts-glm-none"), { method: "PUT", headers: json, body: JSON.stringify({ toolCallId: "ts-glm-call-1", resumeData: null }) });
await record("ts_delete", ts("ts-glm-none"), { method: "DELETE" });

await post("ts_double_claim_first", ts("ts-glm-r3"), { toolCallId: "ts-glm-call-3", resumeData: null });
await post("ts_double_claim_second", ts("ts-glm-r3"), { toolCallId: "ts-glm-call-3", resumeData: null });

await captureStream("ts_stream_before", `${sessions}/ts-glm-r1/stream`, { frames: 6, settleMs: 1500 });
await post("ts_stream_resume", ts("ts-glm-r1"), { toolCallId: "ts-glm-call-1", resumeData: { answer: "stream" } });
await captureStream("ts_stream_after", `${sessions}/ts-glm-r1/stream`, { frames: 8, settleMs: 3000 });

process.stdout.write(JSON.stringify({ base, requests: rows.filter((r) => !("frames" in r)), streams: rows.filter((r) => "frames" in r) }));
