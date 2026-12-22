#[path = "factory-scarlett-api-observability-span-query/cursor.rs"]
mod cursor;
#[path = "factory-scarlett-api-observability-span-query/planner.rs"]
pub(super) mod planner;
#[path = "factory-scarlett-api-observability-span-query/projection.rs"]
mod projection;
#[path = "factory-scarlett-api-observability-span-query/sql.rs"]
pub(super) mod sql;

use axum::http::HeaderMap;
use serde_json::{Value, json};

use super::{StatusCode, native_json};
use cursor::{CursorError, build_binding, decode_cursor};
use planner::{
    COMPLEXITY_MESSAGE, Issue, Planner, plan_predicate, preprocess_complexity, shape_failures,
};
use projection::project_page;
use sql::{build_span_query, hydrate_payloads, span_query_ready};

const QUERY_INVALID_CODE: &str = "TRACE_QUERY_INVALID";
const QUERY_INVALID_MESSAGE: &str = "The span query is invalid";
const CURSOR_MALFORMED_CODE: &str = "TRACE_QUERY_CURSOR_MALFORMED";
const CURSOR_MALFORMED_MESSAGE: &str = "The query cursor is malformed";
const CURSOR_CONFLICT_CODE: &str = "TRACE_QUERY_CURSOR_CONFLICT";
const CURSOR_CONFLICT_MESSAGE: &str = "The cursor does not match the query";
const UNSUPPORTED_CODE: &str = "SPAN_QUERY_UNSUPPORTED";
const UNSUPPORTED_MESSAGE: &str = "Span queries are not supported on this storage";
const EXECUTION_TIMEOUT_CODE: &str = "TRACE_QUERY_EXECUTION_TIMEOUT";
const EXECUTION_TIMEOUT_MESSAGE: &str = "The query exceeded its execution timeout";

const DEFAULT_LIMIT: f64 = 100.0;
const LIMIT_MIN: f64 = 1.0;
const LIMIT_MAX: f64 = 1000.0;
const CURSOR_MAX_BYTES: usize = 8192;

const ORDER_FIELDS: [&str; 7] = [
    "startedAt",
    "endedAt",
    "timeToFirstChunkMs",
    "timeToFirstTokenMs",
    "durationMs",
    "model",
    "provider",
];

struct SpanQueryRequest {
    from_dt: chrono::DateTime<chrono::Utc>,
    to_dt: chrono::DateTime<chrono::Utc>,
    where_raw: Option<Value>,
    order_field: String,
    order_direction: String,
    limit: f64,
    after: Option<String>,
}

