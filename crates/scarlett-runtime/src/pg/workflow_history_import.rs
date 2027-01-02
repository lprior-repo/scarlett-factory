use scarlett_core::contracts::{
    workflow_checkpoint::state_columns_write_json,
    workflow_write_inputs::{WorkflowWriteState, journal_entries},
};
use std::num::NonZeroU32;

use serde_json::{Map, Value};
use sqlx::{PgPool, Postgres, Row, Transaction};
use thiserror::Error;

use crate::pg::{
    workflow_json::{WorkflowJsonError, encode_pg_json},
    workflow_older_snapshot::decode_snapshot,
    workflow_owner_leases::lock_run_ownership_claim,
    workflow_run_guard::lock_workflow_run,
    workflow_schema::valid_schema_name,
    workflow_snapshot_compat::MAX_WORKFLOW_RUN_DETAIL_BYTES,
};

const RUNS: &str = "public.scarlett_workflow_runs";
const ENTRIES: &str = "public.scarlett_workflow_run_entries";
const OWNERS: &str = "public.scarlett_workflow_run_owners";
const MAX_IMPORTED_ENTRIES: usize = 16_384;
const MAX_IMPORT_PAGE: u32 = 32;
const RETIRED_V1: &str = "public.scarlett_workflow_v1_retired";
pub const NATIVE_AGENT_STREAM: &str = "native-agent-stream";
pub const NATIVE_AGENT_APPROVAL: &str = "native-agent-generate-approval";
const LIVE_SNAPSHOT_WORKFLOWS: &[&str] = &[NATIVE_AGENT_STREAM, NATIVE_AGENT_APPROVAL];
const OLDER_SOURCE_PREDICATE: &str = "NOT COALESCE(s.workflow_name = ANY($1), false)";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkflowHistoryImportPage {
    Complete,
    Progress { retired: NonZeroU32 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkflowHistoryImportOutcome {
    Imported { entries: u64 },
    AlreadyImported,
    NoOlderSnapshot,
    NativeWon,
    OlderWinnerBlockedBySharedState,
    ActiveOwner,
}

#[derive(Debug, Error)]
pub enum WorkflowHistoryImportError {
    #[error("invalid PostgreSQL schema identifier")]
    InvalidSchema,
    #[error("PostgreSQL workflow history import failed")]
    Database(#[from] sqlx::Error),
    #[error("legacy workflow snapshot JSON could not be decoded")]
    Decode(#[from] serde_json::Error),
    #[error(transparent)]
    Encode(#[from] WorkflowJsonError),
    #[error("legacy workflow snapshot cannot be represented as a native workflow run")]
    InvalidSnapshot,
    #[error("legacy workflow snapshot exceeds the native history read budget")]
    ReadBudget,
    #[error("legacy workflow snapshot has too many journal entries")]
    EntryLimit,
    #[error("workflow history import page limit {requested} exceeds maximum {maximum}")]
    PageLimit { requested: u32, maximum: u32 },
    #[error("workflow history cutover is blocked by active owner for run {run_id}")]
    ActiveOwner { run_id: String },
    #[error("workflow history cutover found ambiguous V1 rows for {workflow_name}/{run_id}")]
    AmbiguousRunKey {
        workflow_name: String,
        run_id: String,
    },
    #[error("workflow history cutover found unsupported V1 key {workflow_name}/{run_id}")]
    UnrepresentableRunKey {
        workflow_name: String,
        run_id: String,
    },
    #[error("workflow history cutover is blocked by shared state for {workflow_name}/{run_id}")]
    SharedState {
        workflow_name: String,
        run_id: String,
    },
    #[error("workflow history cutover encountered no source row for {workflow_name}/{run_id}")]
    MissingSourceRow {
        workflow_name: String,
        run_id: String,
    },
    #[error("workflow history cutover is blocked by engine-pinned run {workflow_name}/{run_id}")]
    EnginePinned {
        workflow_name: String,
        run_id: String,
    },
    #[error(
        "workflow history cutover source row changed while being retired for {workflow_name}/{run_id}"
    )]
    SourceRowChanged {
        workflow_name: String,
        run_id: String,
    },
    #[error(
        "workflow history cutover found reappearing retired source key {workflow_name}/{run_id}"
    )]
    RetiredKeyReappeared {
        workflow_name: String,
        run_id: String,
    },
    #[error(
        "workflow history cutover cannot retire nonterminal status {status} for {workflow_name}/{run_id}"
    )]
    NonTerminalStatus {
        workflow_name: String,
        run_id: String,
        status: String,
    },
}

struct OlderSnapshot {
    snapshot: Value,
    resource_id: Option<String>,
    project_id: Option<String>,
    created_at: String,
    created_at_z: Option<String>,
    updated_at: String,
    updated_at_z: Option<String>,
    created_at_zoned: bool,
}

struct NativeRun {
    status: String,
    state_shared: bool,
    older_wins: bool,
    engine_pinned: bool,
}

pub async fn import_workflow_history_v1(
    pool: &PgPool,
    schema: &str,
    workflow_name: &str,
    run_id: &str,
) -> Result<WorkflowHistoryImportOutcome, WorkflowHistoryImportError> {
    if !valid_schema_name(schema) {
        return Err(WorkflowHistoryImportError::InvalidSchema);
    }
    if LIVE_SNAPSHOT_WORKFLOWS.contains(&workflow_name) {
        return Ok(WorkflowHistoryImportOutcome::NoOlderSnapshot);
    }
    let mut tx = pool.begin().await?;
    configure_import_transaction(&mut tx).await?;
    ensure_retired_table(&mut tx).await?;
    let outcome = import_one_in_transaction(&mut tx, schema, workflow_name, run_id, false).await?;
    tx.commit().await?;
    Ok(outcome)
}

