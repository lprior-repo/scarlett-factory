import assert from "node:assert/strict";

const base = "http://127.0.0.1:4127";
const sessions = "/api/agent-controller/code/sessions";
const sessionId = "live-model-authority-oracle";
const secret = "synthetic-live-model-key";
const secretHeader = "synthetic-live-model-header";

async function capture(name, path, method = "GET", body) {
  const response = await fetch(`${base}${path}`, {
    method,
    headers: { origin: base, ...(body === undefined ? {} : { "content-type": "application/json" }) },
    ...(body === undefined ? {} : { body: JSON.stringify(body) }),
    signal: AbortSignal.timeout(10_000),
  });
  const text = await response.text();
  const value = text === "" ? null : JSON.parse(text);
  const result = {
    name,
    status: response.status,
    headers: Object.fromEntries(["content-type", "vary", "access-control-allow-origin", "access-control-expose-headers"].map((key) => [key, response.headers.get(key)])),
    body: value,
  };
  const serialized = JSON.stringify(result);
  assert.equal(serialized.includes(secret), false, `${name} exposed the synthetic API key`);
  assert.equal(serialized.includes(secretHeader), false, `${name} exposed the synthetic header secret`);
  process.stdout.write(`${serialized}\n`);
  return result;
}

const registered = await capture("register-local-custom-provider", "/web/config/custom-providers", "POST", {
  name: "Live Model Oracle",
  url: "http://127.0.0.1:4131/v1",
  apiKey: secret,
  authScheme: "bearer",
  headers: [
    { name: "X-Oracle-Sensitive", value: secretHeader, secret: true },
    { name: "X-Oracle-Visible", value: "synthetic-visible-header", secret: false },
  ],
  models: ["synthetic-model"],
  check: false,
});
assert.equal(registered.status, 200);
assert.equal(registered.body?.ok, true);
assert.equal(registered.body?.provider?.id, "live-model-oracle");

await capture("read-local-custom-provider", "/web/config/custom-providers");
const session = await capture("create-live-session", sessions, "POST", {
  resourceId: "local",
  sessionId,
  threadId: sessionId,
});
assert.equal(session.status, 200);
assert.deepEqual(session.body, { controllerId: "code", sessionId, resourceId: "local", threadId: sessionId });

const selectionCases = [
  ["select-declared-model", "live-model-oracle/synthetic-model"],
  ["select-undeclared-custom-model", "live-model-oracle/not-declared"],
  ["select-unknown-provider-model", "not-registered/model"],
  ["select-invalid-model-format", "malformed"],
];
for (const [name, modelId] of selectionCases) {
  const result = await capture(name, `${sessions}/${sessionId}/model`, "POST", { modelId });
  assert.equal(result.status, 200, `${name} should be accepted by model selection`);
  assert.deepEqual(result.body, { ok: true });
}
