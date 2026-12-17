//! Targeted experiment item execution: native mirror of original core
//! executeExperimentItem + pg upsertExperimentResult settlement for
//! POST /api/datasets/:datasetId/experiments/:experimentId/items/:itemId/run.
//!
//! Settlement locks mirror the original transaction: the experiment row is
//! re-checked under the same lock finalize takes, the dataset parent row is
//! locked exactly like resolvePurgeMetadata (shared with purge_item), and the
//! result row is locked with the original COALESCE(attempt, 0) predicate so a
//! retried run converges on the same row and a purged item stays redacted.

use super::*;

use axum::http::{HeaderMap, StatusCode};
use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sqlx::PgPool;

pub(super) struct TargetedItem {
    pub input: Value,
    pub ground_truth: Option<Value>,
    pub metadata: Option<Value>,
    pub dataset_version: i32,
    pub scorer_ids: Option<Value>,
}

pub(super) struct TargetedExecution {
    pub output: Option<Value>,
    pub error: Option<Value>,
}

// Original createScorerResolver precedence: item scorerIds win only when the
// experiment defines none; the source label follows the winning level; an
// empty configured list resolves cleanly. The native scorer registry is
// empty, so every configured id is missing and the item run records
// EXPERIMENT_ITEM_SCORER_NOT_FOUND without executing the target.
pub(super) fn scorer_config_error(
    experiment_scorer_ids: Option<&Value>,
    item_scorer_ids: Option<&Value>,
    dataset_scorer_ids: Option<&Value>,
) -> Option<Value> {
    let (source, configured): (&str, &Value) = match (item_scorer_ids, experiment_scorer_ids) {
        (Some(item_ids), None) => ("Item", item_ids),
        _ => (
            if experiment_scorer_ids.is_some() {
                "Experiment"
            } else {
                "Dataset"
            },
            experiment_scorer_ids
                .or(dataset_scorer_ids)
                .unwrap_or(&Value::Null),
        ),
    };
    let missing: Vec<String> = configured
        .as_array()
        .map(|ids| {
            ids.iter()
                .map(|id| match id {
                    Value::String(text) => text.clone(),
                    other => other.to_string(),
                })
                .collect()
        })
        .unwrap_or_default();
    if missing.is_empty() {
        return None;
    }
    Some(json!({
        "code": "EXPERIMENT_ITEM_SCORER_NOT_FOUND",
        "message": format!(
            "{source} scorer configuration references unregistered scorer IDs: {}",
            missing.join(", ")
        ),
    }))
}

// Original executeWorkflow -> handleWorkflowResult: success keeps
// result.result as output with no error; failure keeps no output and the
// workflow error message ("Workflow failed" fallback). The native envelope
// carries no traceId, so the column stays NULL.
pub(super) fn execute_processor_target(
    workflow_id: &str,
    run_id: &str,
    input: &Value,
) -> TargetedExecution {
    let envelope =
        super::factory_mastra_api_workflows::processor_run(workflow_id, run_id, Some(input.clone()));
    match envelope.get("status").and_then(Value::as_str) {
        Some("success") => TargetedExecution {
            output: envelope
                .get("result")
                .filter(|result| !result.is_null())
                .cloned(),
            error: None,
        },
        _ => TargetedExecution {
            output: None,
            error: Some(json!({
                "message": envelope
                    .get("error")
                    .and_then(|error| error.get("message"))
                    .and_then(Value::as_str)
                    .unwrap_or("Workflow failed"),
            })),
        },
    }
}

