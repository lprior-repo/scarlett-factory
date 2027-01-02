//! Cascade delete for `POST /api/observability/traces/delete`, mirroring the
//! pinned `batchDeleteTraces`: one transaction removes every span row of the
//! requested traces and every signal event row referencing them, fenced to the
//! local tenant. The row triggers on both tables
//! (`scarlett_span_changes_root_audit` emits removed markers for deleted roots,
//! `scarlett_signal_changes_audit` emits deleted signal markers) write their
//! outbox rows in the same transaction, so a failure rolls back the spans, the
//! events, and the markers together. Rows outside the fence, without a
//! matching trace id, or of an unknown kind are never touched.

#![deny(clippy::unwrap_used, clippy::expect_used)]

use axum::http::StatusCode;
use serde_json::{Value, json};
use sqlx::{Connection as _, PgPool, Postgres, Transaction};

use super::parity::mastra::stored_scope::StoredScope;

const DOMAIN_UNAVAILABLE: &str = "Observability storage domain is not available";
/// Pinned `batchDeleteTracesArgsSchema` caps `traceIds` at 1000 entries.
const MAX_TRACE_IDS: usize = 1_000;
/// Fence text is identical to the trace read routes' SCOPE on scarlett_ai_spans
/// and to the signal read routes' payload fence; inlined because concat!
/// accepts literal tokens only.
const SPAN_DELETE_SQL: &str = "DELETE FROM public.scarlett_ai_spans WHERE \"traceId\" = ANY($1::text[]) AND \"organizationId\"=$2 AND \"userId\"=$3 AND \"projectId\"=$4";
const EVENT_DELETE_SQL: &str = "DELETE FROM public.scarlett_observability_events WHERE payload->>'traceId' = ANY($1::text[]) AND kind IN ('metric','log','score','feedback') AND payload->>'organizationId'=$2 AND payload->>'userId'=$3 AND payload->>'projectId'=$4";
const SCORE_DELETE_SQL: &str = "DELETE FROM public.scarlett_scorers WHERE \"traceId\" = ANY($1::text[]) AND \"organizationId\"=$2 AND \"userId\"=$3 AND \"projectId\"=$4";
/// Same wall-clock bound as the score aggregate domain.
const QUERY_DEADLINE: std::time::Duration = std::time::Duration::from_secs(5);
const SET_DEADLINE: &str = "SET LOCAL statement_timeout = '4s'";

fn db(e: sqlx::Error) -> String {
    e.to_string()
}

use scarlett_core::domain::js_text::json_type_name;

fn root_issue(type_name: &str) -> (StatusCode, Value) {
    (
        StatusCode::BAD_REQUEST,
        json!({"error": "Invalid request body", "issues": [{"field": "root", "message": format!("Invalid input: expected object, received {type_name}")}]}),
    )
}

fn body_issues(issues: Vec<(String, String)>) -> (StatusCode, Value) {
    (
        StatusCode::BAD_REQUEST,
        json!({
            "error": "Invalid request body",
            "issues": issues
                .into_iter()
                .map(|(field, message)| json!({"field": field, "message": message}))
                .collect::<Vec<_>>()
        }),
    )
}

fn validate(body: Option<Value>) -> Result<Vec<String>, (StatusCode, Value)> {
    let Some(Value::Object(mut root)) = body else {
        return Err(root_issue(received(body.as_ref())));
    };
    let ids = match root.remove("traceIds") {
        Some(Value::Array(ids)) => ids,
        other => {
            return Err(trace_ids_issue(format!(
                "Invalid input: expected array, received {}",
                received(other.as_ref())
            )));
        }
    };
    if ids.len() > MAX_TRACE_IDS {
        return Err(trace_ids_issue(format!(
            "Too big: expected array to have <={MAX_TRACE_IDS} items"
        )));
    }
    let mut parsed = Vec::with_capacity(ids.len());
    let issues = ids
        .into_iter()
        .enumerate()
        .filter_map(|(index, id)| match id {
            Value::String(text) => {
                parsed.push(text);
                None
            }
            other => Some((
                format!("traceIds.{index}"),
                format!(
                    "Invalid input: expected string, received {}",
                    json_type_name(&other)
                ),
            )),
        })
        .collect::<Vec<_>>();
    if issues.is_empty() {
        Ok(parsed)
    } else {
        Err(body_issues(issues))
    }
}

fn trace_ids_issue(message: String) -> (StatusCode, Value) {
    body_issues(vec![("traceIds".to_owned(), message)])
}

fn received(value: Option<&Value>) -> &'static str {
    value.map_or("undefined", json_type_name)
}

/// Deletes both sets in one transaction. A failure on either statement rolls
/// back the spans, the events, and the trigger-written outbox markers
/// together. A lost commit acknowledgement does not reveal whether the
/// cascade committed; neither path can leave just one table changed.
pub(in super::super) async fn cascade_in(
    transaction: &mut Transaction<'_, Postgres>,
    scope: &StoredScope,
    trace_ids: &[String],
) -> Result<(), String> {
    sqlx::query(SET_DEADLINE)
        .execute(&mut **transaction)
        .await
        .map_err(db)?;
    sqlx::query(SPAN_DELETE_SQL)
        .bind(trace_ids)
        .bind(scope.org_id())
        .bind(scope.user_id())
        .bind(scope.project_key())
        .execute(&mut **transaction)
        .await
        .map_err(db)?;
    sqlx::query(EVENT_DELETE_SQL)
        .bind(trace_ids)
        .bind(scope.org_id())
        .bind(scope.user_id())
        .bind(scope.project_key())
        .execute(&mut **transaction)
        .await
        .map_err(db)?;
    sqlx::query(SCORE_DELETE_SQL)
        .bind(trace_ids)
        .bind(scope.org_id())
        .bind(scope.user_id())
        .bind(scope.project_key())
        .execute(&mut **transaction)
        .await
        .map_err(db)?;
    Ok(())
}

pub(super) async fn cascade(
    pool: &PgPool,
    scope: &StoredScope,
    trace_ids: &[String],
) -> Result<(StatusCode, Value), String> {
    let mut connection = pool.acquire().await.map_err(db)?;
    connection.close_on_drop();
    let mut transaction = connection.begin().await.map_err(db)?;
    cascade_in(&mut transaction, scope, trace_ids).await?;
    transaction.commit().await.map_err(db)?;
    Ok((StatusCode::OK, json!({"success": true})))
}

/// Handles `POST /api/observability/traces/delete`. Validation runs before the
/// local gate so a disabled store still reports pinned 400 issues, then yields
/// the pinned 501 domain-unavailable body. An empty id list short-circuits to
/// success without touching either table, matching pinned `batchDeleteTraces`.
pub(super) async fn handle(
    pool: &PgPool,
    scope: &StoredScope,
    validated_body: Option<Value>,
    local: bool,
) -> Result<(StatusCode, Value), String> {
    let trace_ids = match validate(validated_body) {
        Ok(ids) => ids,
        Err(response) => return Ok(response),
    };
    if !local {
        return Ok((
            StatusCode::NOT_IMPLEMENTED,
            json!({"error": DOMAIN_UNAVAILABLE}),
        ));
    }
    if trace_ids.is_empty() {
        return Ok((StatusCode::OK, json!({"success": true})));
    }
    tokio::time::timeout(QUERY_DEADLINE, cascade(pool, scope, &trace_ids))
        .await
        .map_err(|_| "trace delete deadline elapsed".to_owned())?
}
