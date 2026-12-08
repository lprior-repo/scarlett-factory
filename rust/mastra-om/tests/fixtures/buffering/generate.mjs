// Records BufferingCoordinator and runOMCommit (the shipped @mastra/memory dist, src-CHDmfrJu.js) as they run.
//
// Usage: node generate.mjs <out replay.json>
// Env:   MASTRA_MEMORY_DIST  path to @mastra/memory dist (default: the lab install)
//
// The classes and functions are not all exported by the dist, so the script copies the dist into a
// scratch directory, appends one export line to the copy (the shipped code is otherwise
// byte-identical), and imports the copy. Every step runs against the real static maps and writes its
// result into replay.json. The Rust replay (tests/om_buffering_replay.rs) runs the same steps in the
// same order and compares each result. Static state is process-wide in both, so keys are unique per
// scenario.
//
// Tagged values: results are JSON-safe. undefined is {"$undef":true}; NaN, Infinity and -Infinity are
// {"$num":"NaN"|"Infinity"|"-Infinity"}. Inputs use the same tags (`dec`).
//
// Commit events: an op on runOMCommit records ["start", name] when it runs, then ["end", name] or
// ["throw", name]; the storage flag write records ["flag", recordId, flag]. A commit step returns the
// events it produced and the settle value of every op settled so far.

