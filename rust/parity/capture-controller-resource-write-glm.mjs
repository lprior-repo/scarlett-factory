const base = "http://127.0.0.1:4127";
const sessions = "/api/agent-controller/code/sessions";
const requests = [];
const setup = [];
const observations = [];

async function call(method, path, body, headers = {}) {
  const options = {method, signal: AbortSignal.timeout(15000), headers: {...headers}};
  if (body !== undefined) {
    options.body = body;
    options.headers["content-type"] = "application/json";
  }
  const response = await fetch(base + path, options);
  const text = await response.text();
  const contentType = response.headers.get("content-type");
  const json = contentType?.startsWith("application/json");
  return {
    status: response.status,
    contentType,
    body: json ? JSON.parse(text) : text,
  };
}

function record(target, name, answer) {
  target.push({name, ...answer});
}

async function setupSession(name, body) {
  record(setup, name, await call("POST", sessions, body));
}

async function observe(name, sessionId) {
  record(observations, name, await call("GET", `${sessions}/${encodeURIComponent(sessionId)}`));
}

async function post(name, sessionId, body, headers) {
  record(
    requests,
    name,
    await call(
      "POST",
      `${sessions}/${encodeURIComponent(sessionId)}/resource`,
      body,
      headers,
    ),
  );
}

await setupSession(
  "setup_own",
  JSON.stringify({sessionId: "rw-own", resourceId: "local", threadId: "rw-own"}),
);
await setupSession(
  "setup_same",
  JSON.stringify({sessionId: "rw-same", resourceId: "local", threadId: "rw-same"}),
);
await setupSession(
  "setup_foreign_thread",
  JSON.stringify({
    sessionId: "rw-foreign-thread",
    resourceId: "foreign-synthetic",
    threadId: "rw-foreign-thread",
  }),
);
await observe("setup_own_state", "rw-own");

await post("resource_invalid_missing", "rw-own", "{}");
await post("resource_invalid_null", "rw-own", '{"newResourceId":null}');
await post("resource_invalid_number", "rw-own", '{"newResourceId":7}');
await post("resource_invalid_object", "rw-own", '{"newResourceId":{"a":1}}');
await post("resource_invalid_array_body", "rw-own", "[]");
await post("resource_invalid_null_body", "rw-own", "null");
await post("resource_invalid_absent_body", "rw-own", undefined);
await post("resource_invalid_string_body", "rw-own", '"resource"');
await post("resource_invalid_text_body", "rw-own", "newResourceId");
record(
  requests,
  "resource_unknown_controller",
  await call(
    "POST",
    "/api/agent-controller/unknown/sessions/rw-own/resource",
    '{"newResourceId":"rw-target"}',
  ),
);
record(
  requests,
  "resource_removed_scope",
  await call(
    "POST",
    `${sessions}/rw-own/resource?sessionScope=retired`,
    '{"newResourceId":"rw-target"}',
  ),
);
await post("resource_bad_origin", "rw-own", '{"newResourceId":"rw-target"}', {
  origin: "https://example.com",
});
await post("resource_absent", "rw-absent", '{"newResourceId":"rw-target"}');
await post("resource_foreign_recover", "rw-foreign-recover", '{"newResourceId":"rw-target"}');
await observe("after_foreign_recover_state", "rw-foreign-recover");
await post("resource_owned", "rw-own", '{"newResourceId":"rw-target"}');
await observe("after_owned_state", "rw-own");
await post("resource_same", "rw-same", '{"newResourceId":"local"}');
await observe("after_same_state", "rw-same");
await post("resource_foreign", "rw-foreign-thread", '{"newResourceId":"foreign-other-synthetic"}');
await observe("after_foreign_state", "rw-foreign-thread");
await post("resource_empty_string", "rw-same", '{"newResourceId":""}');
await observe("after_empty_string_state", "rw-same");
await post("resource_extra_fields", "rw-same", '{"newResourceId":"local","extra":1}');
await observe("after_extra_fields_state", "rw-same");
await post("resource_recovered", "rw-recover", '{"newResourceId":"rw-target"}');
await observe("after_recovered_state", "rw-recover");
await post("resource_switch_again", "rw-recover", '{"newResourceId":"rw-target-second"}');
await observe("after_switch_again_state", "rw-recover");
await post("resource_unicode", "rw-same", JSON.stringify({newResourceId: "synthetic-\u00e9-\ud83d\ude00"}));
await observe("after_unicode_state", "rw-same");
record(
  requests,
  "resource_unknown_controller_invalid_body",
  await call(
    "POST",
    "/api/agent-controller/unknown/sessions/rw-recover/resource",
    "{}",
  ),
);
process.stdout.write(JSON.stringify({requests, setup, observations}));
