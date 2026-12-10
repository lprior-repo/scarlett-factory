import { createServer } from "node:http";
import { createHash } from "node:crypto";

const port = 4134;
const audio = Buffer.alloc(12, 1);
const scenarios = [
  { name: "mint_ok", kind: "mint", reply: { status: 200, body: JSON.stringify({ client_secret: { value: "cs_abc", expires_at: "2030-01-02T03:04:05Z" } }) } },
  { name: "mint_rejected_key", kind: "mint", reply: { status: 401, body: JSON.stringify({ message: "Unauthorized" }) } },
  { name: "mint_quota", kind: "mint", reply: { status: 402, body: JSON.stringify({ message: "Insufficient credits" }) } },
  { name: "mint_rate_limited", kind: "mint", reply: { status: 429, body: "too many requests" } },
  { name: "mint_server_error", kind: "mint", reply: { status: 500, body: "boom" } },
  { name: "mint_no_secret", kind: "mint", reply: { status: 200, body: JSON.stringify({ ok: true }) } },
  { name: "mint_empty_secret", kind: "mint", reply: { status: 200, body: JSON.stringify({ client_secret: { value: "", expires_at: "2030-01-02T03:04:05Z" } }) } },
  { name: "mint_not_json", kind: "mint", reply: { status: 200, body: "<html></html>", type: "text/html" } },
  { name: "mint_disabled", kind: "mint", reply: { status: 403, body: JSON.stringify({ message: "Realtime transcription is disabled for this organization." }) } },
  { name: "mint_access_denied_wording", kind: "mint", reply: { status: 400, body: JSON.stringify({ message: "Access denied" }) } },
  { name: "openai_ok", kind: "transcribe", provider: "openai", model: "whisper-1", mimeType: "audio/webm;codecs=opus" },
  { name: "openai_rejected_key", kind: "transcribe", provider: "openai", model: "whisper-1", reply: { status: 401, body: JSON.stringify({ error: { message: "Incorrect API key provided", type: "invalid_request_error", code: "invalid_api_key" } }) } },
  { name: "openai_server_error", kind: "transcribe", provider: "openai", model: "whisper-1", reply: { status: 500, body: JSON.stringify({ error: { message: "internal server error" } }) } },
  { name: "openai_no_body", kind: "transcribe", provider: "openai", model: "whisper-1", reply: { status: 503, body: "" } },
  { name: "openai_rate_limited", kind: "transcribe", provider: "openai", model: "whisper-1", reply: { status: 429, body: JSON.stringify({ error: { message: "Rate limit reached", type: "rate_limit_error" } }) } },
  { name: "openai_quota", kind: "transcribe", provider: "openai", model: "whisper-1", reply: { status: 429, body: JSON.stringify({ error: { message: "You exceeded your current quota", type: "insufficient_quota" } }) } },
  { name: "openai_timeout", kind: "transcribe", provider: "openai", model: "whisper-1", reply: { status: 408, body: "request timeout" } },
  { name: "openai_bad_request", kind: "transcribe", provider: "openai", model: "whisper-1", reply: { status: 400, body: JSON.stringify({ error: { message: "Invalid file", type: "invalid_request_error" } }) } },
  { name: "openai_unreadable_json", kind: "transcribe", provider: "openai", model: "whisper-1", reply: { status: 200, body: "not json" } },
  { name: "openai_plain_text", kind: "transcribe", provider: "openai", model: "whisper-1", reply: { status: 200, body: "hello there", type: "text/plain" } },
  { name: "openai_empty_object", kind: "transcribe", provider: "openai", model: "whisper-1", reply: { status: 200, body: "{}" } },
  { name: "openai_null_body", kind: "transcribe", provider: "openai", model: "whisper-1", reply: { status: 200, body: "null" } },
  { name: "openai_object_text", kind: "transcribe", provider: "openai", model: "whisper-1", reply: { status: 200, body: JSON.stringify({ text: { nested: true } }) } },
  { name: "openai_retry_then_ok", kind: "transcribe", provider: "openai", model: "whisper-1", replies: [{ status: 500, body: "boom" }, { status: 200, body: JSON.stringify({ text: "second" }) }] },
  { name: "openai_not_found", kind: "transcribe", provider: "openai", model: "whisper-1", reply: { status: 404, body: JSON.stringify({ error: { message: "model not found", type: "invalid_request_error", code: "model_not_found" } }) } },
  { name: "openai_forbidden", kind: "transcribe", provider: "openai", model: "whisper-1", reply: { status: 403, body: JSON.stringify({ error: { message: "no access" } }) } },
  { name: "openai_conflict", kind: "transcribe", provider: "openai", model: "whisper-1", reply: { status: 409, body: "conflict" } },
  { name: "groq_ok", kind: "transcribe", provider: "groq", model: "whisper-large-v3" },
  { name: "deepgram_ok", kind: "transcribe", provider: "deepgram", model: "nova-3" },
  { name: "deepgram_rejected_key", kind: "transcribe", provider: "deepgram", model: "nova-3", reply: { status: 401, body: JSON.stringify({ err_code: "INVALID_AUTHORIZATION", message: "Invalid authorization" }) } },
  { name: "mistral_ok", kind: "transcribe", provider: "mistral", model: "voxtral-mini-latest", reply: { status: 200, body: JSON.stringify({ model: "voxtral-mini-latest", usage: {}, text: "  hello  " }) } },
  { name: "mistral_rejected_key", kind: "transcribe", provider: "mistral", model: "voxtral-mini-latest", reply: { status: 401, body: JSON.stringify({ message: "Unauthorized", type: "unauthorized" }) } },
];

