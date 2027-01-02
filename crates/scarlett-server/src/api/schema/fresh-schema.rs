#![deny(clippy::unwrap_used, clippy::expect_used)]

use std::time::Duration;

use sqlx::{Connection, PgConnection, Postgres, Transaction};
use thiserror::Error;

const STARTUP_SCHEMA_LOCK: i64 = 7_214_013_107;
const PERFORMANCE_INDEX_LOCK: i64 = 7_214_013_111;
const PERFORMANCE_INDEX_RETRY: Duration = Duration::from_secs(5);
/// How long one startup statement waits for a lock another session holds.
const LOCK_TIMEOUT: &str = "30s";
const EXPECTED_TABLES: &str = include_str!("../../../assets/original-tables.txt");
const MESSAGE_METADATA_DECODER: &str = r#"
    CREATE OR REPLACE FUNCTION public.scarlett_message_metadata(message_content text)
    RETURNS jsonb LANGUAGE plpgsql IMMUTABLE STRICT
    SET search_path = pg_catalog
    AS $fn$
    BEGIN
        RETURN message_content::jsonb -> 'metadata';
    EXCEPTION WHEN data_exception THEN
        RETURN NULL;
    END;
    $fn$"#;

/// Indexes added after the pinned fragments shipped, as `(name, definition after ON)`. Each is
/// installed only when absent and is never unique, so upgrading a populated database cannot fail
/// on existing rows or tighten a constraint.
///
/// `factory_pending_starts_kickoff_key_idx` serves the cross-scope reuse probe in run start,
/// which filters on `kickoff_key` alone and so cannot use the tenant-unique
/// `(org_id, factory_project_id, kickoff_key)` index. The same key stays legal in different
/// scopes at the storage layer; run start rejects that reuse itself.
const ADDITIVE_INDEXES: [(&str, &str); 3] = [
    (
        "idx_scarlett_schedule_triggers_native_agent_outstanding",
        "public.scarlett_schedule_triggers (actual_fire_at, id) \
         WHERE outcome IN ('native-agent-pending', 'native-agent-running', 'native-agent-detached-running')",
    ),
    (
        "factory_pending_starts_kickoff_key_idx",
        "public.factory_pending_starts (kickoff_key)",
    ),
    (
        "factory_work_item_funding_tickets_cost_read_idx",
        "public.factory_work_item_funding_tickets \
         (org_id, factory_project_id, created_at, ticket_id)",
    ),
];

const PERFORMANCE_INDEXES: [(&str, &str); 10] = [
    (
        "scarlett_session_run_start_page_idx",
        "public.scarlett_api_sessions (org_id, project_id, run_id, recorded_at_ms DESC, session_id DESC) \
         WHERE seq=1 AND event_name='run.session.created'",
    ),
    (
        "scarlett_session_latest_lifecycle_idx",
        "public.scarlett_api_sessions (org_id, project_id, session_id, seq DESC) \
         WHERE event_name IN ('run.session.turn.started','run.session.turn.failed', \
         'run.session.turn.succeeded','run.session.turn.interrupted')",
    ),
    (
        "factory_projects_org_updated_id_idx",
        "public.projects (org_id, updated_at DESC, id ASC)",
    ),
    (
        "factory_work_items_id_text_idx",
        "public.factory_work_items ((id::text))",
    ),
    (
        "factory_project_repositories_id_text_idx",
        "public.factory_project_repositories ((id::text))",
    ),
    (
        "factory_project_source_control_connections_id_text_idx",
        "public.factory_project_source_control_connections ((id::text))",
    ),
    (
        "source_control_sessions_org_project_idx",
        "public.source_control_sessions (org_id, factory_project_id)",
    ),
    (
        "factory_open_runs_org_project_open_idx",
        "public.factory_open_runs (org_id, factory_project_id) WHERE closed_at IS NULL",
    ),
    (
        "scarlett_api_run_alias_run_alias",
        "public.scarlett_api_run_alias (org, project_id, run_id, alias)",
    ),
    (
        "scarlett_messages_physical_order_idx",
        "public.scarlett_messages (thread_id, \"resourceId\", org_id, project_id, \
         (COALESCE(\"createdAtZ\", \"createdAt\" AT TIME ZONE 'UTC')), id)",
    ),
];

