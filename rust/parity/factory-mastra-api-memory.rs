//! Scarlett's exposed Mastra memory read contract.
//!
//! The client route declarations and request parameters are in
//! `@mastra/client-js/dist/route-types.generated.d.ts:20205-20213` and
//! `@mastra/client-js/dist/index.js:9765-9784,9851-9861,10282-10290`.
//! PostgreSQL thread/message reads and row mapping follow
//! `@mastra/pg/dist/index.js:13791-13811,13872-13949,14402-14427`; seeded
//! storage rows follow `saveThread` and `saveMessages` at
//! `@mastra/pg/dist/index.js:13968-14020,14705-14752`.
//! Local resource scoping comes from `@mastra/factory/dist/local-auth.js:2-7`
//! and `@mastra/factory/dist/routes/session-access.js:174-190`.

use std::borrow::Cow;

use axum::{Extension, extract::Request, http::StatusCode, response::Response};
use serde_json::{Value, json};
use sqlx::PgPool;

use super::{ProjectReads, native_json, plain_loopback_request, query_pairs};
use super::factory_mastra_api_stored_agents::{received, received_or_undefined};

const INVALID_AGENT_QUERY: &str = "Invalid query parameters";
const SESSION_NOT_FOUND: &str = "Session not found";
const THREAD_NOT_FOUND: &str = "Thread not found";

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
            .collect::<Vec<_>>()
    }) else {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid query parameters"}),
            request.headers(),
        );
    };
    let path = request.uri().path().to_owned();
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
    query: &[(Cow<'_, str>, Cow<'_, str>)],
    headers: &axum::http::HeaderMap,
) -> Response {
    let agent_id = value(query, "agentId");
    if path == "/api/memory/status" || path == "/api/memory/network/status" {
        return status(agent_id, headers);
    }
    if path == "/api/memory/threads" || path == "/api/memory/network/threads" {
        return threads(pool, agent_id, query, headers).await;
    }
    if path == "/api/memory/working-memory" {
        return working_memory(agent_id, headers);
    }
    if path == "/api/memory/config" {
        return memory_config(agent_id, headers);
    }
    if path == "/api/memory/observational-memory" {
        return observational_memory(agent_id, headers);
    }
    if path == "/api/memory/search" {
        return memory_search(query, headers);
    }
    if path.starts_with("/api/memory/threads/") {
        return thread_read(pool, path, agent_id, query, headers).await;
    }
    if path.starts_with("/api/memory/network/threads/") {
        let local_path = path.replacen("/api/memory/network/threads/", "/api/memory/threads/", 1);
        return thread_read(pool, &local_path, agent_id, query, headers).await;
    }
    native_json(StatusCode::NOT_FOUND, json!({"error":"Not found"}), headers)
}

fn memory_config(agent_id: Option<&str>, headers: &axum::http::HeaderMap) -> Response {
    match agent_id {
        Some(_) => native_json(StatusCode::OK, json!({"config":null}), headers),
        None => invalid_agent_id(headers),
    }
}

fn observational_memory(agent_id: Option<&str>, headers: &axum::http::HeaderMap) -> Response {
    match agent_id {
        Some(_) => native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Observational Memory is not enabled for this agent"}),
            headers,
        ),
        None => invalid_agent_id(headers),
    }
}

