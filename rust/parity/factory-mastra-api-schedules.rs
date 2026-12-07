//! Native system information and background-task endpoints.

#![forbid(unsafe_code)]

use std::collections::HashMap;

use axum::body::to_bytes;
use axum::extract::{Extension, State};
use axum::http::{HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, NaiveDate};
use serde_json::{Map, Value, json};
use sqlx::PgPool;
use sqlx::types::Json;

use super::factory_pg_collection::{CollectionSchema, Column, ColumnType, ensure_collection};
#[path = "factory-mastra-api-schedule-cron.rs"]
mod schedule_cron;
#[path = "factory-mastra-api-schedules-run.rs"]
mod schedule_run;
use super::{
    Original, ProjectReads, add_cors, local_mutation_request, native_json, native_raw_json,
};

const API_SCHEMA: &str = include_str!("factory-mastra-api-schema.json");
const PACKAGES: &str = include_str!("factory-mastra-packages-response.json");

pub(super) async fn handle(
    State(original): State<Original>,
    Extension(projects): Extension<ProjectReads>,
    request: axum::extract::Request,
) -> Response {
    let path = request.uri().path().to_owned();
    let query = request.uri().query().unwrap_or_default().to_owned();
    let method = request.method().clone();
    let headers = request.headers().clone();
    if !local_mutation_request(&request) {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error": "unauthorized"}),
            &headers,
        );
    }
    match (method, path.as_str()) {
        (Method::GET, "/api/system/api-schema") => {
            native_raw_json(StatusCode::OK, API_SCHEMA, &headers)
        }
        (Method::GET, "/api/system/packages") => {
            native_raw_json(StatusCode::OK, PACKAGES, &headers)
        }
        (Method::GET, "/api/background-tasks") => list_tasks(&query, &headers),
        (Method::GET, task_path) if task_path.starts_with("/api/background-tasks/") => {
            get_task(&headers)
        }
        (Method::POST, task_path)
            if task_path.starts_with("/api/background-tasks/")
                && task_path.ends_with("/resume") =>
        {
            resume_task(request).await
        }
        (Method::GET, "/api/schedules") => list_schedules(&projects.pool, &query, &headers).await,
        (Method::POST, "/api/schedules") => create_schedule(request).await,
        (Method::GET, schedule_path) if schedule_path.starts_with("/api/schedules/") => {
            schedule_get_or_triggers(&projects.pool, schedule_path, &query, &headers).await
        }
        (Method::PATCH, schedule_path) if schedule_path.starts_with("/api/schedules/") => {
            update_schedule(&projects.pool, schedule_path, request).await
        }
        (Method::DELETE, schedule_path) if schedule_path.starts_with("/api/schedules/") => {
            delete_schedule(&projects.pool, schedule_path, &headers).await
        }
        (Method::POST, schedule_path) if schedule_path.starts_with("/api/schedules/") => {
            schedule_action(&projects.pool, State(original), schedule_path, request).await
        }
        (Method::PUT | Method::PATCH | Method::DELETE, "/api/schedules") => {
            plain_not_found(&headers)
        }
        (Method::PUT, p) if p.starts_with("/api/schedules/") => plain_not_found(&headers),
        _ => super::original::proxy(State(original), request).await,
    }
}

fn query_values(query: &str) -> HashMap<String, String> {
    form_urlencoded::parse(query.as_bytes())
        .map(|(key, value)| (key.into_owned(), value.into_owned()))
        .collect()
}

fn invalid_query(field: &str, message: &str) -> Value {
    json!({
        "error": "Invalid query parameters",
        "issues": [{"field": field, "message": message}]
    })
}

fn parse_date(value: Option<&String>, field: &'static str) -> Result<(), Value> {
    let Some(value) = value else {
        return Ok(());
    };
    if DateTime::parse_from_rfc3339(value).is_ok()
        || NaiveDate::parse_from_str(value, "%Y-%m-%d").is_ok()
    {
        Ok(())
    } else {
        Err(invalid_query(
            field,
            "Invalid input: expected date, received Date",
        ))
    }
}

