use serde_json::Value;
use sqlx::{PgPool, Postgres, Row, Transaction};
use thiserror::Error;

use crate::{
    WorkflowStorageVersion,
    workflow_full_run::{WorkflowFullRunError, load_materialized_snapshot},
    workflow_legacy_snapshot::decode_snapshot,
    workflow_state_reads::begin_read_snapshot,
};

const SNAPSHOTS: &str = "mastra_workflow_snapshot";
const RUNS: &str = "mastra_workflow_runs";

#[derive(Debug, Error)]
pub enum WorkflowSnapshotCompatError {
    #[error("invalid PostgreSQL schema identifier")]
    InvalidSchema,
    #[error("selected storage-v2 run disappeared within its read transaction")]
    MissingSelectedRun,
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error(transparent)]
    FullRun(#[from] WorkflowFullRunError),
    #[error("legacy workflow snapshot JSON could not be decoded")]
    SnapshotJson(#[from] serde_json::Error),
}

fn quoted_schema(schema: &str) -> Result<String, WorkflowSnapshotCompatError> {
    if schema.is_empty() || schema.contains('\0') {
        return Err(WorkflowSnapshotCompatError::InvalidSchema);
    }
    Ok(format!("\"{}\"", schema.replace('"', "\"\"")))
}

async fn legacy_columns(
    tx: &mut Transaction<'_, Postgres>,
    schema: &str,
) -> Result<(bool, bool, bool), sqlx::Error> {
    sqlx::query_as(
        "SELECT COALESCE(bool_or(column_name = 'resourceId'), false), \
                COALESCE(bool_or(column_name = 'createdAtZ'), false), \
                COALESCE(bool_or(column_name = 'updatedAtZ'), false) \
         FROM information_schema.columns WHERE table_schema = $1 AND table_name = $2",
    )
    .bind(schema)
    .bind(SNAPSHOTS)
    .fetch_one(&mut **tx)
    .await
}

/// Reconstructs a storage-v2 workflow snapshot inside the caller's transaction.
///
/// # Errors
/// Returns database failures or errors materializing the journal and referenced state.
pub(crate) async fn load_v2_snapshot_in_transaction(
    tx: &mut Transaction<'_, Postgres>,
    workflow_name: &str,
    run_id: &str,
) -> Result<Option<Value>, WorkflowSnapshotCompatError> {
    Ok(load_materialized_snapshot(tx, workflow_name, run_id, None).await?)
}

/// Loads a snapshot using v2-first automatic lookup, or the requested storage version only.
///
/// Omit `storage_version` for automatic v2-then-v1 lookup.
///
/// # Errors
/// Returns database failures, schema errors, or snapshot reconstruction/decoding failures.
pub async fn load_workflow_snapshot(
    pool: &PgPool,
    schema: &str,
    workflow_name: &str,
    run_id: &str,
    storage_version: Option<WorkflowStorageVersion>,
) -> Result<Option<Value>, WorkflowSnapshotCompatError> {
    let mut tx = begin_read_snapshot(pool).await?;
    let v2_snapshot = if storage_version == Some(WorkflowStorageVersion::V1) {
        None
    } else {
        load_v2_snapshot_in_transaction(&mut tx, workflow_name, run_id).await?
    };
    if let Some(snapshot) = v2_snapshot {
        tx.commit().await?;
        return Ok(Some(snapshot));
    }
    if storage_version == Some(WorkflowStorageVersion::V2) {
        tx.commit().await?;
        return Ok(None);
    }
    let snapshot = load_v1_snapshot_in_transaction(&mut tx, schema, workflow_name, run_id).await?;
    tx.commit().await?;
    Ok(snapshot)
}

async fn load_v1_snapshot_in_transaction(
    tx: &mut Transaction<'_, Postgres>,
    schema: &str,
    workflow_name: &str,
    run_id: &str,
) -> Result<Option<Value>, WorkflowSnapshotCompatError> {
    let table = format!("{}.\"{}\"", quoted_schema(schema)?, SNAPSHOTS);
    let row = sqlx::query(&format!(
        "SELECT snapshot::text AS snapshot FROM {table} \
         WHERE workflow_name = $1 AND run_id = $2 ORDER BY \"createdAt\" DESC LIMIT 1"
    ))
    .bind(workflow_name)
    .bind(run_id)
    .fetch_optional(&mut **tx)
    .await?;
    row.map(|row| {
        row.try_get::<Option<String>, _>("snapshot")?
            .as_deref()
            .map(decode_snapshot)
            .transpose()
            .map_err(WorkflowSnapshotCompatError::from)
    })
    .transpose()
    .map(Option::flatten)
}

/// Returns the newest matching run across enabled storage versions.
///
/// The combined query sorts by `createdAt`; v2 results include `storageVersion: 2`.
///
/// # Errors
/// Returns database failures, schema errors, or failures materializing the selected v2 run.
pub async fn get_workflow_run_by_id(
    pool: &PgPool,
    schema_name: &str,
    run_id: Option<&str>,
    workflow_name: Option<&str>,
    storage_version: Option<WorkflowStorageVersion>,
) -> Result<Option<Value>, WorkflowSnapshotCompatError> {
    let mut tx = begin_read_snapshot(pool).await?;
    let v1 = if storage_version == Some(WorkflowStorageVersion::V2) {
        None
    } else {
        let schema = quoted_schema(schema_name)?;
        let (resource, created_z, updated_z) = legacy_columns(&mut tx, schema_name).await?;
        let selected_resource = if resource {
            "\"resourceId\""
        } else {
            "NULL::text AS \"resourceId\""
        };
        let selected_created_z = if created_z {
            "\"createdAtZ\""
        } else {
            "NULL::timestamptz AS \"createdAtZ\""
        };
        let selected_updated_z = if updated_z {
            "\"updatedAtZ\""
        } else {
            "NULL::timestamptz AS \"updatedAtZ\""
        };
        Some(format!(
            "SELECT workflow_name, run_id, {selected_resource}, snapshot::text AS snapshot, \
             \"createdAt\", {selected_created_z}, \"updatedAt\", {selected_updated_z}, 1 AS version \
             FROM {schema}.\"{SNAPSHOTS}\" WHERE ($1::text IS NULL OR run_id = $1) \
             AND ($2::text IS NULL OR workflow_name = $2)"
        ))
    };
    let v2 = (storage_version != Some(WorkflowStorageVersion::V1)).then(|| {
        format!(
            "SELECT workflow_name, run_id, \"resourceId\", NULL::text AS snapshot, \
             \"createdAt\", \"createdAtZ\", \"updatedAt\", \"updatedAtZ\", 2 AS version \
             FROM public.\"{RUNS}\" WHERE ($1::text IS NULL OR run_id = $1) \
             AND ($2::text IS NULL OR workflow_name = $2)"
        )
    });
    let branches = [v1, v2]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" UNION ALL ");
    let row = sqlx::query(&format!(
        "SELECT candidates.*, \
         to_char(COALESCE(candidates.\"createdAtZ\", candidates.\"createdAt\") AT TIME ZONE 'UTC', \
         'YYYY-MM-DD\"T\"HH24:MI:SS.MS\"Z\"') AS created_at, \
         to_char(COALESCE(candidates.\"updatedAtZ\", candidates.\"updatedAt\") AT TIME ZONE 'UTC', \
         'YYYY-MM-DD\"T\"HH24:MI:SS.MS\"Z\"') AS updated_at \
         FROM ({branches}) AS candidates ORDER BY candidates.\"createdAt\" DESC LIMIT 1"
    ))
    .bind(run_id.filter(|id| !id.is_empty()))
    .bind(workflow_name.filter(|name| !name.is_empty()))
    .fetch_optional(&mut *tx)
    .await?;
    let Some(row) = row else {
        tx.commit().await?;
        return Ok(None);
    };
    let version: i32 = row.try_get("version")?;
    let selected_workflow: String = row.try_get("workflow_name")?;
    let selected_run: String = row.try_get("run_id")?;
    let result = if version == 2 {
        materialized_run_result(&mut tx, &row, &selected_workflow, &selected_run).await?
    } else {
        legacy_run_result(&row)?
    };
    tx.commit().await?;
    Ok(Some(result))
}

