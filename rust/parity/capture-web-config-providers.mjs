const base = "http://127.0.0.1:4127";
const rows = [];
async function send(name, method, path, {data, raw, origin = base, headers = {}} = {}) {
  const response = await fetch(base + path, {
    method,
    signal: AbortSignal.timeout(8000),
    headers: {"content-type": "application/json", origin, ...headers},
    body: data === undefined ? raw : JSON.stringify(data),
  });
  const text = await response.text();
  const contentType = response.headers.get("content-type") ?? "";
  const body = contentType.startsWith("application/json") ? JSON.parse(text) : text;
  const compared = Object.fromEntries(
    ["content-type", "vary", "access-control-allow-origin"].map((key) => [key, response.headers.get(key)]),
  );
  rows.push({name, status: response.status, headers: compared, body});
}

const providers = "/web/config/providers";
const connect = `${providers}/mastra/connect`;
const credits = `${providers}/mastra/credits`;

await send("providers_empty", "GET", providers);
await send("providers_query", "GET", `${providers}?scope=invalid`);
await send("providers_post", "POST", providers, {data: {}});
await send("providers_put", "PUT", providers, {data: {}});
await send("providers_delete", "DELETE", providers);
await send("providers_options", "OPTIONS", providers);
await send("providers_options_preflight", "OPTIONS", providers, {headers: {"access-control-request-method": "GET"}});
await send("providers_foreign", "GET", providers, {origin: "http://example.com"});
await send("providers_no_origin", "GET", providers, {headers: {origin: ""}});

await send("connect_get", "GET", connect);
await send("connect_put", "PUT", connect, {data: {}});
await send("connect_delete", "DELETE", connect);
await send("connect_options", "OPTIONS", connect);
await send("credits_post", "POST", credits, {data: {}});
await send("credits_put", "PUT", credits, {data: {}});
await send("credits_delete", "DELETE", credits);
await send("credits_options", "OPTIONS", credits);
await send("credits_get", "GET", credits);

await send("connect_empty_object", "POST", connect, {data: {}});
await send("connect_no_body", "POST", connect, {raw: ""});
await send("connect_null", "POST", connect, {raw: "null"});
await send("connect_array", "POST", connect, {raw: "[]"});
await send("connect_number", "POST", connect, {raw: "42"});
await send("connect_string", "POST", connect, {raw: '"org"'});
await send("connect_malformed", "POST", connect, {raw: "{"});
await send("connect_org_scope", "POST", connect, {data: {scope: "org"}});
await send("connect_user_scope", "POST", connect, {data: {scope: "user"}});
await send("connect_foreign", "POST", connect, {data: {}, origin: "http://example.com"});
await send("connect_no_origin", "POST", connect, {data: {}, headers: {origin: ""}});

await send("providers_mastra_get", "GET", `${providers}/mastra`);
await send("providers_mastra_key_get", "GET", `${providers}/mastra/key`);
await send("models_empty", "GET", "/web/config/models");

await send("custom_save", "POST", "/web/config/custom-providers", {data: {name: "Capture Config Provider", url: "https://fixture.example.invalid/v1"}});
await send("providers_with_custom", "GET", providers);
await send("connect_with_custom", "POST", connect, {data: {}});

await send("put_anthropic_key", "PUT", `${providers}/anthropic/key`, {data: {key: "sk-ant-capture"}});
await send("providers_after_anthropic", "GET", providers);
await send("models_after_anthropic", "GET", "/web/config/models");
await send("connect_after_anthropic", "POST", connect, {data: {}});

await send("put_mastra_key", "PUT", `${providers}/mastra/key`, {data: {key: "mskv2_capture_gateway"}});
await send("providers_after_mastra", "GET", providers);
await send("connect_after_mastra", "POST", connect, {data: {}});
await send("connect_after_mastra_org", "POST", connect, {data: {scope: "org"}});
await send("credits_after_mastra", "GET", credits);

await send("put_mastra_org", "PUT", `${providers}/mastra/key`, {data: {key: "mskv2_capture_org", scope: "org"}});
await send("providers_after_org", "GET", providers);
await send("connect_after_org", "POST", connect, {data: {scope: "org"}});

await send("delete_mastra_user", "DELETE", `${providers}/mastra/key`);
await send("connect_after_user_delete", "POST", connect, {data: {}});
await send("providers_after_user_delete", "GET", providers);

await send("delete_mastra_org", "DELETE", `${providers}/mastra/key?scope=org`);
await send("connect_after_all_delete", "POST", connect, {data: {}});
await send("providers_after_all_delete", "GET", providers);

process.stdout.write(JSON.stringify(rows));