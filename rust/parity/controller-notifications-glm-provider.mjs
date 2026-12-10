import http from "node:http";
import { appendFileSync } from "node:fs";

const port = Number(process.env.GLM_SLOW_PROVIDER_PORT ?? 4132);
const delay = Number(process.env.GLM_SLOW_PROVIDER_DELAY_MS ?? 2500);

function chunk(delta, finish = null, usage) {
  return `data: ${JSON.stringify({
    id: "chatcmpl_glm-slow",
    object: "chat.completion.chunk",
    created: 1700000000,
    model: "glm-slow",
    choices: [{ index: 0, delta, finish_reason: finish }],
    ...(usage ? { usage } : {}),
  })}\n\n`;
}

const server = http.createServer((request, response) => {
  if (request.url === "/health") {
    response.writeHead(200, { "content-type": "text/plain" });
    response.end("ok");
    return;
  }
  let body = "";
  request.on("data", (data) => { body += data; });
  request.on("end", () => {
    let parsed;
    try { parsed = JSON.parse(body); } catch { parsed = {}; }
    appendFileSync(process.env.GLM_SLOW_PROVIDER_LOG, `${JSON.stringify({
      url: request.url,
      stream: parsed.stream ?? false,
      messages: (parsed.messages ?? []).map((message) => ({ role: message.role, content: message.content })),
    })}\n`);
    if (parsed.stream === false) {
      response.writeHead(200, { "content-type": "application/json" });
      response.end(JSON.stringify({
        id: "chatcmpl_glm-slow",
        object: "chat.completion",
        created: 1700000000,
        model: "glm-slow",
        choices: [{ index: 0, message: { role: "assistant", content: "synthetic reply" }, finish_reason: "stop" }],
        usage: { prompt_tokens: 4, completion_tokens: 2, total_tokens: 6 },
      }));
      return;
    }
    response.writeHead(200, { "content-type": "text/event-stream", "cache-control": "no-cache", connection: "keep-alive" });
    response.write(chunk({ role: "assistant", content: "" }));
    const timer = setTimeout(() => {
      response.write(chunk({ content: "synthetic " }));
      setTimeout(() => {
        response.write(chunk({ content: "reply" }));
        response.write(chunk({}, "stop", { prompt_tokens: 4, completion_tokens: 2, total_tokens: 6 }));
        response.write("data: [DONE]\n\n");
        response.end();
      }, delay);
    }, delay);
    request.on("close", () => clearTimeout(timer));
  });
});

server.listen(port, "127.0.0.1", () => {
  process.stdout.write(`slow provider listening on ${port}\n`);
});
