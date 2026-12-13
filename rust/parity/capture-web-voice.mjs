import { request as httpRequest } from "node:http";

const base = "http://127.0.0.1:4127";
const settings = "/web/voice/settings";
const rows = [];
const audio = Buffer.alloc(12, 1);
const oversized = Buffer.alloc(8388608 + 1, 1);

async function record(name, response) {
  const text = await response.text();
  const contentType = response.headers.get("content-type") ?? "";
  const body = contentType.startsWith("application/json") ? JSON.parse(text) : text;
  const headers = Object.fromEntries(["content-type", "retry-after", "cache-control"].map((key) => [key, response.headers.get(key)]));
  rows.push({ name, status: response.status, headers, body });
  return response.status;
}

async function send(name, method, path, { data, headers = {} } = {}) {
  const response = await fetch(base + path, { method, signal: AbortSignal.timeout(15000), headers, body: data });
  return record(name, response);
}

function raw(method, path, { data = "", headers = {} } = {}) {
  return new Promise((resolve, reject) => {
    const req = httpRequest({ host: "127.0.0.1", port: 4127, method, path, headers, timeout: 15000 }, (res) => {
      const chunks = [];
      res.on("data", (chunk) => chunks.push(chunk));
      res.on("end", () => resolve(new Response(Buffer.concat(chunks), { status: res.statusCode, headers: res.headers })));
    });
    req.on("timeout", () => req.destroy(new Error("timeout")));
    req.on("error", reject);
    req.end(data);
  });
}

async function rawRecord(name, method, path, options) {
  const response = await raw(method, path, options);
  await record(name, response);
}

async function json(name, method, path, data, headers = {}) {
  await send(name, method, path, {
    data: data === undefined ? undefined : JSON.stringify(data),
    headers: { "content-type": "application/json", ...headers },
  });
}

await send("get_cold", "GET", settings);
await json("put_cold_clear", "PUT", settings, { provider: null });
await json("put_set_openai", "PUT", settings, { provider: "openai", model: "whisper-1" });
await send("get_after_set", "GET", settings);
await json("put_factory_set_groq", "PUT", settings, { factoryId: "00000000-0000-4000-8000-000000000061", provider: "groq", model: "whisper-large-v3" });
await send("get_factory_after_set", "GET", settings + "?factoryId=00000000-0000-4000-8000-000000000061");
await send("get_user_after_factory_set", "GET", settings);
await json("put_invalid_model", "PUT", settings, { provider: "openai", model: "nope" });
await json("put_unknown_provider", "PUT", settings, { provider: "unknown", model: "whisper-1" });
await json("put_missing_model", "PUT", settings, { provider: "openai" });
await json("put_empty_provider", "PUT", settings, { provider: "", model: "whisper-1" });
await json("put_empty_model", "PUT", settings, { provider: "openai", model: "" });
await json("put_null_model", "PUT", settings, { provider: "openai", model: null });
await json("put_no_provider", "PUT", settings, { model: "whisper-1" });
await json("put_not_object", "PUT", settings, "openai");
await json("put_array", "PUT", settings, ["openai", "whisper-1"]);
await json("put_null_body", "PUT", settings, null);
await send("put_malformed_json", "PUT", settings, { data: "{\"provider\":", headers: { "content-type": "application/json" } });
await send("put_empty_body", "PUT", settings, { data: "", headers: { "content-type": "application/json" } });
await json("put_clear_with_model", "PUT", settings, { provider: null, model: "whisper-1" });
await send("get_after_clear_with_model", "GET", settings);
await json("put_number_factory_id", "PUT", settings, { factoryId: 7, provider: "openai", model: "whisper-1" });
await json("put_empty_factory_id", "PUT", settings, { factoryId: "", provider: "openai", model: "whisper-1" });
await json("put_missing_factory", "PUT", settings, { factoryId: "00000000-0000-4000-8000-00000000ffff", provider: "openai", model: "whisper-1" });
await json("put_foreign_factory", "PUT", settings, { factoryId: "00000000-0000-4000-8000-000000000063", provider: "openai", model: "whisper-1" });
await json("put_org_scope_factory", "PUT", settings, { factoryId: "00000000-0000-4000-8000-000000000062", provider: "openai", model: "whisper-1" });
await send("get_missing_factory", "GET", settings + "?factoryId=00000000-0000-4000-8000-00000000ffff");
await send("get_foreign_factory", "GET", settings + "?factoryId=00000000-0000-4000-8000-000000000063");
await send("get_empty_factory_id", "GET", settings + "?factoryId=");
await send("get_unknown_model_saved", "GET", settings + "?factoryId=00000000-0000-4000-8000-000000000062");
await json("put_unknown_origin", "PUT", settings, { provider: "openai", model: "whisper-1" }, { origin: "https://example.test" });
await send("get_unknown_origin", "GET", settings, { headers: { origin: "https://example.test" } });
await rawRecord("get_external_host", "GET", settings, { headers: { host: "scarlett.example" } });
await rawRecord("put_external_host", "PUT", settings, { data: JSON.stringify({ provider: "openai", model: "whisper-1" }), headers: { host: "scarlett.example", "content-type": "application/json" } });
await send("get_loopback_origin", "GET", settings, { headers: { origin: "http://localhost:3000" } });

