// Records the shipped legacy dry-run move path (WorkItemsStorage + moveCardToBoard) against a
// fresh Postgres database. Run inside the isolated replay lab: LAB, DATABASE_URL, PARITY_DIR set.
import { execFileSync } from "node:child_process";
import { readFileSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { join } from "node:path";

const lab = process.env.LAB;
const adminUrl = new URL(process.env.DATABASE_URL);
const genName = `scarlett_legacy_reroute_gen_${process.pid}`;
const genUrl = new URL(adminUrl);
genUrl.pathname = `/${genName}`;

process.env.MASTRA_FACTORY_WORK_ITEM_SPLIT = "dry-run";
process.env.MASTRA_TELEMETRY_DISABLED = "1";

const require = createRequire(join(lab, "package.json"));
const pg = require("pg");
const { PgFactoryStorage } = await import(join(lab, "node_modules/@mastra/pg/dist/index.js"));
const { WorkItemsStorage } = await import(join(lab, "node_modules/@mastra/factory/dist/storage/domains/work-items/base.js"));
const { createBoardRegistry } = await import(join(lab, "node_modules/@mastra/factory/dist/boards/registry.js"));
const { moveCardToBoard } = await import(join(lab, "node_modules/@mastra/factory/dist/boards/relocate.js"));
const { compileBoardDefinition } = await import(join(lab, "node_modules/@mastra/factory/dist/boards/define-board.js"));

const admin = new pg.Client({ connectionString: adminUrl.toString() });
await admin.connect();
await admin.query(`DROP DATABASE IF EXISTS ${genName}`);
await admin.query(`CREATE DATABASE ${genName}`);
await admin.end();

const client = new pg.Client({ connectionString: genUrl.toString() });
const backend = new PgFactoryStorage({ connectionString: genUrl.toString(), id: "pg-factory" });
const workItems = backend.registerDomain(new WorkItemsStorage());
await backend.init();

const seed = JSON.parse(readFileSync(join(process.env.PARITY_DIR, "factory-legacy-work-items-seed.json"), "utf8"));
const ids = Object.fromEntries(seed.rows.map((row, index) => [index + 1, row.id]));
await client.connect();

const COLUMNS = ["id", "org_id", "factory_project_id", "board", "stages", "stage_history", "sessions", "revision", "parent_work_item_id", "title"];

async function resetSeed() {
  await client.query("DELETE FROM work_items");
  const columns = seed.columns.join(", ");
  await client.query(
    `INSERT INTO work_items (${columns}) SELECT ${columns} FROM jsonb_populate_recordset(NULL::work_items, $1::jsonb)`,
    [JSON.stringify(seed.rows)],
  );
}

async function snapshot() {
  const { rows } = await client.query(`SELECT ${COLUMNS.join(", ")} FROM work_items ORDER BY id`);
  return rows;
}

// Full rows, so the replay can restore the exact starting state (NOT NULL columns outside COLUMNS included).
async function fullRows() {
  const { rows } = await client.query("SELECT * FROM work_items ORDER BY id");
  return rows;
}

async function applyPre(id, pre) {
  const keys = Object.keys(pre);
  if (keys.length === 0) return;
  const sets = keys.map((key, index) => `${key} = $${index + 2}`).join(", ");
  const values = keys.map((key) => (key === "stages" || key === "sessions" ? JSON.stringify(pre[key]) : pre[key]));
  await client.query(`UPDATE work_items SET ${sets} WHERE id = $1`, [id, ...values]);
}

// Spy on the shipped update() to capture the exact expectations moveCardToBoard hands it.
const realUpdate = workItems.update.bind(workItems);
let updateCall = null;
workItems.update = async (args) => {
  const result = await realUpdate(args);
  updateCall = {
    expectedRevision: args.expectedRevision,
    expectedBoard: args.expectedBoard,
    patch: args.patch,
    matched: result !== null && result !== undefined,
  };
  return result;
};

const CASES = [
  { name: "move-backlog-to-review", row: 6, target: "review" },
  { name: "move-review-with-session", row: 2, target: "backlog" },
  { name: "stale-revision-under-read", row: 3, target: "review", concurrent: { sql: "UPDATE work_items SET revision = revision + 1 WHERE id = $1" } },
  { name: "stale-board-under-read", row: 3, pre: { revision: 2 }, target: "review", concurrent: { sql: "UPDATE work_items SET board = 'review', revision = revision + 1 WHERE id = $1" } },
  { name: "same-board-same-stage", row: 3, pre: { revision: 2, board: "review" }, target: "backlog" },
  { name: "target-not-installed", row: 3, pre: { revision: 3, board: "backlog" }, target: "nowhere" },
  { name: "stale-revision", row: 3, pre: { revision: 3, board: "backlog" }, target: "review" },
  { name: "explicit-stage-move", row: 7, target: "review", targetStage: "doing" },
  { name: "null-raw-board", row: 7, pre: { revision: 2, board: null }, target: "review" },
  { name: "split-only-no-legacy-row", row: 3, target: "review", dropLegacy: true },
  { name: "review-alias-redundant-review-board", row: 4, pre: { board: "review" }, target: "backlog" },
];

// Stored boards the scenarios move cards between; `work` comes from the shipped registry.
const storedBoard = (id) =>
  compileBoardDefinition({
    id,
    name: id,
    initialPhase: "todo",
    phases: {
      todo: { name: "Todo", kind: "resting", nextPhases: ["doing", "done", "canceled"] },
      doing: { name: "Doing", kind: "resting", nextPhases: ["todo", "done", "canceled"] },
      done: { name: "Done", kind: "terminal", nextPhases: ["todo"] },
      canceled: { name: "Canceled", kind: "terminal", nextPhases: ["todo"] },
    },
  });
const boardRegistry = createBoardRegistry({ boards: [storedBoard("backlog"), storedBoard("review")] });
const cases = [];
for (const spec of CASES) {
  await resetSeed();
  const id = ids[spec.row];
  await applyPre(id, spec.pre ?? {});
  const item = await workItems.get({ orgId: seed.rows[spec.row - 1].org_id, id });
  // Split-only: the card is read, but its legacy work_items row is gone before the move writes.
  if (spec.dropLegacy) await client.query("DELETE FROM work_items WHERE id = $1", [id]);
  const preRows = await fullRows();
  if (spec.concurrent) await client.query(spec.concurrent.sql, [id]);
  updateCall = null;
  const output = await moveCardToBoard({
    workItems,
    boardRegistry,
    userId: "user-1",
    item,
    targetBoard: spec.target,
    targetStage: spec.targetStage,
  });
  cases.push({
    name: spec.name,
    input: {
      orgId: seed.rows[spec.row - 1].org_id,
      id,
      expectedRevision: item.revision,
      expectedBoard: item.board,
      targetBoard: spec.target,
      targetStage: spec.targetStage ?? null,
    },
    pre: preRows,
    concurrent: spec.concurrent ? spec.concurrent.sql : null,
    updateCall,
    output,
    snapshot: { work_items: await snapshot() },
  });
}

await client.end();
await backend.close?.();
// Schema of the shipped lab database, for the Rust replay (factory-legacy-reroute-store.rs).
const schemaUrl = new URL(adminUrl);
schemaUrl.pathname = `/${genName}`;
// pg_dump's psql meta lines (\restrict, \unrestrict) are not SQL; sqlx cannot run them.
const schemaDump = execFileSync("pg_dump", ["-s", "--no-owner", "--no-privileges", "--dbname", schemaUrl.toString()], { encoding: "utf8" });
writeFileSync(
  join(process.env.PARITY_DIR, "factory-legacy-reroute-schema.sql"),
  schemaDump.split("\n").filter((line) => !line.startsWith("\\")).join("\n"),
);
const cleanup = new pg.Client({ connectionString: adminUrl.toString() });
await cleanup.connect();
await cleanup.query(`DROP DATABASE IF EXISTS ${genName} WITH (FORCE)`);
await cleanup.end();

writeFileSync(
  join(process.env.PARITY_DIR, "factory-legacy-reroute-cases.json"),
  `${JSON.stringify({ seed: "factory-legacy-work-items-seed.json", cases }, null, 2)}\n`,
);
console.log(`recorded ${cases.length} cases`);
