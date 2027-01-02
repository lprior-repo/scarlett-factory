use axum::{
    http::{HeaderMap, Method, StatusCode},
    response::Response,
};
use serde_json::{Map, Value, json};
use sqlx::{PgConnection, PgPool};

use super::super::lifecycle::CreateError;
use super::super::{
    ProjectReads, Registry, controller_not_found, native_json, session_not_started,
};
use super::GOAL_STATE_TYPE;
use crate::units::{factory_session_reads::ProjectScope, hono_decode_component};

// Setting the objective a thread already has keeps that goal: its id, its usage and its start.
const WRITE_GOAL_SQL: &str = r#"WITH owner AS (
    SELECT id FROM scarlett_threads WHERE id = $1 AND "resourceId" = $2 FOR KEY SHARE
), stamp AS (
    SELECT date_trunc('milliseconds', clock_timestamp()) AS at
)
INSERT INTO scarlett_thread_state AS goal ("threadId", type, value, "createdAt", "updatedAt")
SELECT $1, $3, $4, stamp.at, stamp.at FROM owner, stamp
ON CONFLICT ("threadId", type) DO UPDATE
SET value = EXCLUDED.value, "updatedAt" = EXCLUDED."updatedAt"
RETURNING value"#;
const PRESERVE_GOAL_SQL: &str = r#"WITH owner AS (
    SELECT id FROM scarlett_threads WHERE id = $1 AND "resourceId" = $2 FOR KEY SHARE
), stamp AS (
    SELECT date_trunc('milliseconds', clock_timestamp()) AS at
)
INSERT INTO scarlett_thread_state AS goal ("threadId", type, value, "createdAt", "updatedAt")
SELECT $1, $3, $4, stamp.at, stamp.at FROM owner, stamp
ON CONFLICT ("threadId", type) DO UPDATE
SET value = CASE
        WHEN goal.value->'objective' = EXCLUDED.value->'objective'
            AND jsonb_typeof(goal.value->'runsUsed') = 'number'
            AND jsonb_typeof(goal.value->'startedAt') = 'number'
        THEN EXCLUDED.value || (
            SELECT COALESCE(jsonb_object_agg(kept.key, kept.value), '{}'::jsonb)
            FROM jsonb_each(goal.value) kept
            WHERE kept.key IN ('id', 'runsUsed', 'activeDurationMs', 'startedAt')
                AND jsonb_typeof(kept.value) <> 'null')
        ELSE EXCLUDED.value
    END, "updatedAt" = EXCLUDED."updatedAt"
RETURNING value"#;
const READ_GOAL_FOR_UPDATE_SQL: &str = r#"SELECT s.value FROM scarlett_thread_state s
JOIN scarlett_threads t ON t.id = s."threadId" AND t."resourceId" = $2
WHERE s."threadId" = $1 AND s.type = $3 FOR UPDATE OF s"#;
const UPDATE_GOAL_SQL: &str = r#"UPDATE scarlett_thread_state s
SET value = $3, "updatedAt" = date_trunc('milliseconds', clock_timestamp())
FROM scarlett_threads t
WHERE s."threadId" = $1 AND t.id = s."threadId" AND t."resourceId" = $2 AND s.type = $4
RETURNING s.value"#;
const DELETE_GOAL_SQL: &str = r#"DELETE FROM scarlett_thread_state s USING scarlett_threads t
WHERE s."threadId" = $1 AND t.id = s."threadId" AND t."resourceId" = $2 AND s.type = $3"#;

