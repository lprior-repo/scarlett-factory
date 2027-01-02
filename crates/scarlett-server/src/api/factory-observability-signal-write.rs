use axum::http::StatusCode;
use chrono::{DateTime, SecondsFormat, Timelike, Utc};
use serde_json::{Map, Value, json};
use sqlx::{PgPool, Postgres, Transaction};

#[path = "factory-observability-signal-write/context.rs"]
mod context;
#[cfg(test)]
#[path = "factory-observability-signal-write/tests.rs"]
mod tests;

const STATEMENT_TIMEOUT: &str = "SET LOCAL statement_timeout = '4s'";

use super::factory_js_text::json_type as received;
use super::observability_scope::ObservabilityScope;
use super::observability_signal_delete::Kind;
const SCORE_FIELDS: &[&str] = &[
    "scoreId",
    "timestamp",
    "traceId",
    "spanId",
    "scorerId",
    "scorerName",
    "scorerVersion",
    "scoreSource",
    "source",
    "score",
    "reason",
    "userId",
    "organizationId",
    "resourceId",
    "runId",
    "sessionId",
    "threadId",
    "requestId",
    "environment",
    "serviceName",
    "scope",
    "entityVersionId",
    "parentEntityVersionId",
    "rootEntityVersionId",
    "experimentId",
    "executionSource",
    "tags",
    "entityType",
    "entityId",
    "entityName",
    "parentEntityType",
    "parentEntityId",
    "parentEntityName",
    "rootEntityType",
    "rootEntityId",
    "rootEntityName",
    "metadata",
    "scoreTraceId",
    "targetEntityType",
];
const FEEDBACK_FIELDS: &[&str] = &[
    "feedbackId",
    "timestamp",
    "traceId",
    "spanId",
    "feedbackSource",
    "source",
    "feedbackType",
    "value",
    "comment",
    "feedbackUserId",
    "userId",
    "organizationId",
    "resourceId",
    "runId",
    "sessionId",
    "threadId",
    "requestId",
    "environment",
    "serviceName",
    "scope",
    "entityVersionId",
    "parentEntityVersionId",
    "rootEntityVersionId",
    "experimentId",
    "executionSource",
    "tags",
    "entityType",
    "entityId",
    "entityName",
    "parentEntityType",
    "parentEntityId",
    "parentEntityName",
    "rootEntityType",
    "rootEntityId",
    "rootEntityName",
    "metadata",
    "sourceId",
    "reviewStatus",
];
const STRING_FIELDS: &[&str] = &[
    "userId",
    "organizationId",
    "resourceId",
    "runId",
    "sessionId",
    "threadId",
    "requestId",
    "environment",
    "serviceName",
    "entityVersionId",
    "parentEntityVersionId",
    "rootEntityVersionId",
    "experimentId",
    "executionSource",
    "entityType",
    "entityId",
    "entityName",
    "parentEntityType",
    "parentEntityId",
    "parentEntityName",
    "rootEntityType",
    "rootEntityId",
    "rootEntityName",
    "scoreId",
    "feedbackId",
    "timestamp",
    "traceId",
    "spanId",
    "scorerId",
    "scorerName",
    "scorerVersion",
    "scoreSource",
    "source",
    "reason",
    "scoreTraceId",
    "targetEntityType",
    "feedbackSource",
    "feedbackType",
    "comment",
    "feedbackUserId",
    "sourceId",
];
const CONTEXT_FIELDS: &[&str] = &[
    "userId",
    "organizationId",
    "resourceId",
    "runId",
    "sessionId",
    "threadId",
    "requestId",
    "environment",
    "serviceName",
    "scope",
    "entityVersionId",
    "parentEntityVersionId",
    "rootEntityVersionId",
    "experimentId",
    "executionSource",
    "tags",
    "entityType",
    "entityId",
    "entityName",
    "parentEntityType",
    "parentEntityId",
    "parentEntityName",
    "rootEntityType",
    "rootEntityId",
    "rootEntityName",
];

