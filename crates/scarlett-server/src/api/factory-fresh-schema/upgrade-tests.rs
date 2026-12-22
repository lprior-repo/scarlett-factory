//! Upgrades of populated databases. Every test starts its own PostgreSQL server, so a missing
//! server is a failure and not a skip.

use std::collections::BTreeSet;
use std::error::Error;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Output;
use std::str::FromStr;

use replay_db_rs::{ReplayDb, ToolPaths};
use sqlx::postgres::PgConnectOptions;
use sqlx::{Connection, PgConnection};

use super::{StartupSchemaError, StartupSchemaOutcome, ensure_public_schema, initialize, sources};

type TestResult = Result<(), Box<dyn Error>>;

const OLD_SCHEMA: &str = include_str!("schema-42db5275.sql");

const OLD_ROWS: &str = include_str!("rows-42db5275.sql");

const STEPS: [&str; 3] = [
    "0001-baseline",
    "0002-rename-mastra-tables",
    "0003-rename-stored-values",
];

/// Everything a dependent could notice about the public schema, one line per fact.
const CATALOG: &str = "
    SELECT 'table ' || relname FROM pg_class
        WHERE relnamespace = 'public'::regnamespace AND relkind IN ('r', 'p')
    UNION ALL SELECT concat_ws(' ', 'column', c.relname, attname, format_type(atttypid, atttypmod),
            attnotnull, attidentity, pg_get_expr(d.adbin, d.adrelid))
        FROM pg_attribute a JOIN pg_class c ON c.oid = attrelid
        LEFT JOIN pg_attrdef d ON d.adrelid = attrelid AND d.adnum = attnum
        WHERE c.relnamespace = 'public'::regnamespace AND c.relkind IN ('r', 'p')
          AND attnum > 0 AND NOT attisdropped
    UNION ALL SELECT concat_ws(' ', 'constraint', conrelid::regclass, conname, pg_get_constraintdef(oid))
        FROM pg_constraint WHERE connamespace = 'public'::regnamespace
    UNION ALL SELECT 'index ' || indexdef FROM pg_indexes WHERE schemaname = 'public'
    UNION ALL SELECT 'sequence ' || relname FROM pg_class
        WHERE relnamespace = 'public'::regnamespace AND relkind = 'S'
    UNION ALL SELECT 'function ' || pg_get_functiondef(p.oid) FROM pg_proc p
        WHERE pronamespace = 'public'::regnamespace AND prokind = 'f'
          AND NOT EXISTS (SELECT 1 FROM pg_depend
                          WHERE classid = 'pg_proc'::regclass AND objid = p.oid AND deptype = 'e')
    UNION ALL SELECT 'trigger ' || pg_get_triggerdef(t.oid) || t.tgenabled::text FROM pg_trigger t
        JOIN pg_class c ON c.oid = tgrelid
        WHERE NOT tgisinternal AND c.relnamespace = 'public'::regnamespace";

struct Server {
    db: ReplayDb,
    admin: PgConnection,
}

impl Server {
    async fn start() -> Result<Self, Box<dyn Error>> {
        let db = ReplayDb::start(ToolPaths::from_path()?).await?;
        let admin = PgConnection::connect(&db.url()).await?;
        Ok(Self { db, admin })
    }

    async fn database(&mut self, name: &str) -> Result<PgConnection, Box<dyn Error>> {
        sqlx::raw_sql(&format!("CREATE DATABASE {name}"))
            .execute(&mut self.admin)
            .await?;
        self.connect(name).await
    }

    async fn connect(&self, name: &str) -> Result<PgConnection, Box<dyn Error>> {
        let options = PgConnectOptions::from_str(&self.db.url())?.database(name);
        Ok(PgConnection::connect_with(&options).await?)
    }

    fn url(&self, userinfo: &str, database: &str) -> String {
        format!(
            "postgres://{userinfo}@127.0.0.1:{}/{database}?sslmode=disable",
            self.db.port()
        )
    }
}

async fn run(connection: &mut PgConnection, sql: &str) -> Result<(), sqlx::Error> {
    sqlx::raw_sql(sql).execute(connection).await?;
    Ok(())
}

async fn catalog(connection: &mut PgConnection) -> Result<BTreeSet<String>, sqlx::Error> {
    let facts: Vec<String> = sqlx::query_scalar(CATALOG).fetch_all(connection).await?;
    Ok(facts
        .into_iter()
        // PostgreSQL shortened this generated name differently for the longer table name.
        .map(|fact| {
            fact.replace(
                "scarlett_experiment_scorer_jobs_resultId_experimentId_itemId_fk ",
                "scarlett_experiment_scorer_jo_resultId_experimentId_itemId_fkey ",
            )
        })
        .collect())
}

/// Reading a dumped CHECK back drops redundant parentheses.
fn without_parentheses(facts: BTreeSet<String>) -> BTreeSet<String> {
    facts
        .into_iter()
        .map(|fact| fact.replace(['(', ')'], ""))
        .collect()
}

async fn ledger(connection: &mut PgConnection) -> Result<Vec<(i32, String, String)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT sequence, name, applied_at::text || checksum || server_version
         FROM scarlett_schema_upgrades ORDER BY sequence",
    )
    .fetch_all(connection)
    .await
}