function hash(value) {
  return createHash("sha1").update(value).digest("hex");
}

function partsOf(type, body) {
  const match = /boundary=(?:"([^"]+)"|([^;]+))/i.exec(type);
  const boundary = match?.[1] ?? match?.[2];
  if (!boundary) return [{ raw: true, length: body.length, sha1: hash(body) }];
  return body.toString("latin1").split(`--${boundary}`).slice(1, -1).map((part) => {
    const [head, ...rest] = part.split("\r\n\r\n");
    const value = Buffer.from(rest.join("\r\n\r\n").replace(/\r\n$/, ""), "latin1");
    const name = /name="([^"]*)"/.exec(head)?.[1];
    const filename = /filename="([^"]*)"/.exec(head)?.[1];
    const partType = /content-type: ([^\r\n]+)/i.exec(head)?.[1];
    return filename === undefined
      ? { name, value: value.toString("utf8") }
      : { name, filename, type: partType ?? null, length: value.length, sha1: hash(value) };
  });
}

const seen = [];
let replies = [];
let reply = { status: 200, body: JSON.stringify({ text: "  hello  " }) };
const server = createServer(async (request, response) => {
  const chunks = [];
  for await (const chunk of request) chunks.push(chunk);
  const body = Buffer.concat(chunks);
  const url = new URL(request.url, "http://x");
  const type = request.headers["content-type"] ?? "";
  seen.push({
    method: request.method,
    host: request.headers["x-original-host"] ?? null,
    path: url.pathname,
    query: url.search,
    authorization: request.headers.authorization ?? null,
    userAgent: request.headers["user-agent"] ?? null,
    contentType: type.split(";")[0],
    json: type.startsWith("application/json") ? body.toString("utf8") : null,
    parts: type.startsWith("multipart/") || type === "" ? partsOf(type, body) : undefined,
  });
  const current = replies.length > 1 ? replies.shift() : replies[0];
  response.writeHead(current.status, { "content-type": current.type ?? "application/json" });
  response.end(current.body ?? "");
});

await new Promise((resolve) => server.listen(port, "127.0.0.1", resolve));
const realFetch = globalThis.fetch;
globalThis.fetch = (input, init) => {
  const url = new URL(typeof input === "string" || input instanceof URL ? input : input.url);
  const host = url.host;
  url.protocol = "http:";
  url.hostname = "127.0.0.1";
  url.port = String(port);
  const headers = new Headers(init?.headers ?? (input instanceof Request ? input.headers : undefined));
  headers.set("x-original-host", host);
  return realFetch(url, { ...init, headers });
};

const { createSTTTranscriber } = await import("@mastra/code-sdk/voice/transcribe");
const { STT_MODELS } = await import("@mastra/code-sdk/voice/stt-registry");
const { transcriptionFailureReason, audioFiletype } = await import("@mastra/factory/voice/transcription");
const { mintRealtimeSession, keyCannotTranscribe } = await import("@mastra/factory/voice/realtime");

const rows = [];
const errorFields = (error) => {
  const fields = {};
  for (const key of Object.getOwnPropertyNames(error)) {
    if (key === "stack" || key === "headers" || key === "rawResponse") continue;
    let value;
    try { value = error[key]; } catch { value = "<throws>"; }
    if (key === "cause" && value && typeof value === "object") { fields[key] = { name: value.name }; continue; }
    fields[key] = value instanceof Uint8Array ? `<bytes ${value.length}>` : value;
  }
  return fields;
};
for (const scenario of scenarios) {
  seen.length = 0;
  replies = scenario.replies ?? [scenario.reply ?? { status: 200, body: JSON.stringify({ text: "  hello  " }) }];
  let outcome;
  try {
    if (scenario.kind === "mint") {
      outcome = { ok: await mintRealtimeSession("synthetic-key", "voxtral-mini-transcribe-realtime-3") };
    } else {
      const entry = STT_MODELS.find((m) => m.provider === scenario.provider && m.model === scenario.model);
      outcome = { ok: { text: await (await createSTTTranscriber(entry, "synthetic-key")).transcribe(audio, audioFiletype(scenario.mimeType ?? "audio/webm")) } };
    }
  } catch (error) {
    outcome = { error: { name: error.name, fields: errorFields(error) }, reason: transcriptionFailureReason(error), keyCannotTranscribe: keyCannotTranscribe(error) };
  }
  rows.push({ name: scenario.name, requests: seen.splice(0), outcome });
}
server.close();
process.stdout.write(JSON.stringify(rows));
