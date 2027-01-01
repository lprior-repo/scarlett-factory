use std::borrow::Cow;

use axum::{Extension, extract::Request, http::StatusCode, response::Response};
use scarlett_runtime::pg::scarlett_memory::{self, MemoryError, NewMessage, NewThread, Order};
use serde_json::{Value, json};
use sqlx::PgPool;

type QueryPair = (Cow<'static, str>, Cow<'static, str>);

use super::factory_scarlett_api_stored_agents::{received, received_or_undefined};
use super::{ProjectReads, native_json, plain_loopback_request, query_pairs};

const INVALID_AGENT_QUERY: &str = "Invalid query parameters";
const SESSION_NOT_FOUND: &str = "Session not found";
const THREAD_NOT_FOUND: &str = "Thread not found";
#[path = "factory-memory-clone-om.rs"]
mod clone_om;
#[path = "factory-memory-threads.rs"]
mod mutations;
#[path = "factory-memory-branch.rs"]
mod branch;
#[path = "factory-memory-observations.rs"]
mod observations;
#[path = "factory-memory-working.rs"]
mod working;
use mutations::{clone_thread, create_thread, delete_thread, transfer_thread, update_thread};
use branch::{branch_history, branch_thread, list_branches, parent_thread};
use working::{update_working_memory, working_memory};
pub(super) async fn handle(
    Extension(storage): Extension<ProjectReads>,
    request: Request,
) -> Response {
    if !plain_loopback_request(&request) {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error":"unauthorized"}),
            request.headers(),
        );
    }
    let Some(query) = query_pairs(&request).map(|pairs| {
        pairs
            .into_iter()
            .map(|(key, value)| (Cow::Owned(key.into_owned()), Cow::Owned(value.into_owned())))
            .collect::<Vec<QueryPair>>()
    }) else {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid query parameters"}),
            request.headers(),
        );
    };
    let raw_path = request.uri().path().to_owned();
    let path = if raw_path.starts_with("/api/memory/network/") { raw_path.replacen("/api/memory/network", "/api/memory", 1) } else { raw_path };
    let method = request.method().clone();
    if method == axum::http::Method::GET {
        return handle_get(&storage.pool, &path, &query, request.headers()).await;
    }
    if method != axum::http::Method::POST
        && method != axum::http::Method::PATCH
        && method != axum::http::Method::DELETE
    {
        return native_json(
            StatusCode::METHOD_NOT_ALLOWED,
            json!({"error":"Method not allowed"}),
            request.headers(),
        );
    }
    let (parts, body) = request.into_parts();
    let bytes = match axum::body::to_bytes(body, 1_048_576).await {
        Ok(bytes) => bytes,
        Err(_) => {
            return native_json(
                StatusCode::PAYLOAD_TOO_LARGE,
                json!({"error":"Request body too large"}),
                &parts.headers,
            );
        }
    };
    let body: Value = if bytes.is_empty() {
        json!({})
    } else {
        match serde_json::from_slice(&bytes) {
            Ok(body) => body,
            Err(_) => {
                return native_json(
                    StatusCode::BAD_REQUEST,
                    json!({"error":"Invalid JSON body"}),
                    &parts.headers,
                );
            }
        }
    };
    handle_mutation(&storage.pool, &path, &method, &query, body, &parts.headers).await
}

