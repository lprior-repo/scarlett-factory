// Records the observational-memory lifecycle as @mastra/pg (the shipped dist) writes it.
//
// Usage: node generate.mjs <outDir>
// Env:   MASTRA_PG_DIST   path to @mastra/pg dist/index.js (default: the lab install)
//        OM_ADMIN_URL     admin connection used to create and drop a disposable database
//
// Writes <outDir>/schema.sql (pg_dump of the table the dist created) and
// <outDir>/replay.json (table rows after every step). The Rust replay test runs the same
// steps against mastra-pg and compares every row exactly.

import { createRequire } from "node:module";
import { execFileSync } from "node:child_process";
import { mkdirSync, writeFileSync } from "node:fs";
import path from "node:path";
import process from "node:process";

const distPath =
  process.env.MASTRA_PG_DIST ??
  "/tmp/scarlett-rust-anything.DigTexDv/node_modules/@mastra/pg/dist/index.js";
const adminUrl =
  process.env.OM_ADMIN_URL ??
  `postgres://factory:factory@127.0.0.1:${process.env.SCARLETT_PARITY_PG_PORT ?? (() => { throw new Error("SCARLETT_PARITY_PG_PORT must name the disposable PostgreSQL port"); })()}/postgres`;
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

const dbName = `om_lifecycle_gen_${process.pid}_${Math.random().toString(36).slice(2, 8)}`;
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
  store = new PostgresStore({ id: "om-lifecycle-gen", connectionString: dbUrl(dbName) });
  await store.init();
  const memory = store.stores.memory;
  const pool = new Pool({ connectionString: dbUrl(dbName), max: 1 });

  const snapshotRows = async () =>
    (await pool.query(`SELECT to_jsonb(t) AS row FROM public.mastra_observational_memory t ORDER BY id`))
      .rows.map((r) => r.row);

  // Each step: set the clock, run one dist operation, record its result and the table.
  const step = async (name, atMs, op) => {
    currentMs = atMs;
    let result;
    try {
      result = { ok: true, value: (await op()) ?? null };
    } catch (error) {
      result = { ok: false, error: String(error.message ?? error) };
    }
    steps.push({ name, atMs, result, rows: await snapshotRows() });
  };

  const thread = "thread-om";
  const resource = "resource-om";
  const R1 = "om-r1";
  const R2 = "om-r2";
  const R3 = "om-r3";
  const iso = (ms) => new RealDate(ms);

  const initial = {
    id: R1,
    scope: "thread",
    threadId: thread,
    resourceId: resource,
    createdAt: iso(1000),
    updatedAt: iso(1000),
    lastObservedAt: null,
    originType: "initial",
    generationCount: 0,
    activeObservations: "obs-1",
    bufferedObservationChunks: null,
    bufferedObservations: null,
    bufferedObservationTokens: null,
    bufferedReflection: null,
    bufferedReflectionTokens: null,
    bufferedReflectionInputTokens: null,
    reflectedObservationLineCount: null,
    totalTokensObserved: 10,
    observationTokenCount: 10,
    pendingMessageTokens: 0,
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
  };

  await step("insert-r1", 1000, () => memory.insertObservationalMemoryRecord(initial));

  await step("commit-r1-applied", 2000, () =>
    memory.commitActiveObservations({
      id: R1,
      observations: "obs-2",
      tokenCount: 12.4,
      lastObservedAt: iso(2000),
      expectedActiveObservations: "obs-1",
      observedMessageIds: ["m1", "m2"],
    }),
  );

  await step("commit-r1-conflict", 2100, () =>
    memory.commitActiveObservations({
      id: R1,
      observations: "obs-lost",
      tokenCount: 1,
      lastObservedAt: iso(2100),
      expectedActiveObservations: "obs-1",
    }),
  );

  await step("pending-r1", 3000, () => memory.setPendingMessageTokens(R1, 7.6));
  await step("observing-r1-on", 3100, () => memory.setObservingFlag(R1, true));
  await step("reflecting-r1-on", 3200, () => memory.setReflectingFlag(R1, true));
  await step("buffering-observation-r1-on", 3300, () =>
    memory.setBufferingObservationFlag(R1, true, 40.4),
  );
  await step("buffering-observation-r1-off", 3400, () =>
    memory.setBufferingObservationFlag(R1, false),
  );
  await step("buffering-reflection-r1-on", 3500, () =>
    memory.setBufferingReflectionFlag(R1, true),
  );

  // The snapshot is what the reflector read: the observations at generation time.
  const snapshot = await memory.getObservationalMemory(thread, resource);
  await step("reflection-equal-r2", 4000, () =>
    memory.createReflectionGeneration({
      currentRecord: snapshot,
      reflection: "refl-A",
      tokenCount: 5,
      newRecordId: R2,
    }),
  );

  await step("commit-superseded-r1-retired", 4100, () =>
    memory.commitActiveObservations({
      id: R1,
      observations: "obs-late",
      tokenCount: 3,
      lastObservedAt: iso(4100),
    }),
  );

  await step("commit-r2-applied", 4200, () =>
    memory.commitActiveObservations({
      id: R2,
      observations: "refl-A\n\nobs-3",
      tokenCount: 9,
      lastObservedAt: iso(4200),
      observedMessageIds: ["m3"],
    }),
  );

  await step("pending-superseded-r1-resolves-to-r2", 4300, () =>
    memory.setPendingMessageTokens(R1, 9.5),
  );

  // Snapshot "refl-A" is a prefix of stored "refl-A\n\nobs-3": the tail is appended.
  const appendSnapshot = await memory.getObservationalMemory(thread, resource);
  await step("reflection-tail-append-r3", 5000, () =>
    memory.createReflectionGeneration({
      currentRecord: { ...appendSnapshot, activeObservations: "refl-A", observationTokenCount: 5 },
      reflection: "refl-B",
      tokenCount: 6,
      newRecordId: R3,
    }),
  );

  await step("buffering-reflection-superseded-r2-off", 5100, () =>
    memory.setBufferingReflectionFlag(R2, false),
  );

  await step("subms-observed-r3", 5200, async () => {
    await pool.query(
      `UPDATE public.mastra_observational_memory SET "lastObservedAt" = $1::timestamp, "lastObservedAtZ" = $1::timestamptz WHERE id = $2`,
      ["1970-01-01 00:00:00.001500", R3],
    );
    return null;
  });
  await step("read-subms-observed-r3", 5210, async () =>
    (await memory.getObservationalMemory(thread, resource))?.lastObservedAt?.getTime() ?? null,
  );
  await step("subms-negative-observed-r3", 5220, async () => {
    await pool.query(
      `UPDATE public.mastra_observational_memory SET "lastObservedAt" = $1::timestamp, "lastObservedAtZ" = $1::timestamptz WHERE id = $2`,
      ["1969-12-31 23:59:59.998500", R3],
    );
    return null;
  });
  await step("read-subms-negative-observed-r3", 5230, async () =>
    (await memory.getObservationalMemory(thread, resource))?.lastObservedAt?.getTime() ?? null,
  );

  await step("clear-thread", 6000, () => memory.clearObservationalMemory(thread, resource));

  await pool.end();
  mkdirSync(outDir, { recursive: true });
  const schema = execFileSync(
    "pg_dump",
    ["--schema-only", "--no-owner", "--no-privileges", "-t", "public.mastra_observational_memory", dbUrl(dbName)],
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