pub async fn import_workflow_history_v1_page(
    pool: &PgPool,
    limit: NonZeroU32,
) -> Result<WorkflowHistoryImportPage, WorkflowHistoryImportError> {
    if limit.get() > MAX_IMPORT_PAGE {
        return Err(WorkflowHistoryImportError::PageLimit {
            requested: limit.get(),
            maximum: MAX_IMPORT_PAGE,
        });
    }
    let mut tx = pool.begin().await?;
    configure_import_transaction(&mut tx).await?;
    ensure_retired_table(&mut tx).await?;
    if !source_table_exists(&mut tx).await? {
        tx.commit().await?;
        return Ok(WorkflowHistoryImportPage::Complete);
    }
    sqlx::query("LOCK TABLE public.scarlett_workflow_snapshot IN SHARE ROW EXCLUSIVE MODE")
        .execute(&mut *tx)
        .await?;
    ensure_supported_source_columns(&mut tx).await?;
    let keys = source_v1_keys(&mut tx, limit.get()).await?;
    if keys.is_empty() {
        tx.commit().await?;
        return Ok(WorkflowHistoryImportPage::Complete);
    }
    let mut retired = 0u32;
    for (workflow_name, run_id, was_retired) in keys {
        let Some(workflow_name) = workflow_name else {
            return Err(WorkflowHistoryImportError::UnrepresentableRunKey {
                workflow_name: "<null>".to_owned(),
                run_id: run_id.unwrap_or_else(|| "<null>".to_owned()),
            });
        };
        let Some(run_id) = run_id else {
            return Err(WorkflowHistoryImportError::UnrepresentableRunKey {
                workflow_name,
                run_id: "<null>".to_owned(),
            });
        };
        if workflow_name.is_empty() || run_id.is_empty() {
            return Err(WorkflowHistoryImportError::UnrepresentableRunKey {
                workflow_name,
                run_id,
            });
        }
        if was_retired {
            return Err(WorkflowHistoryImportError::RetiredKeyReappeared {
                workflow_name,
                run_id,
            });
        }
        if source_key_row_count(&mut tx, &workflow_name, &run_id).await? != 1 {
            return Err(WorkflowHistoryImportError::AmbiguousRunKey {
                workflow_name,
                run_id,
            });
        }
        let outcome =
            import_one_in_transaction(&mut tx, "public", &workflow_name, &run_id, true).await?;
        match outcome {
            WorkflowHistoryImportOutcome::Imported { .. }
            | WorkflowHistoryImportOutcome::AlreadyImported
            | WorkflowHistoryImportOutcome::NativeWon => {
                retired = retired
                    .checked_add(1)
                    .ok_or(WorkflowHistoryImportError::EntryLimit)?;
            }
            WorkflowHistoryImportOutcome::ActiveOwner => {
                return Err(WorkflowHistoryImportError::ActiveOwner { run_id });
            }
            WorkflowHistoryImportOutcome::OlderWinnerBlockedBySharedState => {
                return Err(WorkflowHistoryImportError::SharedState {
                    workflow_name,
                    run_id,
                });
            }
            WorkflowHistoryImportOutcome::NoOlderSnapshot => {
                return Err(WorkflowHistoryImportError::MissingSourceRow {
                    workflow_name,
                    run_id,
                });
            }
        }
    }
    if retired == 0 {
        tx.commit().await?;
        return Ok(WorkflowHistoryImportPage::Complete);
    }
    let retired = NonZeroU32::new(retired).ok_or(WorkflowHistoryImportError::EntryLimit)?;
    tx.commit().await?;
    Ok(WorkflowHistoryImportPage::Progress { retired })
}

async fn ensure_retired_table(tx: &mut Transaction<'_, Postgres>) -> Result<(), sqlx::Error> {
    sqlx::query(&format!(
        "CREATE TABLE IF NOT EXISTS {RETIRED_V1} (source_schema text NOT NULL, workflow_name text NOT NULL, run_id text NOT NULL, source_row jsonb, snapshot_text text, displaced_native jsonb, imported boolean NOT NULL DEFAULT false, source_retired boolean NOT NULL DEFAULT false, retired_at timestamptz NOT NULL DEFAULT clock_timestamp(), PRIMARY KEY (source_schema, workflow_name, run_id))"
    ))
    .execute(&mut **tx)
    .await?;
    sqlx::query(&format!(
        "ALTER TABLE {RETIRED_V1} ADD COLUMN IF NOT EXISTS snapshot_text text, \
         ADD COLUMN IF NOT EXISTS displaced_native jsonb, \
         ADD COLUMN IF NOT EXISTS imported boolean NOT NULL DEFAULT false, \
         ADD COLUMN IF NOT EXISTS source_retired boolean NOT NULL DEFAULT false"
    ))
    .execute(&mut **tx)
    .await?;
    Ok(())
}

async fn source_table_exists(tx: &mut Transaction<'_, Postgres>) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar("SELECT to_regclass('public.scarlett_workflow_snapshot') IS NOT NULL")
        .fetch_one(&mut **tx)
        .await
}

pub async fn workflow_history_v1_source_is_empty(
    pool: &PgPool,
) -> Result<bool, WorkflowHistoryImportError> {
    let exists: bool =
        sqlx::query_scalar("SELECT to_regclass('public.scarlett_workflow_snapshot') IS NOT NULL")
            .fetch_one(pool)
            .await?;
    if !exists {
        return Ok(true);
    }
    let query = format!(
        "SELECT NOT EXISTS (SELECT 1 FROM public.scarlett_workflow_snapshot s \
         WHERE {OLDER_SOURCE_PREDICATE})"
    );
    Ok(sqlx::query_scalar(&query)
        .bind(LIVE_SNAPSHOT_WORKFLOWS)
        .fetch_one(pool)
        .await?)
}

