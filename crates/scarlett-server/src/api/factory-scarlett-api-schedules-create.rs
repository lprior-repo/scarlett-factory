#![forbid(unsafe_code)]

use axum::{
    http::{HeaderMap, StatusCode},
    response::Response,
};
use chrono::Utc;
use serde_json::{Map, Value, json};
use sqlx::PgPool;
use sqlx::types::Json;
use uuid::Uuid;

use super::super::factory_scarlett_api_workflows::{is_processor_workflow, workflow_is_registered};
use super::{
    ScheduleRow, database_error, invalid_create_body as invalid, native_json, schedule_cron,
    schedule_cron_errors, schedule_response,
};
#[cfg(test)]
#[path = "factory-scarlett-api-schedules-create-tests.rs"]
mod tests;

const MAX_SCHEDULE_ID_LENGTH: usize = 128;
const WORKFLOW_PREFIX: &str = "schedule_";
const FIELDS: &[&str] = &[
    "id",
    "workflowId",
    "cron",
    "runAt",
    "endAt",
    "timezone",
    "inputData",
    "initialState",
    "requestContext",
    "resourceId",
    "metadata",
];

fn normalize_id(raw: &str, prefix: &str) -> Option<String> {
    let trimmed = raw.trim();
    let slug = trimmed.strip_prefix(prefix).unwrap_or(trimmed);
    let mut id = prefix.to_owned();
    for word in slug
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
    {
        if id.len() > prefix.len() {
            id.push('-');
        }
        id.extend(word.chars().map(|c| c.to_ascii_lowercase()));
    }
    (id.len() > prefix.len()).then_some(id)
}

pub(super) async fn create(
    pool: &PgPool,
    body: &Map<String, Value>,
    workflow_id: &str,
    headers: &HeaderMap,
) -> Response {
    if body.keys().any(|key| !FIELDS.contains(&key.as_str())) {
        return invalid(headers, "root", "Invalid input");
    }
    if !workflow_is_registered(workflow_id) {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error": format!("Workflow \"{workflow_id}\" not found")}),
            headers,
        );
    }
    if !is_processor_workflow(workflow_id) {
        return native_json(
            StatusCode::NOT_IMPLEMENTED,
            json!({"error":"Workflow has no native scheduled executor"}),
            headers,
        );
    }
    persist(
        pool,
        body,
        workflow_target(body, workflow_id),
        WORKFLOW_PREFIX,
        headers,
    )
    .await
}

pub(super) async fn persist(
    pool: &PgPool,
    body: &Map<String, Value>,
    target: Value,
    prefix: &str,
    headers: &HeaderMap,
) -> Response {
    let id = if let Some(id) = body.get("id") {
        let Some(id) = id.as_str() else {
            return invalid(headers, "id", "Invalid input: expected string");
        };
        if id.is_empty() {
            return invalid(
                headers,
                "id",
                "Too small: expected string to have >=1 characters",
            );
        }
        if id.len() > MAX_SCHEDULE_ID_LENGTH {
            return invalid(
                headers,
                "id",
                "Too big: expected string to have <=128 characters",
            );
        }
        let Some(id) = normalize_id(id, prefix) else {
            return invalid(
                headers,
                "id",
                "Provide an id with at least one ASCII alphanumeric character",
            );
        };
        id
    } else {
        format!("{prefix}{}", Uuid::new_v4())
    };
    let cron = match body.get("cron") {
        Some(Value::String(value)) if !value.is_empty() => Some(value.as_str()),
        Some(Value::String(_)) => {
            return invalid(
                headers,
                "cron",
                "Too small: expected string to have >=1 characters",
            );
        }
        Some(_) => return invalid(headers, "cron", "Invalid input: expected string"),
        None => None,
    };
    let run_at = match body.get("runAt") {
        Some(Value::Number(value)) => match value.as_i64() {
            Some(value) if chrono::DateTime::<Utc>::from_timestamp_millis(value).is_some() => {
                Some(value)
            }
            Some(_) | None => {
                return invalid(headers, "runAt", "Invalid input: expected valid date");
            }
        },
        Some(_) => return invalid(headers, "runAt", "Invalid input: expected number"),
        None => None,
    };
    if cron.is_some() == run_at.is_some() {
        return invalid(headers, "cron", "Provide exactly one of `cron` or `runAt`");
    }
    if body.contains_key("endAt") && cron.is_none() {
        return invalid(headers, "endAt", "`endAt` is only supported with `cron`");
    }
    let timezone = match body.get("timezone") {
        Some(Value::String(value)) if !value.is_empty() => Some(value.as_str()),
        Some(Value::String(_)) => {
            return invalid(
                headers,
                "timezone",
                "Too small: expected string to have >=1 characters",
            );
        }
        Some(_) => return invalid(headers, "timezone", "Invalid input: expected string"),
        None => None,
    };
    let end_at = match body.get("endAt") {
        Some(Value::Number(value)) => match value.as_i64() {
            Some(value) => Some(value),
            None => return invalid(headers, "endAt", "Invalid input: expected number"),
        },
        Some(_) => return invalid(headers, "endAt", "Invalid input: expected number"),
        None => None,
    };
    let now = Utc::now().timestamp_millis();
    if end_at.is_some_and(|end| {
        end <= now || chrono::DateTime::<Utc>::from_timestamp_millis(end).is_none()
    }) {
        return invalid(
            headers,
            "endAt",
            "`endAt` must be a valid timestamp in the future",
        );
    }
    let (status, next_fire_at) = if let Some(run_at) = run_at {
        if run_at <= now {
            return invalid(
                headers,
                "runAt",
                "Too small: expected number to be > current time",
            );
        }
        if let Some(zone) = timezone
            && zone.parse::<chrono_tz::Tz>().is_err()
        {
            return invalid(headers, "timezone", "Invalid time zone");
        }
        ("active", run_at)
    } else {
        let cron = match cron {
            Some(value) => value,
            None => return invalid(headers, "cron", "Invalid input: expected string"),
        };
        if let Some(message) = schedule_cron_errors::validation_error(cron, timezone) {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error": format!("schedules.create: {message}")}),
                headers,
            );
        }
        match schedule_cron::next_fire_at(cron, timezone, now) {
            Ok(Some(next)) => (
                if end_at.is_some_and(|end| next > end) {
                    "completed"
                } else {
                    "active"
                },
                next,
            ),
            Ok(None) => return invalid(headers, "cron", "Cron schedule has no next date"),
            Err(message) => {
                return native_json(
                    StatusCode::BAD_REQUEST,
                    json!({"error": format!("schedules.create: {message}")}),
                    headers,
                );
            }
        }
    };
    for (field, valid, expected) in [
        (
            "requestContext",
            body.get("requestContext").is_none_or(Value::is_object),
            "object",
        ),
        (
            "resourceId",
            body.get("resourceId").is_none_or(Value::is_string),
            "string",
        ),
    ] {
        if !valid {
            return invalid(
                headers,
                field,
                &format!("Invalid input: expected {expected}"),
            );
        }
    }
    let metadata = match body.get("metadata") {
        None => None,
        Some(Value::Object(value)) => Some(Json(Value::Object(value.clone()))),
        Some(_) => return invalid(headers, "metadata", "Invalid input: expected object"),
    };
    insert_schedule(
        pool,
        &id,
        target,
        cron.unwrap_or(""),
        timezone,
        status,
        next_fire_at,
        now,
        metadata,
        run_at,
        end_at,
        headers,
    )
    .await
}