#[derive(Debug, Error)]
pub enum StartupSchemaError {
    #[error("failed to inspect or initialize the public schema: {0}")]
    Database(#[from] sqlx::Error),
    #[error("fresh schema composition has {actual} statements; expected {expected}")]
    InvalidComposition { actual: usize, expected: usize },
    #[error(
        "the database upgrade gave up waiting for a lock and changed nothing; stop every other \
         Scarlett server, backup or psql session using this database, then start again"
    )]
    LockTimeout,
    #[error(
        "this database was upgraded by a newer server (step {step}, applied by version \
         {server_version}); start that version or newer, or restore a backup taken before the \
         upgrade. Nothing was changed"
    )]
    NewerDatabase {
        step: String,
        server_version: String,
    },
    #[error(
        "schema upgrade {step}, applied by version {server_version}, is not the one this server \
         knows by that name; start the version that applied it. Nothing was changed"
    )]
    ChangedUpgrade {
        step: String,
        server_version: String,
    },
    #[error(
        "the upgrade ledger contains retired step {step}; run the documented one-off ledger \
         cleanup first, then restart Scarlett. Nothing was changed"
    )]
    RetiredUpgrade { step: String },
    #[error(
        "schema public contains tables but no Scarlett upgrade ledger or recognized tables; \
         check the database URL or migrate the database before starting. Nothing was changed"
    )]
    UnrecognizedSchema,
    #[error(
        "rows that belong in schema public are in schema scarlett: {tables}. An earlier server \
         wrote them there because the database role is named scarlett. Back up the database, \
         copy the rows into the public tables, then empty the copies. Nothing was changed"
    )]
    ShadowTablesPopulated { tables: String },
    #[error(
        "native workflow {workflow:?}, run {run:?} ({status}) has no valid scarlett-v1 pin or \
         admission record. Drain or cancel it with the previous server, then stop all old \
         writers before upgrading. Nothing was changed"
    )]
    WorkflowDrainRequired {
        workflow: String,
        run: String,
        status: String,
    },
    #[error(
        "native workflow {workflow:?}, run {run:?} requires unsupported engine {engine:?}. \
         Start a server that supports that engine. Nothing was changed"
    )]
    UnsupportedWorkflowEngine {
        workflow: String,
        run: String,
        engine: String,
    },
}

#[derive(Debug, Eq, PartialEq)]
pub enum StartupSchemaOutcome {
    Created { altered: usize },
    AlreadyPresent { altered: usize },
    Completed { missing: usize, altered: usize },
}

pub async fn ensure_public_schema(
    connection: &mut PgConnection,
) -> Result<StartupSchemaOutcome, StartupSchemaError> {
    initialize(connection, LOCK_TIMEOUT).await.map_err(explain)
}

fn explain(error: StartupSchemaError) -> StartupSchemaError {
    match error {
        StartupSchemaError::Database(sqlx::Error::Database(database))
            if database.code().as_deref() == Some("55P03") =>
        {
            StartupSchemaError::LockTimeout
        }
        error => error,
    }
}