async fn ensure_supported_source_columns(
    tx: &mut Transaction<'_, Postgres>,
) -> Result<(), WorkflowHistoryImportError> {
    let columns: (bool, bool, bool, bool) = sqlx::query_as(
        "SELECT COALESCE(bool_or(column_name = 'workflow_name'), false), \
         COALESCE(bool_or(column_name = 'run_id'), false), \
         COALESCE(bool_or(column_name = 'snapshot'), false), \
         COALESCE(bool_or(column_name = 'createdAt'), false) \
         FROM information_schema.columns WHERE table_schema = 'public' \
         AND table_name = 'scarlett_workflow_snapshot'",
    )
    .fetch_one(&mut **tx)
    .await?;
    if !(columns.0 && columns.1 && columns.2 && columns.3) {
        return Err(WorkflowHistoryImportError::InvalidSnapshot);
    }
    Ok(())
}

async fn source_v1_keys(
    tx: &mut Transaction<'_, Postgres>,
    limit: u32,
) -> Result<Vec<(Option<String>, Option<String>, bool)>, sqlx::Error> {
    let query = format!(
        "SELECT s.workflow_name, s.run_id, EXISTS (SELECT 1 FROM public.scarlett_workflow_v1_retired r \
             WHERE r.source_schema = 'public' \
               AND r.workflow_name IS NOT DISTINCT FROM s.workflow_name \
               AND r.run_id IS NOT DISTINCT FROM s.run_id AND r.source_retired) \
         FROM public.scarlett_workflow_snapshot s WHERE {OLDER_SOURCE_PREDICATE} \
         ORDER BY s.workflow_name NULLS FIRST, s.run_id NULLS FIRST LIMIT $2"
    );
    sqlx::query_as(&query)
        .bind(LIVE_SNAPSHOT_WORKFLOWS)
        .bind(i64::from(limit))
        .fetch_all(&mut **tx)
        .await
}

async fn source_key_row_count(
    tx: &mut Transaction<'_, Postgres>,
    workflow_name: &str,
    run_id: &str,
) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT count(*)::bigint FROM public.scarlett_workflow_snapshot \
         WHERE workflow_name = $1 AND run_id = $2",
    )
    .bind(workflow_name)
    .bind(run_id)
    .fetch_one(&mut **tx)
    .await
}

async fn lock_and_count_older_rows(
    tx: &mut Transaction<'_, Postgres>,
    table: &str,
    workflow_name: &str,
    run_id: &str,
) -> Result<i64, sqlx::Error> {
    let rows = sqlx::query(&format!(
        "SELECT workflow_name FROM {table} WHERE workflow_name = $1 AND run_id = $2 FOR UPDATE"
    ))
    .bind(workflow_name)
    .bind(run_id)
    .fetch_all(&mut **tx)
    .await?;
    Ok(i64::try_from(rows.len()).unwrap_or(i64::MAX))
}

#[allow(clippy::too_many_arguments)]
async fn retain_older_snapshot(
    tx: &mut Transaction<'_, Postgres>,
    table: &str,
    schema: &str,
    workflow_name: &str,
    run_id: &str,
    displaced_native: Option<&Value>,
    retire_source: bool,
    imported: bool,
) -> Result<(), WorkflowHistoryImportError> {
    let displaced_native = displaced_native.map(serde_json::to_value).transpose()?;
    let query = if retire_source {
        format!(
            "WITH removed AS (DELETE FROM {table} WHERE workflow_name = $1 AND run_id = $2 RETURNING *) \
             INSERT INTO {RETIRED_V1} (source_schema, workflow_name, run_id, source_row, snapshot_text, displaced_native, imported, source_retired) \
             SELECT $3, workflow_name, run_id, to_jsonb(removed), removed.snapshot::text, $4::jsonb, $5, true FROM removed \
             ON CONFLICT (source_schema, workflow_name, run_id) DO UPDATE \
                 SET source_row = EXCLUDED.source_row, snapshot_text = EXCLUDED.snapshot_text, \
                     displaced_native = COALESCE(EXCLUDED.displaced_native, {RETIRED_V1}.displaced_native), \
                     imported = EXCLUDED.imported, source_retired = true, retired_at = clock_timestamp() RETURNING run_id"
        )
    } else {
        format!(
            "             INSERT INTO {RETIRED_V1} (source_schema, workflow_name, run_id, source_row, snapshot_text, displaced_native, imported, source_retired) \
             SELECT $3, s.workflow_name, s.run_id, to_jsonb(s), s.snapshot::text, $4::jsonb, $5, false FROM {table} s \
             WHERE s.workflow_name = $1 AND s.run_id = $2 \
             ON CONFLICT (source_schema, workflow_name, run_id) DO UPDATE \
                 SET source_row = EXCLUDED.source_row, snapshot_text = EXCLUDED.snapshot_text, \
                     displaced_native = COALESCE(EXCLUDED.displaced_native, {RETIRED_V1}.displaced_native), \
                     imported = EXCLUDED.imported, retired_at = clock_timestamp() RETURNING run_id"
        )
    };
    let retained = sqlx::query(&query)
        .bind(workflow_name)
        .bind(run_id)
        .bind(schema)
        .bind(displaced_native)
        .bind(imported)
        .fetch_optional(&mut **tx)
        .await?;
    if retained.is_none() {
        return Err(WorkflowHistoryImportError::SourceRowChanged {
            workflow_name: workflow_name.to_owned(),
            run_id: run_id.to_owned(),
        });
    }
    Ok(())
}

