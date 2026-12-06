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
    let Some(query) = query_pairs(&request) else {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid query parameters"}),
            request.headers(),
        );
    };
    let path = request.uri().path();
    let agent_id = value(&query, "agentId");

    if path == "/api/memory/status" {
        return status(agent_id, request.headers());
    }
    if path == "/api/memory/threads" {
        return threads(&storage.pool, agent_id, &query, request.headers()).await;
    }
    if path == "/api/memory/working-memory" {
        return working_memory(agent_id, request.headers());
    }
    if path.starts_with("/api/memory/threads/") {
        return thread_read(&storage.pool, path, agent_id, &query, request.headers()).await;
    }
    native_json(
        StatusCode::NOT_FOUND,
        json!({"error":"Not found"}),
        request.headers(),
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
