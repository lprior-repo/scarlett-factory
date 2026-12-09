import { execFileSync } from "node:child_process";

const base = "http://127.0.0.1:4127";
const sessions = "/api/agent-controller/code/sessions";
const requests = [];
const stateRows = {};

function rowSnapshot(threadId) {
  const sql = `SELECT COALESCE(json_agg(json_build_object('threadId',"threadId",'type',type,'value',value,'createdAt',"createdAt",'updatedAt',"updatedAt",'createdAtZ',"createdAtZ",'updatedAtZ',"updatedAtZ") ORDER BY type),'[]'::json)::text FROM mastra_thread_state WHERE "threadId"='${threadId}'`;
  return JSON.parse(execFileSync("psql", ["-XqAt", "-v", "ON_ERROR_STOP=1", process.env.DATABASE_URL, "-c", sql], { encoding: "utf8" }).trim());
}

async function request(name, method, path, body, headers = {}) {
  const requestHeaders = { origin: base, ...headers };
  const init = { method, headers: requestHeaders, signal: AbortSignal.timeout(10000) };
  if (body !== undefined) {
    init.body = body;
    requestHeaders["content-type"] = "application/json";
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


await request("session-create", "POST", sessions, JSON.stringify({ resourceId: "local", sessionId: "state-write-live", threadId: "state-write-thread" }));
const beforeSet = rowSnapshot("state-write-thread");
const setBody = JSON.stringify({ state: { thinkingLevel: "high", observerModelId: "synthetic/observer-before" } });
const setResponse = await request("state-set", "PUT", `${sessions}/state-write-live/state`, setBody);
const afterSet = rowSnapshot("state-write-thread");
const overwriteBody = JSON.stringify({ state: { thinkingLevel: "low" } });
const overwriteResponse = await request("state-overwrite", "PUT", `${sessions}/state-write-live/state`, overwriteBody);
const afterOverwrite = rowSnapshot("state-write-thread");
const invalid = [
  ["state-missing", JSON.stringify({})],
  ["state-null", JSON.stringify({ state: null })],
  ["state-boolean", JSON.stringify({ state: false })],
  ["state-number", JSON.stringify({ state: 1 })],
  ["state-string", JSON.stringify({ state: "x" })],
  ["state-array", JSON.stringify({ state: [] })],
  ["root-null", "null"],
  ["root-array", "[]"],
];
for (const [name, body] of invalid) await request(name, "PUT", `${sessions}/state-write-live/state`, body);
await request("state-empty-body", "PUT", `${sessions}/state-write-live/state`);
const insert = `INSERT INTO mastra_threads (id,"resourceId",title,metadata,"createdAt","updatedAt") VALUES ('state-write-unreachable','unreachable-synthetic','Unreachable synthetic','{}',now(),now()) ON CONFLICT (id) DO NOTHING`;
execFileSync("psql", ["-XqAt", "-v", "ON_ERROR_STOP=1", process.env.DATABASE_URL, "-c", insert], { encoding: "utf8" });
stateRows.unreachableBefore = rowSnapshot("state-write-unreachable");
await request("state-unreachable", "PUT", `${sessions}/state-write-unreachable/state`, JSON.stringify({ state: { thinkingLevel: "low" } }));
stateRows.unreachableAfter = rowSnapshot("state-write-unreachable");
await request("state-never-started", "PUT", `${sessions}/state-write-never-started/state`, JSON.stringify({ state: { thinkingLevel: "low" } }));
await request("state-unknown-controller", "PUT", "/api/agent-controller/unknown/sessions/state-write-live/state", JSON.stringify({ state: { thinkingLevel: "low" } }));
await request("state-session-scope", "PUT", `${sessions}/state-write-live/state?sessionScope=retired`, JSON.stringify({ state: { thinkingLevel: "low" } }));
await request("state-foreign-origin", "PUT", `${sessions}/state-write-live/state`, JSON.stringify({ state: { thinkingLevel: "low" } }), { origin: "https://foreign.example" });
stateRows.beforeSet = beforeSet;
stateRows.afterSet = afterSet;
stateRows.afterOverwrite = afterOverwrite;
process.stdout.write(JSON.stringify({ requests, stream: null, stateRows }));