pub(super) async fn settle_targeted_result(
    pool: &PgPool,
    headers: &HeaderMap,
    experiment_id: &str,
    dataset_id: &str,
    item_id: &str,
    attempt: i32,
    item: &TargetedItem,
    execution: &TargetedExecution,
    organization_id: Option<String>,
    project_id: Option<String>,
    target_type: &str,
    started_at: DateTime<Utc>,
    completed_at: DateTime<Utc>,
) -> Response {
    let error_response = |message: String, status: StatusCode| {
        native_json(status, json!({"error": message}), headers)
    };
    let mut transaction = match pool.begin().await {
        Ok(transaction) => transaction,
        Err(_) => {
            return error_response(
                "Error running experiment item".to_owned(),
                StatusCode::INTERNAL_SERVER_ERROR,
            )
        }
    };
    // Re-check terminal status under the lock finalize takes.
    let experiment_status = match sqlx::query_scalar::<_, Option<String>>(
        "SELECT status FROM mastra_experiments WHERE id=$1 AND \"datasetId\"=$2 FOR UPDATE",
    )
    .bind(experiment_id)
    .bind(dataset_id)
    .fetch_optional(&mut *transaction)
    .await
    {
        Ok(status) => status,
        Err(_) => {
            return error_response(
                "Error running experiment item".to_owned(),
                StatusCode::INTERNAL_SERVER_ERROR,
            )
        }
    };
    match experiment_status {
        Some(status) if status == "completed" || status == "failed" => {
            return error_response(
                format!("Experiment {experiment_id} is already {status}; no further items can be run"),
                StatusCode::CONFLICT,
            );
        }
        Some(_) => {}
        None => {
            return error_response(
                format!("Experiment not found: {experiment_id}"),
                StatusCode::NOT_FOUND,
            );
        }
    }
    // Original resolvePurgeMetadata locks the dataset parent row; purge_item
    // takes the same lock so settlement cannot interleave with a purge.
    let _ = sqlx::query("SELECT id FROM mastra_datasets WHERE id=$1 FOR UPDATE")
        .bind(dataset_id)
        .fetch_optional(&mut *transaction)
        .await;
    let purged_metadata = match sqlx::query_scalar::<_, Option<Value>>(
        "SELECT metadata FROM mastra_dataset_items WHERE id=$1 AND \"datasetId\"=$2 AND metadata->>'__purged'='true' LIMIT 1",
    )
    .bind(item_id)
    .bind(dataset_id)
    .fetch_optional(&mut *transaction)
    .await
    {
        Ok(metadata) => metadata,
        Err(_) => {
            return error_response(
                "Error running experiment item".to_owned(),
                StatusCode::INTERNAL_SERVER_ERROR,
            )
        }
    };
    let purged = purged_metadata.filter(|metadata| !metadata.is_null());
    // Original COALESCE(attempt, 0) row lock: retried runs converge on one row.
    let existing_id = match sqlx::query_scalar::<_, Option<String>>(
        "SELECT id FROM mastra_experiment_results WHERE \"experimentId\"=$1 AND \"itemId\"=$2 AND COALESCE(attempt,0)=$3 FOR UPDATE",
    )
    .bind(experiment_id)
    .bind(item_id)
    .bind(attempt)
    .fetch_optional(&mut *transaction)
    .await
    {
        Ok(id) => id,
        Err(_) => {
            return error_response(
                "Error running experiment item".to_owned(),
                StatusCode::INTERNAL_SERVER_ERROR,
            )
        }
    };
    // Original redaction: a purged item nulls input/output/groundTruth/error/
    // tags/toolMockReport and replaces metadata with the purge marker.
    let (input_value, output_value, ground_truth_value, metadata_value, error_value) = match &purged {
        Some(purge_metadata) => (
            json!(null),
            Value::Null,
            Value::Null,
            purge_metadata.clone(),
            Value::Null,
        ),
        None => (
            item.input.clone(),
            execution.output.clone().unwrap_or(Value::Null),
            item.ground_truth.clone().unwrap_or(Value::Null),
            item.metadata.clone().unwrap_or(Value::Null),
            execution.error.clone().unwrap_or(Value::Null),
        ),
    };
    let row_id = if let Some(existing_id) = existing_id {
        match sqlx::query_scalar::<_, String>(
            "UPDATE mastra_experiment_results SET \"itemDatasetVersion\"=$2,\"organizationId\"=$3,\"projectId\"=$4,input=$5,output=$6,\"groundTruth\"=$7,metadata=$8,error=$9,\"startedAt\"=$10,\"completedAt\"=$11,\"retryCount\"=0,attempt=$12,\"traceId\"=NULL,status=NULL,tags=NULL,\"toolMockReport\"=NULL,\"startedAtZ\"=$13,\"completedAtZ\"=$14 WHERE id=$1 RETURNING id",
        )
        .bind(&existing_id)
        .bind(item.dataset_version)
        .bind(organization_id)
        .bind(project_id)
        .bind(input_value)
        .bind(output_value)
        .bind(ground_truth_value)
        .bind(metadata_value)
        .bind(error_value)
        .bind(started_at.naive_utc())
        .bind(completed_at.naive_utc())
        .bind(attempt)
        .bind(started_at)
        .bind(completed_at)
        .fetch_one(&mut *transaction)
        .await
        {
            Ok(row_id) => row_id,
            Err(_) => {
                return error_response(
                    "Error running experiment item".to_owned(),
                    StatusCode::INTERNAL_SERVER_ERROR,
                )
            }
        }
    } else {
        match sqlx::query_scalar::<_, String>(
            "INSERT INTO mastra_experiment_results(id,\"experimentId\",\"itemId\",\"itemDatasetVersion\",\"organizationId\",\"projectId\",input,output,\"groundTruth\",metadata,error,\"startedAt\",\"completedAt\",\"retryCount\",attempt,\"traceId\",status,tags,\"toolMockReport\",\"createdAt\",\"startedAtZ\",\"completedAtZ\",\"createdAtZ\") VALUES(gen_random_uuid()::text,$1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,0,$13,NULL,NULL,NULL,NULL,now(),$14,$15,now()) RETURNING id",
        )
        .bind(experiment_id)
        .bind(item_id)
        .bind(item.dataset_version)
        .bind(organization_id)
        .bind(project_id)
        .bind(input_value)
        .bind(output_value)
        .bind(ground_truth_value)
        .bind(metadata_value)
        .bind(error_value)
        .bind(started_at.naive_utc())
        .bind(completed_at.naive_utc())
        .bind(attempt)
        .bind(started_at)
        .bind(completed_at)
        .fetch_one(&mut *transaction)
        .await
        {
            Ok(row_id) => row_id,
            Err(_) => {
                return error_response(
                    "Error running experiment item".to_owned(),
                    StatusCode::INTERNAL_SERVER_ERROR,
                )
            }
        }
    };
    let projection = match sqlx::query_scalar::<_, Value>(
        "SELECT (to_jsonb(r)-'startedAtZ'-'completedAtZ'-'createdAtZ'-'attempt') || jsonb_build_object('attempt',COALESCE(r.attempt,0),'targetType',$2::text) FROM mastra_experiment_results r WHERE r.id=$1",
    )
    .bind(&row_id)
    .bind(target_type)
    .fetch_one(&mut *transaction)
    .await
    {
        Ok(projection) => projection,
        Err(_) => {
            return error_response(
                "Error running experiment item".to_owned(),
                StatusCode::INTERNAL_SERVER_ERROR,
            )
        }
    };
    if transaction.commit().await.is_err() {
        return error_response(
            "Error running experiment item".to_owned(),
            StatusCode::INTERNAL_SERVER_ERROR,
        );
    }
    native_json(StatusCode::OK, json!({"result": projection, "scores": []}), headers)
}