pub(in crate::units::factory_scarlett_api_agent_controller) async fn handle(
    storage: &ProjectReads,
    registry: &Registry,
    controller_id: &str,
    session_id: &str,
    method: Method,
    body: Option<&Value>,
    headers: &HeaderMap,
    scope: Option<&ProjectScope>,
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
    let (resource, thread) = match registry.resume_in(storage, &session, scope).await {
        Ok(Some(binding)) => binding,
        Ok(None) => {
            return native_json(
                StatusCode::NOT_FOUND,
                session_not_started(&session),
                headers,
            );
        }
        Err(CreateError::Denied | CreateError::Policy(_)) => {
            return native_json(
                StatusCode::NOT_FOUND,
                json!({"error":"Session not found"}),
                headers,
            );
        }
        Err(CreateError::Database(error)) => return failed(error, &method, headers),
        Err(error) => {
            tracing::error!(%error, "controller goal session resolution failed");
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":operation_error(&method)}),
                headers,
            );
        }
    };
    if thread.is_empty() {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"session has no active thread"}),
            headers,
        );
    }
    match method.clone() {
        Method::POST => match set_goal(&storage.pool, &thread, &resource, body, scope).await {
            Ok(Some(goal)) => goal_response(goal, headers),
            Ok(None) => native_json(
                StatusCode::NOT_FOUND,
                json!({"error":"Session not found"}),
                headers,
            ),
            Err(error) => failed(error, &method, headers),
        },
        Method::PUT => match update_goal(&storage.pool, &thread, &resource, body, scope).await {
            Ok(Some(goal)) => goal_response(goal, headers),
            Ok(None) => native_json(StatusCode::OK, json!({}), headers),
            Err(error) => failed(error, &method, headers),
        },
        Method::DELETE => match delete_goal(&storage.pool, &thread, &resource, scope).await {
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
    if method == Method::DELETE {
        return None;
    }
    let Some(body) = body else {
        return (method == Method::POST)
            .then(|| invalid_body("objective", "string", "undefined", headers));
    };
    let Value::Object(fields) = body else {
        return Some(invalid_body("root", "object", json_kind(body), headers));
    };
    let mut issues = unknown_goal_key_issues(&method, fields);
    let is_post = method == Method::POST;
    let is_put = method == Method::PUT;
    if is_post {
        validate_field(
            fields,
            "objective",
            "string",
            true,
            Value::is_string,
            &mut issues,
        );
    }
    if is_post || is_put {
        validate_field(
            fields,
            "judgeModelId",
            "string",
            false,
            Value::is_string,
            &mut issues,
        );
        validate_field(
            fields,
            "maxRuns",
            "positive integer",
            false,
            valid_max_runs,
            &mut issues,
        );
    }
    if is_put
        && let Some(status) = fields.get("status")
        && !matches!(status.as_str(), Some("active" | "paused" | "done"))
    {
        issues.push(json!({
            "field":"status",
            "message":"Invalid option: expected one of \"active\"|\"paused\"|\"done\""
        }));
    }
    (!issues.is_empty()).then(|| {
        native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid request body","issues":issues}),
            headers,
        )
    })
}

fn unknown_goal_key_issues(method: &Method, fields: &Map<String, Value>) -> Vec<Value> {
    let allowed = if method == Method::POST {
        Some(&["objective", "judgeModelId", "maxRuns"][..])
    } else if method == Method::PUT {
        Some(&["judgeModelId", "maxRuns", "status"][..])
    } else {
        None
    };
    let Some(allowed) = allowed else {
        return Vec::new();
    };
    fields
        .keys()
        .filter(|field| !allowed.contains(&field.as_str()))
        .map(|field| json!({"field":field,"message":"Unrecognized key"}))
        .collect()
}

fn validate_field(
    fields: &Map<String, Value>,
    field: &str,
    expected: &str,
    required: bool,
    is_valid: fn(&Value) -> bool,
    issues: &mut Vec<Value>,
) {
    let Some(value) = fields.get(field) else {
        if required {
            issues.push(type_issue(field, expected, "undefined"));
        }
        return;
    };
    if !is_valid(value) {
        issues.push(type_issue(field, expected, json_kind(value)));
    }
}

fn valid_max_runs(value: &Value) -> bool {
    normalized_max_runs(value).is_some()
}

fn normalized_max_runs(value: &Value) -> Option<u64> {
    if let Some(runs) = value.as_u64() {
        return (runs > 0).then_some(runs);
    }
    const MAX_SAFE_FLOAT_INTEGER: f64 = (1_u64 << 53) as f64 - 1.0;
    let runs = value.as_f64()?;
    if runs <= 0.0 || runs > MAX_SAFE_FLOAT_INTEGER || runs.fract() != 0.0 {
        return None;
    }
    Some(runs as u64)
}