fn validate_request(body: &Value) -> Result<SpanQueryRequest, Vec<Issue>> {
    let mut issues: Vec<Issue> = Vec::new();
    let obj = match body.as_object() {
        Some(obj) => obj,
        None => return Err(vec![Issue::generic(&[])]),
    };
    let allowed = ["timeRange", "where", "orderBy", "page"];
    if obj.keys().any(|key| !allowed.contains(&key.as_str())) {
        issues.push(Issue::generic(&[]));
        return Err(issues);
    }

    let (from_dt, to_dt) = match obj.get("timeRange").and_then(Value::as_object) {
        Some(range)
            if range.len() == 2 && range.contains_key("from") && range.contains_key("to") =>
        {
            let from_text = range.get("from").and_then(Value::as_str);
            let to_text = range.get("to").and_then(Value::as_str);
            let from_dt = match from_text.and_then(planner::parse_offset_datetime) {
                Some(from_dt) => from_dt,
                None => {
                    issues.push(Issue::generic(&["timeRange".to_owned(), "from".to_owned()]));
                    return Err(issues);
                }
            };
            let to_dt = match to_text.and_then(planner::parse_offset_datetime) {
                Some(to_dt) => to_dt,
                None => {
                    issues.push(Issue::generic(&["timeRange".to_owned(), "to".to_owned()]));
                    return Err(issues);
                }
            };
            if from_dt >= to_dt {
                issues.push(Issue::generic(&["timeRange".to_owned()]));
                return Err(issues);
            }
            (from_dt, to_dt)
        }
        _ => {
            issues.push(Issue::generic(&["timeRange".to_owned()]));
            return Err(issues);
        }
    };

    let where_raw = match obj.get("where") {
        None => None,
        Some(Value::Null) => {
            issues.push(Issue::generic(&["where".to_owned()]));
            return Err(issues);
        }
        Some(value) => Some(value.clone()),
    };

    let (order_field, order_direction) = match obj.get("orderBy") {
        None => ("startedAt".to_owned(), "desc".to_owned()),
        Some(Value::Array(array)) if array.len() == 1 => {
            let element_obj = match array[0].as_object() {
                Some(obj) if obj.len() == 2 => obj,
                _ => {
                    issues.push(Issue::generic(&["orderBy".to_owned(), "0".to_owned()]));
                    return Err(issues);
                }
            };
            let field = element_obj.get("field").and_then(Value::as_str);
            let direction = element_obj.get("direction").and_then(Value::as_str);
            if !field.is_some_and(|field| ORDER_FIELDS.contains(&field)) {
                issues.push(Issue::generic(&[
                    "orderBy".to_owned(),
                    "0".to_owned(),
                    "field".to_owned(),
                ]));
                return Err(issues);
            }
            if !direction.is_some_and(|direction| direction == "asc" || direction == "desc") {
                issues.push(Issue::generic(&[
                    "orderBy".to_owned(),
                    "0".to_owned(),
                    "direction".to_owned(),
                ]));
                return Err(issues);
            }
            (field.unwrap().to_owned(), direction.unwrap().to_owned())
        }
        Some(_) => {
            issues.push(Issue::generic(&["orderBy".to_owned()]));
            return Err(issues);
        }
    };

    let (limit, after) = match obj.get("page") {
        None => (DEFAULT_LIMIT, None),
        Some(Value::Object(page)) => {
            if page.len() > 2 || page.keys().any(|key| key != "limit" && key != "after") {
                issues.push(Issue::generic(&["page".to_owned()]));
                return Err(issues);
            }
            let limit = match page.get("limit") {
                None => DEFAULT_LIMIT,
                Some(Value::Number(number)) => {
                    let value = number.as_f64().unwrap_or(f64::NAN);
                    if !value.is_finite()
                        || value.fract() != 0.0
                        || value < LIMIT_MIN
                        || value > LIMIT_MAX
                    {
                        issues.push(Issue::generic(&["page".to_owned(), "limit".to_owned()]));
                        return Err(issues);
                    }
                    value
                }
                Some(_) => {
                    issues.push(Issue::generic(&["page".to_owned(), "limit".to_owned()]));
                    return Err(issues);
                }
            };
            let after = match page.get("after") {
                None => None,
                Some(Value::String(text)) if !text.is_empty() && text.len() <= CURSOR_MAX_BYTES => {
                    Some(text.clone())
                }
                Some(_) => {
                    issues.push(Issue::generic(&["page".to_owned(), "after".to_owned()]));
                    return Err(issues);
                }
            };
            (limit, after)
        }
        Some(_) => {
            issues.push(Issue::generic(&["page".to_owned()]));
            return Err(issues);
        }
    };

    Ok(SpanQueryRequest {
        from_dt,
        to_dt,
        where_raw,
        order_field,
        order_direction,
        limit,
        after,
    })
}

