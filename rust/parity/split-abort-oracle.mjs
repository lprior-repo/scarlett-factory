// Split-backfill abort oracle. Drives the shipped @mastra/factory WorkItemsStorage backfill in-process
// (PgFactoryStorage from @mastra/pg) against disposable PostgreSQL databases. Each scenario's first
// card transaction is allowed to commit, the pass is aborted through its AbortSignal before the next
// card, the snapshot is taken, and a resumed pass runs to completion. Three scenarios:
//   fresh             – no marker; both legacy cards are pending on the first boot.
//   priorMarker       – boot 1 completes a pass over card 201 and records the marker; cards 202 and
//                       203 arrive afterwards; boot 2 (a new storage, so init reads the marker) aborts
//                       after 202 and resumes. The marker must stay at 201 while the aborted pass is open.
//   priorMarkerFinalRow – as priorMarker with only card 202 arriving: the stop lands on the walk's last
//                       row, which must still leave the marker at 201.
// The output is the fixture the native lab test (factory-work-item-split-pass.rs) asserts against.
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
	throw new Error("set SCARLETT_PARITY_DISPOSABLE_DB=yes; this oracle creates and drops databases");
}
const adminUrl = process.env.ORACLE_ADMIN_URL;
if (!adminUrl) throw new Error("set ORACLE_ADMIN_URL to the disposable server");

const LEGACY_TABLE_DDL = `CREATE TABLE work_items (id uuid PRIMARY KEY, org_id text NOT NULL, factory_project_id text NOT NULL, board text, external_source json, source_key text, claim_key text, parent_work_item_id text, title text NOT NULL, description text, stages json NOT NULL, stage_history json NOT NULL, sessions json NOT NULL, metadata json, triage_type text, autonomy_armed_at timestamptz, plans_preapproved_at timestamptz, accepted_at timestamptz, comment_count integer DEFAULT 0, feed_activity_at timestamptz, revision integer DEFAULT 1, created_by text NOT NULL, created_at timestamptz NOT NULL, updated_at timestamptz NOT NULL)`;
// Card n (201, 202, 203) is dated 2026-01-(n-191): 201 on the 10th, 202 on the 11th, 203 on the 12th.
const legacyRowSql = (n) => `INSERT INTO work_items (id, org_id, factory_project_id, board, title, stages, stage_history, sessions, metadata, revision, created_by, created_at, updated_at) VALUES ('d6000000-0000-4000-8000-0000000002${n - 200 < 10 ? "0" : ""}${n - 200}', 'local', 'a1000000-0000-4000-8000-000000000001', 'work', '${n === 201 ? "First" : n === 202 ? "Second" : "Third"} legacy card', '["planning"]', '[]', '{}', '{}', 1, 'local', '2026-01-${n - 191}T00:00:00Z', '2026-01-${n - 191}T00:00:00Z')`;
const cardId = (n) => `d6000000-0000-4000-8000-0000000002${String(n - 200).padStart(2, "0")}`;

const adminClient = new pg.Client({ connectionString: adminUrl });
await adminClient.connect();

// Creates a fresh database with the legacy table and the given card numbers, returns its URL.
async function freshDatabase(name, cards) {
	await adminClient.query(`DROP DATABASE IF EXISTS ${name} WITH (FORCE)`);
	await adminClient.query(`CREATE DATABASE ${name}`);
	const dbUrl = new URL(adminUrl);
	dbUrl.pathname = `/${name}`;
	const url = dbUrl.toString();
	const legacy = new pg.Client({ connectionString: url });
	await legacy.connect();
	await legacy.query(LEGACY_TABLE_DDL);
	for (const n of cards) await legacy.query(legacyRowSql(n));
	await legacy.end();
	return url;
}

// Boots a new storage against url, the way the server boots: init decides the split state.
async function boot(url) {
	const storage = new PgFactoryStorage({ connectionString: url });
	const work = storage.registerDomain(new WorkItemsStorage());
	await storage.init();
	return { storage, work };
}