/// What the current code creates when it starts on an old database without the rename step.
async fn start_without_rename(connection: &mut PgConnection) -> TestResult {
    let mut transaction = connection.begin().await?;
    super::apply(&mut transaction, &sources::statements()).await?;
    scarlett_runtime::pg::responses_lineage::ensure_schema_in(&mut transaction).await?;
    scarlett_runtime::pg::controller_turn_budget::ensure_schema_in(&mut transaction).await?;
    transaction.commit().await?;
    Ok(())
}

/// Reads the sample rows through the current names, and proves that the keys and triggers
/// which came with them still act.
async fn assert_old_rows_work(connection: &mut PgConnection) -> TestResult {
    let messages: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT t.title, m.id, m.content::jsonb #>> '{parts,0,text}' FROM scarlett_messages m
         JOIN scarlett_threads t ON t.id = m.thread_id WHERE t.id = 'thread-1' ORDER BY m.id",
    )
    .fetch_all(&mut *connection)
    .await?;
    let expected = [("First", "answer", "hi there"), ("First", "question", "hello")]
        .map(|(title, id, content)| (title.to_owned(), id.to_owned(), content.to_owned()));
    assert_eq!(messages, expected);
    let counts: (i64, i64, i64, String) = sqlx::query_as(
        r#"SELECT (SELECT count(*) FROM scarlett_threads),
                  (SELECT count(*) FROM scarlett_responses JOIN scarlett_response_members USING (response_id)),
                  (SELECT count(*) FROM scarlett_provider_accounts
                   JOIN scarlett_tool_provider_connections USING ("authorId", "providerId", "connectionId")),
                  (SELECT "operationTimeout"::text FROM scarlett_workspace_versions)"#,
    )
    .fetch_one(&mut *connection)
    .await?;
    assert_eq!(counts, (2, 2, 1, "45000".to_owned()));

    let mut transaction = connection.begin().await?;
    // The lineage trigger body names the tables, so it fails if it still uses the old names.
    sqlx::query("UPDATE scarlett_messages SET thread_id = 'thread-2' WHERE id = 'answer'")
        .execute(&mut *transaction)
        .await?;
    sqlx::query("DELETE FROM scarlett_tool_provider_connections")
        .execute(&mut *transaction)
        .await?;
    let left: (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM scarlett_responses), (SELECT count(*) FROM scarlett_provider_accounts)",
    )
    .fetch_one(&mut *transaction)
    .await?;
    assert_eq!(left, (0, 0));
    transaction.rollback().await?;
    Ok(())
}

async fn assert_same_schema_as_fresh(
    server: &mut Server,
    upgraded: &mut PgConnection,
) -> TestResult {
    let mut fresh = server.database("fresh").await?;
    ensure_public_schema(&mut fresh).await?;
    let wanted = catalog(&mut fresh).await?;
    let actual = catalog(upgraded).await?;
    let missing: Vec<_> = wanted.difference(&actual).collect();
    assert!(missing.is_empty(), "missing after the upgrade: {missing:#?}");
    let old: Vec<_> = actual.iter().filter(|fact| fact.contains("mastra")).collect();
    assert!(old.is_empty(), "old names left after the upgrade: {old:#?}");
    Ok(())
}

#[tokio::test]
async fn upgrades_a_populated_database_from_before_the_table_rename() -> TestResult {
    let mut server = Server::start().await?;
    let mut db = server.database("old").await?;
    run(&mut db, OLD_SCHEMA).await?;
    run(&mut db, OLD_ROWS).await?;

    assert_eq!(
        ensure_public_schema(&mut db).await?,
        StartupSchemaOutcome::AlreadyPresent { altered: 0 }
    );
    assert_old_rows_work(&mut db).await?;
    assert_same_schema_as_fresh(&mut server, &mut db).await?;
    let steps = ledger(&mut db).await?;
    assert_eq!(
        steps.iter().map(|step| step.1.as_str()).collect::<Vec<_>>(),
        STEPS
    );

    let before = catalog(&mut db).await?;
    ensure_public_schema(&mut db).await?;
    assert_eq!(catalog(&mut db).await?, before);
    assert_eq!(ledger(&mut db).await?, steps);
    assert_old_rows_work(&mut db).await?;
    db.close().await?;
    server.db.stop().await?;
    Ok(())
}