async fn initialize(
    connection: &mut PgConnection,
    lock_timeout: &str,
) -> Result<StartupSchemaOutcome, StartupSchemaError> {
    let mut transaction = connection.begin().await?;
    sqlx::query("SELECT set_config('lock_timeout', $1, true)")
        .bind(lock_timeout)
        .execute(&mut *transaction)
        .await?;
    lock_schema_initialization(&mut transaction).await?;
    let applied = ledger::check(&mut transaction).await?;

    let existing: Vec<String> = sqlx::query_scalar(
        "SELECT c.relname FROM pg_class c
         WHERE c.relnamespace = 'public'::regnamespace AND c.relkind IN ('r', 'p')
           AND NOT EXISTS (SELECT 1 FROM pg_depend d
                           WHERE d.classid = 'pg_class'::regclass AND d.objid = c.oid
                             AND d.deptype = 'e')",
    )
    .fetch_all(&mut *transaction)
    .await?;
    let expected: Vec<&str> = EXPECTED_TABLES
        .lines()
        .map(str::trim)
        .filter(|table| !table.is_empty())
        .collect();
    let missing: Vec<&str> = expected
        .iter()
        .copied()
        .filter(|table| !existing.iter().any(|name| name == table))
        .collect();
    if !existing.is_empty()
        && missing.len() == expected.len()
        && !existing.iter().any(|name| name == "scarlett_schema_upgrades")
    {
        return Err(StartupSchemaError::UnrecognizedSchema);
    }

    let statements = sources::statements();
    sources::validate(&statements)?;
    let outcome = if expected.is_empty() || missing.len() == expected.len() {
        apply(&mut transaction, &statements).await?;
        StartupSchemaOutcome::Created { altered: 0 }
    } else if missing.is_empty() {
        StartupSchemaOutcome::AlreadyPresent { altered: 0 }
    } else {
        apply(&mut transaction, &statements).await?;
        StartupSchemaOutcome::Completed {
            missing: missing.len(),
            altered: 0,
        }
    };
    // Attempts can be refunded on deferral. A lease generation never is.
    for table in ["factory_deferred_decisions", "factory_pending_starts"] {
        ensure_claim_generation_column(&mut transaction, table).await?;
    }
    ensure_column_upgrades(&mut transaction).await?;
    scarlett_runtime::pg::work_item_funding::ensure_schema_in(&mut transaction).await?;
    scarlett_runtime::run_start::lineage::ensure_schema_in(&mut transaction).await?;
    scarlett_runtime::pg::factory_attempt_archive::ensure_schema_in(&mut transaction).await?;
    scarlett_runtime::api_vault::VaultStore::ensure_schema_in(&mut transaction).await?;
    sqlx::raw_sql(include_str!(
        "../../../../../migrations/0451-cost-controls.sql"
    ))
    .execute(&mut *transaction)
    .await?;
    sqlx::raw_sql(include_str!("../../../../../migrations/0560-budget-revisions.sql"))
        .execute(&mut *transaction)
        .await?;
    sqlx::raw_sql(include_str!("../../../../../migrations/0540-post-merge-checks.sql"))
        .execute(&mut *transaction).await?;
    sqlx::raw_sql(include_str!("../../../../../migrations/0572-station-learning-inputs.sql"))
        .execute(&mut *transaction)
        .await?;
    sqlx::raw_sql(include_str!("../../../../../migrations/0566-station-flow.sql"))
        .execute(&mut *transaction)
        .await?;
    sqlx::raw_sql(include_str!("../../../../../migrations/0573-station-external-work.sql"))
        .execute(&mut *transaction)
        .await?;
    sqlx::raw_sql(include_str!("../../../../../migrations/0578-controller-gate-station.sql"))
        .execute(&mut *transaction)
        .await?;
    sqlx::raw_sql(include_str!(
        "../../../../../migrations/0462-cost-dispatch-approval.sql"
    ))
    .execute(&mut *transaction)
    .await?;
    sqlx::raw_sql(include_str!(
        "../../../../../migrations/0463-agent-call-costs.sql"
    ))
    .execute(&mut *transaction)
    .await?;
    sqlx::raw_sql(include_str!(
        "../../../../../migrations/gitlab-notification-deliveries.sql"
    ))
    .execute(&mut *transaction)
    .await?;
    sqlx::raw_sql(include_str!(
        "../../../../../migrations/verification-rejections.sql"
    ))
    .execute(&mut *transaction)
    .await?;
    sqlx::raw_sql(include_str!(
        "../../../../../migrations/protected-publication-effects.sql"
    ))
    .execute(&mut *transaction)
    .await?;
    sqlx::raw_sql(include_str!(
        "../../../../../migrations/factory-publication-receipts.sql"
    ))
    .execute(&mut *transaction)
    .await?;
    sqlx::raw_sql(include_str!(
        "../../../../../migrations/factory-manual-run-consent.sql"
    ))
    .execute(&mut *transaction)
    .await?;
    sqlx::raw_sql(include_str!(
        "../../../../../migrations/0110-install-session.sql"
    ))
    .execute(&mut *transaction)
    .await?;
    sqlx::raw_sql(include_str!(
        "../../../../../migrations/0200-memory-branches.sql"
    ))
    .execute(&mut *transaction)
    .await?;
    sqlx::raw_sql(include_str!(
        "../../../../../migrations/0201-memory-branch-columns.sql"
    ))
    .execute(&mut *transaction)
    .await?;
    sqlx::raw_sql(include_str!(
        "../../../../../migrations/0140-pull-requests.sql"
    ))
    .execute(&mut *transaction)
    .await?;
    sqlx::raw_sql(include_str!(
        "../../../../../migrations/0476-fb09-run-pull-request-merges.sql"
    ))
    .execute(&mut *transaction)
    .await?;
    sqlx::raw_sql(include_str!(
        "../../../../../migrations/0477-fb09-github-webhook-deliveries.sql"
    ))
    .execute(&mut *transaction)
    .await?;

    sqlx::query("SELECT set_config('search_path', 'public', true)")
        .execute(&mut *transaction)
        .await?;
    for migration in api_additive::ADDITIVE_MIGRATIONS {
        sqlx::raw_sql(migration)
            .execute(&mut *transaction)
            .await?;
    }
    sqlx::raw_sql(include_str!("../../../../../migrations/0170-fb12-catalog.sql"))
        .execute(&mut *transaction)
        .await?;
    sqlx::raw_sql(include_str!(
        "../../../../../migrations/0280-experiment-indexes.sql"
    ))
    .execute(&mut *transaction)
    .await?;

    sqlx::raw_sql(include_str!("../../../migrations/0230-thread-project.sql"))
        .execute(&mut *transaction)
        .await?;
    scarlett_runtime::pg::responses_lineage::ensure_schema_in(&mut transaction).await?;
    scarlett_runtime::pg::controller_turn_budget::ensure_schema_in(&mut transaction).await?;
    let unassigned_runs = api_additive::install(&mut transaction).await?;
    sqlx::raw_sql(include_str!(
        "../../../../../migrations/0120-api-workflow-versions.sql"
    ))
    .execute(&mut *transaction)
    .await?;
    sqlx::raw_sql(include_str!("../../../../../migrations/0537-run-definition-models.sql"))
        .execute(&mut *transaction)
        .await?;
    sqlx::raw_sql(include_str!("../../../../../migrations/0170-fb12-catalog.sql"))
        .execute(&mut *transaction)
        .await?;
    sqlx::raw_sql(include_str!("../../../../../migrations/0490-knowledge.sql"))
        .execute(&mut *transaction)
        .await?;
    sqlx::raw_sql(include_str!("../../../../../migrations/0526-knowledge-evidence.sql"))
        .execute(&mut *transaction)
        .await?;
    sqlx::query(
        r#"CREATE TABLE IF NOT EXISTS public.scarlett_provider_accounts (
            "authorId" text NOT NULL, "providerId" text NOT NULL, "connectionId" text NOT NULL,
            account_id text NOT NULL,
            PRIMARY KEY ("authorId", "providerId", "connectionId"),
            UNIQUE ("providerId", account_id),
            FOREIGN KEY ("authorId", "providerId", "connectionId")
                REFERENCES public.scarlett_tool_provider_connections ("authorId", "providerId", "connectionId")
                ON DELETE CASCADE
        )"#,
    )
    .execute(&mut *transaction)
    .await?;
    for (name, definition) in ADDITIVE_INDEXES {
        ensure_index(&mut transaction, name, definition).await?;
    }
    let has_decoder: bool = sqlx::query_scalar(
        "SELECT to_regprocedure('public.scarlett_message_metadata(text)') IS NOT NULL",
    )
    .fetch_one(&mut *transaction)
    .await?;
    if !has_decoder {
        sqlx::query(MESSAGE_METADATA_DECODER)
            .execute(&mut *transaction)
            .await?;
    }
    sqlx::raw_sql(include_str!(
        "../../../../../migrations/scarlett-message-content-decoder.sql"
    ))
    .execute(&mut *transaction)
    .await?;
    crate::units::observability_scope::migrate(&mut *transaction).await?;
    // Last, because the steps above may only now have created the public copy of a table.
    shadow::check(&mut transaction).await?;
    if existing.iter().any(|name| name == "scarlett_workflow_runs") {
        if let Err(error) = check_workflow_cutover(
            &mut transaction,
            !applied.iter().any(|step| step == ledger::WORKFLOW_CUTOVER),
            existing
                .iter()
                .any(|name| name == "scarlett_workflow_engine_events"),
        )
        .await
        {
            transaction.rollback().await?;
            return Err(error);
        }
    }
    ledger::record(&mut transaction, &applied).await?;
    transaction.commit().await?;
    if unassigned_runs > 0 {
        tracing::warn!(
            unassigned_runs,
            "workflow runs have no unambiguous project assignment"
        );
    } else {
        tracing::info!("all workflow runs have a project assignment");
    }
    Ok(outcome)
}