fn memory_search(
    query: &[(Cow<'_, str>, Cow<'_, str>)],
    headers: &axum::http::HeaderMap,
) -> Response {
    let Some(search_query) = value(query, "searchQuery") else {
        return invalid_query_field(headers, "searchQuery");
    };
    if value(query, "resourceId").is_none() {
        return invalid_query_field(headers, "resourceId");
    }
    native_json(
        StatusCode::OK,
        json!({
            "results":[],
            "count":0,
            "query":search_query,
            "searchScope":"resource",
            "searchType":"text"
        }),
        headers,
    )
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

// The LocalFactoryAuth identity "local" is the memory route's default resource scope (@mastra/factory/dist/local-auth.js:2-7, routes/session-access.js:174-190).
// Port of @mastra/pg/dist/index.js:13872-13949 listThreads (pagination, sorting, and mapping).
async fn threads(
    pool: &PgPool,
    agent_id: Option<&str>,
    query: &[(Cow<'_, str>, Cow<'_, str>)],
    headers: &axum::http::HeaderMap,
) -> Response {
    let page = match parse_number(value(query, "page"), 0) {
        Ok(number) => number,
        Err(message) => return invalid_pagination(query, headers, message),
    };
    let per_page = match parse_number(value(query, "perPage"), 100) {
        Ok(number) => number,
        Err(message) => return invalid_pagination(query, headers, message),
    };
    let resource_id = value(query, "resourceId").map_or("local", |resource_id| resource_id);
    if agent_id.is_some() || resource_id != "local" {
        return session_not_found(headers);
    }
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
    match read_threads(pool, resource_id, page, per_page, field, direction).await {
        Ok(body) => native_json(StatusCode::OK, body, headers),
        Err(()) => storage_failure(headers),
    }
}

async fn read_threads(
    pool: &PgPool,
    resource_id: &str,
    page: i64,
    per_page: i64,
    field: &str,
    direction: &str,
) -> Result<Value, ()> {
    let total = match sqlx::query_scalar::<_, i64>(
        "SELECT COUNT(*) FROM mastra_threads WHERE \"resourceId\" = $1",
    )
    .bind(resource_id)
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
        r#"SELECT jsonb_build_object('id', id, 'resourceId', "resourceId", 'title', title, 'metadata', metadata, 'createdAt', to_char(COALESCE("createdAtZ", "createdAt") AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"'), 'updatedAt', to_char(COALESCE("updatedAtZ", "updatedAt") AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"')) FROM mastra_threads WHERE "resourceId" = $3 ORDER BY COALESCE("{field}Z", "{field}") {direction}, id {direction} LIMIT $1 OFFSET $2"#
    );
    let threads = sqlx::query_scalar::<_, Value>(&query)
        .bind(per_page)
        .bind(offset)
        .bind(resource_id)
        .fetch_all(pool)
        .await
        .map_err(|_| ())?;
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
    query: &[(Cow<'_, str>, Cow<'_, str>)],
    headers: &axum::http::HeaderMap,
) -> Response {
    let Some(thread_path) = path.strip_prefix("/api/memory/threads/") else {
        return thread_not_found(headers);
    };
    if thread_path.ends_with("/working-memory") {
        return working_memory(agent_id, headers);
    }
    let resource_id = value(query, "resourceId").map_or("local", |resource_id| resource_id);
    if resource_id != "local" {
        return session_not_found(headers);
    }
    if let Some(thread_id) = thread_path.strip_suffix("/messages") {
        return read_messages(pool, thread_id, agent_id, resource_id, query, headers).await;
    }
    read_thread(pool, thread_path, agent_id, resource_id, headers).await
}

// Port of @mastra/pg/dist/index.js:13791-13811 getThreadById with its optional resourceId filter.
async fn read_thread(
    pool: &PgPool,
    thread_id: &str,
    agent_id: Option<&str>,
    resource_id: &str,
    headers: &axum::http::HeaderMap,
) -> Response {
    let query = r#"SELECT jsonb_build_object('id', id, 'resourceId', "resourceId", 'title', title, 'metadata', metadata, 'createdAt', to_char(COALESCE("createdAtZ", "createdAt") AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"'), 'updatedAt', to_char(COALESCE("updatedAtZ", "updatedAt") AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"')) FROM mastra_threads WHERE id = $1 AND "resourceId" = $2"#;
    match sqlx::query_scalar::<_, Value>(query)
        .bind(thread_id)
        .bind(resource_id)
        .fetch_optional(pool)
        .await
    {
        Ok(Some(_thread)) if agent_id.is_some() => session_not_found(headers),
        Ok(Some(thread)) => native_json(StatusCode::OK, thread, headers),
        Ok(None) => thread_not_found(headers),
        Err(_) => match threads_table_exists(pool).await {
            Ok(false) => thread_not_found(headers),
            Ok(true) | Err(()) => storage_failure(headers),
        },
    }
}
async fn threads_table_exists(pool: &PgPool) -> Result<bool, ()> {
    sqlx::query_scalar::<_, bool>("SELECT to_regclass('mastra_threads') IS NOT NULL")
        .fetch_one(pool)
        .await
        .map_err(|_| ())
}
// Port of @mastra/pg/dist/index.js:14402-14427 listMessages paging and ordering.
async fn read_messages(
    pool: &PgPool,
    thread_id: &str,
    agent_id: Option<&str>,
    resource_id: &str,
    query: &[(Cow<'_, str>, Cow<'_, str>)],
    headers: &axum::http::HeaderMap,
) -> Response {
    if thread_id.is_empty() {
        return thread_not_found(headers);
    }
    let page = match parse_number(value(query, "page"), 0) {
        Ok(number) => number,
        Err(message) => return invalid_pagination(query, headers, message),
    };
    let per_page = match parse_number(value(query, "perPage"), 40) {
        Ok(number) => number,
        Err(message) => return invalid_pagination(query, headers, message),
    };
    let field = value(query, "orderBy[field]").map_or("createdAt", |field| field);
    if field != "createdAt" {
        return invalid_order_by(headers, "field");
    }
    let direction = value(query, "orderBy[direction]").map_or("ASC", |direction| direction);
    let direction = match direction {
        "ASC" => "ASC",
        "DESC" => "DESC",
        _ => return invalid_order_by(headers, "direction"),
    };
    match load_messages(pool, thread_id, resource_id, page, per_page, direction).await {
        Ok(Some(_body)) if agent_id.is_some() => session_not_found(headers),
        Ok(Some(body)) => native_json(StatusCode::OK, body, headers),
        Ok(None) => thread_not_found(headers),
        Err(()) => storage_failure(headers),
    }
}

