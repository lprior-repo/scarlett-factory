const base = "http://127.0.0.1:4127";
const rows = [];
async function send(name, method, path, {data, raw, origin = base, headers = {}} = {}) {
  const response = await fetch(base + path, {
    method,
    signal: AbortSignal.timeout(5000),
    headers: {"content-type": "application/json", origin, ...headers},
    body: data === undefined ? raw : JSON.stringify(data),
  });
  const text = await response.text();
  const contentType = response.headers.get("content-type") ?? "";
  const body = contentType.startsWith("application/json") ? JSON.parse(text) : text;
  rows.push({name, status: response.status, body});
}
const key = "/web/config/providers";
await send("put_missing_key", "PUT", key + "/anthropic/key", {data: {}});
await send("put_blank_key", "PUT", key + "/anthropic/key", {data: {key: "   "}});
await send("put_null_body", "PUT", key + "/anthropic/key", {raw: "null"});
await send("put_array_body", "PUT", key + "/anthropic/key", {raw: "[]"});
await send("put_number_key", "PUT", key + "/anthropic/key", {data: {key: 42}});
await send("put_malformed_body", "PUT", key + "/anthropic/key", {raw: "{"});
await send("put_empty_body", "PUT", key + "/anthropic/key", {raw: ""});
await send("put_trims_key", "PUT", key + "/anthropic/key", {data: {key: "  sk-ant-synthetic-one  ", envVar: 7, scope: "team"}});
await send("put_openai_alias", "PUT", key + "/openai/key", {data: {key: "sk-synthetic-openai"}});
await send("put_mastra_alias", "PUT", key + "/mastra/key", {data: {key: "mskv2_synthetic_gateway"}});
await send("put_unknown_provider", "PUT", key + "/not-a-provider/key", {data: {key: "synthetic-unknown"}});
await send("put_openrouter", "PUT", key + "/openrouter/key", {data: {key: "sk-or-v1-synthetic"}});
await send("put_deployment_bedrock", "PUT", key + "/amazon-bedrock/key", {data: {key: "AKIASYNTHETIC"}});
await send("put_deployment_vertex", "PUT", key + "/google-vertex/key", {data: {key: "synthetic-vertex"}});
await send("put_org_scope", "PUT", key + "/anthropic/key", {data: {key: "sk-ant-synthetic-org", scope: "org"}});
await send("put_overwrite_user", "PUT", key + "/anthropic/key", {data: {key: "sk-ant-synthetic-two"}});
await send("put_foreign_origin", "PUT", key + "/anthropic/key", {data: {key: "sk-ant-foreign"}, origin: "http://example.com"});
await send("put_no_origin", "PUT", key + "/openai/key", {data: {key: "sk-no-origin"}, headers: {origin: ""}});
await send("put_malformed_origin", "PUT", key + "/anthropic/key", {data: {key: "sk-ant-bad-origin"}, origin: "null"});
await send("put_urlencoded", "PUT", key + "/anthropic/key", {raw: "key=sk-form", headers: {"content-type": "application/x-www-form-urlencoded"}});
await send("put_bom_body", "PUT", key + "/anthropic/key", {raw: "\uFEFF{\"key\":\"sk-ant-bom\"}"});
await send("delete_default_scope", "DELETE", key + "/anthropic/key");
await send("delete_again", "DELETE", key + "/anthropic/key");
await send("delete_org_scope", "DELETE", key + "/anthropic/key?scope=org");
await send("delete_unknown_scope", "DELETE", key + "/openai/key?scope=team");
await send("delete_unknown_provider", "DELETE", key + "/not-a-provider/key");
await send("delete_foreign_origin", "DELETE", key + "/openai/key", {origin: "http://example.com"});
await send("delete_bedrock", "DELETE", key + "/amazon-bedrock/key");
await send("put_subscope", "PUT", key + "/openai/key", {data: {key: "sk-synthetic-openai-two"}});
await send("delete_subscope", "DELETE", key + "/openai/key?scope=user&scope=org");
process.stdout.write(JSON.stringify(rows));