async fn check_workflow_cutover(
    connection: &mut PgConnection,
    first_upgrade: bool,
    has_events: bool,
) -> Result<(), StartupSchemaError> {
    use futures_util::TryStreamExt;
    use scarlett_core::workflows::engine;

    #[derive(sqlx::FromRow)]
    struct LiveRun {
        workflow_name: String,
        run_id: String,
        status: String,
        engine: Option<String>,
        digest: Option<String>,
        definition: Option<serde_json::Value>,
    }

    if first_upgrade {
        sqlx::query("LOCK TABLE public.scarlett_workflow_runs IN SHARE MODE")
            .execute(&mut *connection)
            .await?;
    }
    let timeout: String = sqlx::query_scalar("SHOW statement_timeout")
        .fetch_one(&mut *connection)
        .await?;
    if timeout == "0" {
        sqlx::query("SET LOCAL statement_timeout = '30s'")
            .execute(&mut *connection)
            .await?;
    }
    let definition = if has_events {
        "(SELECT (e.record->'pinnedDefinition') || jsonb_build_object('graph', e.record->'graph')
          FROM public.scarlett_workflow_engine_events e
          WHERE r.status <> 'pending' AND e.workflow_name = r.workflow_name
            AND e.run_id = r.run_id AND e.seq = 1 AND e.digest = r.header->>'scarlettDigest'
            AND e.record->>'type' = 'admitted' AND e.record->>'version' = 'scarlett-v1'
            AND e.record #> '{pinnedDefinition,id}' = to_jsonb(r.workflow_name))"
    } else {
        "NULL::jsonb"
    };
    let sql = format!(
        "SELECT r.workflow_name, r.run_id, r.status,
                CASE WHEN jsonb_typeof(r.header->'scarlettEngine') = 'string'
                     THEN r.header->>'scarlettEngine' END AS engine,
                CASE WHEN jsonb_typeof(r.header->'scarlettDigest') = 'string'
                     THEN r.header->>'scarlettDigest' END AS digest,
                {definition} AS definition
         FROM public.scarlett_workflow_runs r
         WHERE r.status IN ('pending', 'running', 'waiting', 'suspended')
           AND r.workflow_name <> ALL($1::text[])
           AND r.header->'__scarlettNativeProcessor' = 'true'::jsonb"
    );
    let processors = crate::units::WORKFLOW_PROCESSORS.map(|(name, _)| name);
    let mut runs = sqlx::query_as::<_, LiveRun>(&sql)
        .bind(processors.as_slice())
        .fetch(&mut *connection);
    while let Some(row) = runs.try_next().await? {
        let version = row.engine.unwrap_or_default();
        if !version.is_empty() && version != "scarlett-v1" {
            return Err(StartupSchemaError::UnsupportedWorkflowEngine {
                workflow: row.workflow_name,
                run: row.run_id,
                engine: version,
            });
        }
        if version == "scarlett-v1"
            && let Some(digest) = row.digest
        {
            let valid = if row.status == "pending" {
                digest.len() == 64
                    && digest
                        .bytes()
                        .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
            } else {
                row.definition.is_some_and(|definition| {
                    engine::fingerprint(&definition).as_deref() == Ok(digest.as_str())
                })
            };
            if valid {
                continue;
            }
        }
        return Err(StartupSchemaError::WorkflowDrainRequired {
            workflow: row.workflow_name,
            run: row.run_id,
            status: row.status,
        });
    }
    drop(runs);
    if timeout == "0" {
        sqlx::query("SET LOCAL statement_timeout = '0'")
            .execute(connection)
            .await?;
    }
    Ok(())
}