fn type_issue(field: &str, expected: &str, received: &str) -> Value {
    json!({
        "field":field,
        "message":format!("Invalid input: expected {expected}, received {received}")
    })
}

fn invalid_body(field: &str, expected: &str, received: &str, headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::BAD_REQUEST,
        json!({"error":"Invalid request body","issues":[type_issue(field, expected, received)]}),
        headers,
    )
}

use scarlett_core::domain::js_text::json_type_name as json_kind;

pub(in crate::units) async fn set_agent_goal(
    pool: &PgPool,
    thread: &str,
    resource: &str,
    body: Option<&Value>,
    scope: Option<&ProjectScope>,
) -> Result<Option<Value>, sqlx::Error> {
    let fields = body.unwrap_or(&Value::Null);
    let mut goal = goal_from_body(body);
    goal.remove("maxRuns");
    if let Some(runs) = fields
        .get("maxRuns")
        .and_then(Value::as_f64)
        .filter(|runs| *runs > 0.0)
    {
        goal.insert("maxRuns".to_owned(), json!(runs));
    }
    if fields.get("judgeModelId").is_some() {
        goal.insert(
            "judgeModelId".to_owned(),
            fields.get("judgeModelId").cloned().unwrap_or(Value::Null),
        );
    }
    write_goal(pool, thread, resource, Value::Object(goal), scope).await
}

pub(in crate::units) async fn update_agent_goal(
    pool: &PgPool,
    thread: &str,
    resource: &str,
    body: Option<&Value>,
    scope: Option<&ProjectScope>,
) -> Result<Option<Value>, sqlx::Error> {
    let mut transaction = pool.begin().await?;
    let stored = read_goal_for_update(&mut transaction, thread, resource, scope).await?;
    let Some(mut goal) = stored.filter(valid_goal) else {
        transaction.commit().await?;
        return Ok(None);
    };
    let fields = body.unwrap_or(&Value::Null);
    let was_paused = goal.get("status").and_then(Value::as_str) == Some("paused");
    for field in ["judgeModelId", "status"] {
        if let Some(value) = fields.get(field) {
            goal[field] = value.clone();
        }
    }
    if let Some(runs) = fields
        .get("maxRuns")
        .and_then(Value::as_f64)
        .filter(|runs| *runs > 0.0)
    {
        goal["maxRuns"] = json!(runs);
    }
    if goal.get("status").and_then(Value::as_str) != Some("paused") || !was_paused {
        goal.as_object_mut().map(|goal| goal.remove("pausedReason"));
    }
    goal["updatedAt"] = json!(chrono::Utc::now().timestamp_millis());
    let updated = update_stored_goal(&mut transaction, thread, resource, goal, scope).await?;
    transaction.commit().await?;
    Ok(updated)
}

pub(in crate::units) async fn set_goal(
    pool: &PgPool,
    thread: &str,
    resource: &str,
    body: Option<&Value>,
    scope: Option<&ProjectScope>,
) -> Result<Option<Value>, sqlx::Error> {
    write_goal_with_sql(
        pool,
        thread,
        resource,
        Value::Object(goal_from_body(body)),
        PRESERVE_GOAL_SQL,
        scope,
    )
    .await
}

fn goal_from_body(body: Option<&Value>) -> Map<String, Value> {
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
    if let Some(max_runs) = fields.get("maxRuns").and_then(normalized_max_runs) {
        goal.insert("maxRuns".to_owned(), json!(max_runs));
    }
    goal
}

async fn write_goal(
    pool: &PgPool,
    thread: &str,
    resource: &str,
    goal: Value,
    scope: Option<&ProjectScope>,
) -> Result<Option<Value>, sqlx::Error> {
    write_goal_with_sql(pool, thread, resource, goal, WRITE_GOAL_SQL, scope).await
}