async fn materialized_run_result(
    tx: &mut Transaction<'_, Postgres>,
    row: &sqlx::postgres::PgRow,
    workflow_name: &str,
    run_id: &str,
) -> Result<Value, WorkflowSnapshotCompatError> {
    let snapshot = load_v2_snapshot_in_transaction(tx, workflow_name, run_id)
        .await?
        .ok_or(WorkflowSnapshotCompatError::MissingSelectedRun)?;
    run_metadata(row, snapshot)
}

fn legacy_run_result(row: &sqlx::postgres::PgRow) -> Result<Value, WorkflowSnapshotCompatError> {
    let snapshot = row
        .try_get::<Option<String>, _>("snapshot")?
        .as_deref()
        .map(decode_snapshot)
        .transpose()?
        .unwrap_or(Value::Null);
    run_metadata(row, snapshot)
}

fn run_metadata(
    row: &sqlx::postgres::PgRow,
    snapshot: Value,
) -> Result<Value, WorkflowSnapshotCompatError> {
    let workflow_name: String = row.try_get("workflow_name")?;
    let run_id: String = row.try_get("run_id")?;
    let resource_id: Option<String> = row.try_get("resourceId")?;
    let created_at: String = row.try_get("created_at")?;
    let updated_at: String = row.try_get("updated_at")?;
    let mut object = serde_json::Map::from_iter([
        ("workflowName".to_owned(), Value::String(workflow_name)),
        ("runId".to_owned(), Value::String(run_id)),
        ("snapshot".to_owned(), snapshot),
        (
            "resourceId".to_owned(),
            resource_id.map_or_else(|| Value::Null, Value::String),
        ),
        ("createdAt".to_owned(), Value::String(created_at)),
        ("updatedAt".to_owned(), Value::String(updated_at)),
    ]);
    let version: i32 = row.try_get("version")?;
    if version == 2 {
        object.insert("storageVersion".to_owned(), Value::from(2));
    }
    Ok(Value::Object(object))
}
