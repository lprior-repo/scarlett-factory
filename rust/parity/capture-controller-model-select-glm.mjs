const base = process.env.MS_BASE || "http://127.0.0.1:4127";
const sessions = "/api/agent-controller/code/sessions";
const rows = [];

async function record(name, path, body, options = {}) {
  const headers = { origin: base, ...(options.headers || {}) };
  if (body !== undefined) headers["content-type"] = options.contentType || "application/json";
  const response = await fetch(base + path, {
    method: options.method || "POST",
    headers,
    ...(body === undefined ? {} : { body: typeof body === "string" ? body : JSON.stringify(body) }),
    signal: AbortSignal.timeout(15000),
  });
  const bodyText = await response.text();
  let parsed = null;
  try {
    parsed = JSON.parse(bodyText);
  } catch {
    parsed = null;
  }
  rows.push({ name, status: response.status, contentType: response.headers.get("content-type"), bodyText, body: parsed });
  return response;
}

async function streamEvents(name, path, select) {
  const response = await fetch(base + path, {
    headers: { accept: "text/event-stream", origin: base },
    signal: AbortSignal.timeout(15000),
  });
  if (response.status !== 200) {
    const body = await response.json();
    rows.push({ name, status: response.status, body });
    return;
  }
  const reader = response.body.pipeThrough(new TextDecoderStream()).getReader();
  let pending = "";
  const frames = [];
  const readFrame = async () => {
    while (true) {
      const end = pending.indexOf("\n\n");
      if (end !== -1) {
        const frame = pending.slice(0, end);
        pending = pending.slice(end + 2);
        return frame;
      }
      const { done, value } = await reader.read();
      if (done) throw new Error(`${name}: stream ended`);
      pending += value;
    }
  };
  try {
    await readFrame();
    await select();
    const deadline = Date.now() + 8000;
    while (frames.length < 2 && Date.now() < deadline) {
      const frame = await readFrame();
      if (frame.startsWith("data: ")) {
        const event = JSON.parse(frame.slice(6));
        if (event.type === "model_changed" || event.type === "state_changed") frames.push(event);
      }
    }
  } finally {
    await reader.cancel();
  }
  rows.push({ name, status: response.status, events: frames });
}

await record("setup_live", sessions, { sessionId: "ms-live", resourceId: "local", threadId: "ms-live-thread" });

await record("select_known_model", sessions + "/ms-live/model", { modelId: "synthetic/known" });
await record("select_unknown_model", sessions + "/ms-live/model", { modelId: "custom/synthetic/not-declared" });
await record("select_thinking_high", sessions + "/ms-live/model", { modelId: "synthetic/thinking", thinkingLevel: "high" });
await record("select_thinking_off", sessions + "/ms-live/model", { modelId: "synthetic/thinking", thinkingLevel: "off" });
await record("select_reselect_same", sessions + "/ms-live/model", { modelId: "synthetic/thinking" });

await record("select_empty_object", sessions + "/ms-live/model", {});
await record("select_invalid_model_number", sessions + "/ms-live/model", { modelId: 7 });
await record("select_invalid_model_bool", sessions + "/ms-live/model", { modelId: false });
await record("select_invalid_thinking_number", sessions + "/ms-live/model", { modelId: "synthetic/x", thinkingLevel: 7 });
await record("select_invalid_thinking_value", sessions + "/ms-live/model", { modelId: "synthetic/x", thinkingLevel: "impossible" });
await record("select_null_thinking", sessions + "/ms-live/model", { modelId: "synthetic/x", thinkingLevel: null });
await record("select_multiple_issues", sessions + "/ms-live/model", { modelId: false, thinkingLevel: 7 });

await record("select_no_body", sessions + "/ms-live/model", undefined, { method: "POST" });
await record("select_empty_json_body", sessions + "/ms-live/model", "", { contentType: "application/json" });
await record("select_malformed_json", sessions + "/ms-live/model", "{invalid", { contentType: "application/json" });
await record("select_malformed_text_plain", sessions + "/ms-live/model", "{invalid", { contentType: "text/plain" });
await record("select_plain_content_type_json", sessions + "/ms-live/model", { modelId: "synthetic/plain" }, { contentType: "text/plain" });
await record("select_array_body", sessions + "/ms-live/model", [1, 2]);
await record("select_string_body", sessions + "/ms-live/model", "str");
await record("select_number_body", sessions + "/ms-live/model", 7);
await record("select_null_body", sessions + "/ms-live/model", null);

await record("select_cold", sessions + "/ms-cold-thread/model", { modelId: "synthetic/cold" });
await record("select_cold_thinking", sessions + "/ms-cold-thread/model", { modelId: "synthetic/cold2", thinkingLevel: "medium" });
await record("select_foreign", sessions + "/ms-foreign-thread/model", { modelId: "synthetic/foreign" });
await record("select_never_started", sessions + "/ms-never/model", { modelId: "synthetic/absent" });
await record("select_unknown_controller", "/api/agent-controller/unknown/sessions/ms-live/model", { modelId: "synthetic/unknown" });
await record("select_unknown_controller_invalid_body", "/api/agent-controller/unknown/sessions/ms-live/model", {});
await record("select_malformed_unknown_controller", "/api/agent-controller/unknown/sessions/ms-live/model", "{invalid", { contentType: "application/json" });
await record("select_query_scope", sessions + "/ms-live/model?sessionScope=retired", { modelId: "synthetic/scope" });
await record("select_remote_origin", sessions + "/ms-live/model", { modelId: "synthetic/remote" }, { headers: { origin: "https://foreign.example" } });
await record("select_empty_session", sessions + "//model", { modelId: "synthetic/empty" });


process.stdout.write(JSON.stringify(rows));