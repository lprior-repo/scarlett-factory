const base = "http://127.0.0.1:4127";
const paths = ["/web/linear/status", "/web/jira/status", "/web/channel-accounts"];
const cases = [
  {name: "loopback", headers: {}},
  {name: "loopback-json-accept", headers: {accept: "application/json"}},
  {name: "html-accept", headers: {accept: "text/html,application/xhtml+xml"}},
  {name: "query-ignored", path: "?probe=1", headers: {}},
  {name: "bearer", headers: {authorization: "Bearer parity-synthetic"}},
  {name: "bearer-foreign-org", headers: {authorization: "Bearer parity-synthetic", "x-mastra-organization-id": "other-org"}},
  {name: "org-header-no-token", headers: {"x-mastra-organization-id": "other-org"}},
  {name: "loopback-origin", headers: {origin: base}},
  {name: "external-origin", headers: {origin: "https://example.test"}},
  {name: "foreign-host", headers: {host: "scarlett.example"}},
  {name: "foreign-host-html", headers: {host: "scarlett.example", accept: "text/html"}},
  {name: "foreign-host-external-origin", headers: {host: "scarlett.example", origin: "https://example.test"}},
];
const methods = [
  {name: "head", method: "HEAD"},
  {name: "post", method: "POST", body: "{}"},
  {name: "put", method: "PUT", body: "{}"},
  {name: "delete", method: "DELETE"},
  {name: "options", method: "OPTIONS"},
];
const rows = [];
async function send(name, method, path, headers, body) {
  const response = await fetch(base + path, {
    method,
    signal: AbortSignal.timeout(5000),
    headers: {"content-type": "application/json", ...headers},
    body,
  });
  const text = await response.text();
  const contentType = response.headers.get("content-type") ?? "";
  let parsed = null;
  if (contentType.startsWith("application/json") && text !== "") {
    try {
      parsed = JSON.parse(text);
    } catch (error) {
      throw new Error(`${name}: invalid JSON body: ${text.slice(0, 200)}`, {cause: error});
    }
  }
  const selected = Object.fromEntries(
    ["content-type", "vary", "location", "access-control-allow-origin", "access-control-expose-headers"]
      .map((key) => [key, response.headers.get(key)]),
  );
  rows.push({name, status: response.status, headers: selected, body: parsed ?? (text === "" ? null : text)});
}
for (const [index, path] of paths.entries()) {
  for (const example of cases) {
    await send(`${path.slice(5)}:${example.name}`, "GET", path + (example.path ?? ""), example.headers);
  }
  for (const example of methods) {
    await send(`${path.slice(5)}:${example.name}`, example.method, path, {}, example.body);
  }
  await send(`${path.slice(5)}:trailing-slash`, "GET", path + "/", {});
}
process.stdout.write(JSON.stringify(rows));
