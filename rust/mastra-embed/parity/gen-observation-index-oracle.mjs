// Records the original `@mastra/pg` + `@mastra/memory` behaviour of
// `memory.indexObservation()` into `parity/observation-index.json`.
//
// Usage (run from a directory whose node_modules is the lab install, so the
// bare `@mastra/*` specifiers resolve to the shipped original):
//   node gen-observation-index-oracle.mjs <postgres-url> <output-json>
//
// The database behind <postgres-url> must be disposable: the generator creates
// and drops the observation vector table in it. Embeddings come from a
// deterministic stub embedder (no model), so vectors are reproducible.
//
// Every query the original sends on the vector store's pool is recorded in
// order (`statements`), then the final rows of the vector table (`rows`).

import { writeFileSync } from "node:fs";
import { PostgresStore, PgVector } from "@mastra/pg";
import { getDynamicMemory } from "@mastra/code-sdk/agents/memory";
import { RequestContext } from "@mastra/core/request-context";

const [pgUrl, outPath] = process.argv.slice(2);
if (!pgUrl || !outPath) {
  console.error("usage: gen-observation-index-oracle.mjs <postgres-url> <output-json>");
  process.exit(2);
}
const dim = 384;

// Deterministic 384-d embedding: a seeded walk over the UTF-8 bytes of the text.
function embed(text) {
  let seed = 2166136261;
  for (const b of Buffer.from(text, "utf8")) seed = Math.imul(seed ^ b, 16777619) >>> 0;
  const out = [];
  for (let i = 0; i < dim; i++) {
    seed = (Math.imul(seed, 1664525) + 1013904223) >>> 0;
    out.push(Math.round((seed / 4294967296 - 0.5) * 2e6) / 1e6);
  }
  return out;
}

const embedder = {
  specificationVersion: "v2",
  provider: "stub",
  modelId: "deterministic-384",
  maxEmbeddingsPerCall: 1000,
  supportsParallelCalls: false,
  async doEmbed({ values }) {
    return { embeddings: values.map(embed), usage: { tokens: 0 }, response: {} };
  },
};

const statements = [];
// Each statement keeps the rows the database answered with, so a replay can
// feed the same answers back to the Rust port without a database.
const record = (sql, values) => {
  const entry = { text: String(sql), values: values ?? [], rows: [] };
  statements.push(entry);
  return entry;
};
// pg reuses pooled clients, so each client is wrapped exactly once.
const wrapped = new WeakSet();
const wrapClient = (client) => {
  if (wrapped.has(client)) return client;
  wrapped.add(client);
  const query = client.query.bind(client);
  client.query = (sql, ...rest) => {
    const values = typeof rest[0] === "function" ? undefined : rest[0];
    const entry = record(typeof sql === "string" ? sql : sql.text, typeof sql === "string" ? values : sql.values);
    const done = (res) => {
      entry.rows = (res?.rows ?? []).map((r) => ({ ...r }));
      return res;
    };
    if (typeof rest[rest.length - 1] === "function") {
      const cb = rest.pop();
      return query(sql, ...rest, (err, res) => {
        if (!err) done(res);
        cb(err, res);
      });
    }
    return query(sql, ...rest).then(done);
  };
  return client;
};

const storage = new PostgresStore({ id: "oracle-store", connectionString: pgUrl });
await storage.init();
const vector = new PgVector({ id: "oracle-vectors", connectionString: pgUrl });
// pg-pool routes `pool.query` through `pool.connect(callback)`, so wrapping the
// clients covers both direct pool queries and transactions.
const pool = vector.pool;
const connect = pool.connect.bind(pool);
pool.connect = (callback) => {
  if (callback) {
    return connect((err, client) => callback(err, client && wrapClient(client)));
  }
  return connect().then(wrapClient);
};

await pool.query(`DROP TABLE IF EXISTS "memory_observations_${dim}"`);
statements.length = 0;

const resolve = getDynamicMemory(storage, vector, undefined, { embedder, embedderOptions: undefined });
const requestContext = new RequestContext();
const memory = await resolve({ requestContext });

const observedAt = new Date(Date.UTC(2026, 11, 7, 12, 0, 0));
const calls = [
  // First call creates the table, the unique index, the ivfflat and metadata indexes.
  { label: "create", text: "The team agreed to ship the cache layer on Friday.", groupId: "g-1", range: "1:4", threadId: "thread-a", resourceId: "res-a", observedAt, recordId: "rec-1" },
  // Second call: same index, no DDL expected.
  { label: "second", text: "Rollback plan reviewed with ops.", groupId: "g-2", range: "5:9", threadId: "thread-a", resourceId: "res-a", observedAt },
  // Same resource/thread/group/chunk as call 1: same vector id, so an upsert.
  { label: "upsert-same-id", text: "Updated: the cache layer ships Monday.", groupId: "g-1", range: "1:4", threadId: "thread-a", resourceId: "res-a", observedAt, recordId: "rec-1" },
  // Different thread and resource: a new vector id.
  { label: "other-thread-resource", text: "Unrelated note for another tenant.", groupId: "g-1", range: "1:2", threadId: "thread-b", resourceId: "res-b", observedAt: undefined },
];

const calls_out = [];
for (const call of calls) {
  const { label, ...args } = call;
  const before = statements.length;
  await memory.indexObservation(args);
  calls_out.push({ label, statements: statements.slice(before) });
}

const { rows } = await pool.query(
  `SELECT vector_id, namespace, metadata, embedding::text AS embedding FROM "memory_observations_${dim}" ORDER BY vector_id`,
);
const out = {
  source: "@mastra/memory indexObservation via @mastra/pg PgVector (installed dist)",
  index_name: `memory_observations_${dim}`,
  dimension: dim,
  calls: calls_out.map(({ label, statements: s }) => ({ label, statements: s })),
  rows: rows.map((r) => ({
    vector_id: r.vector_id,
    namespace: r.namespace,
    metadata: r.metadata,
    embedding: JSON.parse(`[${r.embedding.slice(1, -1)}]`),
  })),
};

writeFileSync(outPath, JSON.stringify(out, null, 2) + "\n");
await pool.query(`DROP TABLE IF EXISTS "memory_observations_${dim}"`);
await storage.close?.();
await vector.disconnect?.();
console.log(`wrote ${out.calls.length} calls, ${out.rows.length} rows`);
