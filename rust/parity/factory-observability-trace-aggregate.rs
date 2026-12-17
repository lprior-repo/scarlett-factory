//! Native POST aggregate over completed canonical trace roots (root-only slice).
//!
//! Pinned contract: observability-new-endpoints-B8cU0TgV.js:275-352 handler and
//! dashboard-C3Cm0dWp.js:765-839,997-1005,1298-1308,1412-1509,1704-2017 zod
//! traceAggregateRequestSchema/planTraceAggregate; pg index.js:21125-21154,
//! 21250-21258,21315-21379,21886-21909,22570-22831,22898-22921 aggregate plan.
//! One statement over current completed roots: group facts over the whole
//! window, apply having, rank whole-window groups with `limit + 1` lookahead,
//! then recompute measures in retained groups' observed buckets. No child join,
//! no preview reads, no page limit before aggregation.
//!
//! Root selection reuses the shared completed-current-root fragment from
//! `observability_traces::COMPLETED_CURRENT_ROOTS_WHERE` (outer alias `c`,
//! binds `$1`/`$2` UTC instants). The winner check considers all live roots of
//! the trace, so a newer pending, out-of-window, nonlocal, or where-failing
//! root suppresses an older eligible one.
//!
//! Cohesive siblings: `validate` (zod-shaped schema issues, normalization,
//! planner checks, bucket bounds), `predicate` (where/having compilation),
//! `sql` (statement construction, byte guard, failure classification), `wire`
//! (row shaping under normalized measure names).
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
use super::observability_trace_query::Reply;
use axum::http::StatusCode;
use serde_json::{Value, json};
use sqlx::{Connection, PgPool};
use validate::{Plan, validate_request};

const DOMAIN_UNAVAILABLE: &str = "Observability storage domain is not available";
const QUERY_DEADLINE: std::time::Duration = std::time::Duration::from_secs(5);
/// Local admission/byte policy for the aggregate lane; pinned pg truncation
/// semantics are separate (see `sql`).
static ADMISSION: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);

pub(super) async fn handle(
    pool: &PgPool,
    parsed: Option<Value>,
    local: bool,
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
    let Ok(_permit) = ADMISSION.try_acquire() else {
        return Ok(Reply::Json(
            StatusCode::SERVICE_UNAVAILABLE,
            sql::resource_payload(),
        ));
    };
    match tokio::time::timeout(QUERY_DEADLINE, run(pool, &plan)).await {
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

async fn run(pool: &PgPool, plan: &Plan) -> Result<Vec<u8>, sql::DbFailure> {
    // Acquire and mark close-on-drop before BEGIN so a connection cancelled
    // mid-BEGIN is discarded rather than returned to the pool dirty.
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
        sql::fetch(&mut transaction, plan).await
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