async fn write_goal_with_sql(
    pool: &PgPool,
    thread: &str,
    resource: &str,
    goal: Value,
    sql: &str,
    scope: Option<&ProjectScope>,
) -> Result<Option<Value>, sqlx::Error> {
    if let Some(scope) = scope {
        let scoped_sql = scoped_write_sql(sql);
        return sqlx::query_scalar::<_, Value>(&scoped_sql)
            .bind(thread)
            .bind(resource)
            .bind(GOAL_STATE_TYPE)
            .bind(goal)
            .bind(scope.org_id())
            .bind(scope.project_id())
            .fetch_optional(pool)
            .await;
    }
    sqlx::query_scalar::<_, Value>(sql)
        .bind(thread)
        .bind(resource)
        .bind(GOAL_STATE_TYPE)
        .bind(goal)
        .fetch_optional(pool)
        .await
}

fn scoped_write_sql(sql: &str) -> String {
    let predicate = super::super::lifecycle::thread_scope_predicate("$5", "$6");
    sql.replacen(
        "SELECT id FROM scarlett_threads WHERE id = $1 AND \"resourceId\" = $2 FOR KEY SHARE",
        &format!(
            "SELECT t.id FROM scarlett_threads t WHERE t.id = $1 \
             AND t.\"resourceId\" = $2 AND {predicate} FOR KEY SHARE OF t"
        ),
        1,
    )
    .replacen(
        "INSERT INTO scarlett_thread_state AS goal (\"threadId\", type, value, \"createdAt\", \"updatedAt\")",
        "INSERT INTO scarlett_thread_state AS goal (\"threadId\", type, value, \"createdAt\", \"updatedAt\", org_id, project_id)",
        1,
    )
    .replacen(
        "SELECT $1, $3, $4, stamp.at, stamp.at FROM owner, stamp",
        "SELECT $1, $3, $4, stamp.at, stamp.at, $5, $6 FROM owner, stamp",
        1,
    )
    .replacen(
        "\"updatedAt\" = EXCLUDED.\"updatedAt\"\nRETURNING value",
        "\"updatedAt\" = EXCLUDED.\"updatedAt\", org_id = EXCLUDED.org_id, project_id = EXCLUDED.project_id\nRETURNING value",
        1,
    )
}

fn scoped_state_sql(sql: &str, org: &str, project: &str) -> String {
    let predicate = super::super::lifecycle::thread_scope_predicate(org, project);
    sql.replacen("WHERE s.", &format!("WHERE {predicate} AND s."), 1)
}

async fn read_goal_for_update(
    connection: &mut PgConnection,
    thread: &str,
    resource: &str,
    scope: Option<&ProjectScope>,
) -> Result<Option<Value>, sqlx::Error> {
    if let Some(scope) = scope {
        let scoped_sql = scoped_state_sql(READ_GOAL_FOR_UPDATE_SQL, "$4", "$5");
        return sqlx::query_scalar::<_, Value>(&scoped_sql)
            .bind(thread)
            .bind(resource)
            .bind(GOAL_STATE_TYPE)
            .bind(scope.org_id())
            .bind(scope.project_id())
            .fetch_optional(connection)
            .await;
    }
    sqlx::query_scalar::<_, Value>(READ_GOAL_FOR_UPDATE_SQL)
        .bind(thread)
        .bind(resource)
        .bind(GOAL_STATE_TYPE)
        .fetch_optional(connection)
        .await
}

async fn update_stored_goal(
    connection: &mut PgConnection,
    thread: &str,
    resource: &str,
    goal: Value,
    scope: Option<&ProjectScope>,
) -> Result<Option<Value>, sqlx::Error> {
    if let Some(scope) = scope {
        let scoped_sql = scoped_state_sql(UPDATE_GOAL_SQL, "$5", "$6");
        return sqlx::query_scalar::<_, Value>(&scoped_sql)
            .bind(thread)
            .bind(resource)
            .bind(goal)
            .bind(GOAL_STATE_TYPE)
            .bind(scope.org_id())
            .bind(scope.project_id())
            .fetch_optional(connection)
            .await;
    }
    sqlx::query_scalar::<_, Value>(UPDATE_GOAL_SQL)
        .bind(thread)
        .bind(resource)
        .bind(goal)
        .bind(GOAL_STATE_TYPE)
        .fetch_optional(connection)
        .await
}

