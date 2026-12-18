use axum::{
    http::{HeaderMap, Method, StatusCode},
    response::Response,
};
use serde_json::{Map, Value, json};
use sqlx::PgPool;

use super::super::lifecycle::CreateError;
use super::super::{
    ProjectReads, Registry, controller_not_found, native_json, session_not_started,
};
use super::GOAL_STATE_TYPE;
use crate::units::hono_decode_component;

const WRITE_GOAL_SQL: &str = r#"WITH owner AS (
    SELECT id FROM mastra_threads WHERE id = $1 AND "resourceId" = $2 FOR KEY SHARE
), stamp AS (
    SELECT date_trunc('milliseconds', clock_timestamp()) AS at
)
INSERT INTO mastra_thread_state ("threadId", type, value, "createdAt", "updatedAt")
SELECT $1, $3, $4, stamp.at, stamp.at FROM owner, stamp
ON CONFLICT ("threadId", type) DO UPDATE
SET value = EXCLUDED.value, "updatedAt" = EXCLUDED."updatedAt"
RETURNING value"#;
const READ_GOAL_FOR_UPDATE_SQL: &str = r#"SELECT s.value FROM mastra_thread_state s
JOIN mastra_threads t ON t.id = s."threadId" AND t."resourceId" = $2
WHERE s."threadId" = $1 AND s.type = $3 FOR UPDATE OF s"#;
const UPDATE_GOAL_SQL: &str = r#"UPDATE mastra_thread_state s
SET value = $3, "updatedAt" = date_trunc('milliseconds', clock_timestamp())
FROM mastra_threads t
WHERE s."threadId" = $1 AND t.id = s."threadId" AND t."resourceId" = $2 AND s.type = $4
RETURNING s.value"#;
const DELETE_GOAL_SQL: &str = r#"DELETE FROM mastra_thread_state s USING mastra_threads t
WHERE s."threadId" = $1 AND t.id = s."threadId" AND t."resourceId" = $2 AND s.type = $3"#;

pub(in crate::units::factory_mastra_api_agent_controller) async fn handle(
    storage: &ProjectReads,
    registry: &Registry,
    controller_id: &str,
    session_id: &str,
    method: Method,
    body: Option<&Value>,
    headers: &HeaderMap,
) -> Response {
    let controller = hono_decode_component(controller_id);
    let session = hono_decode_component(session_id);
    if controller != "code" {
        return native_json(
            StatusCode::NOT_FOUND,
            controller_not_found(&controller),
            headers,
        );
    }
    if let Some(error) = validation_error(method.clone(), body, headers) {
        return error;
    }
    let (resource, thread) = match registry.resume(storage, &session).await {
        Ok(Some(binding)) => binding,
        Ok(None) => {
            return native_json(
                StatusCode::NOT_FOUND,
                session_not_started(&session),
                &headers,
            );
        }
        Err(CreateError::Denied | CreateError::Policy(_)) => {
            return native_json(
                StatusCode::NOT_FOUND,
                json!({"error":"Session not found"}),
                &headers,
            );
        }
        Err(CreateError::Database(error)) => return failed(error, &method, &headers),
        Err(error) => {
            tracing::error!(%error, "controller goal session resolution failed");
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":operation_error(&method)}),
                &headers,
            );
        }
    };
    if thread.is_empty() {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"session has no active thread"}),
            &headers,
        );
    }
    match method.clone() {
        Method::POST => match set_goal(&storage.pool, &thread, &resource, body).await {
            Ok(Some(goal)) => native_json(StatusCode::OK, json!({"goal":api_goal(goal)}), headers),
            Ok(None) => native_json(
                StatusCode::NOT_FOUND,
                json!({"error":"Session not found"}),
                headers,
            ),
            Err(error) => failed(error, &method, headers),
        },
        Method::PUT => match update_goal(&storage.pool, &thread, &resource, body).await {
            Ok(Some(goal)) => native_json(StatusCode::OK, json!({"goal":api_goal(goal)}), headers),
            Ok(None) => native_json(StatusCode::OK, json!({}), headers),
            Err(error) => failed(error, &method, headers),
        },
        Method::DELETE => match delete_goal(&storage.pool, &thread, &resource).await {
            Ok(true) | Ok(false) => native_json(StatusCode::OK, json!({"ok":true}), headers),
            Err(error) => failed(error, &method, headers),
        },
        _ => native_json(
            StatusCode::METHOD_NOT_ALLOWED,
            json!({"error":"method not allowed"}),
            headers,
        ),
    }
}