async fn handle_get(
    pool: &PgPool,
    path: &str,
    query: &[QueryPair],
    headers: &axum::http::HeaderMap,
) -> Response {
    let agent_id = value(query, "agentId");
    if path == "/api/memory/status" {
        return status(agent_id, headers);
    }
    if path == "/api/memory/threads" {
        return threads(pool, agent_id, query, headers).await;
    }
    if path == "/api/memory/working-memory" {
        let thread_id = value(query, "threadId");
        return working_memory(pool, thread_id, agent_id, query, headers).await;
    }
    if path == "/api/memory/config" {
        return memory_config(pool, agent_id, headers).await;
    }
    if path == "/api/memory/observational-memory" {
        return observations::get(pool, query, headers).await;
    }
    if path == "/api/memory/search" {
        return observations::search(pool, query, headers).await;
    }
    if path.starts_with("/api/memory/threads/") {
        if let Some(thread_id) = path.strip_prefix("/api/memory/threads/").and_then(|p| p.strip_suffix("/parent")) {
            return parent_thread(pool, thread_id, headers).await;
        }
        if let Some(thread_id) = path.strip_prefix("/api/memory/threads/").and_then(|p| p.strip_suffix("/branch-history")) {
            return branch_history(pool, thread_id, headers).await;
        }
        if let Some(thread_id) = path.strip_prefix("/api/memory/threads/").and_then(|p| p.strip_suffix("/branches")) {
            let page = parse_number(value(query, "page"), 0).unwrap_or(0);
            let per_page = parse_number(value(query, "perPage"), 100).unwrap_or(100);
            return list_branches(pool, thread_id, page, per_page, headers).await;
        }
        return thread_read(pool, path, agent_id, query, headers).await;
    }
    native_json(StatusCode::NOT_FOUND, json!({"error":"Not found"}), headers)
}

async fn memory_config(
    pool: &PgPool,
    agent_id: Option<&str>,
    headers: &axum::http::HeaderMap,
) -> Response {
    let Some(agent_id) = agent_id else {
        return invalid_agent_id(headers);
    };
    if let Some(response) = agent_gate(pool, agent_id, headers).await {
        return response;
    }
    native_json(StatusCode::OK, json!({"config":null}), headers)
}

fn invalid_query_field(headers: &axum::http::HeaderMap, field: &str) -> Response {
    native_json(
        StatusCode::BAD_REQUEST,
        json!({"error":INVALID_AGENT_QUERY,"issues":[{"field":field,"message":"Invalid input"}]}),
        headers,
    )
}

fn status(agent_id: Option<&str>, headers: &axum::http::HeaderMap) -> Response {
    match agent_id {
        Some(_) => native_json(StatusCode::OK, json!({"result":true}), headers),
        None => invalid_agent_id(headers),
    }
}

async fn threads(
    pool: &PgPool,
    agent_id: Option<&str>,
    query: &[QueryPair],
    headers: &axum::http::HeaderMap,
) -> Response {
    let page = match parse_number(value(query, "page"), 0) {
        Ok(number) => number,
        Err(message) => return invalid_pagination(query, headers, message),
    };
    let per_page = match parse_number(value(query, "perPage"), 100) {
        Ok(number) => number.clamp(1, 500),
        Err(message) => return invalid_pagination(query, headers, message),
    };
    if let Some(agent_id) = agent_id
        && let Some(response) = agent_gate(pool, agent_id, headers).await
    {
        return response;
    }
    let resource_id = value(query, "resourceId");
    let metadata_filter = match value(query, "metadata") {
        Some(metadata) => match serde_json::from_str::<Value>(metadata) {
            Ok(Value::Object(metadata)) => Some(Value::Object(metadata)),
            _ => return invalid_query_field(headers, "metadata"),
        },
        None => None,
    };
    let field = value(query, "orderBy[field]").map_or("updatedAt", |field| field);
    let field = match field {
        "createdAt" => "createdAt",
        "updatedAt" => "updatedAt",
        _ => return invalid_order_by(headers, "field"),
    };
    let direction = value(query, "orderBy[direction]").map_or("DESC", |direction| direction);
    let direction = match direction {
        "ASC" => "ASC",
        "DESC" => "DESC",
        _ => return invalid_order_by(headers, "direction"),
    };
    match read_threads(
        pool,
        resource_id,
        metadata_filter.as_ref(),
        page,
        per_page,
        field,
        direction,
    )
    .await
    {
        Ok(body) => native_json(StatusCode::OK, body, headers),
        Err(()) => storage_failure(headers),
    }
}

