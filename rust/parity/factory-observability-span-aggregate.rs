#[path = "factory-observability-span-aggregate/sql.rs"]
mod sql;
#[path = "factory-observability-span-aggregate/usage.rs"]
mod usage;
#[cfg(test)]
#[path = "factory-observability-span-aggregate-tests.rs"]
mod tests;
#[path = "factory-observability-span-aggregate/validate.rs"]
mod validate;

use axum::http::StatusCode;
use serde_json::{Value, json};
use sqlx::{Connection, PgPool};
use std::time::Duration;
use tokio::sync::Semaphore;

const QUERY_DEADLINE: Duration = Duration::from_secs(5);
const DOMAIN_UNAVAILABLE: &str = "Observability storage domain is not available";
const UNSUPPORTED: &str = "Span aggregation is not supported by this storage";
static ADMISSION: Semaphore = Semaphore::const_new(2);

pub(super) async fn handle(
    pool: &PgPool,
    parsed: Option<Value>,
    local: bool,
) -> Result<(StatusCode, Value), String> {
    let plan = match validate::validate(parsed) {
        Ok(plan) => plan,
        Err((message, issues)) => {
            return Ok((StatusCode::UNPROCESSABLE_ENTITY, json!({"code":"TRACE_QUERY_INVALID","message":message,"issues":issues})));
        }
    };
    if !local {
        return Ok((StatusCode::NOT_IMPLEMENTED, json!({"code":"SPAN_AGGREGATE_UNSUPPORTED","message":DOMAIN_UNAVAILABLE})));
    }
    if sql::build(&plan).is_err_and(|error| matches!(error, sql::Failure::Resource)) {
        return Ok((StatusCode::SERVICE_UNAVAILABLE, json!({"code":"TRACE_QUERY_RESOURCE_LIMIT","message":"The query exceeded its resource limit"})));
    }
    let Ok(_permit) = ADMISSION.try_acquire() else {
        return Ok((StatusCode::SERVICE_UNAVAILABLE, json!({"code":"TRACE_QUERY_RESOURCE_LIMIT","message":"The query exceeded its resource limit"})));
    };
    match tokio::time::timeout(QUERY_DEADLINE, run(pool, &plan)).await {
        Ok(Ok(value)) => Ok((StatusCode::OK, value)),
        Ok(Err(sql::Failure::Resource)) => Ok((StatusCode::SERVICE_UNAVAILABLE, json!({"code":"TRACE_QUERY_RESOURCE_LIMIT","message":"The query exceeded its resource limit"}))),
        Ok(Err(sql::Failure::Timeout)) | Err(_) => Ok((StatusCode::GATEWAY_TIMEOUT, json!({"code":"TRACE_QUERY_EXECUTION_TIMEOUT","message":"The query exceeded its execution timeout"}))),
        Ok(Err(sql::Failure::Other(error))) => Err(error),
    }
}

async fn run(pool: &PgPool, plan: &validate::Plan) -> Result<Value, sql::Failure> {
    let mut connection = pool.acquire().await.map_err(sql::Failure::from)?;
    connection.close_on_drop();
    let mut transaction = connection.begin_with("BEGIN READ ONLY").await.map_err(sql::Failure::from)?;
    let outcome = async {
        sqlx::query(super::observability_numeric_aggregate::STATEMENT_TIMEOUT_SQL)
            .execute(&mut *transaction)
            .await?;
        sql::execute(&mut transaction, plan).await
    }.await;
    match transaction.rollback().await {
        Ok(()) => connection.return_to_pool().await,
        Err(error) => {
            tracing::warn!(%error, "Span aggregate transaction did not close cleanly");
            return outcome.and(Err(error.into()));
        }
    }
    outcome
}
