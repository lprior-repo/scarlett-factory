const base = "http://127.0.0.1:4127";
const sessions = "/api/agent-controller/code/sessions";
const rows = [];
const clone = (session) => `${sessions}/${session}/threads/clone`;
const source = (value) => ({ sourceThreadId: value });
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

await record("setup_host", sessions, { sessionId: "thread-clone-glm-host", resourceId: "local", threadId: "thread-clone-glm-src" });
await record("setup_empty", sessions, { sessionId: "thread-clone-glm-empty-host", resourceId: "local", threadId: "thread-clone-glm-empty" });
await record("clone_default", clone("thread-clone-glm-host"), {});
await record("clone_explicit_source", clone("thread-clone-glm-host"), source("thread-clone-glm-src"));
await record("clone_with_title", clone("thread-clone-glm-host"), { title: "Cloned title" });
await record("clone_empty_title", clone("thread-clone-glm-host"), { title: "" });
await record("clone_source_title", clone("thread-clone-glm-host"), { title: "Combined title", sourceThreadId: "thread-clone-glm-src" });
await record("clone_unknown_fields", clone("thread-clone-glm-host"), { foo: 1, bar: 2 });
await record("clone_empty_source_default", clone("thread-clone-glm-empty-host"), {});
await record("clone_untitled_source", clone("thread-clone-glm-host"), source("thread-clone-glm-notitle"));
await record("clone_foreign_source", clone("thread-clone-glm-host"), source("thread-clone-glm-foreign-src"));
await record("clone_source_not_found", clone("thread-clone-glm-host"), source("thread-clone-glm-missing"));
await record("clone_missing_session", clone("thread-clone-glm-missing"), {});
await record("clone_unknown_controller", "/api/agent-controller/unknown/sessions/thread-clone-glm-host/threads/clone", {});
await record("clone_encoded_controller", "/api/agent-controller/%63ode/sessions/thread-clone-glm-host/threads/clone", {});
await record("clone_encoded_session", `${sessions}/thread-clone-glm%2Dhost/threads/clone`, {});
await record("clone_body_array", clone("thread-clone-glm-host"), []);
await record("clone_body_string", clone("thread-clone-glm-host"), "synthetic");
await record("clone_body_null", clone("thread-clone-glm-host"), null);
await record("clone_body_number", clone("thread-clone-glm-host"), 3);
await record("clone_body_boolean", clone("thread-clone-glm-host"), true);
await record("clone_source_number", clone("thread-clone-glm-host"), source(42));
await record("clone_title_null", clone("thread-clone-glm-host"), { title: null });
await record("clone_title_number", clone("thread-clone-glm-host"), { title: 7 });
await record("clone_title_array", clone("thread-clone-glm-host"), { title: ["a"] });
await record("clone_title_object", clone("thread-clone-glm-host"), { title: {} });
await record("clone_absent_invalid_body", clone("thread-clone-glm-missing"), { title: null });
await record("clone_absent_bad_root", clone("thread-clone-glm-missing"), []);
await record("clone_unknown_invalid_body", "/api/agent-controller/unknown/sessions/thread-clone-glm-host/threads/clone", { title: 1 });
await record("clone_unknown_bad_root", "/api/agent-controller/unknown/sessions/thread-clone-glm-host/threads/clone", 1);
await fetch(base + clone("thread-clone-glm-host"), { method: "POST", headers: { "content-type": "application/json", origin: "http://example.com" }, body: JSON.stringify({ title: "Offsite clone" }) }).then(async (r) => rows.push({ name: "clone_offsite_origin", status: r.status, body: await r.json() }));
await fetch(base + clone("thread-clone-glm-host"), { method: "POST", headers: { "content-type": "application/json", origin: base }, body: "{not json" }).then(async (r) => rows.push({ name: "clone_malformed_json", status: r.status, body: await r.json() }));
process.stdout.write(JSON.stringify(rows));