async fn read_threads(
    pool: &PgPool,
    resource_id: Option<&str>,
    metadata_filter: Option<&Value>,
    page: i64,
    per_page: i64,
    field: &str,
    direction: &str,
) -> Result<Value, ()> {
    let total = match sqlx::query_scalar::<_, i64>(
        r#"SELECT COUNT(*) FROM scarlett_threads
           WHERE ($1::text IS NULL OR "resourceId" = $1)
             AND ($2::jsonb IS NULL OR COALESCE(metadata, '{}'::jsonb) @> $2)"#,
    )
    .bind(resource_id)
    .bind(metadata_filter)
    .fetch_one(pool)
    .await
    {
        Ok(total) => total,
        Err(_) if !threads_table_exists(pool).await? => {
            return Ok(json!({
                "threads":[],
                "total":0,
                "page":page,
                "perPage":per_page,
                "hasMore":false
            }));
        }
        Err(_) => return Err(()),
    };
    let offset = page.saturating_mul(per_page);
    let query = format!(
        r#"SELECT jsonb_build_object('id', id, 'resourceId', "resourceId", 'title', title, 'metadata', metadata,
           'createdAt', to_char(COALESCE("createdAtZ", "createdAt") AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"'),
           'updatedAt', to_char(COALESCE("updatedAtZ", "updatedAt") AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"'))
           FROM scarlett_threads WHERE ($3::text IS NULL OR "resourceId" = $3)
           AND ($4::jsonb IS NULL OR COALESCE(metadata, '{{}}'::jsonb) @> $4)
           ORDER BY COALESCE("{field}Z", "{field}") {direction}, id {direction} LIMIT $1 OFFSET $2"#
    );
    let mut threads = sqlx::query_scalar::<_, Value>(&query)
        .bind(per_page)
        .bind(offset)
        .bind(resource_id)
        .bind(metadata_filter)
        .fetch_all(pool)
        .await
        .map_err(|_| ())?;
    for thread in &mut threads {
        omit_invalid_metadata(thread);
    }
    Ok(json!({
        "threads":threads,
        "total":total,
        "page":page,
        "perPage":per_page,
        "hasMore":offset.saturating_add(threads.len() as i64) < total
    }))
}

async fn thread_read(
    pool: &PgPool,
    path: &str,
    agent_id: Option<&str>,
    query: &[QueryPair],
    headers: &axum::http::HeaderMap,
) -> Response {
    let Some(thread_path) = path.strip_prefix("/api/memory/threads/") else {
        return thread_not_found(headers);
    };
    if thread_path.is_empty() {
        return thread_not_found(headers);
    }
    if let Some(thread_id) = thread_path.strip_suffix("/working-memory") {
        return working_memory(pool, Some(thread_id), agent_id, query, headers).await;
    }
    if let Some(thread_id) = thread_path.strip_suffix("/messages") {
        return read_messages(pool, thread_id, query, headers).await;
    }
    if let Some(agent_id) = agent_id
        && let Some(response) = agent_gate(pool, agent_id, headers).await
    {
        return response;
    }
    read_thread(pool, thread_path, value(query, "resourceId"), headers).await
}

async fn read_thread(
    pool: &PgPool,
    thread_id: &str,
    resource_id: Option<&str>,
    headers: &axum::http::HeaderMap,
) -> Response {
    match read_thread_by_id(pool, thread_id).await {
        Ok(Some(thread))
            if resource_id.is_some_and(|resource| thread["resourceId"] != resource) =>
        {
            resource_forbidden(headers)
        }
        Ok(Some(mut thread)) => {
            omit_invalid_metadata(&mut thread);
            native_json(StatusCode::OK, thread, headers)
        }
        Ok(None) => thread_not_found(headers),
        Err(_) => match threads_table_exists(pool).await {
            Ok(false) => thread_not_found(headers),
            Ok(true) | Err(()) => storage_failure(headers),
        },
    }
}

fn omit_invalid_metadata(thread: &mut Value) {
    if !thread.get("metadata").is_some_and(Value::is_object)
        && let Some(object) = thread.as_object_mut()
    {
        object.remove("metadata");
    }
}

async fn read_thread_by_id(pool: &PgPool, thread_id: &str) -> Result<Option<Value>, ()> {
    sqlx::query_scalar::<_, Value>(
        r#"SELECT jsonb_build_object('id',id,'resourceId',"resourceId",'title',title,'metadata',metadata,'createdAt',to_char(COALESCE("createdAtZ", "createdAt") AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"'),'updatedAt',to_char(COALESCE("updatedAtZ", "updatedAt") AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"'))
           FROM scarlett_threads WHERE id=$1"#,
    )
    .bind(thread_id)
    .fetch_optional(pool)
    .await
    .map_err(|_| ())
}

async fn threads_table_exists(pool: &PgPool) -> Result<bool, ()> {
    sqlx::query_scalar::<_, bool>("SELECT to_regclass('scarlett_threads') IS NOT NULL")
        .fetch_one(pool)
        .await
        .map_err(|_| ())
}
async fn read_messages(
    pool: &PgPool,
    thread_id: &str,
    query: &[QueryPair],
    headers: &axum::http::HeaderMap,
) -> Response {
    if thread_id.is_empty() {
        return thread_not_found(headers);
    }
    if let Some(agent_id) = value(query, "agentId")
        && let Some(response) = agent_gate(pool, agent_id, headers).await
    {
        return response;
    }
    let resource_id = value(query, "resourceId");
    let page = match parse_number(value(query, "page"), 0) {
        Ok(number) => number,
        Err(message) => return invalid_pagination(query, headers, message),
    };
    let per_page = match parse_number(value(query, "perPage"), 40) {
        Ok(number) => number,
        Err(message) => return invalid_pagination(query, headers, message),
    };
    let submitted_order = match value(query, "orderBy") {
        Some(raw) => match serde_json::from_str::<serde_json::Map<String, Value>>(raw) {
            Ok(order)
                if order
                    .keys()
                    .all(|key| matches!(key.as_str(), "field" | "direction"))
                    && order.values().all(Value::is_string) =>
            {
                Some(order)
            }
            _ => return invalid_order_by(headers, "field"),
        },
        None => None,
    };
    let order_value = |key| {
        submitted_order
            .as_ref()
            .and_then(|order| order.get(key))
            .and_then(Value::as_str)
    };
    let field = value(query, "orderBy[field]")
        .or_else(|| order_value("field"))
        .unwrap_or("createdAt");
    if field != "createdAt" {
        return invalid_order_by(headers, "field");
    }
    let order = match value(query, "orderBy[direction]")
        .or_else(|| order_value("direction"))
        .unwrap_or("ASC")
    {
        "ASC" => Order::Asc,
        "DESC" => Order::Desc,
        _ => return invalid_order_by(headers, "direction"),
    };
    match load_messages(pool, thread_id, resource_id, page, per_page, order).await {
        Ok(Some(body)) => native_json(StatusCode::OK, body, headers),
        Ok(None) => thread_not_found(headers),
        Err(MessageLoadError::ResourceMismatch) => resource_forbidden(headers),
        Err(MessageLoadError::Storage) => storage_failure(headers),
    }
}

#[derive(Clone, Copy)]
enum MessageLoadError {
    ResourceMismatch,
    Storage,
}

async fn load_messages(
    pool: &PgPool,
    thread_id: &str,
    resource_id: Option<&str>,
    page: i64,
    per_page: i64,
    order: Order,
) -> Result<Option<Value>, MessageLoadError> {
    let owner = match sqlx::query_scalar::<_, String>(
        r#"SELECT "resourceId" FROM scarlett_threads WHERE id=$1"#,
    )
    .bind(thread_id)
    .fetch_optional(pool)
    .await
    {
        Ok(owner) => owner,
        Err(_) => {
            return match threads_table_exists(pool).await {
                Ok(false) => Ok(None),
                Ok(true) | Err(()) => Err(MessageLoadError::Storage),
            };
        }
    };
    let Some(owner) = owner else {
        return Ok(None);
    };
    if resource_id.is_some_and(|resource_id| resource_id != owner) {
        return Err(MessageLoadError::ResourceMismatch);
    }
    let total = scarlett_memory::count_messages(pool, thread_id, &owner)
        .await
        .map_err(|_| MessageLoadError::Storage)?;
    let offset = page.saturating_mul(per_page);
    let messages = scarlett_memory::list_messages(pool, thread_id, &owner, offset, per_page, order)
        .await
        .map_err(|_| MessageLoadError::Storage)?;
    Ok(Some(json!({
        "messages":messages,
        "uiMessages":null,
        "total":total,
        "page":page,
        "perPage":per_page,
        "hasMore":offset.saturating_add(messages.len() as i64) < total
    })))
}

fn resource_forbidden(headers: &axum::http::HeaderMap) -> Response {
    native_json(
        StatusCode::FORBIDDEN,
        json!({"error":"Access denied: thread belongs to a different resource"}),
        headers,
    )
}

fn thread_not_found(headers: &axum::http::HeaderMap) -> Response {
    native_json(
        StatusCode::NOT_FOUND,
        json!({"error":THREAD_NOT_FOUND}),
        headers,
    )
}

fn invalid_order_by(headers: &axum::http::HeaderMap, field: &str) -> Response {
    native_json(
        StatusCode::BAD_REQUEST,
        json!({"error":INVALID_AGENT_QUERY,"issues":[{"field":format!("orderBy.{field}"),"message":"Invalid input"}]}),
        headers,
    )
}

fn storage_failure(headers: &axum::http::HeaderMap) -> Response {
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error":"Internal Server Error"}),
        headers,
    )
}

fn session_not_found(headers: &axum::http::HeaderMap) -> Response {
    native_json(
        StatusCode::NOT_FOUND,
        json!({"error":SESSION_NOT_FOUND}),
        headers,
    )
}

fn invalid_agent_id(headers: &axum::http::HeaderMap) -> Response {
    native_json(
        StatusCode::BAD_REQUEST,
        json!({"error":INVALID_AGENT_QUERY,"issues":[{"field":"agentId","message":"Invalid input: expected string, received undefined"}]}),
        headers,
    )
}

fn value<'a>(query: &'a [QueryPair], name: &str) -> Option<&'a str> {
    query
        .iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.as_ref())
}

