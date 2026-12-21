use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use serde_json::{Map, Value, json};
use sqlx::postgres::PgPool;

use super::approval::{json_body_error, json_body_source, root_issue, type_issue};
use super::{controller_not_found, session_not_started};
use crate::units::{
    factory_session_reads::guarded_session_resource_with_live, hono_decode_component, native_json,
};

pub const BODY_LIMIT: usize = 4_718_592;

const MAX_FILE_DATA: usize = 14_680_064;
const MAX_FILES: usize = 20;
const MAX_TOTAL_DATA: usize = 29_360_128;
const CONTROLLER_ID: &str = "code";
const LOOKUP_THREAD_SQL: &str = "SELECT id FROM scarlett_threads WHERE id = $1 FOR SHARE";
const LATEST_THREAD_SQL: &str = r#"SELECT id FROM scarlett_threads WHERE "resourceId" = $1
        AND COALESCE(metadata, '{}'::jsonb) @> '{}'::jsonb
        AND NOT COALESCE(metadata @> '{"forkedSubagent":true}'::jsonb, false)
        ORDER BY "updatedAt" DESC, id DESC LIMIT 1 FOR SHARE"#;

pub(super) struct SteerRequest<'a> {
    pub(super) controller_id: &'a str,
    pub(super) session_id: &'a str,
    pub(super) follow_up: bool,
    pub(super) live_resource: Option<&'a str>,
    pub(super) raw_body: Option<Vec<u8>>,
    pub(super) headers: &'a HeaderMap,
}

pub(super) async fn handle(
    pool: &PgPool,
    integrations: &[&str],
    request: SteerRequest<'_>,
) -> Response {
    let SteerRequest {
        controller_id,
        session_id,
        follow_up,
        live_resource,
        raw_body,
        headers,
    } = request;
    let operation = if follow_up {
        "error queuing controller follow-up"
    } else {
        "error steering controller session"
    };
    match gate_body(raw_body.as_deref(), headers) {
        BodyGate::TooLarge => {
            return native_json(
                StatusCode::PAYLOAD_TOO_LARGE,
                json!({"error": "Request body too large"}),
                headers,
            );
        }
        BodyGate::Undefined => {
            let issues = schema_issues(&Body::Undefined);
            if let Some(issues) = issues {
                return native_json(
                    StatusCode::BAD_REQUEST,
                    json!({"error": "Invalid request body", "issues": issues}),
                    headers,
                );
            }
        }
        BodyGate::ParseError(message) => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error": "Invalid request body", "issues": [{"field": "body", "message": message}]}),
                headers,
            );
        }
        BodyGate::Value(value) => {
            if let Some(issues) = schema_issues(&Body::Value(value)) {
                return native_json(
                    StatusCode::BAD_REQUEST,
                    json!({"error": "Invalid request body", "issues": issues}),
                    headers,
                );
            }
        }
    }
    let controller = hono_decode_component(controller_id);
    let resource =
        match guarded_session_resource_with_live(pool, session_id, integrations, live_resource)
            .await
        {
            Err(error) => {
                tracing::error!(error = %error, operation, "controller session resolution failed");
                return native_json(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({"error": operation}),
                    headers,
                );
            }
            Ok(None) => {
                return native_json(
                    StatusCode::NOT_FOUND,
                    json!({"error": "Session not found"}),
                    headers,
                );
            }
            Ok(Some(resource)) => resource,
        };
    if controller != CONTROLLER_ID {
        return native_json(
            StatusCode::NOT_FOUND,
            controller_not_found(&controller),
            headers,
        );
    }
    if live_resource.is_some() || resource != session_id {
        return native_json(StatusCode::OK, json!({"ok": true}), headers);
    }
    match resolve_cold_session(pool, session_id).await {
        Err(error) => {
            tracing::error!(error = %error, operation, "controller session resolution failed");
            native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error": operation}),
                headers,
            )
        }
        Ok(true) => native_json(StatusCode::OK, json!({"ok": true}), headers),
        Ok(false) => native_json(
            StatusCode::NOT_FOUND,
            session_not_started(session_id),
            headers,
        ),
    }
}