async fn configure_import_transaction(
    tx: &mut Transaction<'_, Postgres>,
) -> Result<(), sqlx::Error> {
    sqlx::query("SET LOCAL lock_timeout = '2s'")
        .execute(&mut **tx)
        .await?;
    sqlx::query("SET LOCAL statement_timeout = '5s'")
        .execute(&mut **tx)
        .await?;
    Ok(())
}

async fn import_one_in_transaction(
    tx: &mut Transaction<'_, Postgres>,
    schema: &str,
    workflow_name: &str,
    run_id: &str,
    retire_source: bool,
) -> Result<WorkflowHistoryImportOutcome, WorkflowHistoryImportError> {
    let older_table = format!("\"{schema}\".\"scarlett_workflow_snapshot\"");
    lock_run_ownership_claim(tx, run_id).await?;
    if active_owner(tx, run_id).await? {
        return Ok(WorkflowHistoryImportOutcome::ActiveOwner);
    }
    lock_workflow_run(tx, workflow_name, run_id).await?;
    if already_imported(tx, schema, workflow_name, run_id).await? {
        if retire_source {
            retain_older_snapshot(
                tx,
                &older_table,
                schema,
                workflow_name,
                run_id,
                None,
                true,
                true,
            )
            .await?;
        }
        return Ok(WorkflowHistoryImportOutcome::AlreadyImported);
    }
    if retire_source {
        let count = lock_and_count_older_rows(tx, &older_table, workflow_name, run_id).await?;
        if count != 1 {
            return Err(WorkflowHistoryImportError::AmbiguousRunKey {
                workflow_name: workflow_name.to_owned(),
                run_id: run_id.to_owned(),
            });
        }
    }
    let Some(older_data) =
        read_older_snapshot(tx, &older_table, schema, workflow_name, run_id).await?
    else {
        return Ok(WorkflowHistoryImportOutcome::NoOlderSnapshot);
    };
    if legacy_is_engine_pinned(&older_data.snapshot) {
        return Err(WorkflowHistoryImportError::EnginePinned {
            workflow_name: workflow_name.to_owned(),
            run_id: run_id.to_owned(),
        });
    }
    if retire_source && !is_restorable_status(older_status(&older_data.snapshot)?) {
        return Err(WorkflowHistoryImportError::NonTerminalStatus {
            workflow_name: workflow_name.to_owned(),
            run_id: run_id.to_owned(),
            status: older_status(&older_data.snapshot)?.to_owned(),
        });
    }
    let native = read_native_run(
        tx,
        &older_table,
        workflow_name,
        run_id,
        older_data.created_at_zoned,
    )
    .await?;
    if native
        .as_ref()
        .is_some_and(|native_run| native_run.engine_pinned)
    {
        return Err(WorkflowHistoryImportError::EnginePinned {
            workflow_name: workflow_name.to_owned(),
            run_id: run_id.to_owned(),
        });
    }
    if retire_source
        && let Some(native_run) = &native
        && native_run.older_wins
        && !is_terminal_status(&native_run.status)
    {
        return Err(WorkflowHistoryImportError::NonTerminalStatus {
            workflow_name: workflow_name.to_owned(),
            run_id: run_id.to_owned(),
            status: native_run.status.clone(),
        });
    }
    if let Some(native) = &native {
        if !native.older_wins {
            retain_older_snapshot(
                tx,
                &older_table,
                schema,
                workflow_name,
                run_id,
                None,
                retire_source,
                false,
            )
            .await?;
            return Ok(WorkflowHistoryImportOutcome::NativeWon);
        }
        if native.state_shared || has_state_base_refs(tx, workflow_name, run_id).await? {
            return Ok(WorkflowHistoryImportOutcome::OlderWinnerBlockedBySharedState);
        }
    }
    let replace_native = native.is_some();
    let archived_native = match native {
        Some(_) => Some(archive_native(tx, workflow_name, run_id).await?),
        None => None,
    };
    let (header, entries, state_write) = encode_older_history(&older_data)?;
    let imported_entries = u64::try_from(entries.as_array().map_or(0, Vec::len))
        .map_err(|_| WorkflowHistoryImportError::EntryLimit)?;
    invalidate_stale_owner(tx, run_id).await?;
    retain_older_snapshot(
        tx,
        &older_table,
        schema,
        workflow_name,
        run_id,
        archived_native.as_ref(),
        retire_source,
        true,
    )
    .await?;
    persist_import(
        tx,
        workflow_name,
        run_id,
        &older_data,
        header,
        entries,
        state_write,
        replace_native,
    )
    .await?;
    Ok(WorkflowHistoryImportOutcome::Imported {
        entries: imported_entries,
    })
}

