const base = "http://127.0.0.1:4127";
const sessions = "/api/agent-controller/code/sessions";
const rows = [];
const create = `${sessions}/thread-create-glm-host/threads`;
const title = (value) => ({ title: value });
async function record(name, path, body) {
  const response = await fetch(base + path, {
    signal: AbortSignal.timeout(5000),
    ...(body === undefined ? {} : { method: "POST", headers: { "content-type": "application/json", origin: base }, body: JSON.stringify(body) }),
  });
  const data = await response.text();
  const parsed = response.headers.get("content-type")?.startsWith("application/json") ? JSON.parse(data) : data;
  const volatile = (value) => {
    if (!value || typeof value !== "object" || Array.isArray(value)) return value;
    if (typeof value.id === "string" && /^[\da-f]{8}-[\da-f]{4}-4[\da-f]{3}-[89ab][\da-f]{3}-[\da-f]{12}$/.test(value.id)) {
      return { ...value, id: "<uuid>" };
    }
    return value;
  };
  rows.push({ name, status: response.status, body: volatile(parsed) });
}
async function active(name, session) {
  await record(name, sessions, { sessionId: session });
}
async function list(name, session) {
  await record(name, `${sessions}/${session}/threads`);
}

await record("setup_host", sessions, { sessionId: "thread-create-glm-host", resourceId: "local", threadId: "thread-create-glm-first", tags: { team: "synthetic" } });
await active("active_before", "thread-create-glm-host");
await list("list_before", "thread-create-glm-host");
await record("create_empty_body", create, {});
await record("create_untitled", create, title(""));
await record("create_titled", create, title("Synthetic created"));
await active("active_after_titled", "thread-create-glm-host");
await list("list_after_creates", "thread-create-glm-host");
await record("create_unknown_fields", create, { title: "Keep unknown", resourceId: "foreign-synthetic", threadId: "thread-create-glm-first", tags: { team: "other" } });
await record("create_title_null", create, { title: null });
await record("create_title_number", create, { title: 7 });
await record("create_title_array", create, { title: ["a"] });
await record("create_title_object", create, { title: {} });
await record("create_body_array", create, []);
await record("create_body_string", create, "synthetic");
await record("create_body_null", create, null);
await record("create_body_number", create, 3);
await record("create_body_boolean", create, true);
await record("create_scope_removed", `${create}?sessionScope=retired`, title("Scoped"));
await record("create_missing_session", `${sessions}/thread-create-glm-missing/threads`, title("Absent"));
await record("create_foreign_thread", `${sessions}/thread-create-glm-foreign/threads`, title("Foreign"));
await record("create_self_resource", `${sessions}/thread-create-glm-self/threads`, title("Self"));
await record("create_unknown_controller", "/api/agent-controller/unknown/sessions/thread-create-glm-host/threads", title("Unknown"));
await record("create_unknown_controller_twice", "/api/agent-controller/unknown/sessions/thread-create-glm-host/threads", title("Unknown again"));
await record("create_encoded_controller", "/api/agent-controller/%63ode/sessions/thread-create-glm-host/threads", title("Encoded"));
await record("create_encoded_session", `${sessions}/thread-create-glm%2Dhost/threads`, title("Encoded session"));
await record("create_absent_invalid_body", `${sessions}/thread-create-glm-missing/threads`, { title: null });
await record("create_absent_bad_root", `${sessions}/thread-create-glm-missing/threads`, []);
await record("create_absent_removed_scope", `${sessions}/thread-create-glm-missing/threads?sessionScope=x`, title("Absent scoped"));
await record("create_foreign_invalid_body", `${sessions}/thread-create-glm-foreign/threads`, { title: 1 });
await record("create_unknown_invalid_body", "/api/agent-controller/unknown/sessions/thread-create-glm-host/threads", { title: 1 });
await record("create_unknown_bad_root", "/api/agent-controller/unknown/sessions/thread-create-glm-host/threads", 1);
await record("create_unknown_removed_scope", "/api/agent-controller/unknown/sessions/thread-create-glm-host/threads?sessionScope=x", title("x"));
await record("create_scope_and_bad_body", `${create}?sessionScope=x`, { title: 1 });
await record("create_scope_empty_value", `${create}?sessionScope=`, title("Empty scope"));
await record("create_scope_no_equals", `${create}?sessionScope`, title("Bare scope"));
await record("create_self_invalid_body", `${sessions}/thread-create-glm-self/threads`, { title: 1 });
await fetch(base + create, { method: "POST", headers: { "content-type": "application/json", origin: "http://example.com" }, body: JSON.stringify(title("Offsite")) }).then(async (r) => rows.push({ name: "create_offsite_origin", status: r.status, body: await r.json() }));
await fetch(base + create, { method: "POST", headers: { "content-type": "application/json", origin: base }, body: "{not json" }).then(async (r) => rows.push({ name: "create_malformed_json", status: r.status, body: await r.json() }));
await record("create_resource_alias", `${sessions}/local/threads`, title("Alias"));
await record("create_aliased_state", `${sessions}/local/state`);
await record("create_peer_private", `${sessions}/thread-create-glm-peer/threads`, title("Peer"));
await record("model_then_create_host", `${sessions}/thread-create-glm-host/model`, { modelId: "synthetic/after-model" });
await record("create_after_model", create, title("After model"));
await record("create_final", create, title("Final"));
await active("active_final", "thread-create-glm-host");
await active("active_alias_final", "local");
await active("active_peer_final", "thread-create-glm-peer");
await list("list_final", "thread-create-glm-host");
process.stdout.write(JSON.stringify(rows));