async fn load_messages(
    pool: &PgPool,
    thread_id: &str,
    resource_id: &str,
    page: i64,
    per_page: i64,
    direction: &str,
) -> Result<Option<Value>, ()> {
    let exists = match sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM mastra_threads WHERE id = $1 AND \"resourceId\" = $2)",
    )
    .bind(thread_id)
    .bind(resource_id)
    .fetch_one(pool)
    .await
    {
        Ok(exists) => exists,
        Err(_) if !threads_table_exists(pool).await? => return Ok(None),
        Err(_) => return Err(()),
    };
    if !exists {
        return Ok(None);
    }
    let total = sqlx::query_scalar::<_, i64>(
        "SELECT COUNT(*) FROM mastra_messages WHERE thread_id = $1 AND \"resourceId\" = $2",
    )
    .bind(thread_id)
    .bind(resource_id)
    .fetch_one(pool)
    .await
    .map_err(|_| ())?;
    let offset = page.saturating_mul(per_page);
    let statement = format!(
        r#"SELECT jsonb_build_object('id', id, 'content', content::jsonb, 'role', role, 'createdAt', to_char(COALESCE("createdAtZ", "createdAt") AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"'), 'threadId', thread_id, 'resourceId', "resourceId") || CASE WHEN type IS NOT NULL AND type <> 'v2' THEN jsonb_build_object('type', type) ELSE '{{}}'::jsonb END FROM mastra_messages WHERE thread_id = $1 AND "resourceId" = $2 ORDER BY "createdAt" {direction}, id {direction} LIMIT $3 OFFSET $4"#
    );
    let messages = sqlx::query_scalar::<_, Value>(&statement)
        .bind(thread_id)
        .bind(resource_id)
        .bind(per_page)
        .bind(offset)
        .fetch_all(pool)
        .await
        .map_err(|_| ())?;
    Ok(Some(json!({
        "messages":messages,
        "uiMessages":null,
        "total":total,
        "page":page,
        "perPage":per_page,
        "hasMore":offset.saturating_add(messages.len() as i64) < total
    })))
}