async function snapshotter(url) {
	const probe = new pg.Client({ connectionString: url });
	await probe.connect();
	const snapshot = async () => ({
		boardItemIds: (await probe.query("SELECT id::text AS id FROM factory_board_items ORDER BY id")).rows.map((row) => row.id),
		workItemCount: Number((await probe.query("SELECT count(*)::int AS n FROM factory_work_items")).rows[0].n),
		markerRows: (await probe.query("SELECT id, legacy_id, to_char(legacy_updated_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"') AS legacy_updated_at FROM factory_work_item_split_state ORDER BY id")).rows,
	});
	return { snapshot, end: () => probe.end() };
}

const report = (r) => ({ cards: r.cards, workItems: r.workItems, unchanged: r.unchanged, boardItems: r.boardItems, sources: r.sources, skipped: r.skipped.length, aborted: r.aborted });

// Aborts the pass after the first card's transaction commits, then resumes it on the same storage.
async function abortThenResume(storage, work, snap) {
	const controller = new AbortController();
	const realWithTransaction = storage.withTransaction.bind(storage);
	let committed = 0;
	storage.withTransaction = async (fn, options) => {
		const result = await realWithTransaction(fn, options);
		if (++committed === 1) controller.abort();
		return result;
	};
	const aborted = await work.backfillLegacyCards({ signal: controller.signal });
	if (!aborted?.aborted) throw new Error(`pass was not stopped: ${JSON.stringify(aborted)}`);
	const abortedSnapshot = await snap.snapshot();
	delete storage.withTransaction;
	const resumed = await work.backfillLegacyCards({});
	if (!resumed || resumed.aborted) throw new Error(`resumed pass did not complete: ${JSON.stringify(resumed)}`);
	const resumedSnapshot = await snap.snapshot();
	return {
		aborted: { report: report(aborted), ...abortedSnapshot },
		resumed: { report: report(resumed), ...resumedSnapshot },
	};
}

// Fresh database: both cards pending, no marker.
const freshUrl = await freshDatabase("scarlett_split_abort_oracle_fresh", [201, 202]);
const freshSnap = await snapshotter(freshUrl);
const fresh = await boot(freshUrl);
const freshResult = await abortThenResume(fresh.storage, fresh.work, freshSnap);
await fresh.storage.close();
await freshSnap.end();
await adminClient.query("DROP DATABASE IF EXISTS scarlett_split_abort_oracle_fresh WITH (FORCE)");

// Prior marker: boot 1 completes over card 201 and records the marker; the late cards then arrive;
// boot 2 (a new storage, so init reads the marker) aborts after the first late card and resumes.
async function priorMarkerRun(label, lateNs) {
	const url = await freshDatabase(`scarlett_split_abort_oracle_${label}`, [201]);
	const snap = await snapshotter(url);
	const first = await boot(url);
	const firstReport = await first.work.backfillLegacyCards({});
	if (!firstReport || firstReport.aborted) throw new Error(`boot 1 did not complete: ${JSON.stringify(firstReport)}`);
	const prior = { report: report(firstReport), ...(await snap.snapshot()) };
	await first.storage.close();

	const late = new pg.Client({ connectionString: url });
	await late.connect();
	for (const n of lateNs) await late.query(legacyRowSql(n));
	await late.end();

	const second = await boot(url);
	const result = await abortThenResume(second.storage, second.work, snap);
	await second.storage.close();
	await snap.end();
	await adminClient.query(`DROP DATABASE IF EXISTS scarlett_split_abort_oracle_${label} WITH (FORCE)`);
	return { seedLegacyIds: [cardId(201)], lateLegacyIds: lateNs.map(cardId), prior, ...result };
}

const priorMarker = await priorMarkerRun("prior", [202, 203]);
const priorMarkerFinalRow = await priorMarkerRun("final", [202]);

const out = {
	fresh: { seedLegacyIds: [cardId(201), cardId(202)], ...freshResult },
	priorMarker,
	priorMarkerFinalRow,
};

const outPath = process.argv[2] ?? join(import.meta.dirname, "split-abort-oracle.json");
writeFileSync(outPath, `${JSON.stringify(out, null, 2)}\n`);
process.stdout.write(`${JSON.stringify(out, null, 2)}\n`);
process.exit(0);
