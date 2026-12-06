use serde_json::{Map, Value};
use sqlx::{PgPool, Postgres, Row, Transaction, types::Json};
use thiserror::Error;

use crate::{
    WorkflowStorageVersion,
    workflow_full_run::{WorkflowFullRunError, load_materialized_snapshot},
    workflow_json::{WorkflowJsonError, encode_pg_json},
    workflow_legacy_snapshot::decode_snapshot,
    workflow_state_reads::js_truthy,
    workflow_write_fence::{RunWriteFence, WorkflowWriteFenceError, assert_write_fence},
};

const RUNS_TABLE: &str = "\"public\".\"mastra_workflow_runs\"";

#[derive(Debug, Error)]
pub enum WorkflowStateCompatError {
    #[error("PostgreSQL workflow state update failed")]
    Database(#[from] sqlx::Error),
    #[error(transparent)]
    Json(#[from] WorkflowJsonError),
    #[error("legacy workflow snapshot JSON could not be decoded")]
    SnapshotJson(#[from] serde_json::Error),
    #[error("workflow snapshot for run {run_id} has no usable context")]
    InvalidSnapshot { run_id: String },
    #[error(transparent)]
    FullRun(#[from] WorkflowFullRunError),
    #[error(transparent)]
    Fence(#[from] WorkflowWriteFenceError),
}

/// State patch and optional status guard used by `updateWorkflowState`.
pub struct UpdateWorkflowState<'a> {
    pub workflow_name: &'a str,
    pub run_id: &'a str,
    pub patch: &'a Map<String, Value>,
    pub expected_status: Option<&'a [String]>,
    pub storage_version: Option<WorkflowStorageVersion>,
}

/// Merge a state patch into the selected run representation without creating a missing run.
pub async fn update_workflow_state(
    pool: &PgPool,
    schema: &str,
    input: UpdateWorkflowState<'_>,
    fence: Option<RunWriteFence<'_>>,
) -> Result<Option<Value>, WorkflowStateCompatError> {
    let mut tx = pool.begin().await?;
    if let Some(fence) = fence {
        assert_write_fence(&mut tx, fence, "updateWorkflowState").await?;
    }
    let result = match input.storage_version {
        Some(WorkflowStorageVersion::V1) => update_v1(&mut tx, schema, &input).await?,
        storage_version => match update_v2(&mut tx, &input).await? {
            V2Update::Updated(snapshot) => snapshot,
            V2Update::StatusMismatch => None,
            V2Update::Missing if storage_version == Some(WorkflowStorageVersion::V2) => None,
            V2Update::Missing => update_v1(&mut tx, schema, &input).await?,
        },
    };
    tx.commit().await?;
    Ok(result)
}

enum V2Update {
    Missing,
    StatusMismatch,
    Updated(Option<Value>),
}

async fn update_v2(
    tx: &mut Transaction<'_, Postgres>,
    input: &UpdateWorkflowState<'_>,
) -> Result<V2Update, WorkflowStateCompatError> {
    let row = sqlx::query(&format!(
        "SELECT header FROM {RUNS_TABLE} WHERE workflow_name = $1 AND run_id = $2 FOR UPDATE"
    ))
    .bind(input.workflow_name)
    .bind(input.run_id)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(row) = row else {
        return Ok(V2Update::Missing);
    };
    let Json(mut header): Json<Map<String, Value>> = row.try_get("header")?;
    if !matches_expected_status(header.get("status"), input.expected_status) {
        return Ok(V2Update::StatusMismatch);
    }
    header.extend(input.patch.clone());
    let status = header.get("status").and_then(Value::as_str);
    sqlx::query(&format!(
        "UPDATE {RUNS_TABLE} SET header = $3::jsonb, status = $4, \"updatedAt\" = statement_timestamp(), \"updatedAtZ\" = statement_timestamp() WHERE workflow_name = $1 AND run_id = $2"
    ))
    .bind(input.workflow_name)
    .bind(input.run_id)
    .bind(encode_pg_json(&header)?)
    .bind(status)
    .execute(&mut **tx)
    .await?;
    load_materialized_snapshot(tx, input.workflow_name, input.run_id, Some(header))
        .await
        .map(V2Update::Updated)
        .map_err(WorkflowStateCompatError::from)
}

async fn update_v1(
    tx: &mut Transaction<'_, Postgres>,
    schema: &str,
    input: &UpdateWorkflowState<'_>,
) -> Result<Option<Value>, WorkflowStateCompatError> {
    let table = qualified_table(schema, "mastra_workflow_snapshot");
    let row = sqlx::query(&format!(
        "SELECT snapshot::text AS snapshot FROM {table} WHERE workflow_name = $1 AND run_id = $2 FOR UPDATE"
    ))
    .bind(input.workflow_name)
    .bind(input.run_id)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let raw: Option<String> = row.try_get("snapshot")?;
    let Some(raw) = raw else {
        return Err(WorkflowStateCompatError::InvalidSnapshot {
            run_id: input.run_id.to_owned(),
        });
    };
    let mut snapshot = decode_snapshot(&raw)?;
    if !snapshot.get("context").is_some_and(js_truthy) {
        return Err(WorkflowStateCompatError::InvalidSnapshot {
            run_id: input.run_id.to_owned(),
        });
    }
    if !matches_expected_status(snapshot.get("status"), input.expected_status) {
        return Ok(None);
    }
    let Value::Object(snapshot_object) = &mut snapshot else {
        return Err(WorkflowStateCompatError::InvalidSnapshot {
            run_id: input.run_id.to_owned(),
        });
    };
    snapshot_object.extend(input.patch.clone());
    let encoded = encode_pg_json(&snapshot)?;
    let column_type = snapshot_column_type(tx, schema).await?;
    let cast = match column_type.as_str() {
        "json" => "$1::json",
        "jsonb" => "$1::jsonb",
        _ => "$1::text",
    };
    sqlx::query(&format!(
        "UPDATE {table} SET snapshot = {cast}, \"updatedAt\" = statement_timestamp(), \"updatedAtZ\" = statement_timestamp() WHERE workflow_name = $2 AND run_id = $3"
    ))
    .bind(encoded)
    .bind(input.workflow_name)
    .bind(input.run_id)
    .execute(&mut **tx)
    .await?;
    Ok(Some(snapshot))
}

fn matches_expected_status(status: Option<&Value>, expected: Option<&[String]>) -> bool {
    expected.is_none_or(|statuses| {
        status
            .and_then(Value::as_str)
            .is_some_and(|status| statuses.iter().any(|expected| expected == status))
    })
}

async fn snapshot_column_type(
    tx: &mut Transaction<'_, Postgres>,
    schema: &str,
) -> Result<String, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT data_type FROM information_schema.columns WHERE table_schema = $1 AND table_name = 'mastra_workflow_snapshot' AND column_name = 'snapshot'",
    )
    .bind(schema)
    .fetch_one(&mut **tx)
    .await
}

fn qualified_table(schema: &str, table: &str) -> String {
    format!("\"{}\".\"{table}\"", schema.replace('"', "\"\""))
}