fn workflow_target(body: &Map<String, Value>, workflow_id: &str) -> Value {
    let mut target = Map::new();
    target.insert("type".to_owned(), Value::String("workflow".to_owned()));
    target.insert(
        "workflowId".to_owned(),
        Value::String(workflow_id.to_owned()),
    );
    for field in ["inputData", "initialState", "requestContext", "resourceId"] {
        if let Some(value) = body.get(field) {
            target.insert(field.to_owned(), value.clone());
        }
    }
    Value::Object(target)
}

#[allow(clippy::too_many_arguments)]
async fn insert_schedule(
    pool: &PgPool,
    id: &str,
    target: Value,
    cron: &str,
    timezone: Option<&str>,
    status: &str,
    next_fire_at: i64,
    now: i64,
    metadata: Option<Json<Value>>,
    run_at: Option<i64>,
    end_at: Option<i64>,
    headers: &HeaderMap,
) -> Response {
    let mut transaction = match pool.begin().await {
        Ok(transaction) => transaction,
        Err(_) => return database_error(headers),
    };
    let result = sqlx::query_as::<_, ScheduleRow>(
        "INSERT INTO public.scarlett_schedules (id, target, cron, timezone, status, next_fire_at, created_at, updated_at, metadata, run_at, end_at, owner_type, owner_id) VALUES ($1,$2,$3,$4,$5,$6,$7,$7,$8,$9,$10,CASE WHEN $2::jsonb->>'type'='agent' THEN 'agent' END,$2::jsonb->>'agentId') ON CONFLICT (id) DO NOTHING RETURNING id, target, cron, timezone, status, next_fire_at, last_fire_at, last_run_id, created_at, updated_at, metadata, run_at, end_at",
    )
    .bind(id)
    .bind(Json(target))
    .bind(cron)
    .bind(timezone)
    .bind(status)
    .bind(next_fire_at)
    .bind(now)
    .bind(metadata)
    .bind(run_at)
    .bind(end_at)
    .fetch_optional(&mut *transaction)
    .await;
    match result {
        Ok(Some(row)) => match transaction.commit().await {
            Ok(()) => native_json(StatusCode::OK, schedule_response(row), headers),
            Err(_) => database_error(headers),
        },
        Ok(None) => native_json(
            StatusCode::CONFLICT,
            json!({"error": format!("Schedule \"{id}\" already exists")}),
            headers,
        ),
        Err(_) => database_error(headers),
    }
}

fn invalid_local(headers: &HeaderMap, field: &str, message: &str) -> Response {
    native_json(
        StatusCode::BAD_REQUEST,
        json!({"error":"Invalid request body","issues":[{"field":field,"message":message}]}),
        headers,
    )
}