pub(in crate::units) fn validation_error(
    method: Method,
    body: Option<&Value>,
    headers: &HeaderMap,
) -> Option<Response> {
    if method == Method::DELETE || body.is_none() {
        return None;
    }
    let Some(Value::Object(fields)) = body else {
        let received = body.map_or("undefined", json_kind);
        return Some(invalid_body("root", "object", received, headers));
    };
    let mut issues = Vec::new();
    if method == Method::POST {
        validate_string(fields, "objective", true, &mut issues);
        validate_string(fields, "judgeModelId", false, &mut issues);
        validate_number(fields, "maxRuns", &mut issues);
    } else if method == Method::PUT {
        validate_string(fields, "judgeModelId", false, &mut issues);
        validate_number(fields, "maxRuns", &mut issues);
        if let Some(status) = fields.get("status")
            && !matches!(status.as_str(), Some("active" | "paused" | "done"))
        {
            issues.push(json!({
                "field":"status",
                "message":"Invalid option: expected one of \"active\"|\"paused\"|\"done\""
            }));
        }
    }
    (!issues.is_empty()).then(|| {
        native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid request body","issues":issues}),
            headers,
        )
    })
}

fn validate_string(
    fields: &Map<String, Value>,
    field: &str,
    required: bool,
    issues: &mut Vec<Value>,
) {
    if fields.get(field).is_some_and(Value::is_string) || (!required && !fields.contains_key(field))
    {
        return;
    }
    let received = fields.get(field).map_or("undefined", json_kind);
    issues.push(json!({
        "field":field,
        "message":format!("Invalid input: expected string, received {received}")
    }));
}

fn validate_number(fields: &Map<String, Value>, field: &str, issues: &mut Vec<Value>) {
    if fields.get(field).is_none_or(Value::is_number) {
        return;
    }
    let received = fields.get(field).map_or("undefined", json_kind);
    issues.push(json!({
        "field":field,
        "message":format!("Invalid input: expected number, received {received}")
    }));
}

fn invalid_body(field: &str, expected: &str, received: &str, headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::BAD_REQUEST,
        json!({"error":"Invalid request body","issues":[{"field":field,"message":format!("Invalid input: expected {expected}, received {received}")}]}),
        headers,
    )
}