async fn ensure_claim_generation_column(
    transaction: &mut Transaction<'_, Postgres>,
    table: &str,
) -> Result<(), sqlx::Error> {
    let exists: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM pg_attribute
         WHERE attrelid = to_regclass('public.' || $1::text)
           AND attname = 'claim_generation' AND NOT attisdropped)",
    )
    .bind(table)
    .fetch_one(&mut **transaction)
    .await?;
    if !exists {
        // Constant defaults use PostgreSQL's fast-default path on populated tables.
        // Skip this DDL entirely when already installed to avoid taking an exclusive lock.
        sqlx::query(&format!(
            "ALTER TABLE public.{table} ADD COLUMN IF NOT EXISTS claim_generation bigint NOT NULL DEFAULT 0"
        ))
        .execute(&mut **transaction)
        .await?;
    }
    Ok(())
}

async fn ensure_column_upgrades(
    transaction: &mut Transaction<'_, Postgres>,
) -> Result<(), sqlx::Error> {
    ensure_manual_run_receipt_columns(transaction).await?;
    ensure_workspace_operation_timeout_numeric(transaction).await
}

async fn ensure_manual_run_receipt_columns(
    tx: &mut Transaction<'_, Postgres>,
) -> Result<(), sqlx::Error> {
    let installed: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_attribute \
         WHERE attrelid = 'public.factory_pending_starts'::regclass \
           AND attname IN ('request_fingerprint', 'prepared_response') AND NOT attisdropped",
    )
    .fetch_one(&mut **tx)
    .await?;
    if installed != 2 {
        sqlx::query(
            "ALTER TABLE public.factory_pending_starts \
             ADD COLUMN IF NOT EXISTS request_fingerprint text, \
             ADD COLUMN IF NOT EXISTS prepared_response jsonb",
        )
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}