fn parse_number(value: Option<&str>, default: i64) -> Result<i64, &'static str> {
    let Some(value) = value else {
        return Ok(default);
    };
    let Ok(number) = value.parse::<f64>() else {
        return Err("Invalid input: expected number, received NaN");
    };
    if !number.is_finite() {
        return Err("Invalid input: expected number, received NaN");
    }
    if number.fract() != 0.0 {
        return Err("Invalid input: expected int, received float");
    }
    if number < 0.0 {
        return Err("Too small: expected number to be >=0");
    }
    Ok(number as i64)
}

fn invalid_pagination(
    query: &[QueryPair],
    headers: &axum::http::HeaderMap,
    message: &'static str,
) -> Response {
    let issues = ["page", "perPage"]
        .into_iter()
        .filter(|name| value(query, name).is_some_and(|raw| parse_number(Some(raw), 0).is_err()))
        .map(|field| json!({"field":field,"message":message}))
        .collect::<Vec<_>>();
    native_json(
        StatusCode::BAD_REQUEST,
        json!({"error":INVALID_AGENT_QUERY,"issues":issues}),
        headers,
    )
}
async fn handle_mutation(
    pool: &PgPool,
    path: &str,
    method: &axum::http::Method,
    query: &[QueryPair],
    body: Value,
    headers: &axum::http::HeaderMap,
) -> Response {
    if path == "/api/memory/observational-memory/buffer-status" {
        return observations::buffer(pool, &body, headers).await;
    }
    if path.ends_with("/transfer") && value(query, "agentId").is_none() {
        return session_not_found(headers);
    }
    let Some(agent_id) = value(query, "agentId") else {
        return invalid_agent_id(headers);
    };
    if path == "/api/memory/threads" && *method == axum::http::Method::POST {
        return create_thread(pool, agent_id, &body, headers).await;
    }
    if path == "/api/memory/save-messages" && *method == axum::http::Method::POST {
        return save_messages(pool, agent_id, &body, headers).await;
    }
    if path == "/api/memory/messages/delete" && *method == axum::http::Method::POST {
        return delete_messages(pool, &body, headers).await;
    }
    if path.starts_with("/api/memory/threads/") {
        let suffix = path.trim_start_matches("/api/memory/threads/");
        if let Some(thread_id) = suffix.strip_suffix("/working-memory") {
            return update_working_memory(pool, thread_id, agent_id, query, &body, headers).await;
        }
        if let Some(thread_id) = suffix.strip_suffix("/branch") {
            if let Some(response) = agent_gate(pool, agent_id, headers).await {
                return response;
            }
            return branch_thread(pool, thread_id, &body, headers).await;
        }
        if let Some(thread_id) = suffix.strip_suffix("/clone") {
            if let Some(response) = agent_gate(pool, agent_id, headers).await {
                return response;
            }
            return clone_thread(pool, thread_id, value(query, "resourceId"), &body, headers).await;
        }
        if let Some(thread_id) = suffix.strip_suffix("/transfer") {
            if let Some(response) = agent_gate(pool, agent_id, headers).await {
                return response;
            }
            return transfer_thread(pool, thread_id, &body, headers).await;
        }
        if *method == axum::http::Method::PATCH {
            return update_thread(pool, agent_id, suffix, query, &body, headers).await;
        }
        if *method == axum::http::Method::DELETE {
            return delete_thread(pool, suffix, value(query, "resourceId"), headers).await;
        }
    }
    native_json(StatusCode::NOT_FOUND, json!({"error":"Not found"}), headers)
}

