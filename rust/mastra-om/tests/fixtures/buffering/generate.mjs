// Records BufferingCoordinator (the shipped @mastra/memory dist, src-CHDmfrJu.js) as it runs.
//
// Usage: node generate.mjs <out replay.json>
// Env:   MASTRA_MEMORY_DIST  path to @mastra/memory dist (default: the lab install)
//
// The class is not exported by the dist, so the script copies the dist into a scratch directory,
// appends one export line to the copy (the shipped code is otherwise byte-identical), and imports
// the copy. Every step runs against the real static maps and writes its result into replay.json.
// The Rust replay (tests/om_buffering.rs) runs the same steps in the same order and compares each
// result. Static state is process-wide in both, so keys are unique per scenario.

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
writeFileSync(
  moduleFile,
  readFileSync(moduleFile, "utf8") +
    "\nexport { BufferingCoordinator, getOMLockKey, registerOp, unregisterOp };\n",
);
const { BufferingCoordinator: BC, getOMLockKey, registerOp, unregisterOp } = await import(
  pathToFileURL(moduleFile).href
);

const u = (v) => (v === null || v === undefined ? undefined : v);
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const ops = new Map(); // name -> { promise, resolve }
const names = new Map(); // op promise -> name
const owners = new Map(); // name -> reflection owner object
const releases = new Map(); // name -> release function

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
    case "trigger": {
      const bc = new BC({
        observationConfig: { bufferTokens: u(step.bufferTokens) },
        reflectionConfig: {},
        scope: "thread",
      });
      const flagCalls = [];
      const storage = step.storage
        ? {
            setBufferingObservationFlag: async (id, flag) => {
              flagCalls.push({ id, flag });
            },
          }
        : undefined;
      if (step.activeOp) registerOp(step.record.id, "bufferingObservation");
      const trigger = bc.shouldTriggerAsyncObservation(
        step.currentTokens,
        step.lockKey,
        {
          id: step.record.id,
          isBufferingObservation: step.record.isBufferingObservation,
          lastBufferedAtTokens: u(step.record.lastBufferedAtTokens),
        },
        storage,
        u(step.messageTokensThreshold),
      );
      if (step.activeOp) unregisterOp(step.record.id, "bufferingObservation");
      await sleep(20);
      return { trigger, flagCleared: flagCalls };
    }
    default:
      throw new Error(`unknown step ${step.op}`);
  }
}

const plan = JSON.parse(readFileSync(new URL("./plan.json", import.meta.url), "utf8"));
const steps = [];
for (const step of plan) {
  const result = await run(step);
  steps.push({ ...step, result });
}
writeFileSync(outFile, JSON.stringify({ steps }, null, 2) + "\n");
console.log(`recorded ${steps.length} steps -> ${outFile}`);