fn parse_page(value: Option<&String>, field: &'static str) -> Result<(), Value> {
    let Some(value) = value else {
        return Ok(());
    };
    let number = if value.trim().is_empty() {
        Some(0.0)
    } else {
        value.trim().parse::<f64>().ok()
    };
    match number {
        None => Err(invalid_query(
            field,
            "Invalid input: expected number, received NaN",
        )),
        Some(number) if !number.is_finite() => Err(invalid_query(
            field,
            "Invalid input: expected number, received number",
        )),
        Some(number) if number < 0.0 => {
            Err(invalid_query(field, "Too small: expected number to be >=0"))
        }
        Some(number) if number.fract() != 0.0 => Err(invalid_query(
            field,
            "Invalid input: expected integer, received number",
        )),
        Some(_) => Ok(()),
    }
}

fn validate_task_query(query: &str) -> Result<(), Value> {
    let values = query_values(query);
    if let Some(status) = values.get("status")
        && ![
            "pending",
            "running",
            "suspended",
            "completed",
            "failed",
            "cancelled",
            "timed_out",
        ]
        .contains(&status.as_str())
    {
        return Err(invalid_query("status", "Invalid input"));
    }
    parse_date(values.get("fromDate"), "fromDate")?;
    parse_date(values.get("toDate"), "toDate")?;
    let valid_date_column = |field: &str| {
        values.get(field).is_none_or(|value| {
            ["createdAt", "startedAt", "suspendedAt", "completedAt"].contains(&value.as_str())
        })
    };
    if !valid_date_column("dateFilterBy") {
        return Err(invalid_query("dateFilterBy", "Invalid input"));
    }
    if !valid_date_column("orderBy") {
        return Err(invalid_query("orderBy", "Invalid input"));
    }
    if values
        .get("orderDirection")
        .is_some_and(|value| value != "asc" && value != "desc")
    {
        return Err(invalid_query("orderDirection", "Invalid input"));
    }
    parse_page(values.get("page"), "page")?;
    parse_page(values.get("perPage"), "perPage")
}

// Scarlett registers no task-capable agent/workflow; without a manager the installed handler
// returns an empty list and 404s for get/resume (background-tasks-B9YLamYP.js:147-175, 190-195).
fn list_tasks(query: &str, headers: &axum::http::HeaderMap) -> Response {
    match validate_task_query(query) {
        Ok(()) => native_json(StatusCode::OK, json!({"tasks": [], "total": 0}), headers),
        Err(error) => native_json(StatusCode::BAD_REQUEST, error, headers),
    }
}

fn get_task(headers: &axum::http::HeaderMap) -> Response {
    native_json(
        StatusCode::NOT_FOUND,
        json!({"error": "Background task not found"}),
        headers,
    )
}

async fn resume_task(request: axum::extract::Request) -> Response {
    let headers = request.headers().clone();
    let json_content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.starts_with("application/json"));
    let body = to_bytes(request.into_body(), 1024 * 1024).await.ok();
    let body = body
        .filter(|_| json_content_type)
        .and_then(|body| serde_json::from_slice::<Value>(&body).ok());
    let Some(body) = body.filter(Value::is_object) else {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({
                "error": "Invalid request body",
                "issues": [{"field": "root", "message": "Invalid input: expected object, received undefined"}]
            }),
            &headers,
        );
    };
    if body.get("resumeData").is_none() {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({
                "error": "Invalid request body",
                "issues": [{"field": "resumeData", "message": "Invalid input: expected nonoptional, received undefined"}]
            }),
            &headers,
        );
    }
    native_json(
        StatusCode::NOT_FOUND,
        json!({"error": "Background task not found"}),
        &headers,
    )
}

const SCHEDULE_COLUMNS: &[Column] = &[
    Column {
        primary_key: true,
        ..Column::new("id", ColumnType::Text)
    },
    Column::new("target", ColumnType::Json),
    Column::new("cron", ColumnType::Text),
    Column::new("timezone", ColumnType::Text).nullable(),
    Column::new("status", ColumnType::Text),
    Column::new("next_fire_at", ColumnType::Bigint),
    Column::new("last_fire_at", ColumnType::Bigint).nullable(),
    Column::new("last_run_id", ColumnType::Text).nullable(),
    Column::new("created_at", ColumnType::Bigint),
    Column::new("updated_at", ColumnType::Bigint),
    Column::new("metadata", ColumnType::Json).nullable(),
    Column::new("owner_type", ColumnType::Text).nullable(),
    Column::new("owner_id", ColumnType::Text).nullable(),
    Column::new("run_at", ColumnType::Bigint).nullable(),
    Column::new("end_at", ColumnType::Bigint).nullable(),
];