async fn ensure_workspace_operation_timeout_numeric(
    tx: &mut Transaction<'_, Postgres>,
) -> Result<(), sqlx::Error> {
    let is_integer: bool = sqlx::query_scalar(
        "SELECT EXISTS (
             SELECT 1 FROM pg_attribute
             WHERE attrelid = to_regclass('public.scarlett_workspace_versions')
               AND attname = 'operationTimeout'
               AND atttypid = 'integer'::regtype
               AND NOT attisdropped
         )",
    )
    .fetch_one(&mut **tx)
    .await?;
    if is_integer {
        sqlx::query(
            "ALTER TABLE public.scarlett_workspace_versions
             ALTER COLUMN \"operationTimeout\" TYPE NUMERIC",
        )
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}

pub async fn performance_index_pool(pool: &sqlx::PgPool) -> Result<sqlx::PgPool, sqlx::Error> {
    sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .after_connect(|connection, _| {
            Box::pin(async move {
                sqlx::query(
                    "SELECT set_config('lock_timeout', '0', false), \
                     set_config('statement_timeout', '0', false)",
                )
                .execute(connection)
                .await?;
                Ok(())
            })
        })
        .connect_with(pool.connect_options().as_ref().clone())
        .await
}

pub async fn ensure_performance_indexes(pool: sqlx::PgPool) {
    install_performance_indexes(&pool).await;
    pool.close().await;
}

