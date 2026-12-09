import assert from "node:assert/strict";

const base = "http://127.0.0.1:4127";
const rows = [];

async function call(method, path, body) {
  const response = await fetch(base + path, {
    method,
    signal: AbortSignal.timeout(10_000),
    ...(body === undefined
      ? {}
      : { headers: { "content-type": "application/json", origin: base }, body: JSON.stringify(body) }),
  });
  const text = await response.text();
  const type = response.headers.get("content-type") ?? "";
  const parsed = text && type.startsWith("application/json") ? JSON.parse(text) : null;
  return {
    status: response.status,
    keys: parsed && typeof parsed === "object" ? Object.keys(parsed) : null,
    body: parsed ?? text,
  };
}

async function record(name, method, path) {
  rows.push({ name, method, path, ...(await call(method, path)) });
}

await record("default", "GET", "/api/agent-controller/code/workspace");
await record("default_repeat", "GET", "/api/agent-controller/code/workspace");
await record("unknown_controller", "GET", "/api/agent-controller/missing/workspace");
await record("empty_controller", "GET", "/api/agent-controller//workspace");
await record("encoded_controller", "GET", "/api/agent-controller/%63ode/workspace");
await record("decoded_space_controller", "GET", "/api/agent-controller/co%64e/workspace");
await record("post_method", "POST", "/api/agent-controller/code/workspace");
await record("put_method", "PUT", "/api/agent-controller/code/workspace");
await record("delete_method", "DELETE", "/api/agent-controller/code/workspace");
await record("head_method", "HEAD", "/api/agent-controller/code/workspace");
await record("options_method", "OPTIONS", "/api/agent-controller/code/workspace");
await record("head_unknown_controller", "HEAD", "/api/agent-controller/missing/workspace");
await record("head_not_route", "HEAD", "/api/agent-controller/code/workspace/extra");
await record("unknown_query", "GET", "/api/agent-controller/code/workspace?ignored=1");
await record("trailing_slash", "GET", "/api/agent-controller/code/workspace/");
await record("extra_segment", "GET", "/api/agent-controller/code/workspace/extra");
await record("unauthorized_origin", "GET", "/api/agent-controller/code/workspace");

process.stdout.write(JSON.stringify({ rows }));
