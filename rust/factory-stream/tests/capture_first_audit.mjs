import { readFileSync } from "node:fs";
import { join } from "node:path";
import { pathToFileURL } from "node:url";

const [dist] = process.argv.slice(2);
if (!dist) throw new Error("usage: capture_first_audit.mjs <@mastra/factory dist>");
const load = name => import(pathToFileURL(join(dist, "session", name)).href);
const { observeSessionFirstMessage } = await load("first-message-capture.js");
const { observeSessionFirstExec } = await load("first-exec-capture.js");
const natural = readFileSync(new URL("fixtures/controller-events.jsonl", import.meta.url), "utf8")
  .trimEnd().split("\n").map(line => JSON.parse(line));
const message = role => ({ type: "message_start", message: { id: role, role } });
const start = (id, name = "view") => ({ type: "tool_start", toolCallId: id, toolName: name });
const end = (id, status = {}) => ({ type: "tool_end", toolCallId: id, isError: false, ...status });
const on = (type, id) => ({ type, toolCallId: id });
const ended = { type: "agent_end", reason: "suspended" };
const cases = [
  ["natural controller frames", ["controller-events"]],
  ["signal and system before conversation", [message("signal"), message("system"), message("user"), message("assistant")]],
  ["only signal", [message("signal"), { type: "agent_start" }, ended]],
  ["exec before first message", [start("a"), end("a"), message("assistant"), message("user"), start("b"), end("b")]],
  ["only tool start associates the name", [end("a"), on("tool_input_start", "a"), end("a"), start("a"), end("a")]],
  ["irrelevant, failed and denied exec", [start("a", "memory_search"), end("a"), start("b"), end("b", { isError: true }), start("c"), end("c", { denied: true }), end("b"), end("c"), start("d", "mastra_workspace_read_file"), end("d")]],
  ["suspended tool survives run end", [start("a"), on("tool_suspended", "a"), start("b"), ended, end("b"), end("a")]],
  ["cancelled suspension does not count", [start("a"), on("tool_suspended", "a"), ended, on("tool_suspension_cancelled", "a"), end("a")]],
  ["latest tool name wins", [start("a"), start("a", "memory_search"), end("a"), start("a"), end("a")]],
];

for (const [name, frames] of cases) {
  const listeners = new Set();
  const session = {
    identity: { getId: () => "audit-session" },
    subscribe(listener) {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
  };
  const stamps = [];
  let frame = 0;
  const stamp = kind => async ({ sessionId }) => {
    if (sessionId !== "audit-session") throw new Error("unexpected session id");
    stamps.push({ frame, kind });
  };
  const options = { sourceControl: { sessions: {
    markFirstMessage: stamp("message"),
    markFirstMeaningfulExec: stamp("exec"),
  } } };
  observeSessionFirstMessage(session, options);
  observeSessionFirstExec(session, options);
  for (const event of frames.flatMap(value => value === "controller-events" ? natural : [value])) {
    for (const listener of [...listeners]) listener(event);
    frame++;
  }
  process.stdout.write(JSON.stringify({ name, frames, stamps }) + "\n");
}