async fn install_performance_indexes(pool: &sqlx::PgPool) {
    let mut connection = match pool.acquire().await {
        Ok(connection) => connection,
        Err(error) => {
            eprintln!("could not acquire a connection for performance indexes: {error}");
            return;
        }
    };
    if !claim_performance_index_lock(&mut connection).await {
        return;
    }
    for (name, definition) in PERFORMANCE_INDEXES {
        install_performance_index(&mut connection, name, definition).await;
    }
    if index_is_valid(&mut connection, "scarlett_api_run_alias_run_alias").await {
        drop_index_concurrently(&mut connection, "scarlett_api_run_alias_run").await;
    }
    if let Err(error) = sqlx::query("SELECT pg_advisory_unlock($1)")
        .bind(PERFORMANCE_INDEX_LOCK)
        .execute(&mut *connection)
        .await
    {
        eprintln!("could not release performance index maintenance: {error}");
    }
}

async fn claim_performance_index_lock(connection: &mut PgConnection) -> bool {
    let mut announced = false;
    loop {
        match sqlx::query_scalar("SELECT pg_try_advisory_lock($1)")
            .bind(PERFORMANCE_INDEX_LOCK)
            .fetch_one(&mut *connection)
            .await
        {
            Ok(true) => return true,
            Ok(false) => {
                if !announced {
                    eprintln!(
                        "another server is building the performance indexes; waiting for it to finish"
                    );
                    announced = true;
                }
                tokio::time::sleep(PERFORMANCE_INDEX_RETRY).await;
            }
            Err(error) => {
                eprintln!("could not claim performance index maintenance: {error}");
                return false;
            }
        }
    }
}

async fn install_performance_index(
    connection: &mut PgConnection,
    name: &str,
    definition: &str,
) {
    let valid: Option<bool> = match index_validity(connection, name).await {
        Ok(valid) => valid,
        Err(error) => {
            eprintln!("could not inspect performance index {name}: {error}");
            return;
        }
    };
    if valid == Some(true) {
        return;
    }
    if valid == Some(false)
        && !drop_index_concurrently(connection, name).await
    {
        return;
    }
    if let Err(error) = sqlx::query(&format!(
        "CREATE INDEX CONCURRENTLY IF NOT EXISTS {name} ON {definition}"
    ))
    .execute(connection)
    .await
    {
        eprintln!("performance index {name} was not installed: {error}");
    }
}

async fn index_validity(
    connection: &mut PgConnection,
    name: &str,
) -> Result<Option<bool>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT i.indisvalid FROM pg_index i \
         JOIN pg_class c ON c.oid = i.indexrelid \
         JOIN pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname = 'public' AND c.relname = $1",
    )
    .bind(name)
    .fetch_optional(connection)
    .await
}

async fn index_is_valid(connection: &mut PgConnection, name: &str) -> bool {
    match index_validity(connection, name).await {
        Ok(valid) => valid == Some(true),
        Err(error) => {
            eprintln!("could not inspect performance index {name}: {error}");
            false
        }
    }
}

async fn drop_index_concurrently(connection: &mut PgConnection, name: &str) -> bool {
    let exists: bool = match sqlx::query_scalar("SELECT to_regclass('public.' || $1::text) IS NOT NULL")
        .bind(name)
        .fetch_one(&mut *connection)
        .await
    {
        Ok(exists) => exists,
        Err(error) => {
            eprintln!("could not inspect index {name}: {error}");
            return false;
        }
    };
    if !exists {
        return true;
    }
    match sqlx::query(&format!("DROP INDEX CONCURRENTLY IF EXISTS public.{name}"))
        .execute(connection)
        .await
    {
        Ok(_) => true,
        Err(error) => {
            eprintln!("could not drop index {name}: {error}");
            false
        }
    }
}

