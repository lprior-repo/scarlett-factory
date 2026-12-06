//! Compatibility writes to the shipped v1 workflow snapshot representation.

use mastra_contracts::workflow_write_inputs::merge_step_result;
use serde_json::{Map, Value};
use sqlx::{PgPool, Postgres, Row, Transaction};
use thiserror::Error;

use crate::{
    workflow_guarded_append::{
        WorkflowStepCompletionGuard, WorkflowStepConflictError, WorkflowStepConflictReason,
        WorkflowStepStartGuard, continuation_result, decide_guard, predecessor_can_be_pruned,
    },
    workflow_json::{WorkflowJsonError, encode_pg_json},
    workflow_legacy_snapshot::decode_snapshot,
    workflow_write_fence::{RunWriteFence, WorkflowWriteFenceError, assert_write_fence},
};

/// Borrowed inputs for updating one result in a legacy workflow snapshot.
#[derive(Clone, Copy, Debug)]
pub struct WorkflowLegacyResultsRequest<'a> {
    pub schema: &'a str,
    pub workflow_name: &'a str,
    pub run_id: &'a str,
    pub step_id: &'a str,
    pub result: &'a Value,
    pub request_context: &'a Map<String, Value>,
    pub state: Option<&'a Value>,
    pub start_guard: Option<WorkflowStepStartGuard<'a>>,
    pub completion_guard: Option<WorkflowStepCompletionGuard<'a>>,
    pub fence: Option<RunWriteFence<'a>>,
}

