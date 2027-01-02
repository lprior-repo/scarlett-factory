#[path = "factory-observability-span-aggregate/sql.rs"]
mod sql;
#[cfg(test)]
#[path = "factory-observability-span-aggregate-tests.rs"]
mod tests;
#[path = "factory-observability-span-aggregate/usage.rs"]
mod usage;
#[path = "factory-observability-span-aggregate/validate.rs"]
mod validate;

use super::observability_scope::ObservabilityScope;
use axum::http::StatusCode;
use serde_json::{Value, json};
use sqlx::{Connection, PgPool};
use std::time::Duration;

const QUERY_DEADLINE: Duration = Duration::from_secs(5);
const DOMAIN_UNAVAILABLE: &str = "Observability storage domain is not available";
static ADMISSION: &tokio::sync::Semaphore =
    &super::observability_analytics::OBSERVABILITY_ADMISSION;

pub(super) async fn handle(
    pool: &PgPool,
    parsed: Option<Value>,
    local: bool,
    scope: &ObservabilityScope,
) -> Result<super::observability_analytics::AdmissionReply<(StatusCode, Value)>, String> {
    let plan = match validate::validate(parsed) {
        Ok(plan) => plan,
        Err((message, issues)) => {
            return Ok(super::observability_analytics::AdmissionReply::Complete((
                StatusCode::UNPROCESSABLE_ENTITY,
                json!({"code":"TRACE_QUERY_INVALID","message":message,"issues":issues}),
            )));
        }
    };
    if !local {
        return Ok(super::observability_analytics::AdmissionReply::Complete((
            StatusCode::NOT_IMPLEMENTED,
            json!({"code":"SPAN_AGGREGATE_UNSUPPORTED","message":DOMAIN_UNAVAILABLE}),
        )));
    }
    let Ok((_permit, deadline)) =
        super::observability_analytics::wait_for_admission(ADMISSION, QUERY_DEADLINE).await
    else {
        return Ok(super::observability_analytics::AdmissionReply::Busy((
            StatusCode::SERVICE_UNAVAILABLE,
            json!({"code":"TRACE_QUERY_RESOURCE_LIMIT","message":"The query exceeded its resource limit"}),
        )));
    };
    match tokio::time::timeout_at(deadline, run(pool, &plan, scope)).await {
        Ok(Ok(value)) => Ok(super::observability_analytics::AdmissionReply::Complete((
            StatusCode::OK,
            value,
        ))),
        Ok(Err(sql::Failure::Resource)) => {
            Ok(super::observability_analytics::AdmissionReply::Complete((
                StatusCode::SERVICE_UNAVAILABLE,
                json!({"code":"TRACE_QUERY_RESOURCE_LIMIT","message":"The query exceeded its resource limit"}),
            )))
        }
        Ok(Err(sql::Failure::Timeout)) | Err(_) => {
            Ok(super::observability_analytics::AdmissionReply::Complete((
                StatusCode::GATEWAY_TIMEOUT,
                json!({"code":"TRACE_QUERY_EXECUTION_TIMEOUT","message":"The query exceeded its execution timeout"}),
            )))
        }
        Ok(Err(sql::Failure::Other(error))) => Err(error),
    }
}

async fn run(
    pool: &PgPool,
    plan: &validate::Plan,
    scope: &ObservabilityScope,
) -> Result<Value, sql::Failure> {
    let mut connection = pool.acquire().await.map_err(sql::Failure::from)?;
    connection.close_on_drop();
    let mut transaction = connection
        .begin_with("BEGIN READ ONLY")
        .await
        .map_err(sql::Failure::from)?;
    let outcome = async {
        sqlx::query(super::observability_numeric_aggregate::STATEMENT_TIMEOUT_SQL)
            .execute(&mut *transaction)
            .await?;
        sql::execute(&mut transaction, plan, scope).await
    }
    .await;
    match transaction.rollback().await {
        Ok(()) => connection.return_to_pool().await,
        Err(error) => {
            tracing::warn!(%error, "Span aggregate transaction did not close cleanly");
            return outcome.and(Err(error.into()));
        }
    }
    outcome
}
