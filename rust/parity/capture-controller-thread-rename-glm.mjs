import { execFileSync } from "node:child_process";

const base = "http://127.0.0.1:4127";
const sessions = "/api/agent-controller/code/sessions";
const live = "thread-rename-live";
const foreign = "thread-rename-foreign";
const unowned = "thread-rename-unowned";
const unreachable = "thread-rename-unreachable";
const requests = [];
const rows = {};

function rowSnapshot(threadId) {
  const sql = `SELECT COALESCE(json_agg(json_build_object('id',id,'resourceId',"resourceId",'title',title,'metadata',metadata) ORDER BY id),'[]'::json)::text FROM mastra_threads WHERE id='${threadId}'`;
  return JSON.parse(execFileSync("psql", ["-XqAt", "-v", "ON_ERROR_STOP=1", process.env.DATABASE_URL, "-c", sql], { encoding: "utf8" }).trim());
}

function insertThread(id, resourceId, title) {
  const sql = `INSERT INTO mastra_threads (id,"resourceId",title,metadata,"createdAt","updatedAt") VALUES ('${id}','${resourceId}','${title}','{}',now(),now()) ON CONFLICT (id) DO NOTHING`;
  execFileSync("psql", ["-XqAt", "-v", "ON_ERROR_STOP=1", process.env.DATABASE_URL, "-c", sql], { encoding: "utf8" });
}

async function request(name, method, path, body, headers = {}) {
  const requestHeaders = { origin: base, ...headers };
  const init = { method, headers: requestHeaders, signal: AbortSignal.timeout(10000) };
  if (body !== undefined) {
    init.body = body;
    if (!("content-type" in requestHeaders)) requestHeaders["content-type"] = "application/json";
  }
  const response = await fetch(base + path, init);
  const rawBody = await response.text();
  let parsedBody;
  try {
    parsedBody = JSON.parse(rawBody);
  } catch {
    parsedBody = rawBody;
  }
  process.stderr.write(`capture ${name}: ${response.status}\n`);
  const result = { name, status: response.status, contentType: response.headers.get("content-type"), body: parsedBody, rawBody };
  requests.push(result);
  return result;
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
          if (event?.type === "thread_title_updated" || event?.type === "thread_changed") {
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
        const timer = setTimeout(() => reject(new Error(`missing rename event ${count}`)), 10000);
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

insertThread(foreign, "local", "Foreign synthetic");
insertThread(unowned, "other-resource", "Unowned synthetic");
insertThread(unreachable, "unreachable-synthetic", "Unreachable synthetic");

await request("session-create", "POST", sessions, JSON.stringify({ resourceId: "local", sessionId: live, threadId: live }));

const events = streamReader(`${sessions}/${live}/stream?displayState=false`);
try {
  let seen = 0;
  rows.renameLiveBefore = rowSnapshot(live);
  await request("rename-own", "PUT", `${sessions}/${live}/threads/${live}`, JSON.stringify({ title: "Renamed live" }));
  await events.wait(++seen);
  await request("rename-empty", "PUT", `${sessions}/${live}/threads/${live}`, JSON.stringify({ title: "" }));
  await events.wait(++seen);
  await request("rename-whitespace", "PUT", `${sessions}/${live}/threads/${live}`, JSON.stringify({ title: "   " }));
  await events.wait(++seen);
  await request("rename-overlong", "PUT", `${sessions}/${live}/threads/${live}`, JSON.stringify({ title: "O".repeat(5000) }));
  await events.wait(++seen);
  rows.renameLiveAfter = rowSnapshot(live);

  rows.foreignBefore = rowSnapshot(foreign);
  await request("rename-foreign-1", "PUT", `${sessions}/${live}/threads/${foreign}`, JSON.stringify({ title: "Renamed foreign" }));
  await events.wait(++seen);
  await events.wait(++seen);
  rows.foreignAfterFirst = rowSnapshot(foreign);
  await request("rename-foreign-2", "PUT", `${sessions}/${live}/threads/${foreign}`, JSON.stringify({ title: "Renamed foreign 2" }));
  await events.wait(++seen);
  rows.foreignAfter = rowSnapshot(foreign);

  const invalid = [
    ["title-missing", JSON.stringify({})],
    ["title-null", JSON.stringify({ title: null })],
    ["title-number", JSON.stringify({ title: 17 })],
    ["title-boolean", JSON.stringify({ title: true })],
    ["title-array", JSON.stringify({ title: ["x"] })],
    ["title-object", JSON.stringify({ title: {} })],
    ["root-null", "null"],
    ["root-array", "[]"],
    ["root-string", JSON.stringify("x")],
    ["root-number", "17"],
    ["root-boolean", "true"],
    ["malformed-json", "{"],
  ];
  for (const [name, body] of invalid) await request(name, "PUT", `${sessions}/${live}/threads/${live}`, body);
  await request("empty-body", "PUT", `${sessions}/${live}/threads/${live}`, "");
  await request("plain-content-type", "PUT", `${sessions}/${live}/threads/${live}`, "{", { "content-type": "text/plain" });

  await request("unknown-controller", "PUT", `/api/agent-controller/unknown/sessions/${live}/threads/${live}`, JSON.stringify({ title: "x" }));
  await request("unknown-thread", "PUT", `${sessions}/${live}/threads/thread-rename-ghost`, JSON.stringify({ title: "x" }));
  await request("unowned-thread", "PUT", `${sessions}/${live}/threads/${unowned}`, JSON.stringify({ title: "x" }));
  rows.unownedAfter = rowSnapshot(unowned);

  await request("never-started", "PUT", `${sessions}/thread-rename-never/threads/thread-rename-never`, JSON.stringify({ title: "x" }));
  await request("unreachable-session", "PUT", `${sessions}/${unreachable}/threads/${unreachable}`, JSON.stringify({ title: "x" }));
  await request("unreachable-malformed", "PUT", `${sessions}/${unreachable}/threads/${unreachable}`, "{");
  await request("session-scope", "PUT", `${sessions}/${live}/threads/${live}?sessionScope=retired`, JSON.stringify({ title: "x" }));
  await request("foreign-origin", "PUT", `${sessions}/${live}/threads/${live}`, JSON.stringify({ title: "x" }), { origin: "https://foreign.example" });

  process.stdout.write(JSON.stringify({ requests, events: events.events, rows }));
} finally {
  await events.close();
}