impl Kind {
    fn id_field(self) -> &'static str {
        match self {
            Self::Score => "scoreId",
            Self::Feedback => "feedbackId",
        }
    }

    fn fields(self) -> &'static [&'static str] {
        match self {
            Self::Score => SCORE_FIELDS,
            Self::Feedback => FEEDBACK_FIELDS,
        }
    }
}

struct Signal {
    kind: Kind,
    id: String,
    timestamp: DateTime<Utc>,
    trace_id: String,
    span_id: Option<String>,
    payload: Value,
}

pub(super) async fn handle(
    pool: &PgPool,
    body: Option<Value>,
    scope: &ObservabilityScope,
    kind: Kind,
    replacement: Option<&str>,
) -> Result<(StatusCode, Value), String> {
    let Some(body) = body else {
        return Ok(root_issue("undefined"));
    };
    let Some(body_object) = body.as_object() else {
        return Ok(root_issue(json_type(&body)));
    };
    let Some(record_value) = body_object.get(kind.name()) else {
        return Ok(field_issue(
            kind.name(),
            "Invalid input: expected object, received undefined",
        ));
    };
    let Some(record) = record_value.as_object() else {
        return Ok(field_issue(
            kind.name(),
            &invalid_type("object", record_value),
        ));
    };
    if replacement.is_some() && kind != Kind::Feedback {
        return Ok((StatusCode::NOT_FOUND, json!({"error":"Not found"})));
    }
    let context_mode = match body_object.get("contextMode") {
        None => "provided",
        Some(Value::String(value)) if value == "provided" || value == "resolve" => value,
        Some(_) => {
            return Ok(field_issue(
                "contextMode",
                "Invalid option: expected \"resolve\"|\"provided\"",
            ));
        }
    };
    let parsed = match validate_signal(scope, kind, record, replacement) {
        Ok(signal) => signal,
        Err(response) => return Ok(response),
    };
    let signal = if context_mode == "resolve" {
        match context::resolve(pool, scope, parsed).await? {
            Ok(signal) => signal,
            Err(response) => return Ok(response),
        }
    } else {
        parsed
    };
    persist(pool, scope, signal, replacement.is_some()).await
}