pub(in crate::units) async fn update_goal(
    pool: &PgPool,
    thread: &str,
    resource: &str,
    body: Option<&Value>,
    scope: Option<&ProjectScope>,
) -> Result<Option<Value>, sqlx::Error> {
    let mut transaction = pool.begin().await?;
    let stored = read_goal_for_update(&mut transaction, thread, resource, scope).await?;
    let Some(mut goal) = stored.filter(valid_goal) else {
        transaction.commit().await?;
        return Ok(None);
    };
    let fields = body.unwrap_or(&Value::Null);
    if !apply_goal_update(&mut goal, fields) {
        transaction.commit().await?;
        return Ok(Some(goal));
    }
    goal["updatedAt"] = json!(chrono::Utc::now().timestamp_millis());
    let updated = update_stored_goal(&mut transaction, thread, resource, goal, scope).await?;
    transaction.commit().await?;
    Ok(updated)
}

fn apply_goal_update(goal: &mut Value, fields: &Value) -> bool {
    let was_paused = goal.get("status").and_then(Value::as_str) == Some("paused");
    let mut changed = false;
    if let Some(model) = fields.get("judgeModelId")
        && goal.get("judgeModelId") != Some(model)
    {
        goal["judgeModelId"] = model.clone();
        changed = true;
    }
    if let Some(max_runs) = fields.get("maxRuns").and_then(normalized_max_runs)
        && goal.get("maxRuns").and_then(Value::as_u64) != Some(max_runs)
    {
        goal["maxRuns"] = json!(max_runs);
        changed = true;
    }
    if let Some(status) = fields.get("status").and_then(Value::as_str) {
        if goal.get("status").and_then(Value::as_str) != Some(status) {
            goal["status"] = json!(status);
            changed = true;
        }
        if (status != "paused" || !was_paused)
            && let Some(fields) = goal.as_object_mut()
            && fields.remove("pausedReason").is_some()
        {
            changed = true;
        }
    }
    changed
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
    scope: Option<&ProjectScope>,
) -> Result<bool, sqlx::Error> {
    let result = if let Some(scope) = scope {
        let scoped_sql = scoped_state_sql(DELETE_GOAL_SQL, "$4", "$5");
        sqlx::query(&scoped_sql)
            .bind(thread)
            .bind(resource)
            .bind(GOAL_STATE_TYPE)
            .bind(scope.org_id())
            .bind(scope.project_id())
            .execute(pool)
            .await?
    } else {
        sqlx::query(DELETE_GOAL_SQL)
            .bind(thread)
            .bind(resource)
            .bind(GOAL_STATE_TYPE)
            .execute(pool)
            .await?
    };
    Ok(result.rows_affected() > 0)
}

fn goal_response(goal: Value, headers: &HeaderMap) -> Response {
    native_json(StatusCode::OK, json!({"goal":api_goal(goal)}), headers)
}

pub(super) fn api_goal(goal: Value) -> Value {
    let Value::Object(mut fields) = goal else {
        return Value::Null;
    };
    let mut response = Map::new();
    for field in [
        "id",
        "objective",
        "status",
        "runsUsed",
        "maxRuns",
        "judgeModelId",
        "startedAt",
        "updatedAt",
        "pausedReason",
    ] {
        if let Some(value) = fields.remove(field)
            && (!matches!(field, "maxRuns" | "pausedReason") || !value.is_null())
        {
            response.insert(field.to_owned(), value);
        }
    }
    Value::Object(response)
}

#[cfg(test)]
mod tests {
    use axum::http::{HeaderMap, Method};
    use serde_json::json;

    use crate::units::factory_scarlett_api_agent_controller::test_support::{
        ensure_schema, storage_at,
    };
    use super::{
        ProjectScope, apply_goal_update, delete_goal, set_goal, update_goal, validation_error,
    };