#[tokio::test]
async fn recovers_a_database_that_already_has_empty_new_tables() -> TestResult {
    let mut server = Server::start().await?;
    let mut db = server.database("half").await?;
    run(&mut db, OLD_SCHEMA).await?;
    run(&mut db, OLD_ROWS).await?;
    start_without_rename(&mut db).await?;
    // One pair the other way round: the operator already works with the new table.
    run(
        &mut db,
        "INSERT INTO scarlett_resources (id, \"createdAt\", \"updatedAt\") VALUES ('new', now(), now())",
    )
    .await?;

    ensure_public_schema(&mut db).await?;
    assert_old_rows_work(&mut db).await?;
    let resource: String = sqlx::query_scalar("SELECT id FROM scarlett_resources")
        .fetch_one(&mut db)
        .await?;
    assert_eq!(resource, "new");
    assert_same_schema_as_fresh(&mut server, &mut db).await?;
    db.close().await?;

    // An old database from before response lineage has no such table, function or trigger.
    let mut db = server.database("older").await?;
    run(&mut db, OLD_SCHEMA).await?;
    run(
        &mut db,
        "DROP TABLE mastra_response_members, mastra_responses;
         DROP FUNCTION mastra_retire_response_membership CASCADE;
         INSERT INTO mastra_threads (id, \"resourceId\", title, \"createdAt\", \"updatedAt\")
             VALUES ('kept', 'owner', 'Kept', now(), now());
         INSERT INTO mastra_messages (id, thread_id, content, role, type, \"createdAt\")
             VALUES ('kept', 'kept', 'text', 'user', 'v2', now())",
    )
    .await?;
    start_without_rename(&mut db).await?;
    ensure_public_schema(&mut db).await?;
    let kept: String = sqlx::query_scalar(
        "SELECT title FROM scarlett_threads t JOIN scarlett_messages m ON m.thread_id = t.id",
    )
    .fetch_one(&mut db)
    .await?;
    assert_eq!(kept, "Kept");
    db.close().await?;
    server.db.stop().await?;
    Ok(())
}

#[tokio::test]
async fn rewrites_only_rows_with_old_values_and_keeps_newer_ones() -> TestResult {
    const VERSIONS: &str = "SELECT id, xmin::text FROM scarlett_messages
        UNION ALL SELECT id, xmin::text FROM scarlett_threads ORDER BY id";
    let mut server = Server::start().await?;
    let mut db = server.database("stored").await?;
    run(&mut db, OLD_SCHEMA).await?;
    run(&mut db, OLD_ROWS).await?;
    run(
        &mut db,
        r#"INSERT INTO mastra_threads (id, "resourceId", title, metadata, "createdAt", "updatedAt")
           VALUES ('both', 'local', 'Both', '{"mastra":{"om":{"currentTask":"old"},"stateSignals":{"a":1}},
                                              "scarlett":{"om":{"currentTask":"new"}}}', now(), now()),
                  ('list', 'local', 'List', '["mastra"]', now(), now());
           INSERT INTO mastra_messages (id, thread_id, content, role, type, "createdAt") VALUES
               ('plain', 'both', 'not JSON "mastra"', 'user', 'v2', now()),
               ('nul', 'both', '{"parts":[{"type":"text","text":"a\u0000b"}],"metadata":{"mastra":{"x":1}}}',
                'user', 'v2', now())"#,
    )
    .await?;
    let before: Vec<(String, String)> =
        sqlx::query_as(&VERSIONS.replace("scarlett_", "mastra_")).fetch_all(&mut db).await?;
    ensure_public_schema(&mut db).await?;
    let after: Vec<(String, String)> = sqlx::query_as(VERSIONS).fetch_all(&mut db).await?;
    let changed: Vec<_> = before
        .iter()
        .zip(&after)
        .filter(|(old, new)| old != new)
        .map(|(old, _)| old.0.as_str())
        .collect();
    assert_eq!(changed, ["answer", "both", "nul", "thread-2", "typed", "worked"]);
    let both: serde_json::Value =
        sqlx::query_scalar("SELECT metadata->'scarlett' FROM scarlett_threads WHERE id = 'both'")
            .fetch_one(&mut db)
            .await?;
    assert_eq!(both, serde_json::json!({"om":{"currentTask":"new"},"stateSignals":{"a":1}}));
    let nul: String = sqlx::query_scalar("SELECT content FROM scarlett_messages WHERE id = 'nul'")
        .fetch_one(&mut db)
        .await?;
    assert_eq!(
        nul,
        r#"{"parts":[{"type":"text","text":"a\u0000b"}],"metadata":{"scarlett":{"x":1}}}"#
    );

    // The step is recorded, so another start leaves every row alone.
    ensure_public_schema(&mut db).await?;
    let again: Vec<(String, String)> = sqlx::query_as(VERSIONS).fetch_all(&mut db).await?;
    assert_eq!(again, after);

    // An older server started by mistake fills its own tables. Those rows need the step too.
    run(
        &mut db,
        r#"DELETE FROM scarlett_prompt_blocks;
           CREATE TABLE mastra_prompt_blocks (LIKE scarlett_prompt_blocks INCLUDING ALL);
           INSERT INTO mastra_prompt_blocks (id, status, metadata, "createdAt", "updatedAt")
               VALUES ('late', 'draft', '{"mastra.resourceId":"local"}', now(), now())"#,
    )
    .await?;
    ensure_public_schema(&mut db).await?;
    let late: serde_json::Value = sqlx::query_scalar("SELECT metadata FROM scarlett_prompt_blocks")
        .fetch_one(&mut db)
        .await?;
    assert_eq!(late, serde_json::json!({"scarlett.resourceId":"local"}));
    db.close().await?;
    server.db.stop().await?;
    Ok(())
}

#[tokio::test]
async fn renames_reserved_context_keys_only_where_the_server_wrote_them() -> TestResult {
    use serde_json::{Value, json};
    // Each value names old and new keys in text that belongs to the user.
    let result = json!({"text":"grep found mastra__resourceId in old.ts, not scarlett__threadId",
        "mastra__resourceId":["mastra__user",{"requestContextPath":"mastra__resourceId"}],
        "step":"processor:mastracode-account-start-notice","requestContext":{"mastra__user":1}});
    let context = |prefix: &str| {
        json!({format!("{prefix}__resourceId"):"local", format!("{prefix}__messageAuthor"):{"id":"local"},
            "mine":{"mastra__resourceId":"x","list":["mastra__user",{"mastra__user":1}]},
            "text":"mastra__resourceId", "mastra__unknown":true})
    };
    let graph = |prefix: &str| {
        let map = json!({
            "text":{"template":format!("${{requestContext.{prefix}__resourceId}} and ${{requestContext.{prefix}__resourceIds}} said mastra__resourceId, ${{inputData.mastra__user}}")},
            "path":{"requestContextPath":format!("{prefix}__user.id")},
            "literal":{"value":{"requestContextPath":"mastra__resourceId","n":1}},
            "input":{"path":"mastra__resourceId","initData":true}
        }).to_string();
        // Only an exact reserved name is one of the server's.
        let map = map.replace("scarlett__resourceIds", "mastra__resourceIds");
        json!([
            {"type":"conditional","id":"mastra__user","predicates":[{"op":"and","args":[
                {"op":"exists","path":format!("requestContext.{prefix}__threadId")},
                {"op":"not","arg":{"op":"eq","left":{"path":format!("requestContext.{prefix}__user.id")},
                    "right":{"literal":"requestContext.mastra__user.id"}}},
                {"op":"in","value":{"path":"inputData.mastra__user"},"set":["requestContext.mastra__user"]}]}],
             "steps":[{"type":"mapping","id":"map","mapConfig":map}]},
            {"type":"loop","id":"loop","loopType":"dountil",
             "predicate":{"op":"truthy","value":{"path":format!("requestContext.{prefix}__isStudio")}},
             "step":{"type":"parallel","id":"both","steps":[{"type":"mapping","id":"map2","mapConfig":map}]}}
        ])
    };
    let path = |prefix: &str| {
        json!(["processor:task-state", format!("processor:{prefix}code-account-start-notice")])
    };
    let processors = |prefix: &str| {
        json!([{"type":"step","step":{"id":format!("processor:{prefix}code-account-start-notice"),
            "component":"PROCESSOR","canSuspend":false}}])
    };
    let rows = |prefix: &str| {
        json!({
            "run":{"requestContext":context(prefix),"serializedStepGraph":graph(prefix),
                   "result":result,"error":result},
            "processed":{"requestContext":{},"serializedStepGraph":processors(prefix),
                   "stepExecutionPath":path(prefix),"result":result},
            "snapshot":{"requestContext":context(prefix),"serializedStepGraph":processors(prefix),
                   "stepExecutionPath":path(prefix),"context":{"input":result,
                       format!("processor:{prefix}code-account-start-notice"):{"output":result}}},
            "graph":graph(prefix),
            "schedule":[{"cron":"0 * * * *","inputData":result,"requestContext":context(prefix)}],
            "target":{"type":"workflow","workflowId":"w","inputData":result,"requestContext":context(prefix)},
            "item":context(prefix),
            // Per key: a new one that is already there wins, and its old twin stays.
            "both":{"mastra__resourceId":"old","scarlett__resourceId":"new",
                    format!("{prefix}__threadId"):"t"},
            "text":{"note":"mastra__resourceId"}
        })
    };
    const READ: &str = r#"SELECT jsonb_build_object(
        'run', (SELECT header FROM {p}workflow_runs WHERE run_id = 'run'),
        'processed', (SELECT header FROM {p}workflow_runs WHERE run_id = 'done'),
        'snapshot', (SELECT snapshot FROM {p}workflow_snapshot),
        'graph', (SELECT graph FROM {p}workflow_definitions),
        'schedule', (SELECT schedule FROM {p}workflow_definitions),
        'target', (SELECT target FROM {p}schedules),
        'item', (SELECT "requestContext" FROM {p}dataset_items WHERE id = 'item'),
        'both', (SELECT "requestContext" FROM {p}dataset_items WHERE id = 'both'),
        'text', (SELECT "requestContext" FROM {p}dataset_items WHERE id = 'text'))"#;

    let mut server = Server::start().await?;
    let mut db = server.database("context").await?;
    run(&mut db, OLD_SCHEMA).await?;
    let old = rows("mastra");
    for sql in [
        r#"INSERT INTO mastra_workflow_runs (workflow_name, run_id, status, header, "lastSeq", "startStateSeq",
               "stateShared", "stateSeq", "statePatchCount", "statePatchBytes", "runToken", "createdAt", "updatedAt")
           SELECT name, id, 'success', header, 0, 0, false, 0, 0, 0, 't', now(), now()
           FROM (VALUES ('mine', 'run', $1::jsonb->'run'),
                        ('code-agent-input-processor', 'done', $1::jsonb->'processed')) v(name, id, header)"#,
        r#"INSERT INTO mastra_workflow_snapshot (workflow_name, run_id, snapshot, "createdAt", "updatedAt")
           VALUES ('code-agent-input-processor', 'done', $1::jsonb->'snapshot', now(), now())"#,
        r#"INSERT INTO mastra_workflow_definitions
               (id, "inputSchema", "outputSchema", graph, schedule, status, source, "createdAt", "updatedAt")
           VALUES ('w', '{}', '{}', $1::jsonb->'graph', $1::jsonb->'schedule', 'active', 'stored', now(), now())"#,
        "INSERT INTO mastra_schedules (id, target, cron, status, next_fire_at, created_at, updated_at)
         VALUES ('s', $1::jsonb->'target', '0 * * * *', 'active', 1, 1, 1)",
        r#"INSERT INTO mastra_dataset_items
               (id, "datasetId", "datasetVersion", "isDeleted", input, "requestContext", "createdAt", "updatedAt")
           SELECT id, 'd', 1, false, $1::jsonb->'target', $1::jsonb->id, now(), now()
           FROM unnest(ARRAY['item', 'both', 'text']) AS id"#,
    ] {
        sqlx::query(sql).bind(&old).execute(&mut db).await?;
    }
    let stored: Value = sqlx::query_scalar(&READ.replace("{p}", "mastra_"))
        .fetch_one(&mut db)
        .await?;
    assert_eq!(stored, old);

    ensure_public_schema(&mut db).await?;
    let upgraded: Value = sqlx::query_scalar(&READ.replace("{p}", "scarlett_"))
        .fetch_one(&mut db)
        .await?;
    let wanted = rows("scarlett");
    for (name, value) in wanted.as_object().ok_or("rows")? {
        assert_eq!(&upgraded[name], value, "{name}");
    }
    let input: Value = sqlx::query_scalar("SELECT input FROM scarlett_dataset_items WHERE id = 'item'")
        .fetch_one(&mut db)
        .await?;
    assert_eq!(input, old["target"]);
    db.close().await?;
    server.db.stop().await?;
    Ok(())
}