import { cpSync, mkdtempSync, readFileSync, symlinkSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import process from "node:process";
import { pathToFileURL } from "node:url";

const memoryDist =
  process.env.MASTRA_MEMORY_DIST ??
  "/tmp/scarlett-rust-anything.DigTexDv/node_modules/@mastra/memory/dist";
const outFile = process.argv[2];
if (!outFile) throw new Error("usage: node generate.mjs <out replay.json>");

const work = mkdtempSync(path.join(process.env.TMPDIR ?? os.tmpdir(), "omb-coord-"));
cpSync(memoryDist, path.join(work, "dist"), { recursive: true });
symlinkSync(path.resolve(memoryDist, "../../.."), path.join(work, "node_modules"));
writeFileSync(path.join(work, "package.json"), '{"type":"module"}');
const moduleFile = path.join(work, "dist", "src-CHDmfrJu.js");
function patchOnce(source, from, to) {
  if (source.split(from).length !== 2) throw new Error(`dist changed: expected one "${from}"`);
  return source.replace(from, to);
}
let source = readFileSync(moduleFile, "utf8");
source = patchOnce(source, "const stallTimer = setTimeout(() => {", "const stallTimer = globalThis.__omFakeSetTimeout(() => {");
source = patchOnce(source, "clearTimeout(stallTimer);", "globalThis.__omFakeClearTimeout(stallTimer);");
writeFileSync(
  moduleFile,
  source + "\nexport { BufferingCoordinator, getOMLockKey, registerOp, unregisterOp, runOMCommit };\n",
);
const {
  BufferingCoordinator: BC,
  getOMLockKey,
  registerOp,
  unregisterOp,
  runOMCommit,
} = await import(pathToFileURL(moduleFile).href);

const u = (v) => (v === null || v === undefined ? undefined : v);
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const ops = new Map(); // name -> { promise, resolve }
const names = new Map(); // op promise -> name
const owners = new Map(); // name -> reflection owner object
const releases = new Map(); // name -> release function
const gates = new Map(); // held commit op name -> resolve
const events = []; // commit op and flag events, in the order they ran
const settled = {}; // commit op name -> { ok } | { err }, set when the op settles
const signals = new Map(); // name -> AbortController
// The copy's stall timer runs on this clock. advanceTime moves it; timers fire in deadline order.
let fakeNow = 0;
let fakeSeq = 0;
const fakeTimers = new Map(); // id -> { at, fn }
globalThis.__omFakeSetTimeout = (fn, ms) => {
  const id = ++fakeSeq;
  fakeTimers.set(id, { at: fakeNow + ms, fn });
  return { id, unref() {} };
};
globalThis.__omFakeClearTimeout = (timer) => fakeTimers.delete(timer.id);
const flagStorage = {
  setBufferingObservationFlag: async (id, flag) => {
    events.push(["flag", id, flag]);
  },
};

// JSON-safe encoding of a result (see header).
const enc = (v) => {
  if (v === undefined) return { $undef: true };
  if (typeof v === "number" && !Number.isFinite(v)) {
    return { $num: Number.isNaN(v) ? "NaN" : v > 0 ? "Infinity" : "-Infinity" };
  }
  if (Array.isArray(v)) return v.map(enc);
  if (v !== null && typeof v === "object") {
    return Object.fromEntries(Object.entries(v).map(([k, x]) => [k, enc(x)]));
  }
  return v;
};
// Decoding of a tagged input (see header).
const dec = (v) => {
  if (v !== null && typeof v === "object" && !Array.isArray(v)) {
    if ("$undef" in v) return undefined;
    if ("$num" in v) return Number(v.$num);
  }
  return v;
};
function advanceFake(ms) {
  const target = fakeNow + ms;
  for (;;) {
    let due = null;
    for (const [id, t] of fakeTimers) {
      if (t.at <= target && (due === null || t.at < fakeTimers.get(due).at)) due = id;
    }
    if (due === null) break;
    const t = fakeTimers.get(due);
    fakeTimers.delete(due);
    fakeNow = t.at;
    t.fn();
  }
  fakeNow = target;
}
// A commit enqueued from inside an op: the same key is rejected (re-entrant), another key runs.
const nestCommit = (nest) =>
  runOMCommit(nest.key, async () => {
    events.push(["start", nest.name]);
    events.push(["end", nest.name]);
    return dec(nest.value);
  }).then(
    (value) => {
      settled[nest.name] = { ok: enc(value) };
    },
    (error) => {
      settled[nest.name] = { err: error.message };
    },
  );

function snapshot(key) {
  const owner = BC.observationBoundaryOwners.get(key);
  const refl = BC.reflectionBufferOwners.get(key);
  return {
    boundary: BC.lastBufferedBoundary.get(key) ?? null,
    boundaryOwner: owner ? (names.get(owner) ?? null) : null,
    atTime: BC.lastBufferedAtTime.get(key) ?? null,
    cycle: BC.reflectionBufferCycleIds.get(key) ?? null,
    reflOwner: refl ? { recordId: refl.recordId, retired: refl.retired } : null,
    inProgress: BC.asyncBufferingOps.has(key),
    pending: BC.pendingChunkWrites.has(key),
  };
}

async function run(step) {
  const mark = events.length;
  switch (step.op) {
    case "lockKey":
      return getOMLockKey(step.scope, u(step.threadId), u(step.resourceId));
    case "enabled": {
      const bc = new BC({
        observationConfig: { bufferTokens: u(step.bufferTokens) },
        reflectionConfig: { bufferActivation: u(step.bufferActivation) },
        scope: "thread",
      });
      return { obs: bc.isAsyncObservationEnabled(), refl: bc.isAsyncReflectionEnabled() };
    }
    case "setBoundary":
      BC.setObservationBoundary(
        step.key,
        step.tokens,
        step.owner ? ops.get(step.owner).promise : undefined,
      );
      return null;
    case "setAtTime":
      BC.lastBufferedAtTime.set(step.key, step.value);
      return null;
    case "setCycle":
      BC.reflectionBufferCycleIds.set(step.key, step.cycleId);
      return null;
    case "opStart": {
      let resolve;
      const promise = new Promise((r) => (resolve = r));
      ops.set(step.name, { promise, resolve });
      names.set(promise, step.name);
      BC.asyncBufferingOps.set(step.key, promise);
      return null;
    }
    case "opEnd": {
      const op = ops.get(step.name);
      op.resolve();
      if (BC.asyncBufferingOps.get(step.key) === op.promise) BC.asyncBufferingOps.delete(step.key);
      return null;
    }
    case "startRefl": {
      const owner = BC.startReflectionBuffer(step.key, step.tokens, step.recordId);
      owners.set(step.name, owner);
      return null;
    }
    case "retireRefl":
      BC.retireReflectionBuffer(step.key, step.recordId);
      return null;
    case "finishRefl":
      BC.finishReflectionBuffer(step.key, owners.get(step.owner));
      return null;
    case "consumeRefl":
      return BC.consumeReflectionBuffer(step.key, step.recordId) ?? null;
    case "reconcile": {
      let readCalls = 0;
      await BC.reconcileReflectionBufferHead(step.key, step.headId, async () => {
        readCalls += 1;
        if (step.replaceDuring) {
          const owner = BC.startReflectionBuffer(
            step.key,
            step.replaceDuring.tokens,
            step.replaceDuring.recordId,
          );
          owners.set(step.replaceDuring.name, owner);
        }
        return step.liveHead === null ? null : { id: step.liveHead };
      });
      return { readCalls };
    }
    case "trackChunk":
      releases.set(step.name, BC.trackChunkWrite(step.key));
      return null;
    case "release":
      releases.get(step.name)?.();
      return null;
    case "awaitBuffering": {
      if (step.endOpAfterMs !== undefined) {
        setTimeout(() => {
          const op = ops.get(step.endOpName);
          op.resolve();
          if (BC.asyncBufferingOps.get(step.endOpKey) === op.promise) {
            BC.asyncBufferingOps.delete(step.endOpKey);
          }
        }, step.endOpAfterMs);
      }
      await BC.awaitBuffering(u(step.threadId), u(step.resourceId), step.scope, step.timeoutMs);
      return { returned: true };
    }
    case "snapshot":
      return snapshot(step.key);
    case "cleanup": {
      const bc = new BC({ observationConfig: {}, reflectionConfig: {}, scope: step.scope });
      bc.cleanupStaticMaps(u(step.threadId), u(step.resourceId), step.activated);
      return null;
    }
    case "commitStart": {
      const { name, key } = step;
      const signal = step.signal ? signals.get(step.signal).signal : undefined;
      runOMCommit(
        key,
        async () => {
          events.push(["start", name]);
          if (step.hold) await new Promise((resolve) => gates.set(name, resolve));
          if (step.throws) {
            events.push(["throw", name]);
            throw new Error(`boom ${name}`);
          }
          if (step.nest) await nestCommit(step.nest);
          events.push(["end", name]);
          return dec(step.value);
        },
        { priority: step.priority ?? "normal", abortSignal: signal },
      ).then(
        (value) => {
          settled[name] = { ok: enc(value) };
        },
        (error) => {
          settled[name] = { err: error.message };
        },
      );
      await sleep(20);
      return { events: events.slice(mark), settled: { ...settled } };
    }
    case "commitRelease": {
      const resume = gates.get(step.name);
      gates.delete(step.name);
      resume();
      await sleep(20);
      return { events: events.slice(mark), settled: { ...settled } };
    }
    case "trigger": {
      const bc = new BC({
        observationConfig: { bufferTokens: u(step.bufferTokens) },
        reflectionConfig: {},
        scope: "thread",
      });
      if (step.activeOp) registerOp(step.record.id, "bufferingObservation");
      const trigger = bc.shouldTriggerAsyncObservation(
        dec(step.currentTokens),
        step.lockKey,
        {
          id: step.record.id,
          isBufferingObservation: step.record.isBufferingObservation,
          lastBufferedAtTokens: u(step.record.lastBufferedAtTokens),
        },
        step.storage ? flagStorage : undefined,
        u(step.messageTokensThreshold),
      );
      if (step.activeOp) unregisterOp(step.record.id, "bufferingObservation");
      await sleep(20);
      const flagCleared = events
        .slice(mark)
        .filter((e) => e[0] === "flag")
        .map(([, id, flag]) => ({ id, flag }));
      return { trigger, flagCleared };
    }
    case "advanceTime":
      advanceFake(step.ms);
      await sleep(20);
      return { events: events.slice(mark), settled: { ...settled } };
    case "newSignal":
      signals.set(step.name, new AbortController());
      return null;
    case "abortSignal":
      signals.get(step.name).abort(new Error(step.reason));
      await sleep(20);
      return { events: events.slice(mark), settled: { ...settled } };
    default:
      throw new Error(`unknown step ${step.op}`);
  }
}

const plan = JSON.parse(readFileSync(new URL("./plan.json", import.meta.url), "utf8"));
const steps = [];
for (const step of plan) {
  const result = await run(step);
  steps.push({ ...step, result: enc(result) });
}
writeFileSync(outFile, JSON.stringify({ steps }, null, 2) + "\n");
console.log(`recorded ${steps.length} steps -> ${outFile}`);
