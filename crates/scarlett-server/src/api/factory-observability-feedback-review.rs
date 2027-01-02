//! Native PATCH update of one feedback record's review status.
//!
//! Pinned contract (bundle observability-new-endpoints-B8cU0TgV.js:1256-1282,
//! pg index.js:20206-20230, deployer dist/server/index.js:3932-3972, server
//! adapter formatZodError): the body must be an object whose `reviewStatus`
//! is exactly `"needs-review"` or `"reviewed"`; the updated record is
//! returned directly, unwrapped. Malformed JSON reports the raw parse
//! message under field `body`; an absent or non-object body reports field
//! `root`; a missing, null or non-enum `reviewStatus` reports the pinned
//! enum issue. A record outside the native local/local baseline is
//! `404 Feedback not found`; caller-supplied scope fields never expand
//! access. One atomic bound `UPDATE ... RETURNING` carries all predicates,
//! so the existing outbox trigger emits exactly one marker per real write
//! and no synthetic status-history export is needed.

use axum::http::StatusCode;
use scarlett_core::contracts::v8_json_diagnostic::json_parse_error;
use serde_json::{Value, json};
use sqlx::PgPool;

use super::observability_analytics::{json_type_name, root_issue};
use super::observability_scope::ObservabilityScope;

/// Body gate shared with the router glue: requests above this size are
/// rejected with the pinned `Request body too large` 413 before parsing.
pub(super) const BODY_LIMIT: usize = 8_192;
const REVIEW_STATUS_ISSUE: &str = super::observability_analytics::REVIEW_STATUS_ISSUE;
const STATEMENT_TIMEOUT_SQL: &str = "SET LOCAL statement_timeout = '4s'";

/// Handle `PATCH /observability/feedback/:feedbackId/review-status` for one
/// record under the native local/local principal.
pub(super) async fn handle_scoped(
    pool: &PgPool,
    scope: &ObservabilityScope,
    feedback_id: &str,
    body: &[u8],
) -> Result<(StatusCode, Value), String> {
    if body.len() > BODY_LIMIT {
        return Ok((
            StatusCode::PAYLOAD_TOO_LARGE,
            json!({"error": "Request body too large"}),
        ));
    }
    let review_status = match parse_review_status(body) {
        Ok(status) => status,
        Err(response) => return Ok(response),
    };
    update_feedback(pool, scope, feedback_id, review_status).await
}

#[cfg(test)]
pub(super) async fn handle(
    pool: &PgPool,
    feedback_id: &str,
    body: &[u8],
) -> Result<(StatusCode, Value), String> {
    handle_scoped(
        pool,
        &ObservabilityScope::unscoped_for_test(),
        feedback_id,
        body,
    )
    .await
}

fn parse_review_status(body: &[u8]) -> Result<&'static str, (StatusCode, Value)> {
    if body.iter().all(u8::is_ascii_whitespace) {
        // The pinned server leaves the body undefined; its zod fallback
        // parses `{}`, fails on the missing status, and rethrows the
        // undefined-root issue unchanged.
        return Err(root_issue("undefined"));
    }
    let parsed: Value = serde_json::from_slice(body).map_err(|_| {
        let message = json_parse_error(&String::from_utf8_lossy(body))
            .unwrap_or_else(|| "Invalid JSON in request body".to_owned());
        body_issue(message)
    })?;
    let Value::Object(object) = parsed else {
        return Err(root_issue(json_type_name(&parsed)));
    };
    let status = match object.get("reviewStatus") {
        Some(Value::String(status)) => status,
        // zod 4.6.7 emits the same invalid-option issue for a missing key,
        // an explicit null, and a non-string value.
        _ => return Err(review_status_issue()),
    };
    match status.as_str() {
        "needs-review" => Ok("needs-review"),
        "reviewed" => Ok("reviewed"),
        _ => Err(review_status_issue()),
    }
}

fn review_status_issue() -> (StatusCode, Value) {
    (
        StatusCode::BAD_REQUEST,
        json!({"error": "Invalid request body", "issues": [{"field": "reviewStatus", "message": REVIEW_STATUS_ISSUE}]}),
    )
}

fn body_issue(message: String) -> (StatusCode, Value) {
    (
        StatusCode::BAD_REQUEST,
        json!({"error": "Invalid request body", "issues": [{"field": "body", "message": message}]}),
    )
}

async fn update_feedback(
    pool: &PgPool,
    scope: &ObservabilityScope,
    feedback_id: &str,
    review_status: &'static str,
) -> Result<(StatusCode, Value), String> {
    let mut transaction = pool.begin().await.map_err(db_error)?;
    sqlx::query(STATEMENT_TIMEOUT_SQL)
        .execute(&mut *transaction)
        .await
        .map_err(db_error)?;
    match fetch_updated_payload(&mut transaction, scope, feedback_id, review_status).await {
        Ok(record) => {
            transaction.commit().await.map_err(db_error)?;
            Ok(match record {
                Some(payload) => (StatusCode::OK, payload),
                None => (
                    StatusCode::NOT_FOUND,
                    json!({"error": "Feedback not found"}),
                ),
            })
        }
        Err(error) => {
            if let Err(finalize_error) = transaction.rollback().await {
                tracing::warn!(%finalize_error, "Feedback review update transaction did not close cleanly");
            }
            Err(error)
        }
    }
}

async fn fetch_updated_payload(
    transaction: &mut sqlx::PgConnection,
    scope: &ObservabilityScope,
    feedback_id: &str,
    review_status: &str,
) -> Result<Option<Value>, String> {
    let owner = scope.event_predicate("");
    let locked = format!(
        "SELECT payload FROM scarlett_observability_events WHERE kind='feedback' AND id=$1 AND {owner} FOR UPDATE"
    );
    let Some(existing) = sqlx::query_scalar::<_, Value>(&locked)
        .bind(feedback_id)
        .fetch_optional(&mut *transaction)
        .await
        .map_err(db_error)?
    else {
        return Ok(None);
    };
    if existing.get("reviewStatus").and_then(Value::as_str) == Some(review_status) {
        return Ok(Some(existing));
    }
    let update = format!(
        "UPDATE scarlett_observability_events SET payload=jsonb_set(payload,'{{reviewStatus}}',to_jsonb($2::text)) WHERE kind='feedback' AND id=$1 AND {owner} RETURNING payload"
    );
    sqlx::query_scalar::<_, Value>(&update)
        .bind(feedback_id)
        .bind(review_status)
        .fetch_optional(transaction)
        .await
        .map_err(db_error)
}

fn db_error(error: sqlx::Error) -> String {
    format!("feedback review update failed: {error}")
}

#[cfg(test)]
#[path = "factory-observability-feedback-review-tests.rs"]
mod tests;