#[tokio::test]
async fn refuses_when_old_and_new_tables_both_hold_rows() -> TestResult {
    let mut server = Server::start().await?;
    let mut db = server.database("two_copies").await?;
    run(&mut db, OLD_SCHEMA).await?;
    run(&mut db, OLD_ROWS).await?;
    start_without_rename(&mut db).await?;
    run(
        &mut db,
        "INSERT INTO scarlett_threads (id, \"resourceId\", title, \"createdAt\", \"updatedAt\")
         VALUES ('thread-1', 'owner', 'Newer', now(), now())",
    )
    .await?;
    let before = catalog(&mut db).await?;

    let error = ensure_public_schema(&mut db)
        .await
        .err()
        .ok_or("the upgrade must be refused")?;
    assert!(
        matches!(&error, StartupSchemaError::BothTablesPopulated { tables }
            if tables == "mastra_threads and scarlett_threads"),
        "{error}"
    );
    assert!(error.to_string().contains("mastra_threads and scarlett_threads"));
    assert_eq!(catalog(&mut db).await?, before);
    let titles: (String, String) = sqlx::query_as(
        "SELECT o.title, n.title FROM mastra_threads o JOIN scarlett_threads n USING (id)",
    )
    .fetch_one(&mut db)
    .await?;
    assert_eq!(titles, ("First".to_owned(), "Newer".to_owned()));
    db.close().await?;
    server.db.stop().await?;
    Ok(())
}

