use std::collections::HashSet;

use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use chrono::Utc;
use scarlett_runtime::pg::scarlett_memory::{self, NewMessage};
use serde_json::{Map, Value, json};
use sqlx::PgPool;

use crate::units::{
    ProjectReads, factory_request_auth::RequestAuth,
    factory_scarlett_api_agent_generate::notification, factory_session_reads::reaches_resource,
    native_json,
};

const DEFAULT_LIMIT: u64 = 20;
const MAX_LIMIT: u64 = 1_000;
const STATUSES: &[&str] = &[
    "pending",
    "delivered",
    "seen",
    "dismissed",
    "archived",
    "discarded",
    "failed",
];
const PRIORITIES: &[&str] = &["low", "medium", "high", "urgent"];
macro_rules! projection { ($extra:literal) => {concat!(r#"(SELECT jsonb_object_agg(field, value) FROM jsonb_each(jsonb_build_object(
    'id', id,
    'threadId', "threadId",
    'source', source,
    'kind', kind,
    'priority', priority,
    'status', status,
    'summary', summary,
    'resourceId', "resourceId",
    'agentId', "agentId",
    'sourceId', "sourceId",
    'dedupeKey', "dedupeKey",
    'coalesceKey', "coalesceKey",
    'coalescedCount', "coalescedCount",
    'attributes', attributes,
    'createdAt', to_jsonb(COALESCE("createdAtZ", "createdAt" AT TIME ZONE 'UTC')),
    'updatedAt', to_jsonb(COALESCE("updatedAtZ", "updatedAt" AT TIME ZONE 'UTC')),
    'deliveredAt', CASE WHEN "deliveredAt" IS NULL THEN NULL ELSE COALESCE("deliveredAtZ", "deliveredAt" AT TIME ZONE 'UTC') END,
    'seenAt', CASE WHEN "seenAt" IS NULL THEN NULL ELSE COALESCE("seenAtZ", "seenAt" AT TIME ZONE 'UTC') END,
    'dismissedAt', CASE WHEN "dismissedAt" IS NULL THEN NULL ELSE COALESCE("dismissedAtZ", "dismissedAt" AT TIME ZONE 'UTC') END,
    'archivedAt', CASE WHEN "archivedAt" IS NULL THEN NULL ELSE COALESCE("archivedAtZ", "archivedAt" AT TIME ZONE 'UTC') END,
    'discardedAt', CASE WHEN "discardedAt" IS NULL THEN NULL ELSE COALESCE("discardedAtZ", "discardedAt" AT TIME ZONE 'UTC') END,
    'deliverAt', CASE WHEN "deliverAt" IS NULL THEN NULL ELSE COALESCE("deliverAtZ", "deliverAt" AT TIME ZONE 'UTC') END,
    'summaryAt', CASE WHEN "summaryAt" IS NULL THEN NULL ELSE COALESCE("summaryAtZ", "summaryAt" AT TIME ZONE 'UTC') END,
    'deliveryReason', "deliveryReason",
    'deliveryAttempts', "deliveryAttempts",
    'lastDeliveryAttemptAt', CASE WHEN "lastDeliveryAttemptAt" IS NULL THEN NULL ELSE COALESCE("lastDeliveryAttemptAtZ", "lastDeliveryAttemptAt" AT TIME ZONE 'UTC') END,
    'lastDeliveryError', "lastDeliveryError",
    'deliveredSignalId', "deliveredSignalId",
    'summarySignalId', "summarySignalId""#, $extra, r#"
)) AS record_parts(field,value) WHERE value <> 'null'::jsonb)"#)};}
const RECORD: &str = projection!(", 'payload', payload, 'metadata', metadata");
const LIST_RECORD: &str = projection!("");
struct Input<'a> {
    action: &'a str,
    thread: &'a str,
    id: Option<&'a str>,
    statuses: Option<Vec<&'a str>>,
    priority: Option<&'a str>,
    source: Option<&'a str>,
    query: Option<&'a str>,
    limit: i64,
    page_size: usize,
}

enum RunError {
    NotFound(String),
    Storage(sqlx::Error),
}

impl From<sqlx::Error> for RunError {
    fn from(error: sqlx::Error) -> Self {
        Self::Storage(error)
    }
}