enum Body {
    Undefined,
    Value(Value),
}

enum BodyGate {
    TooLarge,
    Undefined,
    ParseError(String),
    Value(Value),
}

fn gate_body(raw: Option<&[u8]>, headers: &HeaderMap) -> BodyGate {
    let Some(raw) = raw else {
        return BodyGate::TooLarge;
    };
    let Some(text) = json_body_source(raw, headers) else {
        return BodyGate::Undefined;
    };
    match serde_json::from_str::<Value>(&text) {
        Ok(value) => BodyGate::Value(value),
        Err(_) => BodyGate::ParseError(v8_json_error(&text)),
    }
}

fn object_fields(body: &Body) -> Option<&Map<String, Value>> {
    match body {
        Body::Undefined => None,
        Body::Value(value) => value.as_object(),
    }
}

fn schema_issues(body: &Body) -> Option<Vec<Value>> {
    let Some(fields) = object_fields(body) else {
        let value = match body {
            Body::Undefined => None,
            Body::Value(value) => Some(value),
        };
        return Some(vec![root_issue(value)]);
    };
    let mut issues: Vec<Value> = Vec::new();
    match fields.get("message") {
        Some(value) if value.is_string() => {}
        value => issues.push(type_issue("message", "string", value)),
    }
    if let Some(value) = fields.get("requestContext")
        && !value.is_object()
    {
        issues.push(type_issue("requestContext", "record", Some(value)));
    }
    if let Some(value) = fields.get("files") {
        issues.extend(files_issues(value));
    }
    (!issues.is_empty()).then_some(issues)
}

fn files_issues(value: &Value) -> Vec<Value> {
    let Some(items) = value.as_array() else {
        return vec![type_issue("files", "array", Some(value))];
    };
    if items.len() > MAX_FILES {
        return vec![json!({
            "field": "files",
            "message": "Too big: expected array to have <=20 items",
        })];
    }
    let mut issues: Vec<Value> = Vec::new();
    let mut total = 0usize;
    for (index, item) in items.iter().enumerate() {
        let Some(item_fields) = item.as_object() else {
            issues.push(type_issue(&format!("files.{index}"), "object", Some(item)));
            continue;
        };
        match item_fields.get("data") {
            None => {
                issues.push(type_issue(&format!("files.{index}.data"), "string", None));
                false
            }
            Some(value) if value.is_string() => {
                let len = value.as_str().map_or(0, str::len);
                if len > MAX_FILE_DATA {
                    issues.push(json!({
                        "field": format!("files.{index}.data"),
                        "message": "Too big: expected string to have <=14680064 characters",
                    }));
                    false
                } else {
                    total += len;
                    true
                }
            }
            Some(value) => {
                issues.push(type_issue(
                    &format!("files.{index}.data"),
                    "string",
                    Some(value),
                ));
                false
            }
        };
        match item_fields.get("mediaType") {
            None => issues.push(type_issue(
                &format!("files.{index}.mediaType"),
                "string",
                None,
            )),
            Some(value) if value.is_string() => {}
            Some(value) => issues.push(type_issue(
                &format!("files.{index}.mediaType"),
                "string",
                Some(value),
            )),
        }
    }
    if issues.is_empty() && total > MAX_TOTAL_DATA {
        issues.push(json!({"field": "files", "message": "Total attachment size exceeds limit"}));
    }
    issues
}

async fn resolve_cold_session(pool: &PgPool, session_id: &str) -> Result<bool, sqlx::Error> {
    let mut connection = pool.acquire().await?;
    if sqlx::query_scalar::<_, String>(LOOKUP_THREAD_SQL)
        .bind(session_id)
        .fetch_optional(&mut *connection)
        .await?
        .is_some()
    {
        return Ok(true);
    }
    let latest = sqlx::query_scalar::<_, String>(LATEST_THREAD_SQL)
        .bind(session_id)
        .fetch_optional(&mut *connection)
        .await?;
    Ok(latest.is_some())
}

fn v8_json_error(text: &str) -> String {
    json_body_error(text).unwrap_or_default()
}
#[cfg(test)]
#[path = "factory-scarlett-api-agent-controller-steer-tests.rs"]
mod tests;