async fn read_older_snapshot(
    tx: &mut Transaction<'_, Postgres>,
    table: &str,
    schema: &str,
    workflow_name: &str,
    run_id: &str,
) -> Result<Option<OlderSnapshot>, WorkflowHistoryImportError> {
    type SnapshotColumns = (
        bool,
        Option<bool>,
        Option<bool>,
        Option<bool>,
        Option<bool>,
        Option<bool>,
        Option<bool>,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<bool>,
    );
    let columns: SnapshotColumns = sqlx::query_as(
        "SELECT EXISTS (SELECT 1 FROM information_schema.columns WHERE table_schema = $1 \
         AND table_name = 'scarlett_workflow_snapshot'), \
         bool_or(column_name = 'snapshot'), \
         bool_or(column_name = 'createdAt'), \
         bool_or(column_name = 'updatedAt'), \
         bool_or(column_name = 'resourceId'), \
         bool_or(column_name = 'createdAtZ'), \
         bool_or(column_name = 'updatedAtZ'), \
         MAX(data_type) FILTER (WHERE column_name = 'createdAt'), \
         MAX(data_type) FILTER (WHERE column_name = 'updatedAt'), \
         MAX(data_type) FILTER (WHERE column_name = 'createdAtZ'), \
         MAX(data_type) FILTER (WHERE column_name = 'updatedAtZ'), \
         bool_or(column_name = 'project_id') \
         FROM information_schema.columns WHERE table_schema = $1 \
         AND table_name = 'scarlett_workflow_snapshot'",
    )
    .bind(schema)
    .fetch_one(&mut **tx)
    .await?;
    if !columns.0 {
        return Ok(None);
    }
    if columns.1 != Some(true) || columns.2 != Some(true) {
        return Err(WorkflowHistoryImportError::InvalidSnapshot);
    }
    let created_at_type = columns
        .7
        .as_deref()
        .ok_or(WorkflowHistoryImportError::InvalidSnapshot)?;
    let created_at_zoned = created_at_type == "timestamp with time zone";
    let updated_at_zoned = columns
        .8
        .as_deref()
        .is_some_and(|data_type| data_type == "timestamp with time zone");
    if !matches!(
        created_at_type,
        "timestamp without time zone" | "timestamp with time zone"
    ) {
        return Err(WorkflowHistoryImportError::InvalidSnapshot);
    }
    if columns.3 == Some(true)
        && !matches!(
            columns.8.as_deref(),
            Some("timestamp without time zone" | "timestamp with time zone")
        )
    {
        return Err(WorkflowHistoryImportError::InvalidSnapshot);
    }
    let has_resource = columns.4 == Some(true);
    let has_updated_at = columns.3 == Some(true);
    let has_created_at_z = columns.5 == Some(true);
    let has_updated_at_z = columns.6 == Some(true);
    if has_created_at_z && columns.9.as_deref() != Some("timestamp with time zone") {
        return Err(WorkflowHistoryImportError::InvalidSnapshot);
    }
    if has_updated_at_z && columns.10.as_deref() != Some("timestamp with time zone") {
        return Err(WorkflowHistoryImportError::InvalidSnapshot);
    }
    let resource = if has_resource {
        "\"resourceId\""
    } else {
        "NULL::text"
    };
    let project = if columns.11 == Some(true) {
        "project_id"
    } else {
        "NULL::text"
    };
    let created_at = if created_at_zoned {
        "(\"createdAt\" AT TIME ZONE 'UTC')::text"
    } else {
        "\"createdAt\"::text"
    };
    let updated_at = if has_updated_at && updated_at_zoned {
        "(\"updatedAt\" AT TIME ZONE 'UTC')::text"
    } else if has_updated_at {
        "\"updatedAt\"::text"
    } else {
        created_at
    };
    let created_at_z = if has_created_at_z && created_at_zoned {
        "COALESCE(\"createdAtZ\"::text, \"createdAt\"::timestamptz::text)"
    } else if has_created_at_z {
        "COALESCE(\"createdAtZ\"::text, (\"createdAt\" AT TIME ZONE 'UTC')::timestamptz::text)"
    } else if created_at_zoned {
        "\"createdAt\"::timestamptz::text"
    } else {
        "(\"createdAt\" AT TIME ZONE 'UTC')::timestamptz::text"
    };
    let updated_at_z = if has_updated_at_z && updated_at_zoned {
        "COALESCE(\"updatedAtZ\"::text, \"updatedAt\"::timestamptz::text)"
    } else if has_updated_at_z && has_updated_at {
        "COALESCE(\"updatedAtZ\"::text, (\"updatedAt\" AT TIME ZONE 'UTC')::timestamptz::text)"
    } else if has_updated_at_z {
        "\"updatedAtZ\"::text"
    } else if has_updated_at && updated_at_zoned {
        "\"updatedAt\"::timestamptz::text"
    } else if has_updated_at {
        "(\"updatedAt\" AT TIME ZONE 'UTC')::timestamptz::text"
    } else {
        created_at_z
    };
    let sql = format!(
        r#"SELECT CASE WHEN COALESCE(octet_length({resource}), 0) <= $3 THEN {resource} END AS resource_id,
         {project} AS project_id,
         {created_at} AS created_at, {created_at_z} AS created_at_z,
         {updated_at} AS updated_at, {updated_at_z} AS updated_at_z,
         COALESCE(octet_length({resource}), 0) > $3 OR
         GREATEST(pg_column_size(snapshot)::bigint, octet_length(snapshot::text)::bigint)
           > $3 - COALESCE(octet_length({resource}), 0) AS oversized,
         CASE WHEN COALESCE(octet_length({resource}), 0) > $3 THEN NULL
              WHEN pg_column_size(snapshot)::bigint > $3 - COALESCE(octet_length({resource}), 0) THEN NULL
              WHEN octet_length(snapshot::text)::bigint > $3 - COALESCE(octet_length({resource}), 0) THEN NULL
              ELSE snapshot::text END AS bounded_snapshot
         FROM {table} WHERE workflow_name = $1 AND run_id = $2
         ORDER BY "createdAt" DESC LIMIT 1 FOR UPDATE"#
    );
    let row = sqlx::query(&sql)
        .bind(workflow_name)
        .bind(run_id)
        .bind(MAX_WORKFLOW_RUN_DETAIL_BYTES)
        .fetch_optional(&mut **tx)
        .await?;
    let Some(row) = row else { return Ok(None) };
    if row.try_get::<bool, _>("oversized")? {
        return Err(WorkflowHistoryImportError::ReadBudget);
    }
    let raw: String = row.try_get("bounded_snapshot")?;
    let snapshot = match decode_snapshot(&raw)? {
        Value::String(encoded) => decode_snapshot(&encoded)?,
        value => value,
    };
    if !snapshot.is_object() {
        return Err(WorkflowHistoryImportError::InvalidSnapshot);
    }
    let created_at: String = row.try_get("created_at")?;
    let updated_at = row
        .try_get::<Option<String>, _>("updated_at")?
        .unwrap_or_else(|| created_at.clone());
    Ok(Some(OlderSnapshot {
        snapshot,
        resource_id: row.try_get("resource_id")?,
        project_id: row.try_get("project_id")?,
        created_at,
        created_at_z: row.try_get("created_at_z")?,
        updated_at,
        updated_at_z: row.try_get("updated_at_z")?,
        created_at_zoned,
    }))
}