pub(super) async fn execute(
    storage: &ProjectReads,
    auth: &RequestAuth,
    agent_id: Option<&str>,
    data: &Value,
    headers: &HeaderMap,
) -> Response {
    let Some(object) = data.as_object() else {
        return invalid(headers, "root", "Invalid input: expected object");
    };
    let Some(action) = object.get("action").and_then(Value::as_str) else {
        return invalid(headers, "action", "notification-inbox action is required");
    };
    if !matches!(
        action,
        "list" | "read" | "markSeen" | "dismiss" | "archive" | "search"
    ) {
        return invalid(headers, "action", "Invalid notification-inbox action");
    }
    let thread = match object.get("threadId") {
        None => return no_thread(headers),
        Some(Value::String(thread)) if !thread.is_empty() => thread.as_str(),
        Some(Value::String(_)) => return no_thread(headers),
        Some(_) => return invalid(headers, "threadId", "Expected string"),
    };
    let input = match parse_input(action, thread, object, headers) {
        Ok(input) => input,
        Err(response) => return response,
    };
    let resource = match owned_resource(&storage.pool, auth, thread, storage.integrations).await {
        Ok(Some(resource)) => resource,
        Ok(None) => {
            return native_json(
                StatusCode::NOT_FOUND,
                json!({"error":"Thread not found"}),
                headers,
            );
        }
        Err(()) => {
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Internal Server Error"}),
                headers,
            );
        }
    };
    match run(&storage.pool, &input, &resource, agent_id).await {
        Ok(result) => native_json(StatusCode::OK, result, headers),
        Err(RunError::NotFound(message)) => {
            native_json(StatusCode::NOT_FOUND, json!({"error":message}), headers)
        }
        Err(RunError::Storage(error)) => {
            tracing::error!(%error, "notification inbox operation failed");
            native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Internal Server Error"}),
                headers,
            )
        }
    }
}

fn no_thread(headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error":"notification-inbox requires a threadId"}),
        headers,
    )
}

fn parse_input<'a>(
    action: &'a str,
    thread: &'a str,
    object: &'a Map<String, Value>,
    headers: &HeaderMap,
) -> Result<Input<'a>, Response> {
    let id = optional_string(object, "id", headers)?;
    if id.is_some_and(|value| value.trim().is_empty()) {
        return Err(invalid(headers, "id", "Notification ID must not be blank"));
    }
    if matches!(action, "markSeen" | "dismiss" | "archive") && id.is_none() {
        return Err(invalid(
            headers,
            "id",
            &format!("notification-inbox {action} requires id"),
        ));
    }
    let status_values = match optional_string(object, "status", headers)? {
        None => None,
        Some(status) if STATUSES.contains(&status) => Some(vec![status]),
        Some(_) => return Err(invalid(headers, "status", "Invalid notification status")),
    };
    let priority = optional_string(object, "priority", headers)?;
    if priority.is_some_and(|value| !PRIORITIES.contains(&value)) {
        return Err(invalid(
            headers,
            "priority",
            "Invalid notification priority",
        ));
    }
    let source = optional_string(object, "source", headers)?.filter(|source| !source.is_empty());
    let query = optional_string(object, "query", headers)?;
    if action == "search" && query.is_none_or(|value| value.trim().is_empty()) {
        return Err(invalid(
            headers,
            "query",
            "notification-inbox search requires query",
        ));
    }
    let requested_limit = match object.get("limit") {
        None => DEFAULT_LIMIT,
        Some(Value::Number(value)) => value
            .as_u64()
            .filter(|limit| (1..=MAX_LIMIT).contains(limit))
            .ok_or_else(|| {
                invalid(
                    headers,
                    "limit",
                    "Notification limit must be between 1 and 1000",
                )
            })?,
        Some(_) => {
            return Err(invalid(
                headers,
                "limit",
                "Notification limit must be between 1 and 1000",
            ));
        }
    };
    let page_size = usize::try_from(requested_limit)
        .map_err(|_| invalid(headers, "limit", "Notification limit is too large"))?;
    let statuses = status_values.or_else(|| match action {
        "list" => Some(vec!["pending", "delivered", "failed"]),
        "read" => Some(vec!["pending", "delivered"]),
        _ => None,
    });
    let query = if action == "search" { query } else { None };
    Ok(Input {
        action,
        thread,
        id,
        statuses,
        priority,
        source,
        query,
        limit: requested_limit as i64,
        page_size,
    })
}

fn optional_string<'a>(
    object: &'a Map<String, Value>,
    field: &str,
    headers: &HeaderMap,
) -> Result<Option<&'a str>, Response> {
    match object.get(field) {
        None => Ok(None),
        Some(Value::String(value)) => Ok(Some(value)),
        Some(_) => Err(invalid(headers, field, "Expected string")),
    }
}

async fn owned_resource(
    pool: &PgPool,
    auth: &RequestAuth,
    thread: &str,
    integrations: &[&str],
) -> Result<Option<String>, ()> {
    if auth.user_id != crate::units::factory_request_auth::LOCAL_USER_ID || auth.org_id != "local" {
        return Ok(None);
    }
    let resource = sqlx::query_scalar::<_, Option<String>>(
        r#"SELECT "resourceId" FROM scarlett_threads WHERE id=$1"#,
    )
    .bind(thread)
    .fetch_optional(pool)
    .await
    .map_err(|_| ())?
    .flatten();
    let Some(resource) = resource.filter(|resource| !resource.is_empty()) else {
        return Ok(None);
    };
    let allowed = reaches_resource(pool, &resource, integrations)
        .await
        .map_err(|_| ())?;
    Ok(allowed.then_some(resource))
}