fn validate_signal(
    scope: &ObservabilityScope,
    kind: Kind,
    source: &Map<String, Value>,
    replacement: Option<&str>,
) -> Result<Signal, (StatusCode, Value)> {
    let id_field = kind.id_field();
    let supplied_id = match source.get(id_field) {
        None | Some(Value::Null) => None,
        Some(Value::String(value)) => Some(value.clone()),
        Some(value) => return Err(field_issue(id_field, &invalid_type("string", value))),
    };
    let id = if let Some(path_id) = replacement {
        let Some(body_id) = supplied_id.as_deref() else {
            return Err(field_issue(
                id_field,
                &format!(
                    "Invalid input: expected string, received {}",
                    received(source.get(id_field))
                ),
            ));
        };
        if body_id != path_id || path_id.trim().is_empty() {
            return Err((
                StatusCode::BAD_REQUEST,
                json!({"error":"URL and body feedbackId must match"}),
            ));
        }
        path_id.to_owned()
    } else {
        supplied_id.unwrap_or_else(|| uuid::Uuid::new_v4().to_string())
    };
    if let Some(span_id) = source.get("spanId")
        && !span_id.is_null()
        && !span_id.is_string()
    {
        return Err(field_issue("spanId", &invalid_type("string", span_id)));
    }
    let trace_id = match source.get("traceId") {
        Some(Value::String(value)) if !value.trim().is_empty() => value.clone(),
        Some(Value::String(_)) => {
            return Err(field_issue(
                "traceId",
                "traceId must not be empty or whitespace-only",
            ));
        }
        Some(value) => return Err(field_issue("traceId", &invalid_type("string", value))),
        None => {
            return Err(field_issue(
                "traceId",
                "Invalid input: expected string, received undefined",
            ));
        }
    };
    let timestamp = match source.get("timestamp") {
        Some(Value::String(value)) => parse_timestamp(value)
            .ok_or_else(|| field_issue("timestamp", "Invalid ISO datetime"))?,
        Some(value) => return Err(field_issue("timestamp", &invalid_type("string", value))),
        None if replacement.is_some() => {
            return Err(field_issue(
                "timestamp",
                "Invalid input: expected string, received undefined",
            ));
        }
        None => truncate_timestamp(Utc::now()),
    };
    let required_value = if kind == Kind::Score {
        "score"
    } else {
        "value"
    };
    match (kind, source.get("scorerId"), source.get("feedbackType")) {
        (Kind::Score, Some(Value::String(_)), _) => {}
        (Kind::Score, Some(value), _) => {
            return Err(field_issue("scorerId", &invalid_type("string", value)));
        }
        (Kind::Score, None, _) => {
            return Err(field_issue(
                "scorerId",
                "Invalid input: expected string, received undefined",
            ));
        }
        (Kind::Feedback, _, Some(Value::String(_))) => {}
        (Kind::Feedback, _, Some(value)) => {
            return Err(field_issue("feedbackType", &invalid_type("string", value)));
        }
        (Kind::Feedback, _, None) => {
            return Err(field_issue(
                "feedbackType",
                "Invalid input: expected string, received undefined",
            ));
        }
    }
    match (kind, source.get(required_value)) {
        (Kind::Score, Some(Value::Number(_))) => {}
        (Kind::Score, Some(value)) => {
            return Err(field_issue(required_value, &invalid_type("number", value)));
        }
        (Kind::Score, None) => {
            return Err(field_issue(
                required_value,
                "Invalid input: expected number, received undefined",
            ));
        }
        (Kind::Feedback, Some(Value::Number(_) | Value::String(_))) => {}
        (Kind::Feedback, Some(value)) => {
            return Err(field_issue(
                required_value,
                &invalid_type("number|string", value),
            ));
        }
        (Kind::Feedback, None) => {
            return Err(field_issue(
                required_value,
                "Invalid input: expected number|string, received undefined",
            ));
        }
    }
    if kind == Kind::Feedback
        && let Some(status) = source.get("reviewStatus")
        && !matches!(status.as_str(), Some("needs-review" | "reviewed"))
    {
        return Err(field_issue(
            "reviewStatus",
            "Invalid option: expected \"needs-review\"|\"reviewed\"",
        ));
    }
    for field in kind.fields() {
        if *field == id_field || *field == "timestamp" || *field == "traceId" {
            continue;
        }
        if let Some(value) = source.get(*field) {
            if STRING_FIELDS.contains(field) {
                if !value.is_null() && !value.is_string() {
                    return Err(field_issue(field, &invalid_type("string", value)));
                }
            } else if *field == "tags" {
                if !value.is_null()
                    && !value
                        .as_array()
                        .is_some_and(|items| items.iter().all(Value::is_string))
                {
                    return Err(field_issue(field, &invalid_type("array", value)));
                }
            } else if matches!(*field, "scope" | "metadata") {
                if !value.is_null() && !value.is_object() {
                    return Err(field_issue(field, &invalid_type("object", value)));
                }
            } else if *field == "score" && !value.is_number() {
                return Err(field_issue(field, &invalid_type("number", value)));
            } else if matches!(*field, "value") && !value.is_number() && !value.is_string() {
                return Err(field_issue(field, &invalid_type("number|string", value)));
            } else if matches!(
                *field,
                "feedbackSource"
                    | "source"
                    | "scorerName"
                    | "scorerVersion"
                    | "reason"
                    | "comment"
                    | "scoreTraceId"
                    | "targetEntityType"
                    | "sourceId"
                    | "feedbackUserId"
            ) && !value.is_null()
                && !value.is_string()
            {
                return Err(field_issue(field, &invalid_type("string", value)));
            }
        }
    }
    let mut payload = Map::new();
    for field in kind.fields() {
        if *field == id_field || *field == "timestamp" {
            continue;
        }
        if let Some(value) = source.get(*field) {
            payload.insert((*field).to_owned(), value.clone());
        }
    }
    payload.insert(id_field.to_owned(), Value::String(id.clone()));
    payload.insert("traceId".to_owned(), Value::String(trace_id.clone()));
    payload.insert(
        "timestamp".to_owned(),
        Value::String(format_timestamp(timestamp)),
    );
    payload.insert(
        "organizationId".to_owned(),
        Value::String(scope.organization_id().to_owned()),
    );
    payload.insert(
        "userId".to_owned(),
        Value::String(scope.user_id().to_owned()),
    );
    payload.insert("resourceId".to_owned(), Value::Null);
    if kind == Kind::Feedback {
        payload
            .entry("reviewStatus".to_owned())
            .or_insert_with(|| Value::String("needs-review".to_owned()));
        if !payload.contains_key("feedbackUserId") {
            payload.insert("feedbackUserId".to_owned(), Value::Null);
        }
    }
    let span_id = payload
        .get("spanId")
        .and_then(Value::as_str)
        .map(str::to_owned);
    Ok(Signal {
        kind,
        id,
        timestamp,
        trace_id,
        span_id,
        payload: Value::Object(payload),
    })
}

