// Records swapBufferedToActive (and the run-fence writes it checks) as @mastra/pg (the shipped
// dist) runs them.
//
// Usage: node generate.mjs <outDir>
// Env:   MASTRA_PG_DIST   path to @mastra/pg dist/index.js (default: the lab install)
//        OM_ADMIN_URL     admin connection used to create and drop a disposable database
//
// Writes <outDir>/schema.sql (pg_dump of the tables the dist created) and <outDir>/replay.json
// (every step: its input, the dist result or error, and the table rows after it). The Rust replay
// test runs the same steps against mastra-pg and compares each result and every row.
//
// The dist reads the fence of a write from the ambient run-fence context
// (`resolveRunFence`, core run-registry-CCh16a_c.js:190). That context is an AsyncLocalStorage in
// the durable runtime; here it is installed as a scope around each call that carries a fence.

import { createRequire } from "node:module";
import { execFileSync } from "node:child_process";
import { mkdirSync, writeFileSync } from "node:fs";
import path from "node:path";
import process from "node:process";

const distPath =
  process.env.MASTRA_PG_DIST ??
  "/tmp/scarlett-rust-anything.DigTexDv/node_modules/@mastra/pg/dist/index.js";
const adminUrl =
  process.env.OM_ADMIN_URL ?? "postgres://factory:factory@127.0.0.1:54339/postgres";
const outDir = process.argv[2];
if (!outDir) throw new Error("usage: node generate.mjs <outDir>");

// Fake clock: every `new Date()` and `Date.now()` in the dist reads `currentMs`.
const RealDate = Date;
let currentMs = 0;
class FakeDate extends RealDate {
  constructor(...args) {
    if (args.length === 0) super(currentMs);
    else super(...args);
  }
  static now() {
    return currentMs;
  }
}
globalThis.Date = FakeDate;

const pkgRoot = path.dirname(path.dirname(distPath));
const require = createRequire(path.join(pkgRoot, "package.json"));
const { Client, Pool } = require("pg");
const { PostgresStore } = await import(distPath);

const dbName = `om_swap_gen_${process.pid}_${Math.random().toString(36).slice(2, 8)}`;
const dbUrl = (name) => {
  const url = new URL(adminUrl);
  url.pathname = `/${name}`;
  return url.toString();
};

const admin = new Client({ connectionString: adminUrl });
await admin.connect();
await admin.query(`CREATE DATABASE "${dbName}"`);
await admin.query(`ALTER DATABASE "${dbName}" SET timezone TO 'UTC'`);