async fn run(
    pool: &PgPool,
    input: &Input<'_>,
    resource: &str,
    agent_id: Option<&str>,
) -> Result<Value, RunError> {
    match input.action {
        "list" | "search" => list(pool, input, resource).await.map_err(Into::into),
        "read" => read(pool, input, resource, agent_id).await,
        "markSeen" => update_one(pool, input, resource, "seen").await,
        "dismiss" => update_one(pool, input, resource, "dismissed").await,
        "archive" => update_one(pool, input, resource, "archived").await,
        _ => Err(RunError::Storage(sqlx::Error::Protocol(
            "invalid notification-inbox action".to_owned(),
        ))),
    }
}

async fn page<'a>(
    conn: &mut sqlx::PgConnection,
    input: &Input<'a>,
    resource: &str,
    read: bool,
) -> sqlx::Result<Vec<Value>> {
    let lock = if read { "FOR UPDATE" } else { "" };
    let projection = if read { RECORD } else { LIST_RECORD };
    let sql = format!(
        r#"SELECT {projection} FROM scarlett_notifications WHERE "threadId"=$1 AND "resourceId"=$2
        AND ($3::text[] IS NULL OR status=ANY($3)) AND ($4::text IS NULL OR priority=$4)
        AND ($5::text IS NULL OR source=$5) AND ($6::text IS NULL OR summary ILIKE '%' || $6 || '%' OR kind ILIKE '%' || $6 || '%')
        ORDER BY "updatedAt" DESC, id LIMIT $7 {lock}"#
    );
    sqlx::query_scalar(&sql)
        .bind(input.thread)
        .bind(resource)
        .bind(input.statuses.as_deref())
        .bind(input.priority)
        .bind(input.source)
        .bind(input.query)
        .bind(input.limit + i64::from(!read))
        .fetch_all(conn)
        .await
}

async fn list(pool: &PgPool, input: &Input<'_>, resource: &str) -> sqlx::Result<Value> {
    let mut conn = pool.acquire().await?;
    let mut records = page(&mut conn, input, resource, false).await?;
    let has_more = records.len() > input.page_size;
    records.truncate(input.page_size);
    let ids = records
        .iter()
        .filter(|record| unseen(record))
        .filter_map(|record| record["id"].as_str())
        .collect::<Vec<_>>();
    let seen = match mark_many_seen(&mut conn, input.thread, resource, &ids).await {
        Ok(ids) => ids,
        Err(error) => {
            tracing::warn!(%error,"Could not mark inbox page as seen");
            Vec::new()
        }
    };
    let seen_set = seen.iter().map(String::as_str).collect::<HashSet<_>>();
    for record in &mut records {
        if record["status"] != "failed"
            && record["id"]
                .as_str()
                .is_some_and(|id| seen_set.contains(id))
        {
            record["status"] = json!("seen");
        }
    }
    Ok(json!({"notifications":records,"hasMore":has_more,"markedSeen":seen.len()}))
}

fn unseen(record: &Value) -> bool {
    matches!(
        record.get("status").and_then(Value::as_str),
        Some("pending" | "delivered" | "failed")
    )
}

async fn mark_many_seen(
    pool: &mut sqlx::PgConnection,
    thread: &str,
    resource: &str,
    ids: &[&str],
) -> sqlx::Result<Vec<String>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_scalar::<_, String>(
        r#"WITH stamp AS (SELECT clock_timestamp() AS at) UPDATE scarlett_notifications n SET status='seen',
           "seenAt"=stamp.at AT TIME ZONE 'UTC', "seenAtZ"=stamp.at,
           "updatedAt"=stamp.at AT TIME ZONE 'UTC', "updatedAtZ"=stamp.at
           FROM stamp WHERE n."threadId"=$1 AND n."resourceId"=$2 AND n.id=ANY($3)
             AND n.status IN ('pending','delivered','failed') RETURNING n.id"#,
    )
    .bind(thread)
    .bind(resource)
    .bind(ids)
    .fetch_all(pool)
    .await
}