async fn read_native_run(
    tx: &mut Transaction<'_, Postgres>,
    older_table: &str,
    workflow_name: &str,
    run_id: &str,
    older_created_at_zoned: bool,
) -> Result<Option<NativeRun>, sqlx::Error> {
    let legacy_created_at = if older_created_at_zoned {
        "(v1.\"createdAt\" AT TIME ZONE 'UTC')"
    } else {
        "v1.\"createdAt\""
    };
    let sql = format!(
        r#"SELECT r.header, r.status, r."stateShared" AS state_shared,
         r.header ? 'scarlettEngine' AS engine_pinned,
         COALESCE((SELECT {legacy_created_at} >= r."createdAt"
                   FROM {older_table} v1 WHERE v1.workflow_name = $1 AND v1.run_id = $2
                   ORDER BY v1."createdAt" DESC LIMIT 1), false) AS legacy_wins
         FROM {RUNS} r WHERE r.workflow_name = $1 AND r.run_id = $2 FOR UPDATE"#
    );
    let row = sqlx::query(&sql)
        .bind(workflow_name)
        .bind(run_id)
        .fetch_optional(&mut **tx)
        .await?;
    row.map(|row| {
        Ok(NativeRun {
            status: row.try_get("status")?,
            state_shared: row.try_get("state_shared")?,
            older_wins: row.try_get("legacy_wins")?,
            engine_pinned: row.try_get("engine_pinned")?,
        })
    })
    .transpose()
}

fn is_restorable_status(status: &str) -> bool {
    status == "suspended" || is_terminal_status(status)
}

fn is_terminal_status(status: &str) -> bool {
    matches!(
        status,
        "success" | "failed" | "tripwire" | "canceled" | "bailed" | "skipped"
    )
}

async fn already_imported(
    tx: &mut Transaction<'_, Postgres>,
    schema: &str,
    workflow_name: &str,
    run_id: &str,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(&format!(
        "SELECT imported FROM {RETIRED_V1} \
         WHERE source_schema = $1 AND workflow_name = $2 AND run_id = $3"
    ))
    .bind(schema)
    .bind(workflow_name)
    .bind(run_id)
    .fetch_optional(&mut **tx)
    .await
    .map(|imported: Option<bool>| imported.unwrap_or(false))
}

async fn active_owner(
    tx: &mut Transaction<'_, Postgres>,
    run_id: &str,
) -> Result<bool, sqlx::Error> {
    let row = sqlx::query(&format!(
        "SELECT COALESCE(\"leaseExpiresAt\" > \
         (EXTRACT(EPOCH FROM clock_timestamp()) * 1000)::bigint, false) AS active \
         FROM {OWNERS} WHERE \"runId\" = $1 FOR UPDATE"
    ))
    .bind(run_id)
    .fetch_optional(&mut **tx)
    .await?;
    row.map(|row| row.try_get("active"))
        .transpose()
        .map(|active| active.unwrap_or(false))
}

async fn invalidate_stale_owner(
    tx: &mut Transaction<'_, Postgres>,
    run_id: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(&format!(
        "UPDATE {OWNERS} SET generation = generation + 1, \"leaseExpiresAt\" = NULL, \"updatedAt\" = (EXTRACT(EPOCH FROM clock_timestamp()) * 1000)::bigint \
         WHERE \"runId\" = $1"
    ))
    .bind(run_id)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

async fn has_state_base_refs(
    tx: &mut Transaction<'_, Postgres>,
    workflow_name: &str,
    run_id: &str,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(&format!(
        "SELECT EXISTS (SELECT 1 FROM {ENTRIES} WHERE kind = 'state-base' \
         AND ((payload ->> 'workflowName' = $1 AND payload ->> 'runId' = $2) \
           OR (workflow_name = $1 AND run_id = $2)))"
    ))
    .bind(workflow_name)
    .bind(run_id)
    .fetch_one(&mut **tx)
    .await
}

async fn archive_native(
    tx: &mut Transaction<'_, Postgres>,
    workflow_name: &str,
    run_id: &str,
) -> Result<Value, WorkflowHistoryImportError> {
    let bytes: i64 = sqlx::query_scalar(&format!(
        r#"WITH bounded_entries AS (
               SELECT e.* FROM {ENTRIES} e
               WHERE e.workflow_name = $1 AND e.run_id = $2
               ORDER BY e.seq LIMIT {}
           ), entry_budget AS (
               SELECT count(*)::bigint AS entry_count,
                      COALESCE(SUM(CASE
                          WHEN pg_column_size(e.payload)::bigint > {MAX_WORKFLOW_RUN_DETAIL_BYTES}
                            OR COALESCE(octet_length(e.step_id), 0) > {MAX_WORKFLOW_RUN_DETAIL_BYTES}
                          THEN {MAX_WORKFLOW_RUN_DETAIL_BYTES} + 1
                          ELSE octet_length(to_jsonb(e)::text)::bigint + 128
                      END), 0)::bigint AS entry_bytes
               FROM bounded_entries e
           )
           SELECT CASE
               WHEN entry_budget.entry_count > {MAX_IMPORTED_ENTRIES} THEN {MAX_WORKFLOW_RUN_DETAIL_BYTES} + 1
               WHEN pg_column_size(r.header)::bigint > {MAX_WORKFLOW_RUN_DETAIL_BYTES} THEN {MAX_WORKFLOW_RUN_DETAIL_BYTES} + 1
               ELSE octet_length(to_jsonb(r)::text)::bigint + entry_budget.entry_bytes
           END::bigint
           FROM {RUNS} r CROSS JOIN entry_budget
           WHERE r.workflow_name = $1 AND r.run_id = $2"#,
        MAX_IMPORTED_ENTRIES + 1
    ))
    .bind(workflow_name)
    .bind(run_id)
    .fetch_one(&mut **tx)
    .await?;
    if bytes > MAX_WORKFLOW_RUN_DETAIL_BYTES {
        return Err(WorkflowHistoryImportError::ReadBudget);
    }
    let archive = sqlx::query_scalar(&format!(
        r#"SELECT jsonb_build_object('run', to_jsonb(r), 'entries',
             COALESCE((SELECT jsonb_agg(jsonb_build_object(
                 'seq', e.seq, 'kind', e.kind, 'step_id', e.step_id,
                 'payload', e.payload, 'first_seq', e.first_seq) ORDER BY e.seq)
                 FROM {ENTRIES} e WHERE e.workflow_name = r.workflow_name AND e.run_id = r.run_id),
                 '[]'::jsonb))
           FROM {RUNS} r WHERE r.workflow_name = $1 AND r.run_id = $2"#
    ))
    .bind(workflow_name)
    .bind(run_id)
    .fetch_optional(&mut **tx)
    .await?;
    archive.ok_or(WorkflowHistoryImportError::ReadBudget)
}

