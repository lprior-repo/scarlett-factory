const base = "http://127.0.0.1:4127";
const api = "/web/config/custom-providers";
const rows = [];

async function send(name, method, path, {origin = base, body, query} = {}) {
  const headers = {};
  if (origin !== undefined) headers.origin = origin;
  if (body !== undefined) headers["content-type"] = "application/json";
  const response = await fetch(base + path + (query ?? ""), {
    method,
    signal: AbortSignal.timeout(8000),
    headers,
    body,
  });
  const text = await response.text();
  const contentType = response.headers.get("content-type") ?? "";
  const parsed = contentType.startsWith("application/json") ? JSON.parse(text) : text;
  const compared = Object.fromEntries(
    ["content-type", "vary", "access-control-allow-origin"].map((key) => [key, response.headers.get(key)]),
  );
  rows.push({name, status: response.status, headers: compared, body: parsed});
}

const save = (name, body, options) => send(name, "POST", api, {body: JSON.stringify(body), ...options});
const check = (name, body, options) => send(name, "POST", `${api}/check`, {body: JSON.stringify(body), ...options});
const remove = (name, id, options = {}) => send(name, "DELETE", `${api}/${id}`, options);
const json = (value) => JSON.stringify(value);

await send("save_malformed_json", "POST", api, {body: "{"});
await save("save_missing_name", {url: "https://fixture.example.invalid/v1"});
await save("save_missing_url", {name: "Capture Missing Url"});
await save("save_invalid_url_scheme", {name: "Capture Bad Scheme", url: "ftp://fixture.example.invalid/v1"});
await save("save_invalid_url_text", {name: "Capture Bad Text", url: "not a url"});
await save("save_url_with_query", {name: "Capture Query", url: "https://fixture.example.invalid/v1?x=1"});
await save("save_checked_invalid_base_url", {name: "Capture Bad Check", url: "http://127.0.0.1:9/v1", check: true});
await check("check_invalid_base_url", {url: "http://127.0.0.1:9/v1"});
await save("save_http_hosted", {name: "Capture Hosted", url: "http://fixture.example.invalid/v1"});
await save("save_reserved_name", {name: "OpenAI Codex", url: "https://fixture.example.invalid/v1"});
await save("save_reserved_registry_name", {name: "Fireworks AI", url: "https://fixture.example.invalid/v1"});
await save("save_bad_origin", {name: "Capture Bad Origin", url: "https://fixture.example.invalid/v1"}, {origin: "http://evil.example"});
await check("check_bad_origin", {url: "http://127.0.0.1:43932/success"}, {origin: "http://evil.example"});
await remove("delete_bad_origin", "capture-bad-origin", {origin: "http://evil.example"});
await save("save_create", {
  name: "Capture Endpoint",
  url: "http://127.0.0.1:43932/success",
  apiKey: "synthetic-capture-key",
  authScheme: "bearer",
  headers: [{name: "X-Capture-Trace", value: "trace-one", secret: false}],
  models: ["alpha", "beta"],
});
await save("save_duplicate_name", {name: "Capture Endpoint", url: "http://127.0.0.1:43932/filter", models: ["other"]});
await save("save_rename_update", {name: "Capture Renamed", url: "http://127.0.0.1:43932/success", previousId: "capture-endpoint", models: ["alpha", "gamma"]});
await check("check_draft_with_model", {url: "http://127.0.0.1:43932/success", apiKey: "synthetic-capture-key", model: "alpha"});
await check("check_draft_failure", {url: "http://127.0.0.1:43932/json-error", apiKey: "synthetic-capture-key"});
await check("check_saved", {previousId: "capture-renamed"});
await check("check_unknown_id", {previousId: "capture-missing"});
await check("check_unknown_id_org_scope", {previousId: "capture-missing", scope: "org"});
await check("check_malformed_json", "{not json");
await check("check_invalid_model_type", {url: "http://127.0.0.1:43932/success", model: 7});
await remove("delete_unknown_id", "capture-missing");
await remove("delete_unknown_id_org_scope", "capture-missing", "?scope=org");
await remove("delete_known_id", "capture-renamed");
await check("check_saved_after_delete", {previousId: "capture-renamed"});
await send("settings_after", "GET", api);
await send("unsupported_method_put", "PUT", api);
process.stdout.write(json(rows));