fn json_string<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

fn issue(field: &str, message: &str) -> Value {
    json!({"field":field,"message":message})
}

fn invalid_request_body(headers: &axum::http::HeaderMap, issues: Vec<Value>) -> Response {
    native_json(
        StatusCode::BAD_REQUEST,
        json!({"error":"Invalid request body","issues":issues}),
        headers,
    )
}

fn agent_not_found(headers: &axum::http::HeaderMap) -> Response {
    native_json(
        StatusCode::NOT_FOUND,
        json!({"error":"Agent not found"}),
        headers,
    )
}

async fn agent_gate(
    pool: &PgPool,
    agent_id: &str,
    headers: &axum::http::HeaderMap,
) -> Option<Response> {
    if super::factory_scarlett_api_agents::agent_is_registered(agent_id) {
        return None;
    }
    match sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT 1 FROM scarlett_agents WHERE id=$1)")
        .bind(agent_id)
        .fetch_one(pool)
        .await
    {
        Ok(true) => None,
        Ok(false) => Some(agent_not_found(headers)),
        Err(_) => Some(storage_failure(headers)),
    }
}

fn optional_string_issue(body: &Value, field: &str) -> Option<Value> {
    body.get(field)
        .filter(|value| !value.is_string())
        .map(|value| {
            let message = format!(
                "Invalid input: expected string, received {}",
                received(value)
            );
            issue(field, &message)
        })
}