fn working_memory(agent_id: Option<&str>, headers: &axum::http::HeaderMap) -> Response {
    match agent_id {
        Some(_) => session_not_found(headers),
        None => invalid_agent_id(headers),
    }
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

fn value<'a>(query: &'a [(Cow<'_, str>, Cow<'_, str>)], name: &str) -> Option<&'a str> {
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
    query: &[(Cow<'_, str>, Cow<'_, str>)],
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
// Route behavior mirrors @mastra/server/dist/memory-DxnBHWL1.js:348-492, 510-547,
// 564-671, 683-777, 795-906, 925-997, 1016-1125, 1274-1347, 1380-1517,
// 1531-1577, 1598-1834, and 2014-2129. PostgreSQL writes follow
// @mastra/pg/dist/index.js:13968-14029, 14114-14162, 14164-14199,
// 14705-14790, and 14941-15051.
async fn handle_mutation(
    pool: &PgPool,
    path: &str,
    method: &axum::http::Method,
    query: &[(Cow<'_, str>, Cow<'_, str>)],
    body: Value,
    headers: &axum::http::HeaderMap,
) -> Response {
    let local_path = path.replacen("/api/memory/network/", "/api/memory/", 1);
    if local_path == "/api/memory/observational-memory/buffer-status" {
        return native_json(StatusCode::OK, json!({"record":null}), headers);
    }
    if local_path.ends_with("/transfer") && value(query, "agentId").is_none() {
        return session_not_found(headers);
    }
    let Some(agent_id) = value(query, "agentId") else {
        return invalid_agent_id(headers);
    };
    if local_path == "/api/memory/threads" && *method == axum::http::Method::POST {
        return create_thread(pool, agent_id, &body, headers).await;
    }
    if local_path == "/api/memory/save-messages" && *method == axum::http::Method::POST {
        return save_messages(pool, agent_id, &body, headers).await;
    }
    if local_path == "/api/memory/messages/delete" && *method == axum::http::Method::POST {
        return delete_messages(pool, &body, headers).await;
    }
    if local_path.starts_with("/api/memory/threads/") {
        let suffix = local_path.trim_start_matches("/api/memory/threads/");
        if let Some(thread_id) = suffix.strip_suffix("/working-memory") {
            return update_working_memory(pool, thread_id, &body, headers).await;
        }
        if let Some(thread_id) = suffix.strip_suffix("/clone") {
            return clone_thread(pool, thread_id, &body, headers).await;
        }
        if let Some(thread_id) = suffix.strip_suffix("/transfer") {
            return transfer_thread(pool, thread_id, &body, headers).await;
        }
        if *method == axum::http::Method::PATCH {
            return update_thread(pool, agent_id, suffix, &body, headers).await;
        }
        if *method == axum::http::Method::DELETE {
            return delete_thread(pool, suffix, headers).await;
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
    native_json(StatusCode::NOT_FOUND, json!({"error":"Agent not found"}), headers)
}

/// The original's `getMemoryFromContext` throws `Agent not found` for an agent that is neither
/// registered in code nor stored; returns the response to send in that case.
async fn agent_gate(pool: &PgPool, agent_id: &str, headers: &axum::http::HeaderMap) -> Option<Response> {
    if super::factory_mastra_api_agents::agent_is_registered(agent_id) {
        return None;
    }
    match sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT 1 FROM mastra_agents WHERE id=$1)")
        .bind(agent_id)
        .fetch_one(pool)
        .await
    {
        Ok(true) => None,
        Ok(false) => Some(agent_not_found(headers)),
        Err(_) => Some(storage_failure(headers)),
    }
}

/// Zod-equivalent issue for an optional string field that is present with another type.
fn optional_string_issue(body: &Value, field: &str) -> Option<Value> {
    body.get(field).filter(|value| !value.is_string()).map(|value| {
        let message = format!("Invalid input: expected string, received {}", received(value));
        issue(field, &message)
    })
}

/// Zod-equivalent issue for an optional record field that is present with another type.
fn optional_record_issue(body: &Value, field: &str) -> Option<Value> {
    body.get(field).filter(|value| !value.is_object()).map(|value| {
        let message = format!("Invalid input: expected record, received {}", received(value));
        issue(field, &message)
    })
}

fn update_thread_body_issues(body: &Value) -> Vec<Value> {
    if !body.is_object() {
        let message = format!("Invalid input: expected object, received {}", received(body));
        return vec![issue("root", &message)];
    }
    optional_string_issue(body, "title")
        .into_iter()
        .chain(optional_record_issue(body, "metadata"))
        .chain(optional_string_issue(body, "resourceId"))
        .collect()
}

fn create_thread_body_issues(body: &Value) -> Vec<Value> {
    if !body.is_object() {
        let message = format!("Invalid input: expected object, received {}", received(body));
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
        .collect()
}

async fn create_thread(
    pool: &PgPool,
    agent_id: &str,
    body: &Value,
    headers: &axum::http::HeaderMap,
) -> Response {
    let issues = create_thread_body_issues(body);
    if !issues.is_empty() {
        return invalid_request_body(headers, issues);
    }
    let resource_id = json_string(body, "resourceId").unwrap_or_default();
    if let Some(response) = agent_gate(pool, agent_id, headers).await {
        return response;
    }
    let thread_id = json_string(body, "threadId").map_or_else(generated_thread_id, str::to_owned);
    let title = json_string(body, "title").map_or("", |title| title);
    let metadata = body.get("metadata").map_or(Value::Null, Value::clone);
    let result = sqlx::query_scalar::<_, Value>(
        r#"INSERT INTO mastra_threads (id, "resourceId", title, metadata, "createdAt", "createdAtZ", "updatedAt", "updatedAtZ")
           VALUES ($1,$2,$3,$4,NOW(),NOW(),NOW(),NOW())
           ON CONFLICT (id) DO UPDATE SET title=EXCLUDED.title, metadata=EXCLUDED.metadata, "updatedAt"=NOW(), "updatedAtZ"=NOW()
           WHERE mastra_threads."resourceId"=EXCLUDED."resourceId"
           RETURNING jsonb_build_object('id',id,'resourceId',"resourceId",'title',title,'metadata',metadata,'createdAt',"createdAtZ",'updatedAt',"updatedAtZ")"#,
    )
    .bind(&thread_id)
    .bind(resource_id)
    .bind(title)
    .bind(metadata)
    .fetch_optional(pool)
    .await;
    match result {
        Ok(Some(mut thread)) => {
            // An absent `metadata` is omitted from the original's response, not echoed as null.
            if body.get("metadata").is_none()
                && let Some(object) = thread.as_object_mut()
            {
                object.remove("metadata");
            }
            native_json(StatusCode::OK, thread, headers)
        }
        Ok(None) => session_not_found(headers),
        Err(_) => storage_failure(headers),
    }
}
fn generated_thread_id() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |duration| duration.as_nanos());
    format!("memory-{nanos}")
}