    #[test]
    fn goal_projection_omits_null_optional_fields_but_preserves_values() {
        assert_eq!(
            super::api_goal(json!({
                "objective":"ship",
                "status":"active",
                "runsUsed":0,
                "startedAt":1,
                "updatedAt":2,
                "maxRuns":null,
                "pausedReason":null
            })),
            json!({
                "objective":"ship",
                "status":"active",
                "runsUsed":0,
                "startedAt":1,
                "updatedAt":2
            })
        );
        assert_eq!(
            super::api_goal(json!({
                "objective":"ship",
                "status":"paused",
                "runsUsed":0,
                "startedAt":1,
                "updatedAt":2,
                "maxRuns":3,
                "pausedReason":"approval"
            }))["pausedReason"],
            "approval"
        );
        assert_eq!(
            super::api_goal(json!({
                "objective":"ship",
                "status":"active",
                "runsUsed":0,
                "startedAt":1,
                "updatedAt":2,
                "maxRuns":3,
                "pausedReason":"approval"
            }))["maxRuns"],
            3
        );
    }

    #[test]
    fn goal_body_rejects_fields_not_declared_for_that_method() {
        let headers = HeaderMap::new();
        let cases = [
            (Method::POST, json!({"objective":"ship","status":"paused"})),
            (Method::PUT, json!({"objective":"ship"})),
            (Method::POST, json!({"objective":"ship","bogus":1})),
        ];
        for (method, body) in cases {
            let response = validation_error(method, Some(&body), &headers);
            assert!(response.is_some());
        }
    }

    #[test]
    fn max_runs_must_be_positive_for_goal_set_and_update() {
        let headers = HeaderMap::new();
        for method in [Method::POST, Method::PUT] {
            for max_runs in [
                json!(0),
                json!(-1),
                json!(0.5),
                json!(2.5),
                json!(18_446_744_073_709_551_616.0),
            ] {
                let body = if method == Method::POST {
                    json!({"objective":"ship","maxRuns":max_runs})
                } else {
                    json!({"maxRuns":max_runs})
                };
                let response = validation_error(method.clone(), Some(&body), &headers);
                assert!(response.is_some());
            }
            let body = if method == Method::POST {
                json!({"objective":"ship","maxRuns":1})
            } else {
                json!({"maxRuns":1})
            };
            assert!(validation_error(method.clone(), Some(&body), &headers).is_none());
            let body = if method == Method::POST {
                json!({"objective":"ship","maxRuns":7.0})
            } else {
                json!({"maxRuns":7.0})
            };
            assert!(validation_error(method, Some(&body), &headers).is_none());
        }
    }

    #[test]
    fn integral_float_max_runs_normalize_before_storage_and_update() {
        let mut goal = json!({
            "objective":"ship",
            "status":"active",
            "runsUsed":0,
            "startedAt":10,
            "updatedAt":20
        });
        let fields = json!({"maxRuns":7.0});
        assert!(apply_goal_update(&mut goal, &fields));
        assert_eq!(goal["maxRuns"], json!(7));
        assert!(!apply_goal_update(&mut goal, &fields));

        assert_eq!(super::normalized_max_runs(&json!(7.0)), Some(7));
        assert_eq!(
            super::normalized_max_runs(&json!(9_007_199_254_740_991.0)),
            Some(9_007_199_254_740_991)
        );
        let rounded = serde_json::from_str("9007199254740993.0").expect("JSON number");
        assert_eq!(super::normalized_max_runs(&rounded), None);
        assert_eq!(super::normalized_max_runs(&json!(u64::MAX)), Some(u64::MAX));
    }

    #[test]
    fn identical_goal_fields_are_not_marked_changed() {
        let mut goal = json!({
            "objective":"ship",
            "status":"active",
            "runsUsed":0,
            "startedAt":10,
            "updatedAt":20,
            "judgeModelId":"model-a",
            "maxRuns":5
        });
        let before = goal.clone();
        assert!(!apply_goal_update(
            &mut goal,
            &json!({"judgeModelId":"model-a","maxRuns":5,"status":"active"})
        ));
        assert_eq!(goal, before);
    }