fn optional_record_issue(body: &Value, field: &str) -> Option<Value> {
    body.get(field)
        .filter(|value| !value.is_object())
        .map(|value| {
            let message = format!(
                "Invalid input: expected record, received {}",
                received(value)
            );
            issue(field, &message)
        })
}

fn unexpected_keys(body: &Value, allowed: &[&str]) -> Vec<Value> {
    body.as_object()
        .into_iter()
        .flat_map(|object| object.keys())
        .filter(|key| !allowed.contains(&key.as_str()))
        .map(|key| issue(key, "Unrecognized key"))
        .collect()
}

fn update_thread_body_issues(body: &Value) -> Vec<Value> {
    if !body.is_object() {
        let message = format!(
            "Invalid input: expected object, received {}",
            received(body)
        );
        return vec![issue("root", &message)];
    }
    optional_string_issue(body, "title")
        .into_iter()
        .chain(optional_record_issue(body, "metadata"))
        .chain(optional_string_issue(body, "resourceId"))
        .chain(unexpected_keys(body, &["title", "metadata", "resourceId"]))
        .collect()
}

fn create_thread_body_issues(body: &Value) -> Vec<Value> {
    if !body.is_object() {
        let message = format!(
            "Invalid input: expected object, received {}",
            received(body)
        );
        return vec![issue("root", &message)];
    }
    let resource_id_issue = (!body.get("resourceId").is_some_and(Value::is_string)).then(|| {
        let message = format!(
            "Invalid input: expected string, received {}",
            received_or_undefined(body.get("resourceId"))
        );
        issue("resourceId", &message)
    });
    resource_id_issue
        .into_iter()
        .chain(optional_string_issue(body, "title"))
        .chain(optional_record_issue(body, "metadata"))
        .chain(optional_string_issue(body, "threadId"))
        .chain(unexpected_keys(
            body,
            &["resourceId", "title", "metadata", "threadId"],
        ))
        .collect()
}