const TRIGGER_COLUMNS: &[Column] = &[
    Column {
        primary_key: true,
        ..Column::new("id", ColumnType::Text)
    },
    Column::new("schedule_id", ColumnType::Text),
    Column::new("run_id", ColumnType::Text).nullable(),
    Column::new("scheduled_fire_at", ColumnType::Bigint),
    Column::new("actual_fire_at", ColumnType::Bigint),
    Column::new("outcome", ColumnType::Text),
    Column::new("error", ColumnType::Text).nullable(),
    Column::new("trigger_kind", ColumnType::Text),
    Column::new("parent_trigger_id", ColumnType::Text).nullable(),
    Column::new("metadata", ColumnType::Json).nullable(),
];

const SCHEDULE_SCHEMA: CollectionSchema = CollectionSchema {
    name: "mastra_schedules",
    columns: SCHEDULE_COLUMNS,
    unique_indexes: &[],
    indexes: &[],
};

const TRIGGER_SCHEMA: CollectionSchema = CollectionSchema {
    name: "mastra_schedule_triggers",
    columns: TRIGGER_COLUMNS,
    unique_indexes: &[],
    indexes: &[],
};

#[derive(sqlx::FromRow)]
struct ScheduleRow {
    id: String,
    target: Json<Value>,
    cron: String,
    timezone: Option<String>,
    status: String,
    next_fire_at: i64,
    last_fire_at: Option<i64>,
    last_run_id: Option<String>,
    created_at: i64,
    updated_at: i64,
    metadata: Option<Json<Value>>,

    run_at: Option<i64>,
    end_at: Option<i64>,
}

#[derive(sqlx::FromRow)]
struct TriggerRow {
    id: String,
    schedule_id: String,
    run_id: Option<String>,
    scheduled_fire_at: i64,
    actual_fire_at: i64,
    outcome: String,
    error: Option<String>,
    trigger_kind: Option<String>,
    parent_trigger_id: Option<String>,
    metadata: Option<Json<Value>>,
}

async fn ensure_schedule_storage(pool: &PgPool) -> Result<(), sqlx::Error> {
    ensure_collection(pool, &SCHEDULE_SCHEMA).await?;
    ensure_collection(pool, &TRIGGER_SCHEMA).await?;
    sqlx::query(
        "CREATE INDEX IF NOT EXISTS \"idx_mastra_schedules_status_next_fire\" ON \"mastra_schedules\" (\"status\", \"next_fire_at\")",
    )
    .execute(pool)
    .await?;
    sqlx::query(
        "CREATE INDEX IF NOT EXISTS \"idx_mastra_schedule_triggers_schedule_fire\" ON \"mastra_schedule_triggers\" (\"schedule_id\", \"actual_fire_at\" DESC)",
    )
    .execute(pool)
    .await?;
    Ok(())
}

fn copy_target_field(target: &Value, output: &mut Map<String, Value>, name: &str) {
    if let Some(value) = target.get(name)
        && !value.is_null()
    {
        output.insert(name.to_owned(), value.clone());
    }
}