async fn update_thread(
    pool: &PgPool,
    agent_id: &str,
    thread_id: &str,
    body: &Value,
    headers: &axum::http::HeaderMap,
) -> Response {
    let issues = update_thread_body_issues(body);
    if !issues.is_empty() {
        return invalid_request_body(headers, issues);
    }
    if let Some(response) = agent_gate(pool, agent_id, headers).await {
        return response;
    }
    let title = json_string(body, "title");
    let metadata = body.get("metadata");
    let result = sqlx::query_scalar::<_, Value>(
        r#"UPDATE mastra_threads SET title=COALESCE($2,title), metadata=COALESCE($3,metadata), "updatedAt"=NOW(), "updatedAtZ"=NOW()
           WHERE id=$1 RETURNING jsonb_build_object('id',id,'resourceId',"resourceId",'title',title,'metadata',metadata,'createdAt',"createdAtZ",'updatedAt',"updatedAtZ")"#,
    )
    .bind(thread_id)
    .bind(title)
    .bind(metadata)
    .fetch_optional(pool)
    .await;
    match result {
        Ok(Some(thread)) => native_json(StatusCode::OK, thread, headers),
        Ok(None) => thread_not_found(headers),
        Err(_) => storage_failure(headers),
    }
}

async fn delete_thread(
    pool: &PgPool,
    thread_id: &str,
    headers: &axum::http::HeaderMap,
) -> Response {
    let result = async {
        let mut transaction = pool.begin().await.map_err(|_| ())?;
        sqlx::query("DELETE FROM mastra_messages WHERE thread_id=$1")
            .bind(thread_id)
            .execute(&mut *transaction)
            .await
            .map_err(|_| ())?;
        let deleted = sqlx::query("DELETE FROM mastra_threads WHERE id=$1")
            .bind(thread_id)
            .execute(&mut *transaction)
            .await
            .map_err(|_| ())?
            .rows_affected();
        transaction.commit().await.map_err(|_| ())?;
        Ok::<bool, ()>(deleted > 0)
    }
    .await;
    match result {
        Ok(true) => native_json(StatusCode::OK, json!({"result":"Thread deleted"}), headers),
        Ok(false) => thread_not_found(headers),
        Err(()) => storage_failure(headers),
    }
}

