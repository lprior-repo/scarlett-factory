import assert from "node:assert/strict";

const base = "http://127.0.0.1:4127";
const sessions = "/api/agent-controller/code/sessions";
const resourceId = "local";
const sessionId = "live-http-thread";
const threadId = sessionId;
const session = `${sessions}/${sessionId}`;
const origin = { origin: base };
const command = { message: "live controller oracle" };
const frameDeadline = AbortSignal.timeout(15_000);

async function json(path, body) {
  const response = await fetch(`${base}${path}`, {
    method: body === undefined ? "GET" : "POST",
    body: body === undefined ? undefined : JSON.stringify(body),
    headers: body === undefined ? origin : { ...origin, "content-type": "application/json" },
    signal: AbortSignal.timeout(10_000),
  });
  const text = await response.text();
  assert.equal(response.status, 200, `${path}: ${text}`);
  return JSON.parse(text);
}

async function connect(query) {
  const response = await fetch(`${base}${session}/stream${query}`, {
    headers: { ...origin, accept: "text/event-stream" },
    signal: frameDeadline,
  });
  assert.equal(response.status, 200, `${session}/stream status`);
  const headers = Object.fromEntries(
    ["content-type", "cache-control", "connection", "x-accel-buffering"].map((key) => [key, response.headers.get(key)]),
  );
  const reader = response.body.pipeThrough(new TextDecoderStream()).getReader();
  let pending = "";
  return {
    headers,
    async frame() {
      while (true) {
        const end = pending.indexOf("\n\n");
        if (end >= 0) {
          const frame = pending.slice(0, end);
          pending = pending.slice(end + 2);
          if (frame.startsWith(":")) return frame;
          assert.ok(frame.startsWith("data: "), frame);
          return JSON.parse(frame.slice(6));
        }
        const next = await reader.read();
        assert.equal(next.done, false, "SSE ended before the expected frame");
        pending += next.value;
      }
    },
    close: () => reader.cancel(),
  };
}

const registered = await json("/web/config/custom-providers", {
  name: "Live HTTP Oracle",
  url: "http://127.0.0.1:4131/v1",
  apiKey: "synthetic-fixture-key",
  models: ["echo"],
  check: false,
});
assert.equal(registered.ok, true);
const model = `${registered.provider.id}/echo`;
const created = await json(sessions, { resourceId, sessionId, threadId });
assert.deepEqual(created, { controllerId: "code", sessionId, resourceId, threadId });
const selected = await json(`${session}/model`, { modelId: model });
assert.deepEqual(selected, { ok: true });
const display = await connect("");
const events = await connect("?displayState=false");
try {
  const displayBootstrap = [await display.frame(), await display.frame()];
  assert.equal(displayBootstrap[0], ": connected");
  assert.equal(displayBootstrap[1].type, "display_state_changed");
  const eventBootstrap = await events.frame();
  assert.equal(eventBootstrap, ": connected");
  const sent = await json(`${session}/messages`, command);
  assert.deepEqual(sent, { ok: true });
  const frames = [];
  while (true) {
    const event = await events.frame();
    assert.notEqual(event.type, "error", JSON.stringify(event));
    frames.push(event);
    if (event.type === "agent_end") {
      assert.equal(event.reason, "complete");
      break;
    }
  }
  const inactiveAbort = await json(`${session}/abort`, {});
  assert.deepEqual(inactiveAbort, { ok: true });
  const transcript = await json(`${session}/threads/${threadId}/messages`);
  process.stdout.write(JSON.stringify({
    created, model, selected, displayHeaders: display.headers, displayBootstrap,
    eventHeaders: events.headers, eventBootstrap, command, sent, frames, inactiveAbort, transcript,
  }));
} finally {
  await Promise.all([display.close(), events.close()]);
}