async fn persist(
    pool: &PgPool,
    scope: &ObservabilityScope,
    signal: Signal,
    replacement: bool,
) -> Result<(StatusCode, Value), String> {
    let mut tx = pool.begin().await.map_err(db_error)?;
    sqlx::query(STATEMENT_TIMEOUT)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
    if !lock_trace(&mut tx, scope, &signal.trace_id).await? {
        return Ok(not_found(match signal.kind {
            Kind::Score => "Score",
            Kind::Feedback => "Feedback",
        }));
    }
    if identity_is_foreign(&mut tx, scope, signal.kind, &signal.id).await? {
        return Ok(not_found(match signal.kind {
            Kind::Score => "Score",
            Kind::Feedback => "Feedback",
        }));
    }
    lock_identity(&mut tx, scope, signal.kind, &signal.id).await?;
    let mut existing = load_existing(&mut tx, scope, signal.kind, &signal.id).await?;
    if existing.is_none() && !write_payload(&mut tx, scope, &signal).await? {
        existing = load_existing(&mut tx, scope, signal.kind, &signal.id).await?;
        if existing.is_none() {
            return Ok(not_found(match (signal.kind, replacement) {
                (Kind::Score, _) => "Score",
                (Kind::Feedback, false) => "Feedback",
                (Kind::Feedback, true) => "Feedback",
            }));
        }
    }
    let response = match (signal.kind, replacement, existing) {
        (Kind::Score, _, Some(existing)) => {
            if !existing.owned || !same_resource(&existing.payload, &signal.payload) {
                tx.rollback().await.map_err(db_error)?;
                return Ok(not_found("Score"));
            }
            replace_payload(&mut tx, scope, &signal).await?;
            score_response(&signal)
        }
        (Kind::Score, _, None) => score_response(&signal),
        (Kind::Feedback, false, Some(existing)) => {
            if !existing.owned || !same_resource(&existing.payload, &signal.payload) {
                tx.rollback().await.map_err(db_error)?;
                return Ok(not_found("Feedback"));
            }
            if existing.payload.get("traceId").and_then(Value::as_str)
                != Some(signal.trace_id.as_str())
            {
                tx.rollback().await.map_err(db_error)?;
                return Ok((
                    StatusCode::CONFLICT,
                    json!({"error":"Feedback already exists for a different trace"}),
                ));
            }
            feedback_response(&signal, &existing.payload, existing.timestamp)
        }
        (Kind::Feedback, _, None) => feedback_response(&signal, &signal.payload, signal.timestamp),
        (Kind::Feedback, true, Some(existing)) => {
            if let Some(response) = replacement_identity_error(&existing, &signal) {
                tx.rollback().await.map_err(db_error)?;
                return Ok(response);
            }
            replace_payload(&mut tx, scope, &signal).await?;
            feedback_response(&signal, &signal.payload, signal.timestamp)
        }
    };
    tx.commit().await.map_err(db_error)?;
    Ok(response)
}