async fn read(
    pool: &PgPool,
    input: &Input<'_>,
    resource: &str,
    agent_id: Option<&str>,
) -> Result<Value, RunError> {
    let mut tx = pool.begin().await?;
    let records = if let Some(id) = input.id {
        let sql = format!(
            r#"SELECT {RECORD} FROM scarlett_notifications WHERE "threadId"=$1 AND id=$2 AND "resourceId"=$3 FOR UPDATE"#
        );
        let record = sqlx::query_scalar::<_, Value>(&sql)
            .bind(input.thread)
            .bind(id)
            .bind(resource)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(|| {
                RunError::NotFound(format!(
                    "Notification {id} was not found for thread {}",
                    input.thread
                ))
            })?;
        vec![record]
    } else {
        page(&mut tx, input, resource, true).await?
    };
    let mut delivered = 0;
    let mut marked_seen = 0;
    let mut unavailable = 0;
    let mut already_read = 0;
    for record in records {
        if !matches!(record["status"].as_str(), Some("pending" | "delivered")) {
            already_read += 1;
            continue;
        }
        let id = record["id"]
            .as_str()
            .ok_or_else(|| sqlx::Error::Protocol("missing notification id".into()))?;
        if record["deliveredSignalId"].is_string() {
            set_seen(&mut tx, input.thread, id, resource, None).await?;
            marked_seen += 1;
        } else if record["agentId"]
            .as_str()
            .or(agent_id)
            .is_some_and(|id| super::registry()["agentDetails"].get(id).is_some())
        {
            deliver(&mut tx, input.thread, resource, id, &record).await?;
            delivered += 1;
        } else {
            unavailable += 1;
        }
    }
    tx.commit().await?;
    let message = match delivered {
        0 => "No unread notifications needed delivery.".to_owned(),
        1 => "1 notification will now be delivered.".to_owned(),
        n => format!("{n} notifications will now be delivered."),
    };
    Ok(
        json!({"message":message,"delivered":delivered,"markedSeen":marked_seen,"unavailable":unavailable,"alreadyRead":already_read}),
    )
}

async fn deliver(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    thread: &str,
    resource: &str,
    notification_id: &str,
    record: &Value,
) -> sqlx::Result<()> {
    let signal_id = uuid::Uuid::new_v4().to_string();
    let content = notification::content(record, notification_id, &signal_id);
    let now = Utc::now().to_rfc3339();
    let content = content.to_string();
    scarlett_memory::append_turn_in(
        transaction,
        &[NewMessage {
            id: &signal_id,
            role: "signal",
            thread_id: thread,
            resource_id: resource,
            content: &content,
            created_at: Some(&now),
        }],
        None,
    )
    .await
    .map_err(|error| sqlx::Error::Protocol(error.to_string()))?;
    set_seen(
        transaction,
        thread,
        notification_id,
        resource,
        Some(&signal_id),
    )
    .await
}

async fn set_seen(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    thread: &str,
    notification_id: &str,
    resource: &str,
    signal_id: Option<&str>,
) -> sqlx::Result<()> {
    sqlx::query(
        r#"WITH stamp AS (SELECT clock_timestamp() AS at) UPDATE scarlett_notifications n SET status='seen',
           "seenAt"=stamp.at AT TIME ZONE 'UTC', "seenAtZ"=stamp.at,
           "deliveredSignalId"=COALESCE($4,"deliveredSignalId"),
           "updatedAt"=stamp.at AT TIME ZONE 'UTC', "updatedAtZ"=stamp.at
           FROM stamp WHERE n."threadId"=$1 AND n.id=$2 AND n."resourceId"=$3"#,
    )
    .bind(thread)
    .bind(notification_id)
    .bind(resource)
    .bind(signal_id)
    .execute(&mut **transaction)
    .await?;
    Ok(())
}

async fn update_one(
    pool: &PgPool,
    input: &Input<'_>,
    resource: &str,
    status: &str,
) -> Result<Value, RunError> {
    let id = input.id.ok_or_else(|| {
        RunError::Storage(sqlx::Error::Protocol(
            "notification ID is required for status update".to_owned(),
        ))
    })?;

    let sql = format!(
        "WITH stamp AS (SELECT clock_timestamp() AS at) UPDATE scarlett_notifications n SET status=$4, \"{status}At\"=stamp.at AT TIME ZONE 'UTC', \"{status}AtZ\"=stamp.at, \"updatedAt\"=stamp.at AT TIME ZONE 'UTC', \"updatedAtZ\"=stamp.at FROM stamp WHERE n.\"threadId\"=$1 AND n.id=$2 AND n.\"resourceId\"=$3 RETURNING {RECORD} AS record"
    );
    let record = sqlx::query_scalar::<_, Value>(&sql)
        .bind(input.thread)
        .bind(id)
        .bind(resource)
        .bind(status)
        .fetch_optional(pool)
        .await?;
    match record {
        Some(record) => Ok(json!({"notification":record})),
        None => Err(RunError::NotFound(format!(
            "Notification {id} was not found for thread {}",
            input.thread
        ))),
    }
}

fn invalid(headers: &HeaderMap, field: &str, message: &str) -> Response {
    native_json(
        StatusCode::BAD_REQUEST,
        json!({"error":"Invalid request body","issues":[{"field":field,"message":message}]}),
        headers,
    )
}