#[tokio::test]
async fn refuses_a_database_with_an_unknown_or_changed_upgrade() -> TestResult {
    let mut server = Server::start().await?;
    let mut db = server.database("newer").await?;
    ensure_public_schema(&mut db).await?;
    for change in [
        "DELETE FROM scarlett_schema_upgrades",
        "UPDATE scarlett_schema_upgrades SET checksum = ''",
        "TRUNCATE scarlett_schema_upgrades",
    ] {
        let error = run(&mut db, change).await.err().ok_or("must be append-only")?;
        assert!(error.to_string().contains("append-only"), "{error}");
    }
    run(
        &mut db,
        "INSERT INTO scarlett_schema_upgrades (name, checksum, server_version)
             VALUES ('9999-future', 'x', '99.0.0');
         DROP TABLE factory_manual_run_consents",
    )
    .await?;
    let error = ensure_public_schema(&mut db)
        .await
        .err()
        .ok_or("a newer database must be refused")?;
    assert!(matches!(&error, StartupSchemaError::NewerDatabase { .. }));
    let message = error.to_string();
    assert!(message.contains("9999-future") && message.contains("99.0.0"), "{message}");
    let recreated: bool =
        sqlx::query_scalar("SELECT to_regclass('factory_manual_run_consents') IS NOT NULL")
            .fetch_one(&mut db)
            .await?;
    assert!(!recreated, "a refused start must not change the schema");
    db.close().await?;

    let mut db = server.database("changed").await?;
    ensure_public_schema(&mut db).await?;
    run(
        &mut db,
        "ALTER TABLE scarlett_schema_upgrades DISABLE TRIGGER USER;
         UPDATE scarlett_schema_upgrades SET checksum = 'x' WHERE name = '0001-baseline'",
    )
    .await?;
    let error = ensure_public_schema(&mut db)
        .await
        .err()
        .ok_or("a changed upgrade must be refused")?;
    assert!(matches!(&error, StartupSchemaError::ChangedUpgrade { step, .. } if step == "0001-baseline"));
    db.close().await?;
    server.db.stop().await?;
    Ok(())
}

#[tokio::test]
async fn an_up_to_date_database_adopts_the_ledger_without_other_changes() -> TestResult {
    let mut server = Server::start().await?;
    let mut db = server.database("current").await?;
    assert_eq!(
        ensure_public_schema(&mut db).await?,
        StartupSchemaOutcome::Created { altered: 0 }
    );
    let fresh = catalog(&mut db).await?;
    run(
        &mut db,
        "DROP TABLE scarlett_schema_upgrades; DROP FUNCTION scarlett_schema_upgrades_append_only",
    )
    .await?;
    // A table of the operator's own that only looks like one of ours.
    run(&mut db, "CREATE TABLE mastra_reports (id text)").await?;
    assert_eq!(
        ensure_public_schema(&mut db).await?,
        StartupSchemaOutcome::AlreadyPresent { altered: 0 }
    );
    let adopted = catalog(&mut db).await?;
    let added: Vec<_> = adopted.symmetric_difference(&fresh).cloned().collect();
    assert_eq!(added, ["column mastra_reports id text f ", "table mastra_reports"]);
    assert_eq!(ledger(&mut db).await?.len(), STEPS.len());
    db.close().await?;
    server.db.stop().await?;
    Ok(())
}