/// Errors updating a v1 result; occurrence conflicts remain typed for consumers.
#[derive(Debug, Error)]
pub enum WorkflowLegacyResultsError {
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error(transparent)]
    Fence(#[from] WorkflowWriteFenceError),
    #[error(transparent)]
    Encode(#[from] WorkflowJsonError),
    #[error("workflow snapshot JSON could not be decoded")]
    Decode(#[from] serde_json::Error),
    #[error("legacy workflow snapshot {workflow_name}/{run_id} has no context object")]
    MissingContext {
        workflow_name: String,
        run_id: String,
    },
    #[error("updateWorkflowResults does not support storage v2 runs (run {0})")]
    V2Only(String),
    #[error(transparent)]
    Conflict(#[from] Box<WorkflowStepConflictError>),
}

/// Merge a Core step result into its existing v1 JSON, JSONB, or text snapshot atomically.
///
/// Returns the updated context, or an empty context when no stored run exists.
pub async fn update_workflow_results(
    pool: &PgPool,
    request: WorkflowLegacyResultsRequest<'_>,
) -> Result<Map<String, Value>, WorkflowLegacyResultsError> {
    let mut tx = pool.begin().await?;
    if let Some(fence) = request.fence {
        assert_write_fence(&mut tx, fence, "updateWorkflowResults").await?;
    }
    let table = qualified_table(request.schema, "mastra_workflow_snapshot");
    let row = sqlx::query(&format!(
        "SELECT snapshot::text AS snapshot FROM {table} WHERE workflow_name = $1 AND run_id = $2 FOR UPDATE"
    ))
    .bind(request.workflow_name)
    .bind(request.run_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(row) = row else {
        let context = missing_snapshot(&mut tx, request).await?;
        tx.commit().await?;
        return Ok(context);
    };
    let raw: String = row.try_get("snapshot")?;
    let mut snapshot = decode_snapshot(&raw)?;
    let mut context = snapshot
        .get_mut("context")
        .and_then(Value::as_object_mut)
        .map(std::mem::take)
        .ok_or_else(|| WorkflowLegacyResultsError::MissingContext {
            workflow_name: request.workflow_name.to_owned(),
            run_id: request.run_id.to_owned(),
        })?;
    if let Err(mut conflict) = decide_guard(
        context.get(request.step_id),
        request.start_guard,
        request.completion_guard,
    ) {
        if conflict.reason == WorkflowStepConflictReason::Completed {
            conflict.stored_request_context = snapshot
                .get("requestContext")
                .and_then(Value::as_object)
                .cloned();
            snapshot["context"] = Value::Object(context);
            conflict.stored_snapshot = Some(snapshot);
        }
        return Err(conflict.into());
    }
    update_snapshot(&mut snapshot, &mut context, request);
    snapshot["context"] = Value::Object(context);
    let encoded = encode_pg_json(&snapshot)?;
    let data_type = snapshot_type(&mut tx, request.schema).await?;
    write_snapshot(&mut tx, &table, &data_type, request, &encoded).await?;
    tx.commit().await?;
    Ok(snapshot["context"]
        .as_object_mut()
        .map(std::mem::take)
        .unwrap_or_default())
}

async fn missing_snapshot(
    tx: &mut Transaction<'_, Postgres>,
    request: WorkflowLegacyResultsRequest<'_>,
) -> Result<Map<String, Value>, WorkflowLegacyResultsError> {
    let v2: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM public.mastra_workflow_runs WHERE workflow_name = $1 AND run_id = $2)",
    )
    .bind(request.workflow_name)
    .bind(request.run_id)
    .fetch_one(&mut **tx)
    .await?;
    if v2 {
        return Err(WorkflowLegacyResultsError::V2Only(
            request.run_id.to_owned(),
        ));
    }
    if request.start_guard.is_some() || request.completion_guard.is_some() {
        return Err(Box::new(WorkflowStepConflictError::new(
            WorkflowStepConflictReason::Missing,
            None,
        ))
        .into());
    }
    Ok(Map::new())
}

fn update_snapshot(
    snapshot: &mut Value,
    context: &mut Map<String, Value>,
    request: WorkflowLegacyResultsRequest<'_>,
) {
    let prune_only = request
        .completion_guard
        .is_some_and(|guard| guard.prune_only);
    if !prune_only {
        let mut request_context = match snapshot.get_mut("requestContext").map(Value::take) {
            Some(Value::Object(context)) => context,
            _ => Map::new(),
        };
        request_context.extend(
            request
                .request_context
                .iter()
                .map(|(key, value)| (key.clone(), value.clone())),
        );
        snapshot["requestContext"] = Value::Object(request_context);
    }
    let old = context.get(request.step_id);
    let new_result = if prune_only {
        continuation_result(old, request.result)
    } else {
        merge_step_result(old, request.result)
    };
    context.insert(request.step_id.to_owned(), new_result);
    if !prune_only && let Some(state) = request.state {
        context.insert("__state".to_owned(), state.clone());
    }
    if let Some(previous) = request
        .start_guard
        .and_then(|guard| guard.previous_step)
        .filter(|previous| previous.step_id != request.step_id)
        .filter(|previous| {
            predecessor_can_be_pruned(context.get(previous.step_id), previous.event_id)
        })
    {
        context.insert(
            previous.step_id.to_owned(),
            continuation_result(context.get(previous.step_id), previous.result),
        );
    }
}

async fn snapshot_type(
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

async fn write_snapshot(
    tx: &mut Transaction<'_, Postgres>,
    table: &str,
    data_type: &str,
    request: WorkflowLegacyResultsRequest<'_>,
    encoded: &str,
) -> Result<(), WorkflowLegacyResultsError> {
    let cast = match data_type {
        "json" => "$3::json",
        "jsonb" => "$3::jsonb",
        _ => "$3::text",
    };
    sqlx::query(&format!(
        "UPDATE {table} SET snapshot = {cast}, \"updatedAt\" = CURRENT_TIMESTAMP, \"updatedAtZ\" = CURRENT_TIMESTAMP WHERE workflow_name = $1 AND run_id = $2"
    ))
    .bind(request.workflow_name)
    .bind(request.run_id)
    .bind(encoded)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

fn qualified_table(schema: &str, table: &str) -> String {
    format!("\"{}\".\"{table}\"", schema.replace('"', "\"\""))
}
