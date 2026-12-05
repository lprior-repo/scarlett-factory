use serde_json::{Map, Value};
use sqlx::{PgPool, Postgres, Row, Transaction, types::Json};
use thiserror::Error;

use crate::workflow_write_fence::{RunWriteFence, WorkflowWriteFenceError, assert_write_fence};

const RUNS_TABLE: &str = "\"public\".\"mastra_workflow_runs\"";

#[derive(Debug, Error)]
pub enum WorkflowHeaderWriteError {
    #[error("PostgreSQL workflow run header update failed")]
    Database(#[from] sqlx::Error),
    #[error(transparent)]
    Fence(#[from] WorkflowWriteFenceError),
}

/// Updates a journal-backed run header when its stored header status satisfies the guard.
///
/// `None` expected statuses means no guard; an empty slice never matches, as in Mastra.
/// The returned projection intentionally excludes `resourceId`.
pub async fn update_workflow_run_header(
    pool: &PgPool,
    workflow_name: &str,
    run_id: &str,
    patch: &Map<String, Value>,
    expected_status: Option<&[&str]>,
    fence: Option<RunWriteFence<'_>>,
) -> Result<Option<Value>, WorkflowHeaderWriteError> {
    let mut tx = pool.begin().await?;
    let result = update_in_transaction(
        &mut tx,
        workflow_name,
        run_id,
        patch,
        expected_status,
        fence,
    )
    .await?;
    tx.commit().await?;
    Ok(result)
}

async fn update_in_transaction(
    tx: &mut Transaction<'_, Postgres>,
    workflow_name: &str,
    run_id: &str,
    patch: &Map<String, Value>,
    expected_status: Option<&[&str]>,
    fence: Option<RunWriteFence<'_>>,
) -> Result<Option<Value>, WorkflowHeaderWriteError> {
    if let Some(fence) = fence {
        assert_write_fence(tx, fence, "updateWorkflowRunHeader").await?;
    }
    let select = format!(
        "SELECT header FROM {RUNS_TABLE} WHERE workflow_name = $1 AND run_id = $2 FOR UPDATE"
    );
    let Some(row) = sqlx::query(&select)
        .bind(workflow_name)
        .bind(run_id)
        .fetch_optional(&mut **tx)
        .await?
    else {
        return Ok(None);
    };
    let Json(mut header): Json<Map<String, Value>> = row.try_get("header")?;
    if !matches_expected_status(header.get("status"), expected_status) {
        return Ok(None);
    }
    header.extend(patch.clone());
    let status = header.get("status").and_then(Value::as_str);
    let update = format!(
        r#"UPDATE {RUNS_TABLE}
           SET header = $3, status = $4,
               "updatedAt" = statement_timestamp(), "updatedAtZ" = statement_timestamp()
           WHERE workflow_name = $1 AND run_id = $2
           RETURNING header, "lastSeq", "startStateSeq", "runToken", "stateSeq",
                     "statePatchCount", "statePatchBytes", "stateBytes""#,
    );
    let row = sqlx::query(&update)
        .bind(workflow_name)
        .bind(run_id)
        .bind(Json(&header))
        .bind(status)
        .fetch_one(&mut **tx)
        .await?;
    project_header(&row)
        .map(Some)
        .map_err(WorkflowHeaderWriteError::from)
}

fn matches_expected_status(status: Option<&Value>, expected_status: Option<&[&str]>) -> bool {
    let Some(expected_status) = expected_status else {
        return true;
    };
    let Some(status) = status.and_then(Value::as_str) else {
        return false;
    };
    expected_status.contains(&status)
}

fn project_header(row: &sqlx::postgres::PgRow) -> Result<Value, sqlx::Error> {
    let mut projection = Map::new();
    projection.insert("header".to_owned(), row.try_get("header")?);
    for (column, field) in [
        ("lastSeq", "lastSeq"),
        ("startStateSeq", "startStateSeq"),
        ("stateSeq", "stateSeq"),
        ("statePatchCount", "statePatchCount"),
        ("statePatchBytes", "statePatchBytes"),
    ] {
        projection.insert(
            field.to_owned(),
            Value::from(row.try_get::<i32, _>(column)?),
        );
    }
    projection.insert(
        "runToken".to_owned(),
        Value::String(row.try_get("runToken")?),
    );
    projection.insert(
        "stateBytes".to_owned(),
        row.try_get::<Option<i32>, _>("stateBytes")?
            .map_or(Value::Null, Value::from),
    );
    Ok(Value::Object(projection))
}