fn schedule_response(row: ScheduleRow) -> Value {
    let target = row.target.0;
    let target_type = target
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let mut output = Map::new();
    output.insert("id".to_owned(), Value::String(row.id));
    output.insert("cron".to_owned(), Value::String(row.cron));
    output.insert("status".to_owned(), Value::String(row.status));
    output.insert("nextFireAt".to_owned(), json!(row.next_fire_at));
    output.insert("createdAt".to_owned(), json!(row.created_at));
    output.insert("updatedAt".to_owned(), json!(row.updated_at));
    if let Some(value) = row.timezone {
        output.insert("timezone".to_owned(), Value::String(value));
    }
    if let Some(value) = row.last_fire_at {
        output.insert("lastFireAt".to_owned(), json!(value));
    }
    if let Some(value) = row.last_run_id {
        output.insert("lastRunId".to_owned(), Value::String(value));
    }
    if let Some(value) = row.run_at {
        output.insert("runAt".to_owned(), json!(value));
    }
    if let Some(value) = row.end_at {
        output.insert("endAt".to_owned(), json!(value));
    }
    if let Some(Json(value)) = row.metadata
        && !value.is_null()
    {
        output.insert("metadata".to_owned(), value);
    }
    let target_type = if target_type == "heartbeat" {
        "agent"
    } else {
        target_type
    };
    if target_type == "workflow" {
        copy_target_field(&target, &mut output, "workflowId");
        for field in ["inputData", "initialState", "requestContext", "resourceId"] {
            copy_target_field(&target, &mut output, field);
        }
    } else {
        copy_target_field(&target, &mut output, "agentId");
        copy_target_field(&target, &mut output, "prompt");
        for field in [
            "name",
            "threadId",
            "resourceId",
            "signalType",
            "tagName",
            "attributes",
            "ifActive",
            "ifIdle",
            "providerOptions",
        ] {
            copy_target_field(&target, &mut output, field);
        }
    }

    Value::Object(output)
}

async fn fetch_schedule(pool: &PgPool, id: &str) -> Result<Option<ScheduleRow>, sqlx::Error> {
    sqlx::query_as::<_, ScheduleRow>(
        "SELECT id, target, cron, timezone, status, next_fire_at, last_fire_at, last_run_id, created_at, updated_at, metadata, owner_type, owner_id, run_at, end_at FROM \"mastra_schedules\" WHERE id = $1",
    )
    .bind(id)
    .fetch_optional(pool)
    .await
}

fn database_error(headers: &axum::http::HeaderMap) -> Response {
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error": "Internal server error"}),
        headers,
    )
}

fn schedule_not_found(headers: &axum::http::HeaderMap) -> Response {
    native_json(
        StatusCode::NOT_FOUND,
        json!({"error": "Schedule not found"}),
        headers,
    )
}

fn plain_not_found(headers: &axum::http::HeaderMap) -> Response {
    let mut response = (StatusCode::NOT_FOUND, "404 Not Found").into_response();
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=UTF-8"),
    );
    add_cors(headers, response.headers_mut());
    response
}

async fn list_schedules(pool: &PgPool, query: &str, headers: &axum::http::HeaderMap) -> Response {
    if ensure_schedule_storage(pool).await.is_err() {
        return database_error(headers);
    }
    let rows = match sqlx::query_as::<_, ScheduleRow>(
        "SELECT id, target, cron, timezone, status, next_fire_at, last_fire_at, last_run_id, created_at, updated_at, metadata, run_at, end_at FROM \"mastra_schedules\" ORDER BY created_at ASC",
    )
    .fetch_all(pool)
    .await
    {
        Ok(rows) => rows,
        Err(_) => return database_error(headers),
    };
    let filters = query_values(query);
    if let Some(status) = filters.get("status")
        && !matches!(status.as_str(), "active" | "paused" | "completed")
    {
        return native_json(
            StatusCode::BAD_REQUEST,
            invalid_schedule_query(
                "status",
                "Invalid option: expected one of \"active\"|\"paused\"|\"completed\"",
            ),
            headers,
        );
    }
    let schedules = rows
        .into_iter()
        .filter(|row| {
            (filters.contains_key("status") || row.status != "completed")
                && filters.iter().all(|(name, value)| match name.as_str() {
                    "status" => row.status == *value,
                    "agentId" => row.target.0.get("agentId").and_then(Value::as_str) == Some(value),
                    "workflowId" => {
                        row.target.0.get("workflowId").and_then(Value::as_str) == Some(value)
                    }
                    "threadId" | "resourceId" | "name" => {
                        row.target.0.get(name).and_then(Value::as_str) == Some(value)
                    }
                    _ => true,
                })
        })
        .map(schedule_response)
        .collect::<Vec<_>>();
    native_json(StatusCode::OK, json!({"schedules": schedules}), headers)
}

fn invalid_schedule_query(field: &str, message: &str) -> Value {
    json!({"error": "Invalid query parameters", "issues": [{"field": field, "message": message}]})
}

struct TriggerFilters {
    from_actual_fire_at: Option<i64>,
    to_actual_fire_at: Option<i64>,
    limit: Option<i64>,
}