/// The run header, its journal entries and the state columns to write.
type EncodedHistory = (
    Map<String, Value>,
    Value,
    Option<scarlett_core::contracts::workflow_checkpoint::StateColumnsWrite>,
);

fn encode_older_history(
    older_data: &OlderSnapshot,
) -> Result<EncodedHistory, WorkflowHistoryImportError> {
    let snapshot = older_data
        .snapshot
        .as_object()
        .ok_or(WorkflowHistoryImportError::InvalidSnapshot)?;
    let status = older_status(&older_data.snapshot)?;
    let context = snapshot.get("context").and_then(Value::as_object);
    let steps_count = context.map_or(0, |fields| {
        fields
            .len()
            .saturating_sub(usize::from(fields.contains_key("__state")))
    });
    let state = context
        .and_then(|fields| fields.get("__state"))
        .or_else(|| snapshot.get("value"));
    let entry_count = steps_count
        .checked_add(usize::from(state.is_some()))
        .ok_or(WorkflowHistoryImportError::EntryLimit)?;
    if entry_count > MAX_IMPORTED_ENTRIES {
        return Err(WorkflowHistoryImportError::EntryLimit);
    }

    let mut steps = Map::with_capacity(steps_count);
    if let Some(context) = context {
        steps.extend(
            context
                .iter()
                .filter(|(key, _)| key.as_str() != "__state")
                .map(|(key, value)| (key.clone(), value.clone())),
        );
    }
    let state_write = state_columns_write_json(state, false, None, false);
    let no_step_patches = Map::new();
    let entries = journal_entries(
        &steps,
        WorkflowWriteState {
            state,
            state_base: None,
            state_patch: None,
        },
        false,
        &no_step_patches,
    );
    let entries = serde_json::to_value(entries)?;
    let entry_len = entries.as_array().map_or(0, Vec::len);
    if entry_len != entry_count || entry_len > MAX_IMPORTED_ENTRIES {
        return Err(WorkflowHistoryImportError::EntryLimit);
    }

    let mut header = Map::with_capacity(snapshot.len());
    header.extend(
        snapshot
            .iter()
            .filter(|(key, _)| {
                !matches!(
                    key.as_str(),
                    "context"
                        | "value"
                        | "createdAt"
                        | "updatedAt"
                        | "createdAtZ"
                        | "updatedAtZ"
                        | "resourceId"
                        | "threadId"
                        | "__scarlettNativeProcessor"
                )
            })
            .map(|(key, value)| (key.clone(), value.clone())),
    );
    header.insert("status".to_owned(), Value::String(status.to_owned()));
    Ok((header, entries, state_write))
}