async fn transfer_thread(
    pool: &PgPool,
    thread_id: &str,
    body: &Value,
    headers: &axum::http::HeaderMap,
) -> Response {
    let Some(resource_id) = json_string(body, "resourceId") else {
        return invalid_query_field(headers, "resourceId");
    };
    let result = async {
        let mut transaction = pool.begin().await.map_err(|_| ())?;
        let thread = sqlx::query_scalar::<_, Value>(
            r#"UPDATE mastra_threads SET "resourceId"=$2, "updatedAt"=NOW(), "updatedAtZ"=NOW() WHERE id=$1
               RETURNING jsonb_build_object('id',id,'resourceId',"resourceId",'title',title,'metadata',metadata,'createdAt',"createdAtZ",'updatedAt',"updatedAtZ")"#,
        )
        .bind(thread_id)
        .bind(resource_id)
        .fetch_optional(&mut *transaction)
        .await
        .map_err(|_| ())?;
        if thread.is_some() {
            sqlx::query(r#"UPDATE mastra_messages SET "resourceId"=$1 WHERE thread_id=$2"#)
                .bind(resource_id)
                .bind(thread_id)
                .execute(&mut *transaction)
                .await
                .map_err(|_| ())?;
        }
        transaction.commit().await.map_err(|_| ())?;
        Ok::<Option<Value>, ()>(thread)
    }
    .await;
    match result {
        Ok(Some(thread)) => native_json(StatusCode::OK, thread, headers),
        Ok(None) => thread_not_found(headers),
        Err(()) => storage_failure(headers),
    }
}

async fn clone_thread(
    pool: &PgPool,
    thread_id: &str,
    body: &Value,
    headers: &axum::http::HeaderMap,
) -> Response {
    let new_id = json_string(body, "newThreadId").map_or_else(generated_thread_id, str::to_owned);
    let result = async {
        let mut transaction = pool.begin().await.map_err(|_| ())?;
        let thread = sqlx::query_scalar::<_, Value>(
            r#"INSERT INTO mastra_threads (id,"resourceId",title,metadata,"createdAt","createdAtZ","updatedAt","updatedAtZ")
               SELECT $2,"resourceId",COALESCE(NULLIF($3,''),'Clone of ' || title),
                 COALESCE($4,'{}'::jsonb) || jsonb_build_object('clone',jsonb_build_object(
                   'sourceThreadId',$1,'clonedAt',NOW(),
                   'lastMessageId',(SELECT id FROM mastra_messages WHERE thread_id=$1 ORDER BY "createdAt" DESC,id DESC LIMIT 1)
                 )),NOW(),NOW(),NOW(),NOW()
               FROM mastra_threads WHERE id=$1
               RETURNING jsonb_build_object('id',id,'resourceId',"resourceId",'title',title,'metadata',metadata,'createdAt',"createdAtZ",'updatedAt',"updatedAtZ")"#,
        )
        .bind(thread_id)
        .bind(&new_id)
        .bind(json_string(body, "title"))
        .bind(body.get("metadata"))
        .fetch_optional(&mut *transaction)
        .await
        .map_err(|_| ())?;
        let message_map = if thread.is_some() {
            sqlx::query_scalar::<_, Value>(
                r#"WITH copied AS MATERIALIZED (
                     SELECT id AS old_id,gen_random_uuid()::text AS new_id,thread_id,content,role,type,"createdAt","createdAtZ","resourceId"
                     FROM mastra_messages WHERE thread_id=$1
                   ), inserted AS (
                     INSERT INTO mastra_messages (id,thread_id,content,role,type,"createdAt","createdAtZ","resourceId")
                     SELECT new_id,$2,content,role,type,"createdAt","createdAtZ","resourceId" FROM copied RETURNING id
                   )
                   SELECT COALESCE(jsonb_object_agg(copied.old_id,copied.new_id),'{}'::jsonb)
                   FROM copied JOIN inserted ON inserted.id=copied.new_id"#,
            )
            .bind(thread_id)
            .bind(&new_id)
            .fetch_one(&mut *transaction)
            .await
            .map_err(|_| ())?
        } else {
            json!({})
        };
        transaction.commit().await.map_err(|_| ())?;
        Ok::<Option<(Value, Value)>, ()>(thread.map(|thread| (thread, message_map)))
    }
    .await;
    match result {
        Ok(Some((thread, message_id_map))) => native_json(
            StatusCode::OK,
            json!({"thread":thread,"messageIdMap":message_id_map}),
            headers,
        ),
        Ok(None) => native_json(
            StatusCode::NOT_FOUND,
            json!({"error":"Source thread not found"}),
            headers,
        ),
        Err(()) => storage_failure(headers),
    }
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
    let Some(messages) = body.get("messages").and_then(Value::as_array) else {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Messages should be an array"}),
            headers,
        );
    };
    let saved = futures_util::future::try_join_all(messages.iter().map(|message| async move {
        let id = json_string(message, "id").map_or_else(generated_thread_id, str::to_owned);
        let thread_id = json_string(message, "threadId").ok_or(())?;
        let resource_id = json_string(message, "resourceId").ok_or(())?;
        let role = json_string(message, "role").ok_or(())?;
        let content = message.get("content").ok_or(())?;
        let content_text = content.as_str().map_or_else(|| content.to_string(), str::to_owned);
        let result = sqlx::query(
            r#"INSERT INTO mastra_messages (id,thread_id,content,role,type,"createdAt","createdAtZ","resourceId")
               SELECT $1,$2,$3,$4,'v2',COALESCE($5::timestamptz,NOW()),COALESCE($5::timestamptz,NOW()),$6
               WHERE EXISTS (SELECT 1 FROM mastra_threads WHERE id=$2)
               ON CONFLICT (id) DO UPDATE SET thread_id=EXCLUDED.thread_id,content=EXCLUDED.content,role=EXCLUDED.role,type=EXCLUDED.type,"resourceId"=EXCLUDED."resourceId""#,
        )
        .bind(&id)
        .bind(thread_id)
        .bind(content_text)
        .bind(role)
        .bind(message.get("createdAt").and_then(Value::as_str))
        .bind(resource_id)
        .execute(pool)
        .await
        .map_err(|_| ())?;
        if result.rows_affected() == 0 {
            return Err(());
        }
        sqlx::query(r#"UPDATE mastra_threads SET "updatedAt"=NOW(),"updatedAtZ"=NOW() WHERE id=$1"#)
            .bind(thread_id)
            .execute(pool)
            .await
            .map_err(|_| ())?;
        let mut saved = message.clone();
        if let Some(object) = saved.as_object_mut() {
            object.insert("id".to_owned(), Value::String(id));
        }
        Ok::<Value, ()>(saved)
    }))
    .await;
    match saved {
        Ok(messages) => native_json(StatusCode::OK, json!({"messages":messages}), headers),
        Err(()) => native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"All messages must have threadId and resourceId fields."}),
            headers,
        ),
    }
}