fn parse_trigger_query(query: &str) -> Result<TriggerFilters, Value> {
    let values = query_values(query);
    let mut parsed = [None; 3];
    for (index, field, positive) in [
        (0, "limit", true),
        (1, "fromActualFireAt", false),
        (2, "toActualFireAt", false),
    ] {
        let Some(value) = values.get(field) else {
            continue;
        };
        let number = value
            .parse::<i64>()
            .ok()
            .filter(|number| if positive { *number > 0 } else { *number >= 0 });
        let Some(number) = number else {
            let message = if value.parse::<i64>().is_ok() {
                if positive {
                    "Too small: expected number to be >0"
                } else {
                    "Too small: expected number to be >=0"
                }
            } else {
                "Invalid input: expected number, received NaN"
            };
            return Err(invalid_schedule_query(field, message));
        };
        parsed[index] = Some(number);
    }
    Ok(TriggerFilters {
        from_actual_fire_at: parsed[1],
        to_actual_fire_at: parsed[2],
        limit: parsed[0],
    })
}

async fn schedule_get_or_triggers(
    pool: &PgPool,
    path: &str,
    query: &str,
    headers: &axum::http::HeaderMap,
) -> Response {
    let Some(tail) = path.strip_prefix("/api/schedules/") else {
        return schedule_not_found(headers);
    };
    if let Some(id) = tail.strip_suffix("/triggers")
        && !id.is_empty()
        && !id.contains('/')
    {
        let filters = match parse_trigger_query(query) {
            Ok(values) => values,
            Err(error) => return native_json(StatusCode::BAD_REQUEST, error, headers),
        };
        if ensure_schedule_storage(pool).await.is_err() {
            return database_error(headers);
        }
        let rows = match sqlx::query_as::<_, TriggerRow>(
            "SELECT id, schedule_id, run_id, scheduled_fire_at, actual_fire_at, outcome, error, trigger_kind, parent_trigger_id, metadata FROM \"mastra_schedule_triggers\" WHERE schedule_id = $1 AND ($2::bigint IS NULL OR actual_fire_at >= $2) AND ($3::bigint IS NULL OR actual_fire_at < $3) ORDER BY actual_fire_at DESC",
        )
        .bind(id)
        .bind(filters.from_actual_fire_at)
        .bind(filters.to_actual_fire_at)
        .fetch_all(pool)
        .await
        {
            Ok(rows) => rows,
            Err(_) => return database_error(headers),
        };
        let mut triggers = rows.into_iter().map(trigger_response).collect::<Vec<_>>();
        if let Some(limit) = filters.limit {
            triggers.truncate(limit as usize);
        }
        return native_json(StatusCode::OK, json!({"triggers": triggers}), headers);
    }
    if tail.is_empty() || tail.contains('/') {
        return schedule_not_found(headers);
    }
    if ensure_schedule_storage(pool).await.is_err() {
        return database_error(headers);
    }
    match fetch_schedule(pool, tail).await {
        Ok(Some(row)) => native_json(StatusCode::OK, schedule_response(row), headers),
        Ok(None) => schedule_not_found(headers),
        Err(_) => database_error(headers),
    }
}

fn trigger_response(row: TriggerRow) -> Value {
    let mut output = Map::new();
    output.insert("id".to_owned(), Value::String(row.id));
    output.insert("scheduleId".to_owned(), Value::String(row.schedule_id));
    output.insert("runId".to_owned(), json!(row.run_id));
    output.insert("scheduledFireAt".to_owned(), json!(row.scheduled_fire_at));
    output.insert("actualFireAt".to_owned(), json!(row.actual_fire_at));
    output.insert("outcome".to_owned(), Value::String(row.outcome));
    if let Some(value) = row.error {
        output.insert("error".to_owned(), Value::String(value));
    }
    output.insert(
        "triggerKind".to_owned(),
        Value::String(
            row.trigger_kind
                .unwrap_or_else(|| "schedule-fire".to_owned()),
        ),
    );
    if let Some(value) = row.parent_trigger_id {
        output.insert("parentTriggerId".to_owned(), Value::String(value));
    }
    if let Some(Json(value)) = row.metadata
        && !value.is_null()
    {
        output.insert("metadata".to_owned(), value);
    }
    Value::Object(output)
}