pub(super) async fn spans_query(
    pool: &sqlx::PgPool,
    body: &[u8],
    auth: Option<&crate::units::factory_request_auth::RequestAuth>,
    local: bool,
    headers: &HeaderMap,
) -> axum::response::Response {
    let parsed: Value = match serde_json::from_slice(body) {
        Ok(value) => value,
        Err(_) => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"Invalid request body","issues":[{"field":"body","message":"Invalid JSON"}]}),
                headers,
            );
        }
    };
    let auth = match auth {
        Some(auth) => auth,
        None => {
            return native_json(
                StatusCode::UNAUTHORIZED,
                json!({"error":"unauthorized"}),
                headers,
            );
        }
    };
    let request = match validate_request(&parsed) {
        Ok(request) => request,
        Err(issues) => return unprocessable(&issues, headers),
    };

    let mut issues: Vec<Issue> = Vec::new();
    let planned = match &request.where_raw {
        None => None,
        Some(where_raw) => {
            if let Some(path) = preprocess_complexity(where_raw) {
                issues.push(Issue::new(
                    "predicate_too_complex",
                    &path,
                    COMPLEXITY_MESSAGE,
                ));
            }
            let mut shape_path = vec!["where".to_owned()];
            let mut shape_issues = Vec::new();
            if shape_failures(where_raw, &mut shape_path, &mut shape_issues) {
                issues.extend(shape_issues);
            }
            let mut planner = Planner::new();
            let planned = plan_predicate(where_raw, &["where".to_owned()], 1, &mut planner);
            issues.extend(planner.issues);
            planned
        }
    };
    if !issues.is_empty() {
        return unprocessable(&issues, headers);
    }

    let org = auth.org_id.as_str();
    let binding = build_binding(&request, planned.as_ref(), org, &auth.user_id);
    let cursor = match request.after.as_deref() {
        None => Ok(None),
        Some(after) => decode_cursor(after, &binding, &request.order_field, org),
    };
    let cursor = match cursor {
        Ok(cursor) => cursor,
        Err(CursorError::Malformed) => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"code": CURSOR_MALFORMED_CODE, "message": CURSOR_MALFORMED_MESSAGE}),
                headers,
            );
        }
        Err(CursorError::Conflict) => {
            return native_json(
                StatusCode::CONFLICT,
                json!({"code": CURSOR_CONFLICT_CODE, "message": CURSOR_CONFLICT_MESSAGE}),
                headers,
            );
        }
    };

    if !local {
        return native_json(
            StatusCode::NOT_IMPLEMENTED,
            json!({"error": super::factory_scarlett_api_observability::DOMAIN_UNAVAILABLE}),
            headers,
        );
    }

    if !span_query_ready(pool).await {
        return native_json(
            StatusCode::NOT_IMPLEMENTED,
            json!({"code": UNSUPPORTED_CODE, "message": UNSUPPORTED_MESSAGE}),
            headers,
        );
    }

    let sql = build_span_query(
        &request,
        org,
        &auth.user_id,
        cursor.as_ref(),
        planned.as_ref(),
    );

    let mut tx = match pool.begin().await {
        Ok(tx) => tx,
        Err(error) => {
            tracing::error!(%error, "Could not begin span query transaction");
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Span query failed"}),
                headers,
            );
        }
    };
    if let Err(error) = sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await
    {
        tracing::error!(%error, "Could not set span query isolation");
        let _ = tx.rollback().await;
        return native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"Span query failed"}),
            headers,
        );
    }
    if let Err(error) = sqlx::query(super::observability_numeric_aggregate::STATEMENT_TIMEOUT_SQL)
        .execute(&mut *tx)
        .await
    {
        tracing::error!(%error, "Could not set span query statement timeout");
        let _ = tx.rollback().await;
        return native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"Span query failed"}),
            headers,
        );
    }

    let mut query = sqlx::query(&sql.text);
    for param in sql.params {
        query = match param {
            sql::Param::Text(text) => query.bind(text),
            sql::Param::Double(number) => query.bind(number),
        };
    }

    let rows = match query.fetch_all(&mut *tx).await {
        Ok(rows) => rows,
        Err(error) => {
            let _ = tx.rollback().await;
            if error_code(&error).as_deref() == Some("42P01") {
                return native_json(
                    StatusCode::NOT_IMPLEMENTED,
                    json!({"code": UNSUPPORTED_CODE, "message": UNSUPPORTED_MESSAGE}),
                    headers,
                );
            }
            if error_code(&error).as_deref() == Some("57014") {
                return native_json(
                    StatusCode::GATEWAY_TIMEOUT,
                    json!({"code": EXECUTION_TIMEOUT_CODE, "message": EXECUTION_TIMEOUT_MESSAGE}),
                    headers,
                );
            }
            tracing::error!(%error, "Could not execute span query");
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Span query failed"}),
                headers,
            );
        }
    };

    let has_more = rows.len() as f64 > request.limit;
    let visible_count = rows.len().min(request.limit as usize);
    let page_rows = &rows[..visible_count];

    let payload_rows = match hydrate_payloads(&mut tx, page_rows).await {
        Ok(rows) => rows,
        Err(sql::HydrateError::Row(error)) => {
            tracing::warn!(kind = ?std::mem::discriminant(&error), "Span payload hydration failed");
            let _ = tx.rollback().await;
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Span query failed"}),
                headers,
            );
        }
    };

    let projection = match project_page(
        &request,
        cursor.as_ref(),
        &binding,
        has_more,
        page_rows,
        &payload_rows,
    ) {
        Ok(projection) => projection,
        Err(error) => {
            if let projection::ProjectionError::Row(source) = error {
                tracing::warn!(kind = ?std::mem::discriminant(&source), "Span row decoding failed");
            }
            let _ = tx.rollback().await;
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Span query failed"}),
                headers,
            );
        }
    };

    let _ = tx.commit().await;
    native_json(
        StatusCode::OK,
        json!({"spans": projection.spans, "page": {"next": projection.next}}),
        headers,
    )
}

fn unprocessable(issues: &[Issue], headers: &HeaderMap) -> axum::response::Response {
    let issue_values: Vec<Value> = issues.iter().map(Issue::to_json).collect();
    native_json(
        StatusCode::UNPROCESSABLE_ENTITY,
        json!({
            "code": QUERY_INVALID_CODE,
            "message": QUERY_INVALID_MESSAGE,
            "issues": issue_values,
        }),
        headers,
    )
}

fn error_code(error: &sqlx::Error) -> Option<String> {
    match error {
        sqlx::Error::Database(info) => info.code().map(|code| code.to_string()),
        _ => None,
    }
}
