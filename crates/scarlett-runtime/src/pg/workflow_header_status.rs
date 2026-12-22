use serde_json::{Map, Value};
use sqlx::{PgPool, Row};
use thiserror::Error;

const RUNS_TABLE: &str = "\"public\".\"scarlett_workflow_runs\"";

#[derive(Debug, Error)]
pub enum WorkflowHeaderStatusError {
    #[error("PostgreSQL query failed while reading workflow run header")]
    Database(#[from] sqlx::Error),
}

pub async fn load_workflow_run_header(
    pool: &PgPool,
    workflow_name: &str,
    run_id: &str,
) -> Result<Option<Value>, WorkflowHeaderStatusError> {
    let row = sqlx::query(&format!(
        "SELECT header, \"lastSeq\", \"startStateSeq\", \"runToken\", \"stateSeq\", \
         \"statePatchCount\", \"statePatchBytes\", \"stateBytes\", \"resourceId\" \
         FROM {RUNS_TABLE} WHERE workflow_name = $1 AND run_id = $2"
    ))
    .bind(workflow_name)
    .bind(run_id)
    .fetch_optional(pool)
    .await?;
    row.map(|row| {
        let resource_id: Option<String> = row.try_get("resourceId")?;
        let mut projection = Map::new();
        projection.insert("header".to_owned(), row.try_get("header")?);
        projection.insert(
            "lastSeq".to_owned(),
            Value::from(row.try_get::<i32, _>("lastSeq")?),
        );
        projection.insert(
            "startStateSeq".to_owned(),
            Value::from(row.try_get::<i32, _>("startStateSeq")?),
        );
        projection.insert(
            "runToken".to_owned(),
            Value::from(row.try_get::<String, _>("runToken")?),
        );
        projection.insert(
            "stateSeq".to_owned(),
            Value::from(row.try_get::<i32, _>("stateSeq")?),
        );
        projection.insert(
            "statePatchCount".to_owned(),
            Value::from(row.try_get::<i32, _>("statePatchCount")?),
        );
        projection.insert(
            "statePatchBytes".to_owned(),
            Value::from(row.try_get::<i32, _>("statePatchBytes")?),
        );
        projection.insert(
            "stateBytes".to_owned(),
            row.try_get::<Option<i32>, _>("stateBytes")?
                .map_or(Value::Null, Value::from),
        );
        if let Some(resource_id) = resource_id {
            projection.insert("resourceId".to_owned(), Value::String(resource_id));
        }
        Ok::<Value, sqlx::Error>(Value::Object(projection))
    })
    .transpose()
    .map_err(WorkflowHeaderStatusError::from)
}