fn invalid_create_body(headers: &axum::http::HeaderMap, field: &str, message: &str) -> Response {
    native_json(
        StatusCode::BAD_REQUEST,
        json!({"error": "Invalid request body", "issues": [{"field": field, "message": message}]}),
        headers,
    )
}

async fn request_json_body(
    request: axum::extract::Request,
) -> Result<(Value, axum::http::HeaderMap), Response> {
    let headers = request.headers().clone();
    let is_json = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.starts_with("application/json"));
    let body = to_bytes(request.into_body(), 1024 * 1024).await.ok();
    let body = body
        .filter(|_| is_json)
        .and_then(|body| serde_json::from_slice::<Value>(&body).ok());
    match body {
        Some(value) => Ok((value, headers)),
        None => Err(invalid_create_body(&headers, "root", "Invalid input")),
    }
}

async fn create_schedule(request: axum::extract::Request) -> Response {
    let (body, headers) = match request_json_body(request).await {
        Ok(value) => value,
        Err(response) => return response,
    };
    let Some(body) = body.as_object() else {
        return invalid_create_body(&headers, "root", "Invalid input");
    };
    let workflow_id = body.get("workflowId").and_then(Value::as_str);
    let agent_id = body.get("agentId").and_then(Value::as_str);
    if workflow_id.is_some() == agent_id.is_some() {
        return invalid_create_body(&headers, "root", "Invalid input");
    }
    if workflow_id.is_some_and(str::is_empty) || agent_id.is_some_and(str::is_empty) {
        return invalid_create_body(
            &headers,
            "root",
            "Too small: expected string to have >=1 characters",
        );
    }
    let cron = body
        .get("cron")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty());
    let run_at = body.get("runAt");
    if cron.is_some() == run_at.is_some() {
        return invalid_create_body(&headers, "cron", "Provide exactly one of `cron` or `runAt`");
    }
    if body.contains_key("endAt") && cron.is_none() {
        return invalid_create_body(&headers, "endAt", "`endAt` is only supported with `cron`");
    }
    if let Some(workflow_id) = workflow_id {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error": format!("Workflow \"{workflow_id}\" not found")}),
            &headers,
        );
    }
    if let Some(agent_id) = agent_id {
        if body.get("prompt").and_then(Value::as_str).is_none() {
            return invalid_create_body(
                &headers,
                "prompt",
                "Invalid input: expected string, received undefined",
            );
        }
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error": format!("Agent \"{agent_id}\" not found")}),
            &headers,
        );
    }
    invalid_create_body(&headers, "root", "Invalid input")
}

// The schedule route forwards requestContext into workflow targets; Scarlett's LocalFactoryAuth
// fixes the local user shape used here (schedules-CP8eVRES.js:508-529, local-auth.js:3-7).

fn local_factory_request_context() -> Value {
    let user = json!({
        "id": "local",
        "name": "Local user",
        "organizationId": "local",
        "organizationMembershipIds": ["local"],
    });
    json!({
        "factoryInteractive": true,
        "mastra__authMode": "server",
        "mastra__messageAuthor": {"id": "local", "name": "Local user"},
        "mastra__normalizedUser": {"id": "local", "name": "Local user"},
        "mastra__user": user,
        "user": user,
    })
}

fn schedule_id_from_path<'a>(path: &'a str, suffix: &str) -> Option<&'a str> {
    let tail = path.strip_prefix("/api/schedules/")?;
    let id = tail.strip_suffix(suffix)?;
    (!id.is_empty() && !id.contains('/')).then_some(id)
}

