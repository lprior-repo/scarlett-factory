const base = "http://127.0.0.1:4127";
const sessionId = "mode-oracle-session";
const threadId = "mode-oracle-thread";
const resourceId = "local";
const root = `/api/agent-controller/code/sessions/${sessionId}`;
const modePath = `${root}/mode`;

async function record(name, method, path, body, extraHeaders = {}) {
  const headers = { origin: base, ...extraHeaders };
  if (body !== undefined) headers["content-type"] = "application/json";
  const response = await fetch(`${base}${path}`, {
    method,
    headers,
    ...(body === undefined ? {} : { body: JSON.stringify(body) }),
    signal: AbortSignal.timeout(15000),
  });
  const bodyText = await response.text();
  let parsedBody;
  try {
    parsedBody = JSON.parse(bodyText);
  } catch {
    parsedBody = null;
  }
  return { name, method, path, status: response.status, bodyText, body: parsedBody };
}

function streamReader(path) {
  const controller = new AbortController();
  const events = [];
  const waiters = [];
  const notify = () => waiters.splice(0).forEach((waiter) => {
    if (events.length >= waiter.count) {
      clearTimeout(waiter.timer);
      waiter.resolve();
    } else {
      waiters.push(waiter);
    }
  });
  const start = async () => {
    const response = await fetch(`${base}${path}`, {
      headers: { origin: base },
      signal: controller.signal,
    });
    if (response.status !== 200 || !response.body) {
      throw new Error(`stream returned ${response.status}`);
    }
    const reader = response.body.getReader();
    const decoder = new TextDecoder();
    let pending = "";
    while (!controller.signal.aborted) {
      const { done, value } = await reader.read();
      if (done) break;
      pending += decoder.decode(value, { stream: true });
      let boundary = pending.indexOf("\n\n");
      while (boundary >= 0) {
        const frame = pending.slice(0, boundary);
        pending = pending.slice(boundary + 2);
        const data = frame.split(/\r?\n/).filter((line) => line.startsWith("data:"))
          .map((line) => line.slice(5).trimStart()).join("\n");
        if (data !== "") {
          let event;
          try {
            event = JSON.parse(data);
          } catch {
            event = null;
          }
          if (event?.type === "mode_changed") {
            events.push(event);
            notify();
          }
        }
        boundary = pending.indexOf("\n\n");
      }
    }
    await reader.cancel();
  };
  const reading = start();
  return {
    events,
    wait(count) {
      if (events.length >= count) return Promise.resolve();
      return new Promise((resolve, reject) => {
        const timer = setTimeout(() => reject(new Error(`missing mode event ${count}`)), 10000);
        waiters.push({ count, resolve, timer });
      });
    },
    async close() {
      controller.abort();
      await reading.catch((error) => {
        if (!controller.signal.aborted) throw error;
      });
    },
  };
}

const requests = [];
const modes = await record("modes", "GET", "/api/agent-controller/code/modes");
requests.push(modes);
const modeIds = Array.isArray(modes.body?.modes) ? modes.body.modes.map((mode) => mode.id) : [];
if (modes.status !== 200 || modeIds.length === 0) {
  throw new Error(`no available controller modes: ${modes.bodyText}`);
}
requests.push(await record("create", "POST", "/api/agent-controller/code/sessions", {
  sessionId,
  resourceId,
  threadId,
}));
const readState = async (name) => {
  const result = await record(name, "GET", root);
  return { name, status: result.status, modeId: result.body?.modeId ?? null };
};
const before = await readState("state-before");
requests.push(await record("get-mode", "GET", modePath));
requests.push(await record("put-mode", "PUT", modePath, { modeId: modeIds[0] }));
const events = streamReader(`${root}/stream?displayState=false`);
const transitions = [];
try {
  await Promise.resolve();
  for (const modeId of modeIds) {
    const response = await record(`switch-${modeId}`, "POST", modePath, { modeId });
    requests.push(response);
    if (response.status === 200) await events.wait(transitions.length + 1);
    transitions.push({ modeId, status: response.status, modeIdAfter: (await readState(`state-after-${modeId}`)).modeId });
  }
  const invalidMode = await record("invalid-mode", "POST", modePath, { modeId: "invalid-mode-sentinel" });
  requests.push(invalidMode);
  const stateAfterInvalidMode = await readState("state-after-invalid-mode");
  requests.push(await record("invalid-body-missing", "POST", modePath, {}));
  requests.push(await record("invalid-body-type", "POST", modePath, { modeId: 17 }));
  requests.push(await record("never-started", "POST", "/api/agent-controller/code/sessions/mode-oracle-never-started/mode", { modeId: modeIds[0] }));
  requests.push(await record("unknown-controller", "POST", `/api/agent-controller/missing/sessions/${sessionId}/mode`, { modeId: modeIds[0] }));
  requests.push(await record("unknown-controller-invalid-body", "POST", `/api/agent-controller/missing/sessions/${sessionId}/mode`, {}));
  requests.push(await record("session-scope", "POST", `${modePath}?sessionScope=legacy`, { modeId: modeIds[0] }));
  requests.push(await record("foreign-origin", "POST", modePath, { modeId: modeIds[0] }, { origin: "https://foreign.example" }));
  process.stdout.write(JSON.stringify({ modes, modeIds, before, transitions, stateAfterInvalidMode, events: events.events, requests }));
} finally {
  await events.close();
}