#[allow(clippy::too_many_arguments)]
async fn persist_import(
    tx: &mut Transaction<'_, Postgres>,
    workflow_name: &str,
    run_id: &str,
    older_data: &OlderSnapshot,
    header: Map<String, Value>,
    entries: Value,
    state_write: Option<scarlett_core::contracts::workflow_checkpoint::StateColumnsWrite>,
    replace_native: bool,
) -> Result<(), WorkflowHistoryImportError> {
    let entries_count = entries.as_array().map_or(0, Vec::len);
    let last_seq =
        i32::try_from(entries_count).map_err(|_| WorkflowHistoryImportError::EntryLimit)?;
    let has_state = state_write.is_some();
    let (patch_count, patch_bytes, state_bytes) = match state_write {
        Some(write) => (
            i32::try_from(write.patch_count).map_err(|_| WorkflowHistoryImportError::EntryLimit)?,
            i32::try_from(write.patch_bytes).map_err(|_| WorkflowHistoryImportError::EntryLimit)?,
            write
                .state_bytes
                .map(i32::try_from)
                .transpose()
                .map_err(|_| WorkflowHistoryImportError::EntryLimit)?,
        ),
        None => (0, 0, None),
    };
    let encoded_header = encode_pg_json(&header)?;
    let encoded_entries = encode_pg_json(&entries)?;
    let state_seq = if has_state { last_seq } else { 0 };
    let run_sql = if replace_native {
        format!(
            "UPDATE {RUNS} SET \"resourceId\" = COALESCE($3, \"resourceId\"), \
             \"threadId\" = COALESCE($4, \"threadId\"), \
             status = $5, header = $6::jsonb, \
             \"lastSeq\" = $7, \"startStateSeq\" = 0, \"stateShared\" = false, \
             \"stateSeq\" = $8, \"statePatchCount\" = $9, \"statePatchBytes\" = $10, \
             \"stateBytes\" = $11, \"runToken\" = gen_random_uuid()::text, \
             \"createdAt\" = $12::timestamp, \"updatedAt\" = $13::timestamp, \
             \"createdAtZ\" = $14::timestamptz, \"updatedAtZ\" = $15::timestamptz \
             WHERE workflow_name = $1 AND run_id = $2 AND NOT \"stateShared\" \
               AND project_id IS NOT NULL AND project_id = $16 RETURNING run_id"
        )
    } else {
        format!(
            "INSERT INTO {RUNS} (workflow_name, run_id, \"resourceId\", \"threadId\", project_id, \
             status, header, \"lastSeq\", \"startStateSeq\", \"stateShared\", \
             \"stateSeq\", \"statePatchCount\", \"statePatchBytes\", \"stateBytes\", \
             \"runToken\", \"createdAt\", \"updatedAt\", \"createdAtZ\", \"updatedAtZ\") \
             VALUES ($1, $2, $3, $4, $16, $5, $6::jsonb, $7, 0, false, $8, $9, $10, $11, \
                     gen_random_uuid()::text, $12::timestamp, $13::timestamp, \
                     $14::timestamptz, $15::timestamptz) \
             ON CONFLICT (workflow_name, run_id) DO NOTHING RETURNING run_id"
        )
    };
    let stored = sqlx::query(&run_sql)
        .bind(workflow_name)
        .bind(run_id)
        .bind(older_data.resource_id.as_deref())
        .bind(older_thread_id(&older_data.snapshot))
        .bind(older_status(&older_data.snapshot)?)
        .bind(&encoded_header)
        .bind(last_seq)
        .bind(state_seq)
        .bind(patch_count)
        .bind(patch_bytes)
        .bind(state_bytes)
        .bind(&older_data.created_at)
        .bind(&older_data.updated_at)
        .bind(older_data.created_at_z.as_deref())
        .bind(older_data.updated_at_z.as_deref())
        .bind(older_data.project_id.as_deref())
        .fetch_optional(&mut **tx)
        .await?;
    if stored.is_none() {
        return Err(sqlx::Error::RowNotFound.into());
    }
    if replace_native {
        sqlx::query(&format!(
            "DELETE FROM {ENTRIES} WHERE workflow_name = $1 AND run_id = $2"
        ))
        .bind(workflow_name)
        .bind(run_id)
        .execute(&mut **tx)
        .await?;
    }
    sqlx::query(&format!(
        "INSERT INTO {ENTRIES} (workflow_name, run_id, seq, kind, step_id, payload, first_seq) \
         SELECT $1, $2, entry.ordinality::int, entry.elem ->> 'kind', \
                entry.elem ->> 'step_id', entry.elem -> 'payload', \
                CASE WHEN entry.elem ->> 'kind' = 'step' THEN entry.ordinality::int END \
         FROM jsonb_array_elements($3::jsonb) WITH ORDINALITY AS entry(elem, ordinality)"
    ))
    .bind(workflow_name)
    .bind(run_id)
    .bind(encoded_entries)
    .execute(&mut **tx)
    .await?;

    let stored_bytes: i64 = sqlx::query_scalar(&format!(
        r#"WITH entry_budget AS (
               SELECT count(*)::bigint AS entry_count,
                      COALESCE(SUM(CASE
                          WHEN pg_column_size(e.payload)::bigint > {MAX_WORKFLOW_RUN_DETAIL_BYTES}
                            OR COALESCE(octet_length(e.step_id), 0) > {MAX_WORKFLOW_RUN_DETAIL_BYTES}
                          THEN {MAX_WORKFLOW_RUN_DETAIL_BYTES} + 1
                          ELSE octet_length(to_jsonb(e)::text)::bigint + 128
                      END), 0)::bigint AS entry_bytes
               FROM {ENTRIES} e WHERE e.workflow_name = $1 AND e.run_id = $2
           )
           SELECT CASE
               WHEN entry_budget.entry_count > {MAX_IMPORTED_ENTRIES} THEN {MAX_WORKFLOW_RUN_DETAIL_BYTES} + 1
               WHEN pg_column_size(r.header)::bigint > {MAX_WORKFLOW_RUN_DETAIL_BYTES} THEN {MAX_WORKFLOW_RUN_DETAIL_BYTES} + 1
               ELSE octet_length(to_jsonb(r)::text)::bigint + entry_budget.entry_bytes
           END::bigint
           FROM {RUNS} r CROSS JOIN entry_budget
           WHERE r.workflow_name = $1 AND r.run_id = $2"#
    ))
    .bind(workflow_name)
    .bind(run_id)
    .fetch_one(&mut **tx)
    .await?;
    if stored_bytes > MAX_WORKFLOW_RUN_DETAIL_BYTES {
        return Err(WorkflowHistoryImportError::ReadBudget);
    }
    Ok(())
}

fn legacy_is_engine_pinned(snapshot: &Value) -> bool {
    snapshot.get("scarlettEngine").is_some()
}

fn older_status(snapshot: &Value) -> Result<&str, WorkflowHistoryImportError> {
    snapshot
        .get("status")
        .and_then(Value::as_str)
        .filter(|status| !status.is_empty())
        .ok_or(WorkflowHistoryImportError::InvalidSnapshot)
}

fn older_thread_id(snapshot: &Value) -> Option<&str> {
    crate::sessions::suspended_runs::memory_info(snapshot)
        .and_then(|info| info.get("threadId"))
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .or_else(|| {
            snapshot
                .get("threadId")
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty())
        })
}
