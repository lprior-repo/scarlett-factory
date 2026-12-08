// Records `node:timers` behavior from Node 24.14.0 for `node_timers_oracle.rs`. Each case is an ES module
// that leaves its observations in `globalThis.__result`; this script runs it under real Node and stores
// the JSON that Node prints. Usage (Node 24.14.0):
//   node generate_node_timers_vectors.mjs > ../fixtures/node_timers/vectors.jsonl
// Cases avoid `process.nextTick` and the `setTimeout(0)`-versus-`setImmediate` race from the main module,
// whose order Node leaves to the clock.
import { execFileSync } from "child_process";
import fs from "fs";
import os from "os";
import path from "path";

const SLEEP = `const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));`;

const cases = [
  {
    name: "global_timer_descriptors_are_data_properties",
    source: `const names = ["clearImmediate", "clearInterval", "clearTimeout", "setImmediate", "setInterval", "setTimeout"];
globalThis.__result = Object.fromEntries(names.map((key) => {
  const d = Object.getOwnPropertyDescriptor(globalThis, key);
  return [key, [typeof d.value, d.writable, d.enumerable, d.configurable, "get" in d]];
}));`,
  },
  {
    name: "named_exports_identity",
    source: `import * as ns from "node:timers";
import * as promisesNs from "node:timers/promises";
import { setTimeout as st, promises } from "node:timers";
globalThis.__result = {
  nsKeys: Object.keys(ns).sort(),
  promisesKeys: Object.keys(promisesNs).sort(),
  sameGlobal: globalThis.setTimeout === st,
  promisesSame: promises === ns.promises,
  types: [typeof ns.setImmediate, typeof ns.clearInterval, typeof promisesNs.setInterval],
};`,
  },
  {
    name: "globals_are_the_module_functions",
    source: `import * as timers from "node:timers";
globalThis.__result = {
  setTimeout: globalThis.setTimeout === timers.setTimeout,
  clearTimeout: globalThis.clearTimeout === timers.clearTimeout,
  setInterval: globalThis.setInterval === timers.setInterval,
  clearInterval: globalThis.clearInterval === timers.clearInterval,
  setImmediate: globalThis.setImmediate === timers.setImmediate,
  clearImmediate: globalThis.clearImmediate === timers.clearImmediate,
};`,
  },
  {
    name: "timeout_object_methods",
    source: `const t = setTimeout(() => {}, 1000);
const hadRef = t.hasRef();
const unrefReturn = t.unref() === t;
const unrefHasRef = t.hasRef();
const refReturn = t.ref() === t;
const refHasRef = t.hasRef();
const refreshReturn = t.refresh() === t;
globalThis.__result = {
  hadRef, unrefReturn, unrefHasRef, refReturn, refHasRef, refreshReturn,
  primitiveType: typeof +t,
  primitiveIsPositive: +t > 0,
  className: Object.prototype.toString.call(t),
};
clearTimeout(t);`,
  },
  {
    name: "ordering_by_due_time_then_insertion",
    source: `const order = [];
setTimeout(() => order.push("a20"), 20);
setTimeout(() => order.push("b10"), 10);
setTimeout(() => order.push("c10"), 10);
setTimeout(() => order.push("d0"), 0);
${SLEEP}
await sleep(40);
globalThis.__result = { order };`,
  },
  {
    name: "promise_microtask_runs_before_timer",
    source: `const order = [];
setTimeout(() => order.push("timer"), 1);
Promise.resolve().then(() => order.push("micro"));
order.push("sync");
${SLEEP}
await sleep(15);
globalThis.__result = { order };`,
  },
  {
    name: "immediate_scheduled_in_timer_runs_before_next_timer",
    source: `const order = [];
${SLEEP}
await new Promise((resolve) => setTimeout(() => {
  setImmediate(() => order.push("immediate"));
  setTimeout(() => order.push("next-timer"), 0);
  resolve();
}, 1));
await sleep(15);
globalThis.__result = { order };`,
  },
  {
    name: "interval_repeats_and_clears_itself",
    source: `${SLEEP}
let n = 0;
const h = setInterval(() => { n++; if (n === 3) clearInterval(h); }, 1);
await sleep(30);
globalThis.__result = { n, hasRef: typeof h.hasRef };`,
  },
  {
    name: "clear_timeout_inside_earlier_callback",
    source: `${SLEEP}
const seen = [];
const later = setTimeout(() => seen.push("later"), 5);
setTimeout(() => { clearTimeout(later); seen.push("earlier"); }, 1);
await sleep(20);
globalThis.__result = { seen };`,
  },
  {
    name: "clear_timeout_by_numeric_id",
    source: `${SLEEP}
const seen = [];
const t = setTimeout(() => seen.push("fired"), 5);
clearTimeout(+t);
await sleep(15);
globalThis.__result = { seen };`,
  },
  {
    name: "unref_timer_fires_while_ref_timer_keeps_loop_alive",
    source: `${SLEEP}
const seen = [];
setTimeout(() => seen.push("unref"), 2).unref();
await sleep(15).then(() => seen.push("ref"));
globalThis.__result = { seen };`,
  },
  {
    name: "unref_timer_skipped_after_entry_settles",
    source: `${SLEEP}
const seen = [];
setTimeout(() => seen.push("late"), 60).unref();
await sleep(1);
globalThis.__result = { seen };`,
  },
  {
    name: "arguments_are_forwarded",
    source: `${SLEEP}
const seen = [];
setTimeout((a, b) => seen.push([a, b]), 1, "x", 2);
setInterval(function (a) { seen.push(a); clearInterval(this); }, 1, "iv");
await sleep(15);
globalThis.__result = { seen };`,
  },
  {
    name: "async_local_storage_crosses_timers",
    source: `import { AsyncLocalStorage } from "node:async_hooks";
${SLEEP}
const als = new AsyncLocalStorage();
const seen = [];
als.run({ id: 1 }, () => {
  setTimeout(() => seen.push(["timeout", als.getStore()?.id ?? null]), 1);
  setImmediate(() => seen.push(["immediate", als.getStore()?.id ?? null]));
  let n = 0;
  const h = setInterval(() => {
    seen.push(["interval", als.getStore()?.id ?? null]);
    if (++n === 1) clearInterval(h);
  }, 1);
});
seen.push(["outside", als.getStore() ?? null]);
await sleep(20);
globalThis.__result = { seen: seen.map((e) => JSON.stringify(e)).sort() };`,
  },
  {
    name: "timers_promises_resolve_with_value",
    source: `import { setTimeout as delay, setImmediate as soon } from "node:timers/promises";
const a = await delay(2, "value");
const b = await soon("immediate");
globalThis.__result = { a, b };`,
  },
  {
    name: "timers_promises_interval_iterator",
    source: `import { setInterval as every } from "node:timers/promises";
const seen = [];
for await (const v of every(1, "tick")) {
  seen.push(v);
  if (seen.length === 3) break;
}
globalThis.__result = { seen };`,
  },
  {
    name: "timers_promises_scheduler_wait",
    source: `import { scheduler } from "node:timers/promises";
const start = Date.now();
await scheduler.wait(3);
globalThis.__result = { waited: Date.now() - start >= 2, types: [typeof scheduler.wait, typeof scheduler.yield] };`,
  },
  {
    name: "non_function_callback_throws_invalid_arg_type",
    source: `const out = {};
for (const fn of [setTimeout, setInterval, setImmediate]) {
  try { fn("not a function"); out[fn.name] = "no throw"; }
  catch (err) { out[fn.name] = [err.name, err.code]; }
}
globalThis.__result = out;`,
  },
];

const dir = fs.mkdtempSync(path.join(os.tmpdir(), "node-timers-oracle-"));
for (const { name, source } of cases) {
  const file = path.join(dir, `${name}.mjs`);
  fs.writeFileSync(file, `${source}\nconsole.log(JSON.stringify(globalThis.__result));\n`);
  const expected = execFileSync(process.execPath, [file], { encoding: "utf8" }).trimEnd();
  process.stdout.write(JSON.stringify({ name, source, expected }) + "\n");
}
fs.rmSync(dir, { recursive: true, force: true });