async fn update_schedule(pool: &PgPool, path: &str, request: axum::extract::Request) -> Response {
    let (body, headers) = match request_json_body(request).await {
        Ok(value) => value,
        Err(response) => return response,
    };
    let Some(body) = body.as_object() else {
        return invalid_create_body(&headers, "root", "Invalid input: expected object");
    };
    let Some(id) = schedule_id_from_path(path, "") else {
        return schedule_not_found(&headers);
    };
    if let Some(status) = body.get("status")
        && !matches!(status.as_str(), Some("active" | "paused"))
    {
        return invalid_create_body(
            &headers,
            "status",
            "Invalid option: expected one of \"active\"|\"paused\"",
        );
    }
    if ensure_schedule_storage(pool).await.is_err() {
        return database_error(&headers);
    }
    let mut row = match fetch_schedule(pool, id).await {
        Ok(Some(row)) => row,
        Ok(None) => return schedule_not_found(&headers),
        Err(_) => return database_error(&headers),
    };
    let mut target = row.target.0;
    let workflow_target = target.get("type").and_then(Value::as_str) == Some("workflow");
    let target_fields: &[&str] = if workflow_target {
        &["inputData", "initialState", "requestContext", "resourceId"]
    } else {
        &[
            "prompt",
            "name",
            "signalType",
            "tagName",
            "attributes",
            "ifActive",
            "ifIdle",
            "providerOptions",
        ]
    };
    if workflow_target
        && !body.contains_key("requestContext")
        && let Some(target) = target.as_object_mut()
    {
        target.insert("requestContext".to_owned(), local_factory_request_context());
    }
    if let Some(target) = target.as_object_mut() {
        for field in target_fields {
            if let Some(value) = body.get(*field) {
                target.insert((*field).to_owned(), value.clone());
            }
        }
    }
    let cron = body
        .get("cron")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| row.cron.clone());
    let timezone = body
        .get("timezone")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .or_else(|| row.timezone.clone());
    let status = body
        .get("status")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| row.status.clone());
    let run_at = body.get("runAt").and_then(Value::as_i64).or(row.run_at);
    let end_at = match body.get("endAt") {
        Some(Value::Null) => None,
        Some(value) => value.as_i64().or(row.end_at),
        None => row.end_at,
    };
    let next_fire_at = body
        .get("runAt")
        .and_then(Value::as_i64)
        .or_else(|| {
            (status == "active" && row.status != "active")
                .then_some(row.run_at)
                .flatten()
        })
        .unwrap_or(row.next_fire_at);
    let metadata = body
        .get("metadata")
        .and_then(Value::as_object)
        .map(|value| Json(Value::Object(value.clone())))
        .or_else(|| row.metadata.take());
    let updated_at = chrono::Utc::now().timestamp_millis();
    let result = sqlx::query(
        "UPDATE \"mastra_schedules\" SET target = $1, cron = $2, timezone = $3, status = $4, next_fire_at = $5, updated_at = $6, metadata = $7, run_at = $8, end_at = $9 WHERE id = $10",
    )
    .bind(Json(target))
    .bind(cron)
    .bind(timezone)
    .bind(status)
    .bind(next_fire_at)
    .bind(updated_at)
    .bind(metadata)
    .bind(run_at)
    .bind(end_at)
    .bind(id)
    .execute(pool)
    .await;
    if result.is_err() {
        return database_error(&headers);
    }
    match fetch_schedule(pool, id).await {
        Ok(Some(row)) => native_json(StatusCode::OK, schedule_response(row), &headers),
        Ok(None) => schedule_not_found(&headers),
        Err(_) => database_error(&headers),
    }
}

async fn delete_schedule(pool: &PgPool, path: &str, headers: &axum::http::HeaderMap) -> Response {
    let Some(id) = schedule_id_from_path(path, "") else {
        return schedule_not_found(headers);
    };
    if ensure_schedule_storage(pool).await.is_err() {
        return database_error(headers);
    }
    match fetch_schedule(pool, id).await {
        Ok(Some(_)) => {}
        Ok(None) => return schedule_not_found(headers),
        Err(_) => return database_error(headers),
    }
    let mut transaction = match pool.begin().await {
        Ok(transaction) => transaction,
        Err(_) => return database_error(headers),
    };
    if sqlx::query("DELETE FROM \"mastra_schedule_triggers\" WHERE schedule_id = $1")
        .bind(id)
        .execute(&mut *transaction)
        .await
        .is_err()
        || sqlx::query("DELETE FROM \"mastra_schedules\" WHERE id = $1")
            .bind(id)
            .execute(&mut *transaction)
            .await
            .is_err()
        || transaction.commit().await.is_err()
    {
        return database_error(headers);
    }
    native_json(
        StatusCode::OK,
        json!({"message": "Schedule deleted"}),
        headers,
    )
}

