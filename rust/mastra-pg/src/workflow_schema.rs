//! Initialization and additive upgrade for PostgreSQL workflow storage.

use sqlx::{PgPool, Postgres, Transaction};

const SNAPSHOT: &str = "mastra_workflow_snapshot";
const RUNS: &str = "mastra_workflow_runs";
const ENTRIES: &str = "mastra_workflow_run_entries";
const OWNERS: &str = "mastra_workflow_run_owners";

/// Creates or upgrades the workflow tables in the adapter's fixed `public` schema.
pub async fn initialize_public_workflow_schema(pool: &PgPool) -> Result<(), sqlx::Error> {
    initialize_workflow_schema_in(pool, "public").await
}

/// Creates or upgrades workflow tables in a named PostgreSQL schema.
///
/// This is also used by integration tests to keep DDL isolated from shared schemas.
pub async fn initialize_workflow_schema_in(pool: &PgPool, schema: &str) -> Result<(), sqlx::Error> {
    if !valid_schema_name(schema) {
        return Err(sqlx::Error::Protocol(
            "invalid PostgreSQL schema identifier".into(),
        ));
    }
    let prefix = format!("\"{schema}\".");
    let snapshot = format!("{prefix}\"{SNAPSHOT}\"");
    let runs = format!("{prefix}\"{RUNS}\"");
    let entries = format!("{prefix}\"{ENTRIES}\"");
    let owners = format!("{prefix}\"{OWNERS}\"");

    let mut tx = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext('mastra_workflow_schema'), hashtext($1))")
        .bind(schema)
        .execute(&mut *tx)
        .await?;
    if schema != "public" {
        sqlx::query(&format!("CREATE SCHEMA IF NOT EXISTS \"{schema}\""))
            .execute(&mut *tx)
            .await?;
    }
    create_snapshot(&mut tx, &snapshot, schema).await?;
    create_runs(&mut tx, &runs).await?;
    create_entries(&mut tx, &entries).await?;
    sqlx::query(&format!(
        "CREATE TABLE IF NOT EXISTS {owners} (\"runId\" TEXT PRIMARY KEY NOT NULL, generation BIGINT NOT NULL, \"ownerId\" TEXT NOT NULL, \"leaseExpiresAt\" BIGINT, \"updatedAt\" BIGINT NOT NULL)"
    ))
    .execute(&mut *tx)
    .await?;
    create_default_indexes(&mut tx, schema, &snapshot, &runs, &entries).await?;
    tx.commit().await?;
    Ok(())
}

pub(crate) fn valid_schema_name(schema: &str) -> bool {
    !schema.is_empty()
        && schema.len() <= 63
        && schema
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
        && schema.as_bytes()[0].is_ascii_lowercase()
}

async fn create_snapshot(
    tx: &mut Transaction<'_, Postgres>,
    table: &str,
    schema: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(&format!(
        "CREATE TABLE IF NOT EXISTS {table} (workflow_name TEXT NOT NULL, run_id TEXT NOT NULL, \"resourceId\" TEXT, snapshot JSONB NOT NULL, \"createdAt\" TIMESTAMP NOT NULL, \"createdAtZ\" TIMESTAMPTZ DEFAULT NOW(), \"updatedAt\" TIMESTAMP NOT NULL, \"updatedAtZ\" TIMESTAMPTZ DEFAULT NOW())"
    ))
    .execute(&mut **tx)
    .await?;
    sqlx::query(&format!(
        "ALTER TABLE {table} ADD COLUMN IF NOT EXISTS \"resourceId\" TEXT, \
         ADD COLUMN IF NOT EXISTS \"createdAtZ\" TIMESTAMPTZ, \
         ADD COLUMN IF NOT EXISTS \"updatedAtZ\" TIMESTAMPTZ, \
         ALTER COLUMN \"createdAtZ\" SET DEFAULT NOW(), ALTER COLUMN \"updatedAtZ\" SET DEFAULT NOW()",
    ))
        .execute(&mut **tx)
        .await?;
    let constraint = "public_mastra_workflow_snapshot_workflow_name_run_id_key";
    sqlx::query(&format!(
        "DO $$ BEGIN IF NOT EXISTS (SELECT 1 FROM pg_constraint WHERE conname = '{constraint}' AND connamespace = (SELECT oid FROM pg_namespace WHERE nspname = '{schema}')) AND NOT EXISTS (SELECT 1 FROM pg_indexes WHERE indexname = '{constraint}' AND schemaname = '{schema}') THEN ALTER TABLE {table} ADD CONSTRAINT {constraint} UNIQUE (workflow_name, run_id); END IF; IF EXISTS (SELECT 1 FROM pg_index i JOIN pg_class c ON i.indexrelid = c.oid JOIN pg_namespace n ON c.relnamespace = n.oid WHERE c.relname = '{constraint}' AND n.nspname = '{schema}' AND NOT i.indisreplident) THEN ALTER TABLE {table} REPLICA IDENTITY USING INDEX {constraint}; END IF; END $$"
    ))
    .execute(&mut **tx)
    .await?;
    Ok(())
}

