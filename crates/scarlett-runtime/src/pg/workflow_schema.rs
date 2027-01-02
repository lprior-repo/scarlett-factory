use sqlx::{PgPool, Postgres, Transaction};

const SNAPSHOT: &str = "scarlett_workflow_snapshot";
const RUNS: &str = "scarlett_workflow_runs";
const ENTRIES: &str = "scarlett_workflow_run_entries";
const OWNERS: &str = "scarlett_workflow_run_owners";
const ENGINE_EVENTS: &str = "scarlett_workflow_engine_events";

pub async fn initialize_public_workflow_schema(pool: &PgPool) -> Result<(), sqlx::Error> {
    initialize_workflow_schema_in(pool, "public").await
}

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
    let engine_events = format!("{prefix}\"{ENGINE_EVENTS}\"");

    let mut tx = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext('scarlett_workflow_schema'), hashtext($1))")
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
    create_engine_events(&mut tx, &engine_events, &runs).await?;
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
    let complete: bool = sqlx::query_scalar(
        "SELECT count(*) = 4 FROM pg_attribute a
         LEFT JOIN pg_attrdef d ON d.adrelid = a.attrelid AND d.adnum = a.attnum
         WHERE a.attrelid = to_regclass($1) AND NOT a.attisdropped
           AND (a.attname IN ('resourceId', 'project_id')
                OR (a.attname IN ('createdAtZ', 'updatedAtZ')
                    AND pg_get_expr(d.adbin, d.adrelid) = 'now()'))",
    )
    .bind(table)
    .fetch_one(&mut **tx)
    .await?;
    if !complete {
        sqlx::query(&format!(
            "ALTER TABLE {table} ADD COLUMN IF NOT EXISTS \"resourceId\" TEXT, \
             ADD COLUMN IF NOT EXISTS \"createdAtZ\" TIMESTAMPTZ, \
             ADD COLUMN IF NOT EXISTS \"updatedAtZ\" TIMESTAMPTZ, \
             ADD COLUMN IF NOT EXISTS project_id TEXT, \
             ALTER COLUMN \"createdAtZ\" SET DEFAULT NOW(), ALTER COLUMN \"updatedAtZ\" SET DEFAULT NOW()",
        ))
        .execute(&mut **tx)
        .await?;
    }
    let constraint = "public_scarlett_workflow_snapshot_workflow_name_run_id_key";
    sqlx::query(&format!(
        "DO $$ BEGIN IF NOT EXISTS (SELECT 1 FROM pg_constraint WHERE conname = '{constraint}' AND connamespace = (SELECT oid FROM pg_namespace WHERE nspname = '{schema}')) AND NOT EXISTS (SELECT 1 FROM pg_indexes WHERE indexname = '{constraint}' AND schemaname = '{schema}') THEN ALTER TABLE {table} ADD CONSTRAINT {constraint} UNIQUE (workflow_name, run_id); END IF; IF EXISTS (SELECT 1 FROM pg_index i JOIN pg_class c ON i.indexrelid = c.oid JOIN pg_namespace n ON c.relnamespace = n.oid WHERE c.relname = '{constraint}' AND n.nspname = '{schema}' AND NOT i.indisreplident) THEN ALTER TABLE {table} REPLICA IDENTITY USING INDEX {constraint}; END IF; END $$"
    ))
    .execute(&mut **tx)
    .await?;
    Ok(())
}