async fn schedule_action(
    pool: &PgPool,
    original: State<Original>,
    path: &str,
    request: axum::extract::Request,
) -> Response {
    let Some(tail) = path.strip_prefix("/api/schedules/") else {
        return schedule_not_found(request.headers());
    };
    let mut segments = tail.split('/');
    let Some(id) = segments.next().filter(|value| !value.is_empty()) else {
        return schedule_not_found(request.headers());
    };
    let Some(action) = segments.next() else {
        return schedule_not_found(request.headers());
    };
    let headers = request.headers().clone();
    if segments.next().is_some() || !matches!(action, "pause" | "resume" | "run") {
        return schedule_not_found(&headers);
    }
    if ensure_schedule_storage(pool).await.is_err() {
        return database_error(&headers);
    }
    let row = match fetch_schedule(pool, id).await {
        Ok(Some(row)) => row,
        Ok(None) => return schedule_not_found(&headers),
        Err(_) => return database_error(&headers),
    };
    if action == "run" {
        return schedule_run::handle(pool, row, original, request, headers).await;
    }
    if action == "resume" {
        if row.status == "active" {
            return native_json(StatusCode::OK, schedule_response(row), &headers);
        }
        if row.status == "completed" {
            return native_json(
                StatusCode::CONFLICT,
                json!({"error": format!("schedules.resume: schedule \"{id}\" is completed and can no longer be resumed.")}),
                &headers,
            );
        }
        if let Some(run_at) = row.run_at {
            if sqlx::query(
                "UPDATE \"mastra_schedules\" SET status = 'active', next_fire_at = $1, updated_at = $2 WHERE id = $3",
            )
            .bind(run_at)
            .bind(chrono::Utc::now().timestamp_millis())
            .bind(id)
            .execute(pool)
            .await
            .is_err()
            {
                return database_error(&headers);
            }
            return match fetch_schedule(pool, id).await {
                Ok(Some(row)) => native_json(StatusCode::OK, schedule_response(row), &headers),
                Ok(None) => schedule_not_found(&headers),
                Err(_) => database_error(&headers),
            };
        }
        let now = chrono::Utc::now().timestamp_millis();
        let (status, next_fire_at) =
            match schedule_cron::next_fire_at(&row.cron, row.timezone.as_deref(), now) {
                Ok(Some(next)) if row.end_at.is_none_or(|end_at| next <= end_at) => {
                    ("active", next)
                }
                Ok(_) => ("completed", row.next_fire_at),
                Err(()) => match schedule_cron::invalid_field_count_message(&row.cron) {
                    Some(message) => {
                        return native_json(
                            StatusCode::INTERNAL_SERVER_ERROR,
                            json!({"error": message}),
                            &headers,
                        );
                    }
                    None => return super::original::proxy(original, request).await,
                },
            };
        if sqlx::query(
            "UPDATE \"mastra_schedules\" SET status = $1, next_fire_at = $2, updated_at = $3 WHERE id = $4",
        )
        .bind(status)
        .bind(next_fire_at)
        .bind(now)
        .bind(id)
        .execute(pool)
        .await
        .is_err()
        {
            return database_error(&headers);
        }
        return match fetch_schedule(pool, id).await {
            Ok(Some(row)) => native_json(StatusCode::OK, schedule_response(row), &headers),
            Ok(None) => schedule_not_found(&headers),
            Err(_) => database_error(&headers),
        };
    }
    if row.status == "completed" {
        return native_json(
            StatusCode::CONFLICT,
            json!({"error": format!("schedules.pause: schedule \"{id}\" is completed and can no longer be paused.")}),
            &headers,
        );
    }
    if row.status == "paused" {
        return native_json(StatusCode::OK, schedule_response(row), &headers);
    }
    if sqlx::query(
        "UPDATE \"mastra_schedules\" SET status = 'paused', updated_at = $1 WHERE id = $2",
    )
    .bind(chrono::Utc::now().timestamp_millis())
    .bind(id)
    .execute(pool)
    .await
    .is_err()
    {
        return database_error(&headers);
    }
    match fetch_schedule(pool, id).await {
        Ok(Some(row)) => native_json(StatusCode::OK, schedule_response(row), &headers),
        Ok(None) => schedule_not_found(&headers),
        Err(_) => database_error(&headers),
    }
}