const steps = [];
let store;
try {
  store = new PostgresStore({ id: "om-swap-gen", connectionString: dbUrl(dbName) });
  await store.init();
  const memory = store.stores.memory;
  const pool = new Pool({ connectionString: dbUrl(dbName), max: 1 });

  const snapshotRows = async () =>
    (await pool.query(`SELECT to_jsonb(t) AS row FROM public.mastra_observational_memory t ORDER BY id`))
      .rows.map((r) => r.row);

  // Each step: set the clock, run one dist operation, record its input, result and the table.
  const step = async (name, atMs, input, op) => {
    currentMs = atMs;
    let result;
    try {
      result = { ok: true, value: (await op()) ?? null };
    } catch (error) {
      result = { ok: false, error: String(error.message ?? error) };
    }
    steps.push({ name, atMs, input, result, rows: await snapshotRows() });
  };

  // The ambient fence the dist reads for a write made inside a durable run.
  const CONTEXT = Symbol.for("mastra.storage.runFenceContext");
  const withAmbientFence = async (fence, fn) => {
    const previous = globalThis[CONTEXT];
    globalThis[CONTEXT] = { current: () => ({ fenceFor: () => fence, onConflict() {} }) };
    try {
      return await fn();
    } finally {
      globalThis[CONTEXT] = previous;
    }
  };

  // Record a record as the Rust replay builds it: Dates become epoch milliseconds.
  const replayRecord = (record) => ({
    ...record,
    createdAt: record.createdAt.getTime(),
    updatedAt: record.updatedAt.getTime(),
    lastObservedAt: record.lastObservedAt ? record.lastObservedAt.getTime() : null,
  });
  const iso = (ms) => new RealDate(ms);

  const base = (id, thread, resource) => ({
    id,
    scope: "thread",
    threadId: thread,
    resourceId: resource,
    createdAt: iso(1000),
    updatedAt: iso(1000),
    lastObservedAt: null,
    originType: "initial",
    generationCount: 0,
    activeObservations: "obs-base",
    bufferedObservationChunks: null,
    bufferedObservations: null,
    bufferedObservationTokens: null,
    bufferedReflection: null,
    bufferedReflectionTokens: null,
    bufferedReflectionInputTokens: null,
    reflectedObservationLineCount: null,
    totalTokensObserved: 10,
    observationTokenCount: 10,
    pendingMessageTokens: 1000,
    isReflecting: false,
    isObserving: false,
    isBufferingObservation: false,
    isBufferingReflection: false,
    lastBufferedAtTokens: 0,
    lastBufferedAtTime: null,
    config: { scope: "thread", observation: { messageTokens: 500 } },
    metadata: null,
    observedMessageIds: null,
    observedTimezone: "UTC",
    supersededBy: null,
  });

  const chunk = (id, messageTokens, tokenCount, lastObservedAt, extra = {}) => ({
    id,
    cycleId: `cycle-${id}`,
    observations: `obs-${id}`,
    tokenCount,
    messageIds: [`${id}-m1`, `${id}-m2`],
    messageTokens,
    lastObservedAt,
    createdAt: "1970-01-01T00:00:00.500Z",
    ...extra,
  });

  // Seeds one record through the dist insert.
  const seed = async (name, atMs, record) => {
    const row = { ...record };
    await step(name, atMs, { kind: "insert", record: replayRecord(row) }, () =>
      memory.insertObservationalMemoryRecord(row),
    );
  };

  // Runs swapBufferedToActive with an optional fence in the ambient scope.
  const swap = async (name, atMs, input, fence) => {
    await step(name, atMs, { kind: "swap", input: { ...input, lastObservedAt: input.lastObservedAt ? input.lastObservedAt.getTime() : undefined }, fence: fence ?? null }, () =>
      fence
        ? withAmbientFence(fence, () => memory.swapBufferedToActive(input))
        : memory.swapBufferedToActive(input),
    );
  };

  const raise = async (name, atMs, fence) => {
    await step(name, atMs, { kind: "raise", fence }, () => memory.raiseRunFence(fence));
  };

  const chunks4 = [
    chunk("c1", 200, 11.4, "1970-01-01T00:00:02.000Z"),
    chunk("c2", 200, 12.6, "1970-01-01T00:00:02.100Z"),
    chunk("c3", 200, 13.5, "1970-01-01T00:00:02.200Z"),
    chunk("c4", 200, 9.2, "1970-01-01T00:00:02.300Z", { suggestedContinuation: "next", currentTask: "task-4" }),
  ];

  // Case A: under-branch, three of four chunks, latest chunk cursor.
  await seed("seed-a", 1000, { ...base("sw-a", "thread-a", "resource-a"), activeObservations: "obs-a", bufferedObservationChunks: chunks4 });
  await swap("swap-a-under", 2000, { id: "sw-a", activationRatio: 0.5, messageTokensThreshold: 500, currentPendingTokens: 1000 });

  // Case B: over-branch exact (cumulative 1250 == target), remaining 250 == min remaining.
  // Input lastObservedAt wins over the chunk cursor; the record cursor is null.
  await seed("seed-b", 2100, {
    ...base("sw-b", "thread-b", "resource-b"),
    activeObservations: "obs-b",
    pendingMessageTokens: 1500,
    bufferedObservationChunks: [chunk("b1", 400, 5, "1970-01-01T00:00:02.000Z"), chunk("b2", 400, 6, "1970-01-01T00:00:02.100Z"), chunk("b3", 450, 7, "1970-01-01T00:00:02.200Z")],
  });
  await swap("swap-b-over-exact", 2200, { id: "sw-b", activationRatio: 0.5, messageTokensThreshold: 500, currentPendingTokens: 1500, lastObservedAt: iso(9000) });

  // Case C: a single chunk that overshoots; forced maximal activation.
  await seed("seed-c", 2300, { ...base("sw-c", "thread-c", "resource-c"), activeObservations: "obs-c", bufferedObservationChunks: [chunk("c1", 900, 20, "1970-01-01T00:00:03.000Z")] });
  await swap("swap-c-force", 2400, { id: "sw-c", activationRatio: 0.5, messageTokensThreshold: 500, currentPendingTokens: 1000, forceMaxActivation: true });

  // Case D: no candidate boundary (zero-token chunks): the fallback activates one chunk.
  await seed("seed-d", 2500, { ...base("sw-d", "thread-d", "resource-d"), activeObservations: "obs-d", bufferedObservationChunks: [chunk("d1", 0, 1, "1970-01-01T00:00:04.000Z"), chunk("d2", 0, 2, "1970-01-01T00:00:04.100Z")] });
  await swap("swap-d-fallback", 2600, { id: "sw-d", activationRatio: 0.5, messageTokensThreshold: 500, currentPendingTokens: 1000 });

  // Case E: refreshed message tokens apply to activated chunks only; the remainder keeps the
  // persisted weights. The column pending (100) clamps at zero.
  await seed("seed-e", 2700, {
    ...base("sw-e", "thread-e", "resource-e"),
    activeObservations: "obs-e",
    pendingMessageTokens: 100,
    bufferedObservationChunks: [chunk("e1", 100, 1, "1970-01-01T00:00:05.000Z"), chunk("e2", 100, 1, "1970-01-01T00:00:05.100Z"), chunk("e3", 100, 1, "1970-01-01T00:00:05.200Z"), chunk("e4", 100, 1, "1970-01-01T00:00:05.300Z")],
  });
  await swap("swap-e-refreshed", 2800, {
    id: "sw-e",
    activationRatio: 0.5,
    messageTokensThreshold: 500,
    currentPendingTokens: 1000,
    bufferedChunks: [{ id: "e1", messageTokens: 600 }, { id: "e2", messageTokens: 100 }],
  });

  // Case F: superseded record retires without touching the row.
  await seed("seed-f", 2900, { ...base("sw-f", "thread-f", "resource-f"), supersededBy: "sw-head", bufferedObservationChunks: chunks4 });
  await swap("swap-f-retired", 3000, { id: "sw-f", activationRatio: 0.5, messageTokensThreshold: 500, currentPendingTokens: 1000 });

  // Case G: missing record.
  await swap("swap-g-missing", 3100, { id: "sw-missing", activationRatio: 0.5, messageTokensThreshold: 500, currentPendingTokens: 1000 });

  // Case H: null and empty chunk lists are an empty result.
  await seed("seed-h-null", 3200, { ...base("sw-h1", "thread-h1", "resource-h1"), bufferedObservationChunks: null });
  await swap("swap-h1-null", 3300, { id: "sw-h1", activationRatio: 0.5, messageTokensThreshold: 500, currentPendingTokens: 1000 });
  await seed("seed-h-empty", 3400, { ...base("sw-h2", "thread-h2", "resource-h2"), bufferedObservationChunks: [] });
  await swap("swap-h2-empty", 3500, { id: "sw-h2", activationRatio: 0.5, messageTokensThreshold: 500, currentPendingTokens: 1000 });

  // Case I: chunks stored as a JSON string are parsed; undecodable text is an empty list.
  await seed("seed-i-string", 3600, { ...base("sw-i", "thread-i", "resource-i"), activeObservations: "obs-i", bufferedObservationChunks: JSON.stringify([chunk("i1", 300, 3, "1970-01-01T00:00:06.000Z"), chunk("i2", 300, 3, "1970-01-01T00:00:06.100Z")]) });
  await swap("swap-i-string", 3700, { id: "sw-i", activationRatio: 0.5, messageTokensThreshold: 500, currentPendingTokens: 800 });
  await seed("seed-j-garbage", 3800, { ...base("sw-j", "thread-j", "resource-j"), bufferedObservationChunks: "not json" });
  await swap("swap-j-garbage", 3900, { id: "sw-j", activationRatio: 0.5, messageTokensThreshold: 500, currentPendingTokens: 1000 });

  // Case K: an unparseable chunk cursor throws in the boundary text (Invalid time value).
  await seed("seed-k-invalid-cursor", 4000, { ...base("sw-k", "thread-k", "resource-k"), activeObservations: "obs-k", bufferedObservationChunks: [chunk("k1", 900, 20, "garbage")] });
  await swap("swap-k-invalid-cursor", 4100, { id: "sw-k", activationRatio: 0.5, messageTokensThreshold: 500, currentPendingTokens: 1000 });

  // Case L: an empty chunk cursor is falsy, so the clock stands in for it.
  await seed("seed-l-empty-cursor", 4200, { ...base("sw-l", "thread-l", "resource-l"), activeObservations: "obs-l", bufferedObservationChunks: [chunk("l1", 900, 20, "")] });
  await swap("swap-l-empty-cursor", 4300, { id: "sw-l", activationRatio: 0.5, messageTokensThreshold: 500, currentPendingTokens: 1000 });

  // Case M: the stored record cursor (5000) is later than the input cursor (3000): max wins for
  // the column, the input cursor is the boundary text.
  await seed("seed-m-stored-cursor", 4400, { ...base("sw-m", "thread-m", "resource-m"), activeObservations: "obs-m", lastObservedAt: iso(5000), bufferedObservationChunks: chunks4 });
  await swap("swap-m-stored-cursor", 4500, { id: "sw-m", activationRatio: 0.5, messageTokensThreshold: 500, currentPendingTokens: 1000, lastObservedAt: iso(3000) });

  // Case N: an empty active text gets no boundary prefix.
  await seed("seed-n-empty-active", 4600, { ...base("sw-n", "thread-n", "resource-n"), activeObservations: "", bufferedObservationChunks: chunks4 });
  await swap("swap-n-empty-active", 4700, { id: "sw-n", activationRatio: 0.5, messageTokensThreshold: 500, currentPendingTokens: 1000 });

  // Case O: run fences. A stale fence is rejected; the matching claim commits.
  await raise("raise-run-1-gen-2", 4800, { runId: "run-1", generation: 2, ownerId: "owner-b" });
  await raise("raise-run-1-same-gen-other-owner", 4810, { runId: "run-1", generation: 2, ownerId: "owner-c" });
  await raise("raise-run-1-older", 4820, { runId: "run-1", generation: 1, ownerId: "owner-a" });
  await seed("seed-o-fenced", 4900, { ...base("sw-o", "thread-o", "resource-o"), activeObservations: "obs-o", bufferedObservationChunks: chunks4 });
  await swap("swap-o-stale-fence", 5000, { id: "sw-o", activationRatio: 0.5, messageTokensThreshold: 500, currentPendingTokens: 1000 }, { runId: "run-1", generation: 1, ownerId: "owner-a" });
  await swap("swap-o-unclaimed-fence", 5010, { id: "sw-o", activationRatio: 0.5, messageTokensThreshold: 500, currentPendingTokens: 1000 }, { runId: "run-unclaimed", generation: 1, ownerId: "owner-a" });
  await swap("swap-o-current-fence", 5100, { id: "sw-o", activationRatio: 0.5, messageTokensThreshold: 500, currentPendingTokens: 1000 }, { runId: "run-1", generation: 2, ownerId: "owner-b" });

  // Case P: JS coercion of stored weights. A string messageTokens concatenates ("0" + "200" is
  // "0200"); the selection compares numerically, and the activated sum is Math.round of the string.
  await seed("seed-p-string-weights", 5200, { ...base("sw-p", "thread-p", "resource-p"), activeObservations: "obs-p", pendingMessageTokens: 1000, bufferedObservationChunks: [chunk("p1", "200", "3", "1970-01-01T00:00:07.000Z"), chunk("p2", 200, 4, "1970-01-01T00:00:07.100Z"), chunk("p3", "150", "2.5", "1970-01-01T00:00:07.200Z", { observations: null })] });
  await swap("swap-p-string-weights", 5300, { id: "sw-p", activationRatio: 0.5, messageTokensThreshold: 500, currentPendingTokens: 1000 });

  // Case Q: two string weights in the under branch compare as strings ("0510" > "05" with 510 > 5).
  await seed("seed-q-string-compare", 5400, { ...base("sw-q", "thread-q", "resource-q"), activeObservations: "obs-q", pendingMessageTokens: 1000, bufferedObservationChunks: [chunk("q1", "5", 1, "1970-01-01T00:00:08.000Z"), chunk("q2", "10", 2, "1970-01-01T00:00:08.100Z"), chunk("q3", 300, 3, "1970-01-01T00:00:08.200Z")] });
  await swap("swap-q-string-compare", 5500, { id: "sw-q", activationRatio: 0.5, messageTokensThreshold: 500, currentPendingTokens: 1000 });

  // Case R: a missing tokenCount is NaN in the activated total; the dist's integer bind fails.
  await seed("seed-r-missing-token-count", 5600, { ...base("sw-r", "thread-r", "resource-r"), activeObservations: "obs-r", pendingMessageTokens: 1000, bufferedObservationChunks: [chunk("r1", 900, undefined, "1970-01-01T00:00:09.000Z")] });
  await swap("swap-r-missing-token-count", 5700, { id: "sw-r", activationRatio: 0.5, messageTokensThreshold: 500, currentPendingTokens: 1000 });

  // Case S: null weights are zero; null token count adds zero; observations join null as "" and
  // arrays with commas, a number as its text, and an object as "[object Object]".
  await seed("seed-s-nulls-and-joins", 5800, { ...base("sw-s", "thread-s", "resource-s"), activeObservations: "obs-s", pendingMessageTokens: 1000, bufferedObservationChunks: [
    chunk("s1", null, null, "1970-01-01T00:00:10.000Z", { observations: 42 }),
    { ...chunk("s2", 0, 1, "1970-01-01T00:00:10.100Z", { observations: ["x", null, ["y", "z"]] }), messageTokens: undefined },
    chunk("s3", 900, 2, "1970-01-01T00:00:10.200Z", { observations: { a: 1 } }),
  ] });
  await swap("swap-s-nulls-and-joins", 5900, { id: "sw-s", activationRatio: 0.5, messageTokensThreshold: 500, currentPendingTokens: 1000 });

  // Case T: halves round toward +infinity (Math.round(-2.5) is -2, Math.round(793.5) is 794), and a
  // negative half that rounds to zero is 0 (never -0 in the bound value).
  await seed("seed-t-halves", 6000, { ...base("sw-t", "thread-t", "resource-t"), activeObservations: "obs-t", pendingMessageTokens: 1000, bufferedObservationChunks: [
    chunk("t1", -2.5, -2.5, "1970-01-01T00:00:11.000Z"),
    chunk("t2", -0.5, 0.5, "1970-01-01T00:00:11.100Z"),
    chunk("t3", 796.5, 1.5, "1970-01-01T00:00:11.200Z"),
  ] });
  await swap("swap-t-halves", 6100, { id: "sw-t", activationRatio: 0.5, messageTokensThreshold: 500, currentPendingTokens: 1000 });

  // Case U: a whitespace-padded string weight is not a number (" 5 " concatenates to "0 5 "), so the
  // activated total is NaN and the dist's integer bind fails.
  await seed("seed-u-padded-string", 6200, { ...base("sw-u", "thread-u", "resource-u"), activeObservations: "obs-u", pendingMessageTokens: 1000, bufferedObservationChunks: [chunk("u1", " 5 ", 1, "1970-01-01T00:00:12.000Z")] });
  await swap("swap-u-padded-string", 6300, { id: "sw-u", activationRatio: 0.5, messageTokensThreshold: 500, currentPendingTokens: 1000 });

  await pool.end();
  mkdirSync(outDir, { recursive: true });
  const schema = execFileSync(
    "pg_dump",
    [
      "--schema-only",
      "--no-owner",
      "--no-privileges",
      "-t",
      "public.mastra_observational_memory",
      "-t",
      "public.mastra_memory_run_fences",
      dbUrl(dbName),
    ],
    { encoding: "utf8" },
  ).split("\n").filter((line) => !/^\\(un)?restrict /.test(line)).join("\n");
  writeFileSync(path.join(outDir, "schema.sql"), schema);
  writeFileSync(
    path.join(outDir, "replay.json"),
    `${JSON.stringify({ generator: "@mastra/pg", steps }, null, 2)}\n`,
  );
} finally {
  if (store) await store.close?.();
  await admin.query(`DROP DATABASE IF EXISTS "${dbName}" WITH (FORCE)`);
  await admin.end();
}