#[tokio::test]
async fn a_blocked_upgrade_fails_with_a_message_and_changes_nothing() -> TestResult {
    let mut server = Server::start().await?;
    let mut db = server.database("blocked").await?;
    run(&mut db, OLD_SCHEMA).await?;
    run(&mut db, OLD_ROWS).await?;
    let before = catalog(&mut db).await?;
    let mut other = server.connect("blocked").await?;
    let mut reader = other.begin().await?;
    sqlx::query("SELECT id FROM mastra_threads")
        .fetch_all(&mut *reader)
        .await?;

    let error = initialize(&mut db, "200ms")
        .await
        .err()
        .ok_or("the upgrade must not wait for ever")?;
    let StartupSchemaError::Database(sqlx::Error::Database(database)) = &error else {
        return Err(format!("unexpected error: {error}").into());
    };
    assert_eq!(database.code().as_deref(), Some("55P03"));
    let message = super::explain(error).to_string();
    assert!(message.contains("waiting for a lock"), "{message}");
    assert_eq!(catalog(&mut db).await?, before);

    reader.rollback().await?;
    ensure_public_schema(&mut db).await?;
    assert_old_rows_work(&mut db).await?;
    // The timeout belongs to the upgrade and must not follow the connection into the pool.
    let timeout: String = sqlx::query_scalar("SHOW lock_timeout").fetch_one(&mut db).await?;
    assert_eq!(timeout, "0");

    let pool = sqlx::PgPool::connect(&server.url("factory", "blocked")).await?;
    let ddl = super::startup_ddl_pool(&pool).await?;
    let timeout: String = sqlx::query_scalar("SHOW lock_timeout").fetch_one(&ddl).await?;
    assert_eq!(timeout, "30s");
    ddl.close().await;
    pool.close().await;
    other.close().await?;
    db.close().await?;
    server.db.stop().await?;
    Ok(())
}

fn script(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../scripts")
        .join(name)
}

fn output_text(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

#[tokio::test]
async fn a_backup_restores_every_row_and_refuses_a_used_or_damaged_target() -> TestResult {
    // The password needs decoding, and none of it may be shown anywhere.
    const ROLE: &str = "CREATE ROLE operator LOGIN PASSWORD 's3cret @/%\\x41''q'";
    const USERINFO: &str = "operator:s3cret%20%40%2F%25%5Cx41%27q";
    let mut server = Server::start().await?;
    run(&mut server.admin, ROLE).await?;
    for name in ["source", "target"] {
        run(&mut server.admin, &format!("CREATE DATABASE {name} OWNER operator")).await?;
    }
    let hba = server.db.data_dir().join("pg_hba.conf");
    let rules = std::fs::read_to_string(&hba)?;
    std::fs::write(&hba, format!("host all operator 127.0.0.1/32 scram-sha-256\n{rules}"))?;
    run(&mut server.admin, "SELECT pg_reload_conf()").await?;

    let mut source = PgConnection::connect(&server.url(USERINFO, "source")).await?;
    run(&mut source, OLD_SCHEMA).await?;
    run(&mut source, OLD_ROWS).await?;
    ensure_public_schema(&mut source).await?;
    let wanted = without_parentheses(catalog(&mut source).await?);
    let wanted_ledger = ledger(&mut source).await?;
    source.close().await?;

    let directory = tempfile::tempdir()?;
    let work = directory.path().join("back up");
    let arguments = directory.path().join("arguments");
    let tools = directory.path().join("tools");
    std::fs::create_dir(&tools)?;
    for tool in ["pg_dump", "pg_restore", "psql"] {
        let real = std::env::split_paths(&std::env::var_os("PATH").ok_or("PATH")?)
            .map(|path| path.join(tool))
            .find(|path| path.is_file())
            .ok_or_else(|| format!("{tool} is not installed"))?;
        let shim = tools.join(tool);
        std::fs::write(
            &shim,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$0 $*\" >>'{}'\nexec '{}' \"$@\"\n",
                arguments.display(),
                real.display()
            ),
        )?;
        std::fs::set_permissions(&shim, std::fs::Permissions::from_mode(0o700))?;
    }
    let path = format!("{}:{}", tools.display(), std::env::var("PATH")?);
    let command = |name: &str| {
        let mut command = std::process::Command::new(script(name));
        command.env("PATH", &path).env_remove("DATABASE_URL");
        command
    };

    // The file form must be read as data: executing the first line would create a file.
    let env_file = directory.path().join("native env");
    let executed = directory.path().join("executed");
    std::fs::write(
        &env_file,
        format!(
            "OTHER=$(touch '{}')\nFACTORY_CREDENTIAL_ENCRYPTION_KEY=never-print-this\nDATABASE_URL=\"{}\"\n",
            executed.display(),
            server.url(USERINFO, "source")
        ),
    )?;
    let backup = command("backup-native.sh")
        .arg("--env-file")
        .arg(&env_file)
        .arg(&work)
        .output()?;
    let backup_text = output_text(&backup);
    assert!(backup.status.success(), "{backup_text}");
    assert!(backup_text.contains("FACTORY_CREDENTIAL_ENCRYPTION_KEY"));
    assert!(!backup_text.contains("never-print-this"));
    assert!(!executed.exists());
    let mut files: Vec<PathBuf> = std::fs::read_dir(&work)?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<Result<_, _>>()?;
    files.sort();
    let [dump, checksum] = files.as_slice() else {
        return Err(format!("expected a dump and its checksum, got {files:?}").into());
    };
    assert_eq!(std::fs::metadata(&work)?.permissions().mode() & 0o777, 0o700);
    for file in [dump, checksum] {
        assert_eq!(std::fs::metadata(file)?.permissions().mode() & 0o777, 0o600);
    }

    let restore = |replace: bool, dump: &Path| {
        let mut command = command("restore-native.sh");
        command.env("DATABASE_URL", server.url(USERINFO, "target"));
        if replace {
            command.arg("--replace-existing-data");
        }
        command.arg(dump).output()
    };
    let damaged = work.join("damaged.dump");
    let mut bytes = std::fs::read(dump)?;
    let last = bytes.last_mut().ok_or("the dump is empty")?;
    *last ^= 1;
    std::fs::write(&damaged, bytes)?;
    std::fs::copy(checksum, work.join("damaged.dump.sha256"))?;
    let refused = restore(false, &damaged)?;
    assert!(!refused.status.success());
    assert!(output_text(&refused).contains("does not match its checksum"));

    let restored = restore(false, dump)?;
    assert!(restored.status.success(), "{}", output_text(&restored));
    let mut target = PgConnection::connect(&server.url(USERINFO, "target")).await?;
    assert_eq!(without_parentheses(catalog(&mut target).await?), wanted);
    assert_eq!(ledger(&mut target).await?, wanted_ledger);
    assert_old_rows_work(&mut target).await?;
    ensure_public_schema(&mut target).await?;
    run(&mut target, "UPDATE scarlett_threads SET title = 'Changed'; CREATE TABLE later (id text)").await?;

    let busy = restore(true, dump)?;
    assert!(!busy.status.success());
    assert!(output_text(&busy).contains("in use by 1 other session"), "{}", output_text(&busy));
    target.close().await?;
    let occupied = restore(false, dump)?;
    assert!(!occupied.status.success());
    assert!(output_text(&occupied).contains("is not empty"), "{}", output_text(&occupied));
    let mut target = PgConnection::connect(&server.url(USERINFO, "target")).await?;
    let title: String = sqlx::query_scalar("SELECT title FROM scarlett_threads LIMIT 1")
        .fetch_one(&mut target)
        .await?;
    assert_eq!(title, "Changed");
    target.close().await?;

    let replaced = restore(true, dump)?;
    assert!(replaced.status.success(), "{}", output_text(&replaced));
    let mut target = PgConnection::connect(&server.url(USERINFO, "target")).await?;
    assert_eq!(without_parentheses(catalog(&mut target).await?), wanted);
    assert_old_rows_work(&mut target).await?;
    target.close().await?;

    let seen = std::fs::read_to_string(&arguments)?
        + &[&backup, &refused, &restored, &busy, &occupied, &replaced]
            .map(output_text)
            .concat();
    assert!(seen.contains("pg_dump") && seen.contains("operator@127.0.0.1"), "{seen}");
    assert!(!seen.contains("s3cret"), "the password was exposed");
    server.db.stop().await?;
    Ok(())
}

