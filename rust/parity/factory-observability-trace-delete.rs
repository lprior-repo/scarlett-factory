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
use sqlx::PgPool;

const DOMAIN_UNAVAILABLE: &str = "Observability storage domain is not available";
/// Pinned `batchDeleteTracesArgsSchema` caps `traceIds` at 1000 entries.
const MAX_TRACE_IDS: usize = 1_000;
/// Fence text is identical to the trace read routes' SCOPE on mastra_ai_spans
/// and to the signal read routes' payload fence; inlined because concat!
/// accepts literal tokens only.
const SPAN_DELETE_SQL: &str = "DELETE FROM public.mastra_ai_spans WHERE \"traceId\" = ANY($1::text[]) AND (\"organizationId\" IS NULL OR \"organizationId\"='local') AND (\"userId\" IS NULL OR \"userId\"='local')";
const EVENT_DELETE_SQL: &str = "DELETE FROM public.scarlett_observability_events WHERE payload->>'traceId' = ANY($1::text[]) AND kind IN ('metric','log','score','feedback') AND COALESCE(payload->>'organizationId','local')='local' AND COALESCE(payload->>'userId','local')='local'";
/// Same wall-clock bound as the score aggregate domain.
const QUERY_DEADLINE: std::time::Duration = std::time::Duration::from_secs(5);

fn db(e: sqlx::Error) -> String {
    e.to_string()
}

fn json_type_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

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

/// Validates the body against the pinned `batchDeleteTracesArgsSchema.pick({
/// traceIds: true })` shape, emitting issues in pinned field order: root
/// object, then `traceIds` array bounds and element types.
fn validate(body: Option<Value>) -> Result<Vec<String>, (StatusCode, Value)> {
    let Some(Value::Object(root)) = body else {
        // The pinned server receives undefined for an empty or unparseable
        // body; its zod object schema fails on the missing root object.
        let type_name = body.as_ref().map(json_type_name).unwrap_or("undefined");
        return Err(root_issue(type_name));
    };
    let mut issues: Vec<(String, String)> = Vec::new();
    let trace_ids = match root.get("traceIds") {
        None => {
            issues.push((
                "traceIds".to_owned(),
                "Invalid input: expected array, received undefined".to_owned(),
            ));
            Vec::new()
        }
        Some(Value::Array(ids)) => {
            if ids.len() > MAX_TRACE_IDS {
                issues.push((
                    "traceIds".to_owned(),
                    "Too big: expected array to have <=1000 items".to_owned(),
                ));
            }
            ids.iter()
                .enumerate()
                .filter_map(|(index, id)| match id {
                    Value::String(text) => Some(text.clone()),
                    other => {
                        issues.push((
                            format!("traceIds.{index}"),
                            format!(
                                "Invalid input: expected string, received {}",
                                json_type_name(other)
                            ),
                        ));
                        None
                    }
                })
                .collect()
        }
        Some(other) => {
            issues.push((
                "traceIds".to_owned(),
                format!(
                    "Invalid input: expected array, received {}",
                    json_type_name(other)
                ),
            ));
            Vec::new()
        }
    };
    if !issues.is_empty() {
        return Err(body_issues(issues));
    }
    Ok(trace_ids)
}

/// Deletes both sets in one transaction. A failure on either statement rolls
/// back the spans, the events, and the trigger-written outbox markers
/// together; cancellation before commit drops the transaction and rolls back
/// the same way.
async fn cascade(pool: &PgPool, trace_ids: &[String]) -> Result<(StatusCode, Value), String> {
    let mut transaction = pool.begin().await.map_err(db)?;
    sqlx::query(SPAN_DELETE_SQL)
        .bind(trace_ids.to_vec())
        .execute(&mut transaction)
        .await
        .map_err(db)?;
    sqlx::query(EVENT_DELETE_SQL)
        .bind(trace_ids.to_vec())
        .execute(&mut transaction)
        .await
        .map_err(db)?;
    transaction.commit().await.map_err(db)?;
    Ok((StatusCode::OK, json!({"success": true})))
}

/// Handles `POST /api/observability/traces/delete`. Validation runs before the
/// local gate so a disabled store still reports pinned 400 issues, then yields
/// the pinned 501 domain-unavailable body. An empty id list short-circuits to
/// success without touching either table, matching pinned `batchDeleteTraces`.
pub(super) async fn handle(
    pool: &PgPool,
    validated_body: Option<Value>,
    local: bool,
) -> Result<(StatusCode, Value), String> {
    let trace_ids = validate(validated_body)?;
    if !local {
        return Ok((
            StatusCode::NOT_IMPLEMENTED,
            json!({"error": DOMAIN_UNAVAILABLE}),
        ));
    }
    if trace_ids.is_empty() {
        return Ok((StatusCode::OK, json!({"success": true})));
    }
    tokio::time::timeout(QUERY_DEADLINE, cascade(pool, &trace_ids))
        .await
        .map_err(|_| "trace delete deadline elapsed".to_owned())?
}
