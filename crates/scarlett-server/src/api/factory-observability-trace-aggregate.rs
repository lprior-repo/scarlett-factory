#[path = "factory-observability-trace-aggregate/predicate.rs"]
mod predicate;
#[path = "factory-observability-trace-aggregate/sql.rs"]
mod sql;
#[cfg(test)]
#[path = "factory-observability-trace-aggregate-tests.rs"]
mod tests;
#[path = "factory-observability-trace-aggregate/validate.rs"]
mod validate;
#[path = "factory-observability-trace-aggregate/wire.rs"]
mod wire;

use super::observability_numeric_aggregate::STATEMENT_TIMEOUT_SQL;
use super::observability_scope::ObservabilityScope;
use super::observability_trace_query::Reply;
use axum::http::StatusCode;
use serde_json::{Value, json};
use sqlx::{Connection, PgPool};
use validate::{Plan, validate_request};

const DOMAIN_UNAVAILABLE: &str = "Observability storage domain is not available";
const QUERY_DEADLINE: std::time::Duration = std::time::Duration::from_secs(5);
static ADMISSION: &tokio::sync::Semaphore =
    &super::observability_analytics::OBSERVABILITY_ADMISSION;

pub(super) async fn handle(
    pool: &PgPool,
    parsed: Option<Value>,
    local: bool,
    scope: &ObservabilityScope,
) -> Result<Reply, String> {
    let plan = match validate_request(parsed) {
        Err(rejection) => {
            let (status, payload) = rejection.response();
            return Ok(Reply::Json(status, payload));
        }
        Ok(plan) => plan,
    };
    let unavailable = if local {
        plan.unsupported.as_deref()
    } else {
        Some(DOMAIN_UNAVAILABLE)
    };
    if let Some(message) = unavailable {
        return Ok(Reply::Json(
            StatusCode::NOT_IMPLEMENTED,
            json!({"code":"TRACE_AGGREGATE_UNSUPPORTED","message":message}),
        ));
    }
    let Ok((_permit, deadline)) =
        super::observability_analytics::wait_for_admission(ADMISSION, QUERY_DEADLINE).await
    else {
        return Ok(Reply::AdmissionBusy(
            StatusCode::SERVICE_UNAVAILABLE,
            sql::resource_payload(),
        ));
    };
    match tokio::time::timeout_at(deadline, run(pool, &plan, scope)).await {
        Ok(Ok(response)) => Ok(Reply::Encoded(response)),
        Ok(Err(sql::DbFailure::Resource)) => Ok(Reply::Json(
            StatusCode::SERVICE_UNAVAILABLE,
            sql::resource_payload(),
        )),
        Ok(Err(sql::DbFailure::Timeout)) | Err(_) => Ok(Reply::Json(
            StatusCode::GATEWAY_TIMEOUT,
            sql::timeout_payload(),
        )),
        Ok(Err(sql::DbFailure::Other(message))) => Err(message),
    }
}

async fn run(
    pool: &PgPool,
    plan: &Plan,
    scope: &ObservabilityScope,
) -> Result<Vec<u8>, sql::DbFailure> {
    let mut connection = pool.acquire().await.map_err(sql::DbFailure::from)?;
    connection.close_on_drop();
    let mut transaction = connection
        .begin_with("BEGIN READ ONLY")
        .await
        .map_err(sql::DbFailure::from)?;
    let outcome = async {
        sqlx::query(STATEMENT_TIMEOUT_SQL)
            .execute(&mut *transaction)
            .await?;
        sql::fetch(&mut transaction, plan, scope).await
    }
    .await;
    match transaction.rollback().await {
        Ok(()) => connection.return_to_pool().await,
        Err(error) => {
            tracing::warn!(%error, "Trace aggregate transaction did not close cleanly");
            return outcome.and(Err(error.into()));
        }
    }
    outcome
}
