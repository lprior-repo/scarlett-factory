// Disposable STT/realtime upstream for the voice transcribe outbound oracle.
// Usage: node factory-voice-fake-stt-server.mjs PORT RECORD_FILE
// Every request is appended to RECORD_FILE as one JSON line. Only the headers that
// both the shipped SDKs and the native client are required to send are recorded
// (authorization, content-type); the multipart boundary is replaced by BOUNDARY so
// the random SDK boundary and the native fixed boundary compare equal.
import { createServer } from "node:http";
import { appendFileSync } from "node:fs";

const [port, recordFile] = process.argv.slice(2);
const RECORDED_HEADERS = ["authorization", "content-type"];

function normalizeBody(contentType, body) {
  const match = /boundary=([^;]+)/.exec(contentType ?? "");
  if (!match) return body.toString("latin1");
  return body.toString("latin1").split(match[1]).join("BOUNDARY");
}

function normalizeContentType(contentType) {
  return contentType?.replace(/boundary=[^;]+/, "boundary=BOUNDARY") ?? null;
}

function respond(path) {
  if (path.endsWith("/client/sessions")) {
    return { client_secret: { value: "fake-realtime-token", expires_at: "2026-12-31T00:00:00Z" } };
  }
  if (path.endsWith("/listen")) {
    return { metadata: {}, results: { channels: [{ alternatives: [{ transcript: "fake transcript" }] }] } };
  }
  if (path.startsWith("/api.mistral.ai/") && path.endsWith("/audio/transcriptions")) {
    return {
      model: "voxtral-mini-latest",
      text: "fake transcript",
      language: null,
      usage: { prompt_tokens: 0, completion_tokens: 0, total_tokens: 0 },
    };
  }
  if (path.endsWith("/audio/transcriptions")) {
    return { text: "fake transcript" };
  }
  return null;
}

createServer((request, response) => {
  if (request.method === "GET" && request.url === "/") {
    // Readiness probe from the oracle script; not provider traffic, so it is not recorded.
    response.writeHead(200);
    response.end("ready");
    return;
  }
  const chunks = [];
  request.on("data", (chunk) => chunks.push(chunk));
  request.on("end", () => {
    const body = Buffer.concat(chunks);
    const contentType = request.headers["content-type"];
    const headers = {};
    for (const name of RECORDED_HEADERS) {
      const value = name === "content-type" ? normalizeContentType(contentType) : request.headers[name];
      if (value !== undefined) headers[name] = value;
    }
    const url = new URL(request.url, "http://fake.invalid");
    appendFileSync(
      recordFile,
      `${JSON.stringify({
        method: request.method,
        path: url.pathname,
        query: url.search,
        headers,
        body: normalizeBody(contentType, body),
      })}\n`,
    );
    const payload = respond(url.pathname);
    response.writeHead(payload ? 200 : 404, { "content-type": "application/json" });
    response.end(JSON.stringify(payload ?? { error: "not found" }));
  });
}).listen(Number(port), "127.0.0.1");