async fn delete_messages(pool: &PgPool, body: &Value, headers: &axum::http::HeaderMap) -> Response {
    let Some(ids) = body.get("messageIds") else {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"messageIds is required"}),
            headers,
        );
    };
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
    match sqlx::query("DELETE FROM mastra_messages WHERE id = ANY($1)")
        .bind(&ids)
        .execute(pool)
        .await
    {
        Ok(_) => native_json(
            StatusCode::OK,
            json!({"success":true,"message":format!("{count} message{} deleted successfully", if count == 1 { "" } else { "s" })}),
            headers,
        ),
        Err(_) => storage_failure(headers),
    }
}

async fn update_working_memory(
    pool: &PgPool,
    thread_id: &str,
    body: &Value,
    headers: &axum::http::HeaderMap,
) -> Response {
    let Some(working_memory) = json_string(body, "workingMemory") else {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"workingMemory is required"}),
            headers,
        );
    };
    let resource_id = match sqlx::query_scalar::<_, Option<String>>(
        r#"SELECT "resourceId" FROM mastra_threads WHERE id=$1"#,
    )
    .bind(thread_id)
    .fetch_optional(pool)
    .await
    {
        Ok(Some(Some(resource_id))) => resource_id,
        Ok(_) => {
            return native_json(
                StatusCode::NOT_FOUND,
                json!({"error":"Thread not found"}),
                headers,
            );
        }
        Err(_) => return storage_failure(headers),
    };
    let result = sqlx::query(
        r#"INSERT INTO mastra_resources (id, "workingMemory", metadata, "createdAt", "createdAtZ", "updatedAt", "updatedAtZ")
           VALUES ($1,$2,'{}'::jsonb,NOW(),NOW(),NOW(),NOW())
           ON CONFLICT (id) DO UPDATE SET "workingMemory"=EXCLUDED."workingMemory","updatedAt"=NOW(),"updatedAtZ"=NOW()"#,
    )
    .bind(resource_id)
    .bind(working_memory)
    .execute(pool)
    .await;
    match result {
        Ok(_) => native_json(StatusCode::OK, json!({"success":true}), headers),
        Err(_) => storage_failure(headers),
    }
}