async fn create_runs(tx: &mut Transaction<'_, Postgres>, table: &str) -> Result<(), sqlx::Error> {
    sqlx::query(&format!(
        "CREATE TABLE IF NOT EXISTS {table} (workflow_name TEXT NOT NULL, run_id TEXT NOT NULL, \"resourceId\" TEXT, \"threadId\" TEXT, status TEXT NOT NULL, header JSONB NOT NULL, \"lastSeq\" INTEGER NOT NULL, \"startStateSeq\" INTEGER NOT NULL, \"stateShared\" BOOLEAN NOT NULL, \"stateSeq\" INTEGER NOT NULL, \"statePatchCount\" INTEGER NOT NULL, \"statePatchBytes\" INTEGER NOT NULL, \"stateBytes\" INTEGER, \"runToken\" TEXT NOT NULL, \"createdAt\" TIMESTAMP NOT NULL, \"createdAtZ\" TIMESTAMPTZ DEFAULT NOW(), \"updatedAt\" TIMESTAMP NOT NULL, \"updatedAtZ\" TIMESTAMPTZ DEFAULT NOW(), PRIMARY KEY (workflow_name, run_id))"
    ))
    .execute(&mut **tx)
    .await?;
    sqlx::query(&format!(
        "ALTER TABLE {table} ADD COLUMN IF NOT EXISTS \"stateSeq\" INTEGER NOT NULL DEFAULT 0, \
         ADD COLUMN IF NOT EXISTS \"statePatchCount\" INTEGER NOT NULL DEFAULT 0, \
         ADD COLUMN IF NOT EXISTS \"statePatchBytes\" INTEGER NOT NULL DEFAULT 0, \
         ADD COLUMN IF NOT EXISTS \"stateBytes\" INTEGER"
    ))
    .execute(&mut **tx)
    .await?;
    Ok(())
}

async fn create_entries(
    tx: &mut Transaction<'_, Postgres>,
    table: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(&format!(
        "CREATE TABLE IF NOT EXISTS {table} (workflow_name TEXT NOT NULL, run_id TEXT NOT NULL, seq INTEGER NOT NULL, kind TEXT NOT NULL, step_id TEXT, payload JSONB, first_seq INTEGER, PRIMARY KEY (workflow_name, run_id, seq))"
    ))
    .execute(&mut **tx)
    .await?;
    sqlx::query(&format!(
        "ALTER TABLE {table} ADD COLUMN IF NOT EXISTS first_seq INTEGER"
    ))
    .execute(&mut **tx)
    .await?;
    Ok(())
}

async fn create_default_indexes(
    tx: &mut Transaction<'_, Postgres>,
    schema: &str,
    snapshot: &str,
    runs: &str,
    entries: &str,
) -> Result<(), sqlx::Error> {
    let defs = [
        (
            "mastra_workflow_snapshot_name_createdat_idx",
            snapshot,
            "workflow_name, \"createdAt\" DESC",
        ),
        (
            "mastra_workflow_runs_name_createdat_idx",
            runs,
            "workflow_name, \"createdAt\" DESC",
        ),
        (
            "mastra_workflow_runs_name_status_createdat_idx",
            runs,
            "workflow_name, status, \"createdAt\" DESC",
        ),
        ("mastra_workflow_runs_threadid_idx", runs, "\"threadId\""),
        (
            "mastra_workflow_run_entries_step_idx",
            entries,
            "workflow_name, run_id, kind, step_id, seq",
        ),
    ];
    for (name, table, columns) in defs {
        sqlx::query(&format!(
            "CREATE INDEX IF NOT EXISTS \"{name}\" ON {table} ({columns})"
        ))
        .execute(&mut **tx)
        .await?;
    }
    sqlx::query(&format!(
        "CREATE INDEX IF NOT EXISTS mastra_workflow_run_entries_state_base_idx ON {entries} ((payload ->> 'workflowName'), (payload ->> 'runId')) WHERE kind = 'state-base'"
    ))
    .execute(&mut **tx)
    .await?;
    let snapshot_jsonb: bool = sqlx::query_scalar(
        "SELECT data_type = 'jsonb' FROM information_schema.columns WHERE table_schema = $1 AND table_name = $2 AND column_name = 'snapshot'",
    )
    .bind(schema)
    .bind(SNAPSHOT)
    .fetch_one(&mut **tx)
    .await?;
    if snapshot_jsonb {
        sqlx::query(&format!(
            "CREATE INDEX IF NOT EXISTS mastra_workflow_snapshot_name_status_createdat_idx ON {snapshot} (workflow_name, (snapshot ->> 'status'), \"createdAt\" DESC)"
        ))
        .execute(&mut **tx)
        .await?;
        sqlx::query(&format!(
            "CREATE INDEX IF NOT EXISTS mastra_workflow_snapshot_threadid_idx ON {snapshot} ((COALESCE(jsonb_path_query_first(snapshot, '$.context.* ? (@.status == \"suspended\").suspendPayload.__streamState.messageList.memoryInfo.threadId') #>> '{{}}', snapshot #>> '{{context,input,messageListState,memoryInfo,threadId}}')))"
        ))
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}