struct PreparedMessage<'a> {
    id: String,
    thread_id: &'a str,
    resource_id: &'a str,
    role: &'a str,
    content: String,
    created_at: Option<&'a str>,
}

fn prepare_message(message: &Value) -> Option<PreparedMessage<'_>> {
    let content = message.get("content")?;
    Some(PreparedMessage {
        id: json_string(message, "id")
            .map_or_else(|| uuid::Uuid::new_v4().to_string(), str::to_owned),
        thread_id: json_string(message, "threadId")?,
        resource_id: json_string(message, "resourceId")?,
        role: json_string(message, "role")?,
        content: content.to_string(),
        created_at: json_string(message, "createdAt"),
    })
}

async fn save_messages(
    pool: &PgPool,
    agent_id: &str,
    body: &Value,
    headers: &axum::http::HeaderMap,
) -> Response {
    if let Some(response) = agent_gate(pool, agent_id, headers).await {
        return response;
    }
    let Some(object) = body.as_object() else {
        return invalid_request_body(
            headers,
            vec![issue("root", "Invalid input: expected object")],
        );
    };
    let issues = object
        .keys()
        .filter(|key| key.as_str() != "messages")
        .map(|key| issue(key, "Unrecognized key"))
        .collect::<Vec<_>>();
    if !issues.is_empty() {
        return invalid_request_body(headers, issues);
    }
    let Some(messages) = body.get("messages").and_then(Value::as_array) else {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Messages should be an array"}),
            headers,
        );
    };
    let Some(prepared) = messages
        .iter()
        .map(prepare_message)
        .collect::<Option<Vec<_>>>()
    else {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"All messages must have threadId and resourceId fields."}),
            headers,
        );
    };
    let rows: Vec<_> = prepared
        .iter()
        .map(|message| NewMessage {
            id: &message.id,
            thread_id: message.thread_id,
            resource_id: message.resource_id,
            role: message.role,
            content: &message.content,
            created_at: message.created_at,
        })
        .collect();
    match scarlett_memory::raw::save_messages(pool, &rows).await {
        Ok(()) => {
            let saved: Vec<_> = messages
                .iter()
                .zip(prepared)
                .map(|(message, prepared)| {
                    let mut saved = message.clone();
                    saved["id"] = json!(prepared.id);
                    saved
                })
                .collect();
            native_json(StatusCode::OK, json!({"messages":saved}), headers)
        }
        Err(MemoryError::ThreadNotFound(thread_id)) => native_json(
            StatusCode::NOT_FOUND,
            json!({"error":format!("Thread {thread_id} not found")}),
            headers,
        ),
        Err(MemoryError::MessageScope) => session_not_found(headers),
        Err(MemoryError::TranscriptFormat(_)) => storage_failure(headers),
        Err(MemoryError::Database(_)) => storage_failure(headers),
    }
}