async fn create_runs(tx: &mut Transaction<'_, Postgres>, table: &str) -> Result<(), sqlx::Error> {
    sqlx::query(&format!(
        "CREATE TABLE IF NOT EXISTS {table} (workflow_name TEXT NOT NULL, run_id TEXT NOT NULL, \"resourceId\" TEXT, \"threadId\" TEXT, project_id TEXT, status TEXT NOT NULL, header JSONB NOT NULL, \"lastSeq\" INTEGER NOT NULL, \"startStateSeq\" INTEGER NOT NULL, \"stateShared\" BOOLEAN NOT NULL, \"stateSeq\" INTEGER NOT NULL, \"statePatchCount\" INTEGER NOT NULL, \"statePatchBytes\" INTEGER NOT NULL, \"stateBytes\" INTEGER, \"runToken\" TEXT NOT NULL, \"createdAt\" TIMESTAMP NOT NULL, \"createdAtZ\" TIMESTAMPTZ DEFAULT NOW(), \"updatedAt\" TIMESTAMP NOT NULL, \"updatedAtZ\" TIMESTAMPTZ DEFAULT NOW(), PRIMARY KEY (workflow_name, run_id))"
    ))
    .execute(&mut **tx)
    .await?;
    let complete: bool = sqlx::query_scalar(
        "SELECT count(*) = 5 FROM pg_attribute WHERE attrelid = to_regclass($1) AND NOT attisdropped
          AND attname IN ('stateSeq', 'statePatchCount', 'statePatchBytes', 'stateBytes', 'project_id')",
    )
    .bind(table)
    .fetch_one(&mut **tx)
    .await?;
    if !complete {
        sqlx::query(&format!(
            "ALTER TABLE {table} ADD COLUMN IF NOT EXISTS \"stateSeq\" INTEGER NOT NULL DEFAULT 0, \
             ADD COLUMN IF NOT EXISTS \"statePatchCount\" INTEGER NOT NULL DEFAULT 0, \
             ADD COLUMN IF NOT EXISTS \"statePatchBytes\" INTEGER NOT NULL DEFAULT 0, \
             ADD COLUMN IF NOT EXISTS \"stateBytes\" INTEGER, \
             ADD COLUMN IF NOT EXISTS project_id TEXT"
        ))
        .execute(&mut **tx)
        .await?;
    }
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
    let complete: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM pg_attribute WHERE attrelid = to_regclass($1)
                        AND attname = 'first_seq' AND NOT attisdropped)",
    )
    .bind(table)
    .fetch_one(&mut **tx)
    .await?;
    if !complete {
        sqlx::query(&format!(
            "ALTER TABLE {table} ADD COLUMN IF NOT EXISTS first_seq INTEGER"
        ))
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}

async fn create_engine_events(
    tx: &mut Transaction<'_, Postgres>,
    table: &str,
    runs: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(&format!(
        "CREATE TABLE IF NOT EXISTS {table} (workflow_name TEXT NOT NULL, run_id TEXT NOT NULL, seq INTEGER NOT NULL, digest TEXT NOT NULL, record JSONB NOT NULL, total_bytes BIGINT NOT NULL DEFAULT 0, PRIMARY KEY (workflow_name, run_id, seq), FOREIGN KEY (workflow_name, run_id) REFERENCES {runs} (workflow_name, run_id) ON DELETE CASCADE)"
    ))
    .execute(&mut **tx)
    .await?;
    Ok(())
}

const STATE_BASE_INDEX: &str = "scarlett_workflow_run_entries_state_base_idx";
/// The index's columns and predicate as `pg_get_indexdef` prints them.
const STATE_BASE_COLUMNS: &str = "btree (((payload ->> 'workflowName'::text)), ((payload ->> 'runId'::text))) WHERE (kind = 'state-base'::text)";

/// Detects and repairs the `scarlett_workflow_run_entries_state_base_idx`
/// definition in `schema`, taking the same advisory lock as
/// [`initialize_workflow_schema_in`] so concurrent boots cannot race. Safe to
/// call on every boot: a correct index is left untouched, and a database without
/// the entries table has nothing to repair.
pub async fn ensure_state_base_index_in(pool: &PgPool, schema: &str) -> Result<(), sqlx::Error> {
    if !valid_schema_name(schema) {
        return Err(sqlx::Error::Protocol("invalid schema identifier".into()));
    }
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext('scarlett_workflow_schema'), hashtext($1))")
        .bind(schema)
        .execute(&mut *tx)
        .await?;
    let entries = format!("\"{schema}\".\"{ENTRIES}\"");
    let exists: bool = sqlx::query_scalar("SELECT to_regclass($1) IS NOT NULL")
        .bind(&entries)
        .fetch_one(&mut *tx)
        .await?;
    if exists {
        ensure_state_base_index(&mut tx, schema, &entries).await?;
    }
    tx.commit().await
}