/// Runs a script against a database whose owner is an ordinary role.
struct Scripts {
    url: String,
    path: std::ffi::OsString,
}

impl Scripts {
    fn run(&self, name: &str, arguments: &[&std::ffi::OsStr]) -> std::io::Result<Output> {
        std::process::Command::new(script(name))
            .env("DATABASE_URL", &self.url)
            .env("PATH", &self.path)
            .args(arguments)
            .output()
    }
}

#[tokio::test]
async fn an_ordinary_owner_restores_a_database_with_pgvector() -> TestResult {
    let mut server = Server::start().await?;
    run(&mut server.admin, "CREATE ROLE operator LOGIN").await?;
    let path = std::env::var_os("PATH").ok_or("PATH")?;
    for name in ["source", "target", "bare"] {
        run(&mut server.admin, &format!("CREATE DATABASE {name} OWNER operator")).await?;
        // Only an administrator may create it: pgvector 0.6 is not a trusted extension.
        if name != "bare" {
            let mut admin = server.connect(name).await?;
            run(&mut admin, "CREATE EXTENSION vector").await?;
            admin.close().await?;
        }
    }
    let on = |name: &str| Scripts {
        url: server.url("operator", name),
        path: path.clone(),
    };
    let mut source = PgConnection::connect(&on("source").url).await?;
    let superuser: String = sqlx::query_scalar("SHOW is_superuser").fetch_one(&mut source).await?;
    assert_eq!(superuser, "off");
    ensure_public_schema(&mut source).await?;
    run(
        &mut source,
        "CREATE TABLE recall (id text PRIMARY KEY, embedding vector(3));
         INSERT INTO recall VALUES ('a', '[1,2,3]')",
    )
    .await?;
    let wanted = without_parentheses(catalog(&mut source).await?);
    source.close().await?;

    let directory = tempfile::tempdir()?;
    let backup = on("source").run("backup-native.sh", &[directory.path().as_os_str()])?;
    assert!(backup.status.success(), "{}", output_text(&backup));
    let dump = std::fs::read_dir(directory.path())?
        .filter_map(|entry| Some(entry.ok()?.path()))
        .find(|path| path.extension().is_some_and(|extension| extension == "dump"))
        .ok_or("no dump was written")?;
    let replace = std::ffi::OsStr::new("--replace-existing-data");

    let extension = "SELECT oid::bigint FROM pg_extension WHERE extname = 'vector'";
    let mut admin = server.connect("target").await?;
    let installed: i64 = sqlx::query_scalar(extension).fetch_one(&mut admin).await?;
    admin.close().await?;
    for round in 0..2 {
        // The first target holds only the extension, the second also a changed copy.
        let arguments = if round == 0 {
            vec![dump.as_os_str()]
        } else {
            vec![replace, dump.as_os_str()]
        };
        let restored = on("target").run("restore-native.sh", &arguments)?;
        assert!(restored.status.success(), "{}", output_text(&restored));
        let mut target = PgConnection::connect(&on("target").url).await?;
        assert_eq!(without_parentheses(catalog(&mut target).await?), wanted);
        let nearest: String =
            sqlx::query_scalar("SELECT id FROM recall ORDER BY embedding <-> '[1,2,3]' LIMIT 1")
                .fetch_one(&mut target)
                .await?;
        assert_eq!(nearest, "a");
        let kept: i64 = sqlx::query_scalar(extension).fetch_one(&mut target).await?;
        assert_eq!(kept, installed, "the extension was recreated");
        ensure_public_schema(&mut target).await?;
        run(
            &mut target,
            "CREATE SCHEMA extra; CREATE TABLE extra.t (id text); CREATE TYPE mood AS ENUM ('up');
             CREATE DOMAIN short AS text; CREATE VIEW recalled AS SELECT id FROM recall;
             CREATE FUNCTION one(vector) RETURNS mood LANGUAGE sql AS $$ SELECT 'up'::mood $$",
        )
        .await?;
        target.close().await?;
        let occupied = on("target").run("restore-native.sh", &[dump.as_os_str()])?;
        assert!(output_text(&occupied).contains("is not empty"), "{}", output_text(&occupied));
    }

    let missing = on("bare").run("restore-native.sh", &[dump.as_os_str()])?;
    assert!(!missing.status.success());
    assert!(
        output_text(&missing).contains("CREATE EXTENSION \"vector\""),
        "{}",
        output_text(&missing)
    );
    server.db.stop().await?;
    Ok(())
}