fn valid_message_id(value: &Value) -> bool {
    value.is_string()
        || value
            .as_object()
            .is_some_and(|object| object.get("id").is_some_and(Value::is_string))
}

fn valid_message_ids(value: &Value) -> bool {
    match value {
        Value::Array(values) => values.iter().all(valid_message_id),
        _ => valid_message_id(value),
    }
}

async fn delete_messages(pool: &PgPool, body: &Value, headers: &axum::http::HeaderMap) -> Response {
    let Some(object) = body.as_object() else {
        return invalid_request_body(
            headers,
            vec![issue("root", "Invalid input: expected object")],
        );
    };
    let mut issues = object
        .keys()
        .filter(|key| key.as_str() != "messageIds")
        .map(|key| issue(key, "Unrecognized key"))
        .collect::<Vec<_>>();
    let Some(ids) = body.get("messageIds") else {
        issues.push(issue("messageIds", "Required"));
        return invalid_request_body(headers, issues);
    };
    if !valid_message_ids(ids) {
        issues.push(issue("messageIds", "Invalid input"));
    }
    if !issues.is_empty() {
        return invalid_request_body(headers, issues);
    }
    let ids = ids.as_array().map_or_else(
        || {
            vec![ids.as_str().map_or_else(
                || json_string(ids, "id").map_or_else(String::new, str::to_owned),
                str::to_owned,
            )]
        },
        |values| {
            values
                .iter()
                .map(|id| {
                    id.as_str().map_or_else(
                        || json_string(id, "id").map_or_else(String::new, str::to_owned),
                        str::to_owned,
                    )
                })
                .collect()
        },
    );
    let count = ids.len();
    match scarlett_memory::raw::delete_messages(pool, &ids).await {
        Ok(()) => native_json(
            StatusCode::OK,
            json!({"success":true,"message":format!("{count} message{} deleted successfully", if count == 1 { "" } else { "s" })}),
            headers,
        ),
        Err(MemoryError::MessageScope) => session_not_found(headers),
        Err(MemoryError::ThreadNotFound(_)) => thread_not_found(headers),
        Err(MemoryError::TranscriptFormat(_)) => storage_failure(headers),
        Err(MemoryError::Database(_)) => storage_failure(headers),
    }
}

#[cfg(test)]
mod memory_content_tests {
    use super::*;

    #[test]
    fn prepare_message_serializes_string_content_as_json_string() {
        let raw = r#"{"format":2}"#;
        let message = json!({
            "threadId":"thread",
            "resourceId":"resource",
            "role":"assistant",
            "content":raw
        });
        let prepared = prepare_message(&message).expect("valid message");
        let decoded: Value = serde_json::from_str(&prepared.content).expect("valid stored JSON");
        assert_eq!(decoded, Value::String(raw.to_owned()));
    }

    #[test]
    fn prepare_message_keeps_structured_content_json() {
        let structured = json!({"format":2,"parts":[{"type":"text","text":"hello"}]});
        let message = json!({
            "threadId":"thread",
            "resourceId":"resource",
            "role":"assistant",
            "content":structured
        });
        let prepared = prepare_message(&message);
        let expected = structured.to_string();
        assert_eq!(
            prepared.as_ref().map(|message| message.content.as_ref()),
            Some(expected.as_str())
        );
    }
}

#[cfg(test)]
#[path = "factory-scarlett-api-memory-mounted-message-tests.rs"]
mod mounted_message_tests;
#[cfg(test)]
#[path = "factory-scarlett-api-memory-branch-tests.rs"]
mod branch_tests;