struct Existing {
    payload: Value,
    timestamp: DateTime<Utc>,
    owned: bool,
}

async fn lock_trace(
    tx: &mut Transaction<'_, Postgres>,
    scope: &ObservabilityScope,
    trace_id: &str,
) -> Result<bool, String> {
    let key = serde_json::to_string(&(
        scope.organization_id(),
        scope.project_id(),
        "trace",
        trace_id,
    ))
    .map_err(|error| error.to_string())?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(key)
        .execute(&mut **tx)
        .await
        .map_err(db_error)?;
    let foreign = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS (SELECT 1 FROM scarlett_observability_events WHERE payload->>'traceId'=$1 AND (COALESCE(payload->>'organizationId','local') <> $2 OR (project_id IS NOT NULL AND project_id <> $3)))
            OR EXISTS (SELECT 1 FROM scarlett_ai_spans WHERE \"traceId\"=$1 AND (COALESCE(\"organizationId\",'local') <> $2 OR (project_id IS NOT NULL AND project_id <> $3)))",
    )
    .bind(trace_id)
    .bind(scope.organization_id())
    .bind(scope.project_id())
    .fetch_one(&mut **tx)
    .await
    .map_err(db_error)?;
    Ok(!foreign)
}

async fn identity_is_foreign(
    tx: &mut Transaction<'_, Postgres>,
    scope: &ObservabilityScope,
    kind: Kind,
    id: &str,
) -> Result<bool, String> {
    sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS (SELECT 1 FROM scarlett_observability_events WHERE kind=$1 AND id=$2 AND (COALESCE(payload->>'organizationId','local') <> $3 OR (project_id IS NOT NULL AND project_id <> $4)))",
    )
    .bind(kind.name())
    .bind(id)
    .bind(scope.organization_id())
    .bind(scope.project_id())
    .fetch_one(&mut **tx)
    .await
    .map_err(db_error)
}

async fn lock_identity(
    tx: &mut Transaction<'_, Postgres>,
    scope: &ObservabilityScope,
    kind: Kind,
    id: &str,
) -> Result<(), String> {
    let key =
        serde_json::to_string(&(scope.organization_id(), scope.project_id(), kind.name(), id))
            .map_err(|error| error.to_string())?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(key)
        .execute(&mut **tx)
        .await
        .map_err(db_error)?;
    Ok(())
}

async fn load_existing(
    tx: &mut Transaction<'_, Postgres>,
    scope: &ObservabilityScope,
    kind: Kind,
    id: &str,
) -> Result<Option<Existing>, String> {
    sqlx::query_as::<_, (Value, DateTime<Utc>, bool)>(&format!(
        "SELECT payload, timestamp, COALESCE({}, false) FROM scarlett_observability_events WHERE kind=$1 AND id=$2 FOR UPDATE",
        scope.event_predicate("")
    ))
    .bind(kind.name())
    .bind(id)
    .fetch_optional(&mut **tx)
    .await
    .map(|row| row.map(|(payload, timestamp, owned)| Existing {
            payload,
            timestamp,
            owned,
        }))
    .map_err(db_error)
}

async fn write_payload(
    tx: &mut Transaction<'_, Postgres>,
    scope: &ObservabilityScope,
    signal: &Signal,
) -> Result<bool, String> {
    let result = sqlx::query(
        "INSERT INTO scarlett_observability_events (kind,id,payload,timestamp,project_id) VALUES ($1,$2,$3,$4,$5) ON CONFLICT DO NOTHING",
    )
    .bind(signal.kind.name())
    .bind(&signal.id)
    .bind(&signal.payload)
    .bind(signal.timestamp)
    .bind(scope.project_id())
    .execute(&mut **tx)
    .await
    .map_err(db_error)?;
    Ok(result.rows_affected() == 1)
}