fn json_kind(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

pub(in crate::units) async fn set_goal(
    pool: &PgPool,
    thread: &str,
    resource: &str,
    body: Option<&Value>,
) -> Result<Option<Value>, sqlx::Error> {
    let fields = body.unwrap_or(&Value::Null);
    let now = chrono::Utc::now().timestamp_millis();
    let mut goal = Map::from_iter([
        ("id".to_owned(), json!(uuid::Uuid::new_v4().to_string())),
        (
            "objective".to_owned(),
            fields.get("objective").cloned().unwrap_or(Value::Null),
        ),
        ("status".to_owned(), json!("active")),
        ("runsUsed".to_owned(), json!(0)),
        ("activeDurationMs".to_owned(), json!(0)),
        ("startedAt".to_owned(), json!(now)),
        ("updatedAt".to_owned(), json!(now)),
    ]);
    if let Some(model) = fields
        .get("judgeModelId")
        .and_then(Value::as_str)
        .filter(|model| !model.is_empty())
    {
        goal.insert("judgeModelId".to_owned(), json!(model));
    }
    if let Some(max_runs) = fields
        .get("maxRuns")
        .filter(|value| value.as_f64().is_some_and(|runs| runs > 0.0))
    {
        goal.insert("maxRuns".to_owned(), max_runs.clone());
    }
    sqlx::query_scalar::<_, Value>(WRITE_GOAL_SQL)
        .bind(thread)
        .bind(resource)
        .bind(GOAL_STATE_TYPE)
        .bind(Value::Object(goal))
        .fetch_optional(pool)
        .await
}

pub(in crate::units) async fn update_goal(
    pool: &PgPool,
    thread: &str,
    resource: &str,
    body: Option<&Value>,
) -> Result<Option<Value>, sqlx::Error> {
    let mut transaction = pool.begin().await?;
    let stored = sqlx::query_scalar::<_, Value>(READ_GOAL_FOR_UPDATE_SQL)
        .bind(thread)
        .bind(resource)
        .bind(GOAL_STATE_TYPE)
        .fetch_optional(&mut *transaction)
        .await?;
    let Some(mut goal) = stored.filter(valid_goal) else {
        transaction.commit().await?;
        return Ok(None);
    };
    let fields = body.unwrap_or(&Value::Null);
    let was_paused = goal.get("status").and_then(Value::as_str) == Some("paused");
    if let Some(model) = fields.get("judgeModelId") {
        goal["judgeModelId"] = model.clone();
    }
    if let Some(max_runs) = fields
        .get("maxRuns")
        .filter(|value| value.as_f64().is_some_and(|runs| runs > 0.0))
    {
        goal["maxRuns"] = max_runs.clone();
    }
    if let Some(status) = fields.get("status").and_then(Value::as_str) {
        goal["status"] = json!(status);
        if (status != "paused" || !was_paused)
            && let Some(fields) = goal.as_object_mut()
        {
            fields.remove("pausedReason");
        }
    }
    goal["updatedAt"] = json!(chrono::Utc::now().timestamp_millis());
    let updated = sqlx::query_scalar::<_, Value>(UPDATE_GOAL_SQL)
        .bind(thread)
        .bind(resource)
        .bind(goal)
        .bind(GOAL_STATE_TYPE)
        .fetch_optional(&mut *transaction)
        .await?;
    transaction.commit().await?;
    Ok(updated)
}

fn valid_goal(value: &Value) -> bool {
    value.get("objective").is_some_and(Value::is_string)
        && matches!(
            value.get("status").and_then(Value::as_str),
            Some("active" | "paused" | "done")
        )
        && value.get("runsUsed").is_some_and(Value::is_number)
        && value.get("startedAt").is_some_and(Value::is_number)
        && value.get("updatedAt").is_some_and(Value::is_number)
}

pub(in crate::units) async fn delete_goal(
    pool: &PgPool,
    thread: &str,
    resource: &str,
) -> Result<bool, sqlx::Error> {
    let result = sqlx::query(DELETE_GOAL_SQL)
        .bind(thread)
        .bind(resource)
        .bind(GOAL_STATE_TYPE)
        .execute(pool)
        .await?;
    Ok(result.rows_affected() > 0)
}

fn api_goal(goal: Value) -> Value {
    let Some(fields) = goal.as_object() else {
        return Value::Null;
    };
    let mut response = Map::new();
    [
        "id",
        "objective",
        "status",
        "runsUsed",
        "maxRuns",
        "judgeModelId",
        "startedAt",
        "updatedAt",
        "pausedReason",
    ]
    .into_iter()
    .filter_map(|field| {
        fields
            .get(field)
            .map(|value| (field.to_owned(), value.clone()))
    })
    .for_each(|(field, value)| {
        response.insert(field, value);
    });
    Value::Object(response)
}

fn operation_error(method: &Method) -> &'static str {
    match *method {
        Method::POST => "error setting controller goal",
        Method::PUT => "error updating controller goal",
        _ => "error clearing controller goal",
    }
}

fn failed(error: sqlx::Error, method: &Method, headers: &HeaderMap) -> Response {
    tracing::error!(%error, method = %method, "controller goal mutation failed");
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error":operation_error(method)}),
        headers,
    )
}