/// An older build created this index over the whole `payload` column; replace that
/// definition with the targeted partial index. Detection goes through
/// `pg_get_indexdef`. Callers serialise concurrent boots: within
/// `initialize_workflow_schema_in` and `ensure_state_base_index_in` the schema's
/// advisory transaction lock is held across the drop and recreate.
async fn ensure_state_base_index(
    tx: &mut Transaction<'_, Postgres>,
    schema: &str,
    entries: &str,
) -> Result<(), sqlx::Error> {
    let existing: Option<String> = sqlx::query_scalar(
        "SELECT pg_get_indexdef(i.indexrelid) FROM pg_index i \
         JOIN pg_class c ON i.indexrelid = c.oid \
         JOIN pg_namespace n ON c.relnamespace = n.oid \
         WHERE c.relname = $1 AND n.nspname = $2",
    )
    .bind(STATE_BASE_INDEX)
    .bind(schema)
    .fetch_optional(&mut **tx)
    .await?;
    // Compare the whole definition: a unique or wider index must be replaced too.
    let correct = existing.as_deref().is_some_and(|definition| {
        definition.starts_with("CREATE INDEX ")
            && definition
                .split_once(" USING ")
                .is_some_and(|(_, columns)| columns == STATE_BASE_COLUMNS)
    });
    if correct {
        return Ok(());
    }
    if existing.is_some() {
        sqlx::query(&format!(
            "DROP INDEX IF EXISTS \"{schema}\".{STATE_BASE_INDEX}"
        ))
        .execute(&mut **tx)
        .await?;
    }
    sqlx::query(&format!(
        "CREATE INDEX IF NOT EXISTS \"{STATE_BASE_INDEX}\" ON {entries} ((payload ->> 'workflowName'), (payload ->> 'runId')) WHERE kind = 'state-base'"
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
            "scarlett_workflow_snapshot_name_createdat_idx",
            snapshot,
            "workflow_name, \"createdAt\" DESC",
        ),
        (
            "scarlett_workflow_runs_name_createdat_idx",
            runs,
            "workflow_name, \"createdAt\" DESC",
        ),
        (
            "scarlett_workflow_runs_name_status_createdat_idx",
            runs,
            "workflow_name, status, \"createdAt\" DESC",
        ),
        ("scarlett_workflow_runs_threadid_idx", runs, "\"threadId\""),
        (
            "scarlett_workflow_runs_project_idx",
            runs,
            "workflow_name, project_id, run_id",
        ),
        (
            "scarlett_workflow_run_entries_step_idx",
            entries,
            "workflow_name, run_id, kind, step_id, seq",
        ),
    ];
    let existing: Vec<String> = sqlx::query_scalar(
        "SELECT indexname::text FROM pg_indexes WHERE schemaname = $1
          AND tablename IN ('scarlett_workflow_runs', 'scarlett_workflow_snapshot', 'scarlett_workflow_run_entries')",
    )
    .bind(schema)
    .fetch_all(&mut **tx)
    .await?;
    for (name, table, columns) in defs {
        if !existing.iter().any(|index| index == name) {
            sqlx::query(&format!(
                "CREATE INDEX IF NOT EXISTS \"{name}\" ON {table} ({columns})"
            ))
            .execute(&mut **tx)
            .await?;
        }
    }
    ensure_state_base_index(tx, schema, entries).await?;
    let snapshot_jsonb: bool = sqlx::query_scalar(
        "SELECT data_type = 'jsonb' FROM information_schema.columns WHERE table_schema = $1 AND table_name = $2 AND column_name = 'snapshot'",
    )
    .bind(schema)
    .bind(SNAPSHOT)
    .fetch_one(&mut **tx)
    .await?;
    if snapshot_jsonb && !existing.iter().any(|index| index == "scarlett_workflow_snapshot_name_status_createdat_idx") {
        sqlx::query(&format!(
            "CREATE INDEX IF NOT EXISTS scarlett_workflow_snapshot_name_status_createdat_idx ON {snapshot} (workflow_name, (snapshot ->> 'status'), \"createdAt\" DESC)"
        ))
        .execute(&mut **tx)
        .await?;
    }
    if snapshot_jsonb && !existing.iter().any(|index| index == "scarlett_workflow_snapshot_threadid_idx") {
        sqlx::query(&format!(
            "CREATE INDEX IF NOT EXISTS scarlett_workflow_snapshot_threadid_idx ON {snapshot} ((COALESCE(jsonb_path_query_first(snapshot, '$.context.* ? (@.status == \"suspended\").suspendPayload.__streamState.messageList.memoryInfo.threadId') #>> '{{}}', snapshot #>> '{{context,input,messageListState,memoryInfo,threadId}}')))"
        ))
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}