async fn replace_payload(
    tx: &mut Transaction<'_, Postgres>,
    scope: &ObservabilityScope,
    signal: &Signal,
) -> Result<(), String> {
    let update = format!(
        "UPDATE scarlett_observability_events SET payload=$3, timestamp=$4 WHERE kind=$1 AND id=$2 AND {}",
        scope.event_predicate("")
    );
    sqlx::query(&update)
        .bind(signal.kind.name())
        .bind(&signal.id)
        .bind(&signal.payload)
        .bind(signal.timestamp)
        .execute(&mut **tx)
        .await
        .map_err(db_error)?;
    Ok(())
}

fn same_millisecond(left: DateTime<Utc>, right: DateTime<Utc>) -> bool {
    left.timestamp_millis() == right.timestamp_millis()
}

fn replacement_identity_error(
    existing: &Existing,
    requested: &Signal,
) -> Option<(StatusCode, Value)> {
    if !existing.owned || !same_resource(&existing.payload, &requested.payload) {
        return Some(not_found("Feedback"));
    }
    if existing.payload.get("traceId").and_then(Value::as_str) != Some(requested.trace_id.as_str())
        || !same_millisecond(existing.timestamp, requested.timestamp)
    {
        return Some((
            StatusCode::CONFLICT,
            json!({"error":"Feedback replacement must preserve the original traceId and timestamp"}),
        ));
    }
    None
}

fn same_resource(existing: &Value, requested: &Value) -> bool {
    existing.get("resourceId").and_then(Value::as_str)
        == requested.get("resourceId").and_then(Value::as_str)
}

fn score_response(signal: &Signal) -> (StatusCode, Value) {
    (
        StatusCode::OK,
        json!({"success":true,"data":{"scoreId":signal.id,"traceId":signal.trace_id,"spanId":signal.span_id,"timestamp":format_timestamp(signal.timestamp)}}),
    )
}

fn feedback_response(
    signal: &Signal,
    accepted: &Value,
    timestamp: DateTime<Utc>,
) -> (StatusCode, Value) {
    (
        StatusCode::OK,
        json!({"success":true,"data":{"feedbackId":signal.id,"traceId":signal.trace_id,"spanId":accepted.get("spanId").and_then(Value::as_str),"timestamp":format_timestamp(timestamp)}}),
    )
}

fn not_found(kind: &str) -> (StatusCode, Value) {
    (
        StatusCode::NOT_FOUND,
        json!({"error":format!("{kind} not found")}),
    )
}

fn truncate_timestamp(value: DateTime<Utc>) -> DateTime<Utc> {
    value
        .with_nanosecond((value.nanosecond() / 1_000_000) * 1_000_000)
        .unwrap_or(value)
}

fn parse_timestamp(value: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(value).ok().map(|value| {
        let utc = value.with_timezone(&Utc);
        utc.with_nanosecond((utc.nanosecond() / 1_000_000) * 1_000_000)
            .unwrap_or(utc)
    })
}

fn format_timestamp(value: DateTime<Utc>) -> String {
    value.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn root_issue(actual: &str) -> (StatusCode, Value) {
    (
        StatusCode::BAD_REQUEST,
        json!({"error":"Invalid request body","issues":[{"field":"root","message":format!("Invalid input: expected object, received {actual}")}]}),
    )
}

fn field_issue(field: &str, message: &str) -> (StatusCode, Value) {
    (
        StatusCode::BAD_REQUEST,
        json!({"error":"Invalid request body","issues":[{"field":field,"message":message}]}),
    )
}

fn invalid_type(expected: &str, value: &Value) -> String {
    let actual = if value.is_null() {
        "null"
    } else {
        json_type(value)
    };
    format!("Invalid input: expected {expected}, received {actual}")
}

use scarlett_core::domain::js_text::json_type_name as json_type;

fn db_error(error: sqlx::Error) -> String {
    format!("observability signal write failed: {error}")
}
