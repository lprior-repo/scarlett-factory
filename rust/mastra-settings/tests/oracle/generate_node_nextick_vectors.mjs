// Records `process.nextTick` ordering from Node 24.14.0 for `nextick_oracle.rs`. Each case is an ES module
// that leaves its observations in `globalThis.__result`; this script runs it under real Node and stores
// the JSON that Node prints. Usage (Node 24.14.0):
//   node generate_node_nextick_vectors.mjs > ../fixtures/node_nextick/vectors.jsonl
// Every case schedules its work inside a timer callback, so the order depends only on Node's queues and
// not on the main module's startup race.
import { execFileSync } from "child_process";
import fs from "fs";
import os from "os";
import path from "path";

const cases = [
  {
    name: "timer_callback_tick_runs_before_promise",
    source: `const order = [];
await new Promise((resolve) => setTimeout(() => {
  Promise.resolve().then(() => order.push("promise"));
  process.nextTick(() => order.push("tick"));
  resolve();
}, 1));
order.push("continuation");
globalThis.__result = order;`,
  },
  {
    name: "nested_nextTick_drains_before_promises",
    source: `const order = [];
await new Promise((resolve) => setTimeout(() => {
  process.nextTick(() => {
    order.push("t1");
    process.nextTick(() => order.push("t2"));
    Promise.resolve().then(() => order.push("p-from-t1"));
  });
  Promise.resolve().then(() => order.push("p1"));
  process.nextTick(() => order.push("t3"));
  resolve();
}, 1));
await new Promise((resolve) => setTimeout(resolve, 5));
globalThis.__result = order;`,
  },
  {
    name: "nextTick_queued_in_promise_job_runs_after_the_job_queue",
    source: `const order = [];
await new Promise((resolve) => setTimeout(() => {
  Promise.resolve().then(() => {
    order.push("p1");
    process.nextTick(() => order.push("t-from-p"));
    Promise.resolve().then(() => order.push("p2"));
  });
  resolve();
}, 1));
await new Promise((resolve) => setTimeout(resolve, 5));
globalThis.__result = order;`,
  },
  {
    name: "nextTick_arguments_and_this",
    source: `const seen = [];
await new Promise((resolve) => setTimeout(() => {
  process.nextTick(function (a, b) {
    seen.push([typeof this, a, b, arguments.length]);
  }, "x", 2);
  resolve();
}, 1));
globalThis.__result = seen;`,
  },
  {
    name: "nextTick_non_function_throws_invalid_arg_type",
    source: `let out;
try { process.nextTick("not a function"); out = "no throw"; }
catch (err) { out = [err.name, err.code]; }
globalThis.__result = out;`,
  },
];

const dir = fs.mkdtempSync(path.join(os.tmpdir(), "node-nextick-oracle-"));
for (const { name, source } of cases) {
  const file = path.join(dir, `${name}.mjs`);
  fs.writeFileSync(file, `${source}\nconsole.log(JSON.stringify(globalThis.__result));\n`);
  const expected = execFileSync(process.execPath, [file], { encoding: "utf8" }).trimEnd();
  process.stdout.write(JSON.stringify({ name, source, expected }) + "\n");
}
fs.rmSync(dir, { recursive: true, force: true });