async fn ensure_index(
    tx: &mut Transaction<'_, Postgres>,
    name: &str,
    definition: &str,
) -> Result<(), sqlx::Error> {
    // The catalog probe keeps an already-upgraded database from queueing behind writers for the
    // table lock CREATE INDEX takes.
    let exists: bool = sqlx::query_scalar("SELECT to_regclass('public.' || $1::text) IS NOT NULL")
        .bind(name)
        .fetch_one(&mut **tx)
        .await?;
    if !exists {
        sqlx::query(&format!(
            "CREATE INDEX IF NOT EXISTS {name} ON {definition}"
        ))
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}

pub(crate) async fn lock_schema_initialization(
    transaction: &mut Transaction<'_, Postgres>,
) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(STARTUP_SCHEMA_LOCK)
        .execute(&mut **transaction)
        .await?;
    Ok(())
}

/// Connections for the startup DDL that runs outside `ensure_public_schema`, so that it also
/// fails instead of hanging behind a lock. Request traffic must not use this pool.
pub async fn startup_ddl_pool(pool: &sqlx::PgPool) -> Result<sqlx::PgPool, sqlx::Error> {
    sqlx::postgres::PgPoolOptions::new()
        .max_connections(4)
        .after_connect(|connection, _| {
            Box::pin(async move {
                sqlx::query("SELECT set_config('lock_timeout', $1, false)")
                    .bind(LOCK_TIMEOUT)
                    .execute(connection)
                    .await?;
                Ok(())
            })
        })
        .connect_with(pool.connect_options().as_ref().clone())
        .await
}

pub async fn reconcile_scarlett_tables(pool: &sqlx::PgPool) -> Result<usize, sqlx::Error> {
    let schemas = scarlett_schemas::all_scarlett_schemas();
    let mut altered = 0;
    for schema in schemas {
        let before = table_shape(pool, schema.name).await?;
        pg_collection::ensure_collection(pool, &schema).await?;
        let after = table_shape(pool, schema.name).await?;
        if before != after {
            altered += 1;
        }
    }
    Ok(altered)
}

async fn table_shape(pool: &sqlx::PgPool, table: &str) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT shape FROM (
             SELECT 'c:' || column_name || ':' || data_type || ':' || is_nullable AS shape FROM information_schema.columns WHERE table_schema = current_schema() AND table_name = $1
             UNION ALL
             SELECT 'i:' || indexdef FROM pg_indexes WHERE schemaname = current_schema() AND tablename = $1
         ) shapes ORDER BY shape",
    )
    .bind(table)
    .fetch_all(pool)
    .await
}

async fn apply(
    transaction: &mut Transaction<'_, Postgres>,
    statements: &[&str],
) -> Result<(), sqlx::Error> {
    for statement in statements {
        sqlx::query(statement).execute(&mut **transaction).await?;
    }
    Ok(())
}

#[path = "fresh-schema/api_additive.rs"]
mod api_additive;
#[path = "fresh-schema/ledger.rs"]
mod ledger;
#[path = "fresh-schema/shadow.rs"]
mod shadow;
#[path = "fresh-schema/sources.rs"]
mod sources;

use scarlett_runtime::pg::collection as pg_collection;
use scarlett_runtime::pg::scarlett_schemas;

#[cfg(test)]
#[path = "fresh-schema/tests.rs"]
pub(crate) mod tests;

#[cfg(test)]
#[path = "fresh-schema/upgrade-tests.rs"]
mod upgrade_tests;

#[cfg(test)]
#[path = "fresh-schema/observability-upgrade-tests.rs"]
mod observability_upgrade_tests;
