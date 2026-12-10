import { createServer } from "node:http";
import { appendFileSync } from "node:fs";
import { createHash } from "node:crypto";

const port = Number(process.env.FAKE_SPEECH_PORT ?? 4133);
const log = process.env.FAKE_SPEECH_LOG;

function replyFor(path, model) {
  if (path === "/health") return { status: 200, body: "ok", type: "text/plain" };
  if (path === "/v1/audio/transcriptions") {
    if (model === "gpt-4o-transcribe") {
      return { status: 401, body: JSON.stringify({ error: { message: "Incorrect API key provided", type: "invalid_request_error", code: "invalid_api_key" } }), type: "application/json" };
    }
    if (model === "gpt-4o-mini-transcribe") {
      return { status: 500, body: JSON.stringify({ error: { message: "internal server error" } }), type: "application/json" };
    }
    return { status: 200, body: JSON.stringify({ text: "  fixture transcript  " }), type: "application/json" };
  }
  return { status: 404, body: JSON.stringify({ error: "unsupported fake speech path" }), type: "application/json" };
}

function partsOf(type, body) {
  const match = /boundary=(?:"([^"]+)"|([^;]+))/i.exec(type);
  const boundary = match?.[1] ?? match?.[2];
  if (!boundary) return [];
  return body.toString("latin1").split(`--${boundary}`).slice(1, -1).map((part) => {
    const [head, ...rest] = part.split("\r\n\r\n");
    const value = rest.join("\r\n\r\n").replace(/\r\n$/, "");
    const name = /name="([^"]*)"/.exec(head)?.[1];
    const filename = /filename="([^"]*)"/.exec(head)?.[1];
    return filename === undefined
      ? { name, value }
      : { name, filename, length: value.length, sha1: createHash("sha1").update(value, "latin1").digest("hex") };
  });
}

const server = createServer(async (request, response) => {
  const chunks = [];
  for await (const chunk of request) chunks.push(chunk);
  const body = Buffer.concat(chunks);
  const type = request.headers["content-type"] ?? "";
  const parts = partsOf(type, body);
  if (request.url !== "/health" && log) {
    appendFileSync(log, JSON.stringify({
      method: request.method,
      path: request.url,
      authorization: request.headers.authorization ?? null,
      userAgent: request.headers["user-agent"] ?? null,
      type,
      parts,
    }) + "\n");
  }
  const reply = replyFor(request.url ?? "", parts.find((part) => part.name === "model")?.value);
  response.writeHead(reply.status, { "content-type": reply.type });
  response.end(reply.body);
});

server.listen(port, "127.0.0.1", () => {
  console.log(`fake speech provider listening on ${port}`);
});
