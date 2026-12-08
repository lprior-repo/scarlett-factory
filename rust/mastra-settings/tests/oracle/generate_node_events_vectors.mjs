// Records `node:events` behavior from Node 24.14.0 for `node_events_oracle.rs`. Each case is an ES module
// that leaves its observations in `globalThis.__result`; this script runs it under real Node and stores
// the JSON that Node prints. Usage (Node 24.14.0):
//   node generate_node_events_vectors.mjs > ../fixtures/node_events/vectors.jsonl
import { execFileSync } from "child_process";
import fs from "fs";
import os from "os";
import path from "path";

const cases = [
  {
    name: "named_exports_identity",
    source: `import * as ns from "node:events";
import EventEmitter, { EventEmitter as Named, once, on, errorMonitor } from "node:events";
globalThis.__result = {
  sameDefault: EventEmitter === Named,
  nsDefault: ns.default === EventEmitter,
  onceType: typeof once,
  onType: typeof on,
  errorMonitorType: typeof errorMonitor,
  keys: Object.keys(ns).sort(),
};`,
  },
  {
    name: "emit_passes_arguments_in_order",
    source: `import { EventEmitter } from "node:events";
const e = new EventEmitter();
const seen = [];
e.on("x", (a, b, c) => seen.push([a, b, c]));
const emitted = e.emit("x", 1, "two", { three: 3 });
globalThis.__result = { emitted, seen, noListeners: e.emit("nope") };`,
  },
  {
    name: "once_fires_once_and_unregisters",
    source: `import { EventEmitter } from "node:events";
const e = new EventEmitter();
let calls = 0;
e.once("tick", () => calls++);
const first = e.emit("tick");
const second = e.emit("tick");
globalThis.__result = { calls, first, second, count: e.listenerCount("tick") };`,
  },
  {
    name: "prepend_and_order",
    source: `import { EventEmitter } from "node:events";
const e = new EventEmitter();
const order = [];
e.on("x", () => order.push("a"));
e.prependListener("x", () => order.push("b"));
e.prependOnceListener("x", () => order.push("c"));
e.emit("x");
e.emit("x");
globalThis.__result = { order };`,
  },
  {
    name: "emit_snapshots_listeners",
    source: `import { EventEmitter } from "node:events";
const e = new EventEmitter();
const order = [];
const late = () => order.push("late");
e.on("x", () => { order.push("first"); e.removeListener("x", late); });
e.on("x", late);
e.emit("x");
e.emit("x");
globalThis.__result = { order };`,
  },
  {
    name: "remove_listener_and_listeners_copy",
    source: `import { EventEmitter } from "node:events";
const e = new EventEmitter();
const f = () => {};
e.on("x", f);
e.on("x", f);
const copy = e.listeners("x");
e.removeListener("x", f);
globalThis.__result = {
  copyLength: copy.length,
  remaining: e.listenerCount("x"),
  rawLength: e.rawListeners("x").length,
  names: e.eventNames(),
};`,
  },
  {
    name: "event_names_include_symbols",
    source: `import { EventEmitter } from "node:events";
const e = new EventEmitter();
const sym = Symbol("s");
e.on("b", () => {});
e.on(sym, () => {});
e.on("a", () => {});
globalThis.__result = {
  names: e.eventNames().map((n) => (typeof n === "symbol" ? n.toString() : n)),
};`,
  },
  {
    name: "error_event_with_error_instance_is_thrown",
    source: `import { EventEmitter } from "node:events";
const e = new EventEmitter();
let caught;
try { e.emit("error", new Error("boom")); } catch (err) { caught = { message: err.message, name: err.name }; }
globalThis.__result = { caught };`,
  },
  {
    name: "error_event_with_non_error_is_wrapped",
    source: `import { EventEmitter } from "node:events";
const e = new EventEmitter();
let caught;
try { e.emit("error", "plain"); } catch (err) { caught = { code: err.code, message: err.message, name: err.name }; }
globalThis.__result = { caught };`,
  },
  {
    name: "error_monitor_sees_error_before_throw",
    source: `import { EventEmitter, errorMonitor } from "node:events";
const e = new EventEmitter();
const seen = [];
e.on(errorMonitor, (err) => seen.push(err.message));
e.on("error", (err) => seen.push("handled:" + err.message));
e.emit("error", new Error("bad"));
globalThis.__result = { seen };`,
  },
  {
    name: "invalid_listener_rejected",
    source: `import { EventEmitter } from "node:events";
const e = new EventEmitter();
let caught;
try { e.on("x", 42); } catch (err) { caught = { code: err.code, name: err.name, message: err.message }; }
globalThis.__result = { caught };`,
  },
  {
    name: "set_max_listeners_rejects_negative",
    source: `import { EventEmitter } from "node:events";
const e = new EventEmitter();
let caught;
try { e.setMaxListeners(-1); } catch (err) { caught = { code: err.code, name: err.name }; }
globalThis.__result = { caught, max: e.getMaxListeners() };`,
  },
  {
    name: "static_helpers_and_defaults",
    source: `import { EventEmitter, listenerCount, getMaxListeners, getEventListeners, defaultMaxListeners, captureRejections, usingDomains } from "node:events";
const e = new EventEmitter();
const f = () => {};
e.on("x", f);
globalThis.__result = {
  listenerCount: listenerCount(e, "x"),
  getMaxListeners: getMaxListeners(e),
  listeners: getEventListeners(e, "x").length,
  defaultMaxListeners,
  captureRejections,
  usingDomains,
};`,
  },
  {
    name: "subclass_and_instance_shape",
    source: `import { EventEmitter } from "node:events";
class Bus extends EventEmitter {}
const b = new Bus();
globalThis.__result = {
  isEmitter: b instanceof EventEmitter,
  ctor: b.constructor.name,
  ownKeys: Object.keys(b).sort(),
  maxListeners: b.getMaxListeners(),
};`,
  },
  {
    name: "once_promise_resolves_with_arguments",
    source: `import { EventEmitter, once } from "node:events";
const e = new EventEmitter();
const pending = once(e, "ready");
e.emit("ready", 1, "two");
const values = await pending;
globalThis.__result = { values };`,
  },
  {
    name: "once_promise_rejects_on_error",
    source: `import { EventEmitter, once } from "node:events";
const e = new EventEmitter();
const pending = once(e, "ready");
e.emit("error", new Error("nope"));
let caught;
try { await pending; } catch (err) { caught = err.message; }
globalThis.__result = { caught };`,
  },
  {
    name: "error_monitor_symbol_description",
    source: `import { errorMonitor, captureRejectionSymbol } from "node:events";
globalThis.__result = {
  errorMonitor: errorMonitor.toString(),
  captureRejectionSymbol: captureRejectionSymbol.toString(),
};`,
  },
];

const dir = fs.mkdtempSync(path.join(os.tmpdir(), "node-events-oracle-"));
for (const { name, source } of cases) {
  const file = path.join(dir, `${name}.mjs`);
  fs.writeFileSync(file, `${source}\nconsole.log(JSON.stringify(globalThis.__result));\n`);
  const expected = execFileSync(process.execPath, [file], { encoding: "utf8" }).trimEnd();
  process.stdout.write(JSON.stringify({ name, source, expected }) + "\n");
}
fs.rmSync(dir, { recursive: true, force: true });
