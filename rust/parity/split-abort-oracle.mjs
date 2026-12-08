// Split-backfill abort oracle. Drives the shipped @mastra/factory WorkItemsStorage backfill in-process
// (PgFactoryStorage from @mastra/pg) against a disposable PostgreSQL database. The first card's
// transaction is allowed to commit, the pass is aborted through its AbortSignal before the next card,
// the snapshot is taken, and a resumed pass runs to completion. The output is the fixture the native
// lab test (factory-work-item-split-pass.rs) asserts against.
//
// Run with node 24 against a disposable server:
//   SCARLETT_PARITY_DISPOSABLE_DB=yes ORACLE_ADMIN_URL=postgres://factory@127.0.0.1:54897/postgres \
//     /home/lewis/.local/share/mise/installs/node/24.14.0/bin/node rust/parity/split-abort-oracle.mjs
import { writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { join } from "node:path";
import { pathToFileURL } from "node:url";

const SHIPPED = process.env.SHIPPED_NODE_MODULES ?? "/tmp/scarlett-rust-anything.DigTexDv/node_modules";
const pg = createRequire(join(SHIPPED, "@mastra/pg/package.json"))("pg");
const shipped = (path) => import(pathToFileURL(join(SHIPPED, path)).href);
const { PgFactoryStorage } = await shipped("@mastra/pg/dist/index.js");
const { WorkItemsStorage } = await shipped("@mastra/factory/dist/storage/domains/work-items/base.js");

if (process.env.SCARLETT_PARITY_DISPOSABLE_DB !== "yes") {
	throw new Error("set SCARLETT_PARITY_DISPOSABLE_DB=yes; this oracle creates and drops a database");
}
const adminUrl = process.env.ORACLE_ADMIN_URL;
if (!adminUrl) throw new Error("set ORACLE_ADMIN_URL to the disposable server");

const DB = "scarlett_split_abort_oracle";
const LEGACY_TABLE_DDL = `CREATE TABLE work_items (id uuid PRIMARY KEY, org_id text NOT NULL, factory_project_id text NOT NULL, board text, external_source json, source_key text, claim_key text, parent_work_item_id text, title text NOT NULL, description text, stages json NOT NULL, stage_history json NOT NULL, sessions json NOT NULL, metadata json, triage_type text, autonomy_armed_at timestamptz, plans_preapproved_at timestamptz, accepted_at timestamptz, comment_count integer DEFAULT 0, feed_activity_at timestamptz, revision integer DEFAULT 1, created_by text NOT NULL, created_at timestamptz NOT NULL, updated_at timestamptz NOT NULL)`;
const LEGACY_ROWS_SQL = `INSERT INTO work_items (id, org_id, factory_project_id, board, title, stages, stage_history, sessions, metadata, revision, created_by, created_at, updated_at) VALUES ('d6000000-0000-4000-8000-000000000201', 'local', 'a1000000-0000-4000-8000-000000000001', 'work', 'First legacy card', '["planning"]', '[]', '{}', '{}', 1, 'local', '2026-01-10T00:00:00Z', '2026-01-10T00:00:00Z'), ('d6000000-0000-4000-8000-000000000202', 'local', 'a1000000-0000-4000-8000-000000000001', 'work', 'Second legacy card', '["planning"]', '[]', '{}', '{}', 1, 'local', '2026-01-11T00:00:00Z', '2026-01-11T00:00:00Z')`;

const dbUrl = new URL(adminUrl);
dbUrl.pathname = `/${DB}`;
const url = dbUrl.toString();

const admin = new pg.Client({ connectionString: adminUrl });
await admin.connect();
await admin.query(`DROP DATABASE IF EXISTS ${DB} WITH (FORCE)`);
await admin.query(`CREATE DATABASE ${DB}`);
const legacy = new pg.Client({ connectionString: url });
await legacy.connect();
await legacy.query(LEGACY_TABLE_DDL);
await legacy.query(LEGACY_ROWS_SQL);
await legacy.end();

// Legacy rows must exist before init(): init computes the split's pending state from them.
const storage = new PgFactoryStorage({ connectionString: url });
const work = storage.registerDomain(new WorkItemsStorage());
await storage.init();

const probe = new pg.Client({ connectionString: url });
await probe.connect();
const snapshot = async () => ({
	boardItemIds: (await probe.query("SELECT id::text AS id FROM factory_board_items ORDER BY id")).rows.map((row) => row.id),
	workItemCount: Number((await probe.query("SELECT count(*)::int AS n FROM factory_work_items")).rows[0].n),
	markerRows: (await probe.query("SELECT id, legacy_id, to_char(legacy_updated_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"') AS legacy_updated_at FROM factory_work_item_split_state ORDER BY id")).rows,
});

// Abort deterministically: the signal is raised once the first card's transaction has committed,
// and the copy loop checks it before starting the next card.
const controller = new AbortController();
const realWithTransaction = storage.withTransaction.bind(storage);
let committed = 0;
storage.withTransaction = async (fn, options) => {
	const result = await realWithTransaction(fn, options);
	if (++committed === 1) controller.abort();
	return result;
};
const aborted = await work.backfillLegacyCards({ signal: controller.signal });
if (!aborted?.aborted) throw new Error(`first pass was not stopped: ${JSON.stringify(aborted)}`);
const abortedSnapshot = await snapshot();

delete storage.withTransaction;
const resumed = await work.backfillLegacyCards({});
if (!resumed || resumed.aborted) throw new Error(`resumed pass did not complete: ${JSON.stringify(resumed)}`);
const resumedSnapshot = await snapshot();

const report = (r) => ({ cards: r.cards, workItems: r.workItems, unchanged: r.unchanged, boardItems: r.boardItems, sources: r.sources, skipped: r.skipped.length, aborted: r.aborted });
const out = {
	seedLegacyIds: ["d6000000-0000-4000-8000-000000000201", "d6000000-0000-4000-8000-000000000202"],
	aborted: { report: report(aborted), ...abortedSnapshot },
	resumed: { report: report(resumed), ...resumedSnapshot },
};

await probe.end();
await admin.query(`DROP DATABASE IF EXISTS ${DB} WITH (FORCE)`);
await admin.end();

const outPath = process.argv[2] ?? join(import.meta.dirname, "split-abort-oracle.json");
writeFileSync(outPath, `${JSON.stringify(out, null, 2)}\n`);
process.stdout.write(`${JSON.stringify(out, null, 2)}\n`);
process.exit(0);
