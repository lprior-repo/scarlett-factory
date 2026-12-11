// Records `node:async_hooks` behavior from Node 24.14.0 for `node_async_hooks_oracle.rs`. Each case is an ES
// module that leaves its observations in `globalThis.__result`; this script runs it under real Node and stores
// the JSON that Node prints. Cases cover synchronous behavior only: context propagation across `await` needs
// promise hooks, which the native runtime does not provide. Usage (Node 24.14.0):
//   node generate_async_hooks_vectors.mjs > ../fixtures/node_async_hooks/vectors.jsonl
import { execFileSync } from "child_process";
import fs from "fs";
import os from "os";
import path from "path";

const cases = [
  {
    name: "named_exports_keys",
    source: `import * as ns from "node:async_hooks";
globalThis.__result = { keys: Object.keys(ns).sort() };`,
  },
  {
    name: "als_run_and_nesting",
    source: `import { AsyncLocalStorage } from "node:async_hooks";
const als = new AsyncLocalStorage();
const seen = [];
seen.push(als.getStore());
als.run({ id: 1 }, () => {
  seen.push(als.getStore().id);
  als.run({ id: 2 }, () => seen.push(als.getStore().id));
  seen.push(als.getStore().id);
});
seen.push(als.getStore());
globalThis.__result = { seen };`,
  },
  {
    name: "als_enter_with_and_exit",
    source: `import { AsyncLocalStorage } from "node:async_hooks";
const als = new AsyncLocalStorage();
als.enterWith({ v: "entered" });
const inside = als.getStore().v;
const exited = als.exit(() => als.getStore());
globalThis.__result = { inside, exited: exited === undefined ? "undefined" : exited };`,
  },
  {
    name: "als_run_returns_callback_value",
    source: `import { AsyncLocalStorage } from "node:async_hooks";
const als = new AsyncLocalStorage();
const value = als.run(7, (a, b) => [als.getStore(), a + b], 3, 4);
globalThis.__result = { value };`,
  },
  {
    name: "als_run_restores_on_throw",
    source: `import { AsyncLocalStorage } from "node:async_hooks";
const als = new AsyncLocalStorage();
let message = null;
try {
  als.run("scoped", () => { throw new Error("boom"); });
} catch (error) {
  message = error.message;
}
globalThis.__result = { message, after: als.getStore() === undefined ? "undefined" : als.getStore() };`,
  },
  {
    name: "async_resource_run_in_scope",
    source: `import { AsyncResource } from "node:async_hooks";
const resource = new AsyncResource("TEST");
const value = resource.runInAsyncScope((a, b) => a * b, null, 6, 7);
globalThis.__result = {
  value,
  typeId: typeof resource.asyncId(),
  typeTrigger: typeof resource.triggerAsyncId(),
  typeName: resource.constructor.name,
};`,
  },
  {
    name: "create_hook_returns_self",
    source: `import { createHook } from "node:async_hooks";
const hook = createHook({ init() {} });
const enabled = hook.enable() === hook;
const disabled = hook.disable() === hook;
globalThis.__result = { enabled, disabled, methods: [typeof hook.enable, typeof hook.disable] };`,
  },
  {
    name: "execution_async_resource_is_object",
    source: `import { executionAsyncResource } from "node:async_hooks";
globalThis.__result = { type: typeof executionAsyncResource() };`,
  },
  {
    name: "async_wrap_providers_frozen",
    source: `import { asyncWrapProviders } from "node:async_hooks";
globalThis.__result = {
  frozen: Object.isFrozen(asyncWrapProviders),
  count: Object.keys(asyncWrapProviders).length,
  first: Object.keys(asyncWrapProviders)[0],
  promise: typeof asyncWrapProviders.PROMISE,
};`,
  },
];

const dir = fs.mkdtempSync(path.join(os.tmpdir(), "node-async-hooks-oracle-"));
for (const { name, source } of cases) {
  const file = path.join(dir, `${name}.mjs`);
  fs.writeFileSync(file, `${source}\nconsole.log(JSON.stringify(globalThis.__result));\n`);
  const expected = execFileSync(process.execPath, [file], { encoding: "utf8" }).trimEnd();
  process.stdout.write(JSON.stringify({ name, source, expected }) + "\n");
}
fs.rmSync(dir, { recursive: true, force: true });
