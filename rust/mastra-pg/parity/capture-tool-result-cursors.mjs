import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { createRequire } from "node:module";
import path from "node:path";
import { pathToFileURL } from "node:url";

const databaseUrl = new URL(process.env.SCARLETT_PG_TEST_URL ?? "");
if (process.env.SCARLETT_PARITY_DISPOSABLE_DB !== "yes"
    || !["localhost", "127.0.0.1", "[::1]"].includes(databaseUrl.hostname)) {
  throw new Error("cursor replay requires a disposable local PostgreSQL database");
}
const factoryDist = process.env.FACTORY_DIST;
if (!factoryDist) throw new Error("FACTORY_DIST must name the pinned Factory dist directory");
const { WorkItemsStorage } = await import(pathToFileURL(path.join(factoryDist, "storage/domains/work-items/base.js")));
const pgDir = path.resolve(factoryDist, "../../pg");
const { PgFactoryStorage } = await import(pathToFileURL(path.join(pgDir, "dist/index.js")));
const { Pool } = createRequire(pathToFileURL(path.join(pgDir, "package.json")))("pg");
const fixture = JSON.parse(readFileSync(0, "utf8"));
const schema = `factory_tool_result_cursors_${process.pid}`;
const admin = new Pool({ connectionString: databaseUrl.toString() });
let storage;
let schemaCreated = false;
try {
  await admin.query(`CREATE SCHEMA ${schema}`);
  schemaCreated = true;
  databaseUrl.searchParams.set("options", `-c search_path=${schema},public`);
  storage = new PgFactoryStorage({ connectionString: databaseUrl.toString() });
  const workItems = new WorkItemsStorage();
  storage.registerDomain(workItems);
  await storage.init();
  const seen = [];
  for (const { op, key: [orgId, factoryProjectId, bindingId], at } of fixture.steps) {
    if (op === "advance") {
      await workItems.advanceToolResultCursor({
        orgId, factoryProjectId, bindingId,
        lastMessageCreatedAt: new Date(at[0]), updatedAt: new Date(at[1]),
      });
    } else {
      assert.equal(op, "get");
      const row = await workItems.getToolResultCursor(orgId, factoryProjectId, bindingId);
      seen.push(row ? [row.lastMessageCreatedAt.getTime(), row.updatedAt.getTime()] : null);
    }
  }
  if (process.argv.includes("--verify")) {
    assert.deepStrictEqual(seen, fixture.expected);
    process.stdout.write(`pinned Factory cursor replay matched ${seen.length} reads\n`);
  } else {
    process.stdout.write(`${JSON.stringify(seen)}\n`);
  }
} finally {
  try {
    if (storage) await storage.close();
  } finally {
    try {
      if (schemaCreated) await admin.query(`DROP SCHEMA ${schema} CASCADE`);
    } finally {
      await admin.end();
    }
  }
}