    #[test]
    fn goal_update_applies_fields_without_rewriting_timestamp_itself() {
        let mut goal = json!({
            "objective":"ship",
            "status":"active",
            "runsUsed":0,
            "startedAt":10,
            "updatedAt":20,
            "maxRuns":5
        });
        assert!(apply_goal_update(&mut goal, &json!({"maxRuns":8})));
        assert_eq!(goal["maxRuns"], json!(8));
        assert_eq!(goal["updatedAt"], json!(20));
    }

    #[tokio::test]
    #[ignore = "requires the disposable PostgreSQL oracle"]
    async fn goal_writes_do_not_touch_another_projects_thread() {
        crate::units::factory_scarlett_api_agent_controller::test_support::assert_disposable_database_url(
            "postgres://factory@127.0.0.1:54339/scarlett_test",
        );
        let storage = storage_at(&std::env::var("DATABASE_URL").expect("DATABASE_URL"));
        ensure_schema().await;
        let pool = &storage.pool;
        let project = uuid::Uuid::new_v4();
        let foreign_project = uuid::Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO factory_projects (id, org_id, created_by, name, model_scope, created_at, updated_at)
               VALUES ($1, 'local', 'local', 'Goal isolation', 'factory', now(), now()),
                      ($2, 'other', 'other', 'Foreign goal', 'factory', now(), now())"#,
        )
        .bind(project)
        .bind(foreign_project)
        .execute(pool)
        .await
        .expect("seed projects");
        for (id, org, owner) in [
            ("goal-isolation-owned", "local", project),
            ("goal-isolation-foreign", "other", foreign_project),
        ] {
            sqlx::query(
                r#"INSERT INTO scarlett_threads
                   (id,"resourceId",title,metadata,"createdAt","updatedAt",org_id,project_id)
                   VALUES ($1,'local','goal','{}',now(),now(),$2,$3)"#,
            )
            .bind(id)
            .bind(org)
            .bind(owner)
            .execute(pool)
            .await
            .expect("seed thread");
        }
        let scope = ProjectScope::new("local", project);
        let foreign = set_goal(
            pool,
            "goal-isolation-foreign",
            "local",
            Some(&json!({"objective":"intrude"})),
            Some(&scope),
        )
        .await
        .expect("scoped foreign goal write");
        assert!(
            foreign.is_none(),
            "foreign project goal must not be written"
        );
        let foreign_rows = sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM scarlett_thread_state WHERE \"threadId\"='goal-isolation-foreign'",
        )
        .fetch_one(pool)
        .await
        .expect("count foreign goal rows");
        assert_eq!(foreign_rows, 0);
        let owned = set_goal(
            pool,
            "goal-isolation-owned",
            "local",
            Some(&json!({"objective":"ship"})),
            Some(&scope),
        )
        .await
        .expect("scoped owned goal write");
        assert_eq!(owned.expect("owned goal")["objective"], json!("ship"));
        let updated = update_goal(
            pool,
            "goal-isolation-foreign",
            "local",
            Some(&json!({"objective":"intrude"})),
            Some(&scope),
        )
        .await
        .expect("scoped foreign goal update");
        assert!(updated.is_none(), "foreign project goal must not update");
        let deleted = super::delete_goal(pool, "goal-isolation-foreign", "local", Some(&scope))
            .await
            .expect("scoped foreign goal delete");
        assert!(!deleted, "foreign project goal must not delete");
        for id in ["goal-isolation-owned", "goal-isolation-foreign"] {
            sqlx::query("DELETE FROM scarlett_thread_state WHERE \"threadId\"=$1")
                .bind(id)
                .execute(pool)
                .await
                .expect("cleanup goal");
            sqlx::query("DELETE FROM scarlett_threads WHERE id=$1")
                .bind(id)
                .execute(pool)
                .await
                .expect("cleanup thread");
        }
        sqlx::query("DELETE FROM factory_projects WHERE id = ANY($1)")
            .bind(vec![project, foreign_project])
            .execute(pool)
            .await
            .expect("cleanup projects");
    }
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