await send("transcribe_text_plain", "POST", "/web/voice/transcribe", { data: "hello", headers: { "content-type": "text/plain" } });
await send("transcribe_no_content_type", "POST", "/web/voice/transcribe", { data: audio });
await send("transcribe_wrong_content_type_case", "POST", "/web/voice/transcribe", { data: audio, headers: { "content-type": "AUDIO/ogg; codecs=opus" } });
await send("transcribe_empty_audio", "POST", "/web/voice/transcribe", { data: "", headers: { "content-type": "audio/webm" } });
await send("transcribe_oversized", "POST", "/web/voice/transcribe", { data: oversized, headers: { "content-type": "audio/webm" } });
await send("transcribe_openai", "POST", "/web/voice/transcribe", { data: audio, headers: { "content-type": "audio/webm;codecs=opus" } });
await json("put_set_rejected", "PUT", settings, { provider: "openai", model: "gpt-4o-transcribe" });
await send("transcribe_rejected_key", "POST", "/web/voice/transcribe", { data: audio, headers: { "content-type": "audio/wav" } });
await json("put_set_unavailable", "PUT", settings, { provider: "openai", model: "gpt-4o-mini-transcribe" });
await send("transcribe_provider_unavailable", "POST", "/web/voice/transcribe", { data: audio, headers: { "content-type": "audio/mpeg" } });
await json("put_set_groq_unreachable", "PUT", settings, { provider: "groq", model: "whisper-large-v3" });
await send("transcribe_groq_unreachable", "POST", "/web/voice/transcribe", { data: audio, headers: { "content-type": "audio/mp4" } });
await json("put_clear_final", "PUT", settings, { provider: null });
await send("transcribe_no_key", "POST", "/web/voice/transcribe", { data: audio, headers: { "content-type": "audio/webm" } });
await send("live_batch", "POST", "/web/voice/live-session", { data: "", headers: { "content-type": "application/json" } });
await send("live_unknown_origin", "POST", "/web/voice/live-session", { data: "", headers: { "content-type": "application/json", origin: "https://example.test" } });
await send("transcribe_unknown_origin", "POST", "/web/voice/transcribe", { data: audio, headers: { "content-type": "audio/webm", origin: "https://example.test" } });
await rawRecord("live_external_host", "POST", "/web/voice/live-session", { data: "", headers: { "content-type": "application/json", host: "scarlett.example" } });
await json("put_set_mistral", "PUT", settings, { provider: "mistral", model: "voxtral-mini-latest" });
await send("live_mistral_unreachable", "POST", "/web/voice/live-session", { data: "", headers: { "content-type": "application/json" } });
await send("transcribe_mistral_unreachable", "POST", "/web/voice/transcribe", { data: audio, headers: { "content-type": "audio/webm" } });
await json("put_clear_before_rate_limit", "PUT", settings, { provider: "openai", model: "whisper-1" });
for (let attempt = 0; attempt < 40; attempt += 1) {
  const status = await send(`transcribe_rate_limit_${attempt}`, "POST", "/web/voice/transcribe", { data: audio, headers: { "content-type": "audio/webm" } });
  if (status === 429) break;
}
await send("settings_unregistered_method", "DELETE", settings);
await send("live_unregistered_method", "GET", "/web/voice/live-session");
await send("transcribe_unregistered_method", "PUT", "/web/voice/transcribe", { data: "", headers: { "content-type": "audio/webm" } });
process.stdout.write(JSON.stringify(rows));
