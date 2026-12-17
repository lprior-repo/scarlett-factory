// Offline capture against the pinned lab modules:
//   schema: @mastra/deployer/node_modules/@mastra/server/dist/storage-CVkNJ5eB.js
//   impl:   @mastra/pg/dist/index.js getScoreBreakdown (line 20991)
import { pathToFileURL } from "node:url";

const LAB = "/home/lewis/.cache/scarlett-VelvetIntegrate-lab/node_modules";
const storage = await import(pathToFileURL(`${LAB}/@mastra/deployer/node_modules/@mastra/server/dist/storage-CVkNJ5eB.js`).href);
const pg = await import(pathToFileURL(`${LAB}/@mastra/pg/dist/index.js`).href);

const ArgsSchema = storage.H; // getScoreBreakdownArgsSchema
const RespSchema = storage.U; // getScoreBreakdownResponseSchema

// 1. zod issue capture
const bodies = [
  ["valid-minimal", { scorerId: "judge", groupBy: ["environment"], aggregation: "sum" }],
  ["missing-scorerId", { groupBy: ["environment"], aggregation: "sum" }],
  ["scorerId-null", { scorerId: null, groupBy: ["environment"], aggregation: "sum" }],
  ["scorerId-number", { scorerId: 5, groupBy: ["environment"], aggregation: "sum" }],
  ["scoreSource-number", { scorerId: "j", scoreSource: 7, groupBy: ["environment"], aggregation: "sum" }],
  ["missing-groupBy", { scorerId: "j", aggregation: "sum" }],
  ["groupBy-string", { scorerId: "j", groupBy: "environment", aggregation: "sum" }],
  ["groupBy-empty", { scorerId: "j", groupBy: [], aggregation: "sum" }],
  ["groupBy-number-item", { scorerId: "j", groupBy: ["environment", 3], aggregation: "sum" }],
  ["groupBy-object-item", { scorerId: "j", groupBy: [{ a: 1 }], aggregation: "sum" }],
  ["groupBy-null-item", { scorerId: "j", groupBy: [null], aggregation: "sum" }],
  ["missing-aggregation", { scorerId: "j", groupBy: ["environment"] }],
  ["aggregation-invalid", { scorerId: "j", groupBy: ["environment"], aggregation: "median" }],
  ["filters-not-object", { scorerId: "j", groupBy: ["environment"], aggregation: "sum", filters: "x" }],
  ["filters-timestamp-not-object", { scorerId: "j", groupBy: ["environment"], aggregation: "sum", filters: { timestamp: 5 } }],
  ["filters-timestamp-start-bad", { scorerId: "j", groupBy: ["environment"], aggregation: "sum", filters: { timestamp: { start: "not-a-date" } } }],
  ["filters-entityType-invalid", { scorerId: "j", groupBy: ["environment"], aggregation: "sum", filters: { entityType: "bogus" } }],
  ["filters-traceId-number", { scorerId: "j", groupBy: ["environment"], aggregation: "sum", filters: { traceId: 1 } }],
  ["filters-tags-nonstring", { scorerId: "j", groupBy: ["environment"], aggregation: "sum", filters: { tags: ["a", 2] } }],
  ["filters-scorerId-number", { scorerId: "j", groupBy: ["environment"], aggregation: "sum", filters: { scorerId: 9 } }],
  ["filters-scoreSource-number", { scorerId: "j", groupBy: ["environment"], aggregation: "sum", filters: { scoreSource: 3 } }],
  ["filters-metadata-array", { scorerId: "j", groupBy: ["environment"], aggregation: "sum", filters: { metadata: [1] } }],
  ["all-issues", { groupBy: [], aggregation: "median" }],
];
const zodCapture = {};
for (const [name, body] of bodies) {
  const result = ArgsSchema.safeParse(body);
  zodCapture[name] = result.success
    ? { success: true, data: result.data }
    : { success: false, issues: result.error.issues.map((issue) => ({ field: issue.path.length ? issue.path.map(String).join(".") : "root", message: issue.message })) };
}

// 2. pinned pg SQL capture with a fake client
const captures = [];
const fakeClient = {
  async manyOrNone(sql, params) {
    captures.push({ sql: sql.replace(/\s+/g, " ").trim(), params });
    // fabricated rows exercising dimensionsFromRow: null, empty string, text, numeric
    return [
      { group_by_0: "prod", group_by_1: null, value: 10 },
      { group_by_0: "", group_by_1: "dev", value: 4 },
      { group_by_0: "staging", group_by_1: "canary", value: null },
    ];
  },
  async oneOrNone() { return null; },
  async none() {},
  async query() { return { rows: [] }; },
};
const store = new pg.ObservabilityStoragePostgresVNext({ client: fakeClient, schemaName: "public" });
const argSets = [
  ["minimal", { scorerId: "judge", groupBy: ["environment"], aggregation: "sum" }],
  ["with-source-and-filters", {
    scorerId: "judge",
    scoreSource: "offline",
    groupBy: ["environment", "userId"],
    aggregation: "avg",
    filters: {
      timestamp: { start: "2026-02-10T00:00:00.000Z", end: "2026-02-11T00:00:00.000Z", startExclusive: true, endExclusive: false },
      traceId: "trace-1",
      entityType: "agent",
      tags: ["release", "review"],
      scorerId: ["judge", "secondary"],
      scoreSource: "offline",
      metadata: { detail: { ok: true }, nullable: null },
      executionSource: "offline",
    },
  }],
  ["count-last", { scorerId: "judge", groupBy: ["scoreSource"], aggregation: "last" }],
  ["count-distinct", { scorerId: "judge", groupBy: ["environment"], aggregation: "count_distinct" }],
  ["excluded-key-tags", { scorerId: "judge", groupBy: ["tags"], aggregation: "sum" }],
  ["unknown-key", { scorerId: "judge", groupBy: ["nope"], aggregation: "sum" }],
  ["dotted-key", { scorerId: "judge", groupBy: ["metadata.detail"], aggregation: "sum" }],
];
const pgCapture = {};
for (const [name, args] of argSets) {
  try {
    const result = await store.getScoreBreakdown(args);
    pgCapture[name] = { sql: captures.at(-1).sql, params: captures.at(-1).params, response: result };
  } catch (error) {
    pgCapture[name] = { error: String(error && error.message || error) };
  }
}

// 3. response schema check on the captured breakdown response
const respCheck = RespSchema.safeParse(pgCapture["with-source-and-filters"].response);

console.log(JSON.stringify({ zodCapture, pgCapture, respCheck: respCheck.success ? { ok: true } : { ok: false, issues: respCheck.error.issues } }, null, 2));