#[tokio::test]
async fn newer_tools_are_refused_and_cdpath_is_ignored() -> TestResult {
    let mut server = Server::start().await?;
    server.database("versions").await?.close().await?;
    let directory = tempfile::tempdir()?;
    let tools = directory.path().join("tools");
    std::fs::create_dir(&tools)?;
    let system = std::env::var_os("PATH").ok_or("PATH")?;
    let mut paths = vec![tools.clone()];
    paths.extend(std::env::split_paths(&system));
    let scripts = Scripts {
        url: server.url("factory", "versions"),
        path: std::env::join_paths(paths)?,
    };
    let backups = directory.path().join("backups");
    for tool in ["pg_dump", "pg_restore"] {
        let shim = tools.join(tool);
        std::fs::write(&shim, format!("#!/bin/sh\necho '{tool} (PostgreSQL) 99.1 (Test)'\n"))?;
        std::fs::set_permissions(&shim, std::fs::Permissions::from_mode(0o700))?;
        let refused = scripts.run("backup-native.sh", &[backups.as_os_str()])?;
        let text = output_text(&refused);
        assert!(!refused.status.success(), "{text}");
        assert!(text.contains(&format!("{tool} is version 99")), "{text}");
        assert!(!text.contains("verified"), "{text}");
        std::fs::remove_file(&shim)?;
    }
    let left = std::fs::read_dir(&backups).map_or(0, Iterator::count);
    assert_eq!(left, 0, "a refused backup left files behind");

    // The flush must be asked for the files, and then for the directory entries.
    let synced = directory.path().join("synced");
    let shim = tools.join("sync");
    std::fs::write(
        &shim,
        format!("#!/bin/sh\nprintf '%s\\n' \"$*\" >>'{}'\nexec /usr/bin/sync \"$@\"\n", synced.display()),
    )?;
    std::fs::set_permissions(&shim, std::fs::Permissions::from_mode(0o700))?;
    let run = |name: &str, argument: &std::ffi::OsStr| {
        std::process::Command::new(script(name))
            .current_dir(directory.path())
            .env("CDPATH", directory.path())
            .env("DATABASE_URL", &scripts.url)
            .env("PATH", &scripts.path)
            .arg(argument)
            .output()
    };
    let backup = run("backup-native.sh", "backups".as_ref())?;
    assert!(backup.status.success(), "{}", output_text(&backup));
    let synced = std::fs::read_to_string(synced)?;
    assert!(synced.contains(".dump.sha256") && synced.lines().count() == 2, "{synced}");
    let dump = std::fs::read_dir(&backups)?
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .find(|name| name.ends_with(".dump"))
        .ok_or("no dump was written")?;
    let restored = run("restore-native.sh", format!("backups/{dump}").as_ref())?;
    assert!(restored.status.success(), "{}", output_text(&restored));

    std::fs::write(tools.join("pg_restore"), "#!/bin/sh\necho 'pg_restore (PostgreSQL) 99.1'\n")?;
    std::fs::set_permissions(tools.join("pg_restore"), std::fs::Permissions::from_mode(0o700))?;
    let refused = run("restore-native.sh", format!("backups/{dump}").as_ref())?;
    assert!(output_text(&refused).contains("pg_restore is version 99"), "{}", output_text(&refused));
    server.db.stop().await?;
    Ok(())
}
