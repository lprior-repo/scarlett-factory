use std::borrow::Cow;

use axum::{Extension, extract::Request, http::StatusCode, response::Response};
use scarlett_runtime::pg::{
    memory_api::{self, MemoryScope},
    scarlett_memory::{MemoryError, NewMessage, Order},
};
use serde_json::{Value, json};
use sqlx::PgPool;

type QueryPair = (Cow<'static, str>, Cow<'static, str>);

pub(crate) const ADDITIVE_ROUTES: &[(&str, &str)] = &[
    ("DELETE", "/api/memory/network/threads/:threadId"),
    ("GET", "/api/memory/network/status"),
    ("GET", "/api/memory/network/threads"),
    ("GET", "/api/memory/network/threads/:threadId"),
    ("GET", "/api/memory/network/threads/:threadId/messages"),
    ("GET", "/api/memory/threads/:threadId/branches"),
    ("GET", "/api/memory/threads/:threadId/branch-history"),
    ("GET", "/api/memory/threads/:threadId/parent"),
    ("PATCH", "/api/memory/network/threads/:threadId"),
    ("POST", "/api/memory/network/messages/delete"),
    ("POST", "/api/memory/network/save-messages"),
    ("POST", "/api/memory/network/threads"),
    ("POST", "/api/memory/threads/:threadId/branch"),
];

use super::stored_agents::{received, received_or_undefined};
use super::{ProjectReads, native_json, plain_loopback_request, query_pairs};

const INVALID_AGENT_QUERY: &str = "Invalid query parameters";
const SESSION_NOT_FOUND: &str = "Session not found";
const THREAD_NOT_FOUND: &str = "Thread not found";
#[path = "memory-scope.rs"]
mod memory_scope;
pub(super) use memory_scope::{MemoryPrincipal, production_principal};
#[path = "memory-branch.rs"]
mod branch;
#[path = "memory-clone-om.rs"]
mod clone_om;
#[path = "memory-threads.rs"]
mod mutations;
#[path = "memory-observations.rs"]
mod observations;
#[path = "memory-working.rs"]
mod working;
#[path = "memory-include.rs"]
mod include_filter;
use branch::{branch_history, branch_thread, list_branches, parent_thread};
use mutations::{clone_thread, create_thread, delete_thread, transfer_thread, update_thread};
use working::{update_working_memory, working_memory};
pub(super) async fn handle(
    Extension(storage): Extension<ProjectReads>,
    request: Request,
) -> Response {
    let auth = match super::request_auth::resolve_request_auth(&request) {
        Ok(auth) => auth,
        Err(_) => {
            return native_json(
                StatusCode::UNAUTHORIZED,
                json!({"error":"unauthorized"}),
                request.headers(),
            );
        }
    };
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
    // An injected extension (mounted tests, future F2 resolver) wins; otherwise
    // the authenticated principal must explicitly select an authorized project.
    let resolver = request
        .extensions()
        .get::<std::sync::Arc<dyn memory_scope::MemoryPrincipal>>()
        .cloned()
        .unwrap_or_else(|| memory_scope::production_principal(storage.pool.clone(), auth.org_id));
    let headers = request.headers().clone();
    let raw_path = request.uri().path().to_owned();
    let raw_path = raw_path.as_str();
    // Network aliases are dispatched per route, not by prefix rewriting: the
    // status alias takes no resource/thread params and the alias query schemas
    // differ from the plain routes (contract sections 20/21/23).
    let path = match network_alias_path(raw_path) {
        Some(path) => path,
        None if raw_path.starts_with("/api/memory/network") => {
            return native_json(
                StatusCode::NOT_FOUND,
                json!({"error":"Not found"}),
                &headers,
            );
        }
        None => Cow::Borrowed(raw_path),
    };
    let path = path.as_ref();
    let method = request.method().clone();
    let scope = match memory_scope::resolve(Some(&resolver), &headers).await {
        Ok(scope) => scope,
        Err(response) => return response,
    };
    if method == axum::http::Method::GET {
        return handle_get(&storage.pool, &scope, &path, &query, &headers).await;
    }
    if method != axum::http::Method::POST
        && method != axum::http::Method::PATCH
        && method != axum::http::Method::DELETE
    {
        return native_json(
            StatusCode::METHOD_NOT_ALLOWED,
            json!({"error":"Method not allowed"}),
            &headers,
        );
    }
    let (_, body) = request.into_parts();
    let bytes = match axum::body::to_bytes(body, 1_048_576).await {
        Ok(bytes) => bytes,
        Err(_) => {
            return native_json(
                StatusCode::PAYLOAD_TOO_LARGE,
                json!({"error":"Request body too large"}),
                &headers,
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
                    &headers,
                );
            }
        }
    };
    handle_mutation(
        &storage.pool,
        &scope,
        &path,
        &method,
        &query,
        body,
        &headers,
    )
    .await
}

/// Maps a `/api/memory/network/...` path onto the plain route it aliases.
/// Returns `None` for non-network paths and for network paths with no alias.
fn network_alias_path(raw_path: &str) -> Option<Cow<'_, str>> {
    let rest = raw_path.strip_prefix("/api/memory/network/")?;
    let plain = match rest {
        "status" => "/api/memory/status",
        "threads" => "/api/memory/threads",
        "save-messages" => "/api/memory/save-messages",
        "messages/delete" => "/api/memory/messages/delete",
        _ => {
            let thread = rest.strip_prefix("threads/")?;
            let id = thread.strip_suffix("/messages").unwrap_or(thread);
            // Only the thread itself and its /messages alias exist upstream;
            // branch/clone/working-memory have no network alias.
            if id.is_empty() || id.contains('/') {
                return None;
            }
            return Some(Cow::Owned(raw_path.replacen(
                "/api/memory/network",
                "/api/memory",
                1,
            )));
        }
    };
    Some(Cow::Borrowed(plain))
}

async fn handle_get(
    pool: &PgPool,
    scope: &MemoryScope,
    path: &str,
    query: &[QueryPair],
    headers: &axum::http::HeaderMap,
) -> Response {
    let agent_id = value(query, "agentId");
    if path == "/api/memory/status" {
        return status(agent_id, headers);
    }
    if path == "/api/memory/threads" {
        return threads(pool, scope, agent_id, query, headers).await;
    }
    if path == "/api/memory/working-memory" {
        let thread_id = value(query, "threadId");
        return working_memory(pool, scope, thread_id, agent_id, query, headers).await;
    }
    if path == "/api/memory/config" {
        return memory_config(pool, agent_id, headers).await;
    }
    if path == "/api/memory/observational-memory" {
        return observations::get(pool, &scope, query, headers).await;
    }
    if path == "/api/memory/search" {
        return observations::search(pool, &scope, query, headers).await;
    }
    if path.starts_with("/api/memory/threads/") {
        if let Some(thread_id) = path
            .strip_prefix("/api/memory/threads/")
            .and_then(|p| p.strip_suffix("/parent"))
        {
            if thread_id.is_empty() || thread_id.contains('/') {
                return native_json(StatusCode::NOT_FOUND, json!({"error":"Not found"}), headers);
            }
            return parent_thread(pool, scope, thread_id, headers).await;
        }
        if let Some(thread_id) = path
            .strip_prefix("/api/memory/threads/")
            .and_then(|p| p.strip_suffix("/branch-history"))
        {
            if thread_id.is_empty() || thread_id.contains('/') {
                return native_json(StatusCode::NOT_FOUND, json!({"error":"Not found"}), headers);
            }
            return branch_history(pool, scope, thread_id, headers).await;
        }
        if let Some(thread_id) = path
            .strip_prefix("/api/memory/threads/")
            .and_then(|p| p.strip_suffix("/branches"))
        {
            if thread_id.is_empty() || thread_id.contains('/') {
                return native_json(StatusCode::NOT_FOUND, json!({"error":"Not found"}), headers);
            }
            let page = match parse_number(value(query, "page"), 0) {
                Ok(number) => number,
                Err(message) => return invalid_pagination(query, headers, message),
            };
            let per_page = match value(query, "perPage") {
                Some("false") => None,
                raw => match parse_number(raw, 100) {
                    Ok(number) => Some(number),
                    Err(message) => return invalid_pagination(query, headers, message),
                },
            };
            return list_branches(pool, scope, thread_id, page, per_page, headers).await;
        }
        return thread_read(pool, scope, path, agent_id, query, headers).await;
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
        Some(_) => native_json(
            StatusCode::OK,
            json!({"result":true,"memoryType":"local"}),
            headers,
        ),
        None => invalid_agent_id(headers),
    }
}

async fn threads(
    pool: &PgPool,
    scope: &MemoryScope,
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
        scope,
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
    scope: &MemoryScope,
    resource_id: Option<&str>,
    metadata_filter: Option<&Value>,
    page: i64,
    per_page: i64,
    field: &str,
    direction: &str,
) -> Result<Value, ()> {
    let offset = page.saturating_mul(per_page);
    let order = if direction == "ASC" {
        Order::Asc
    } else {
        Order::Desc
    };
    let (mut threads, total) = memory_api::list_threads(
        pool,
        scope,
        resource_id,
        metadata_filter,
        offset,
        Some(per_page),
        field,
        order,
    )
    .await
    .map_err(|_| ())?;
    for thread in &mut threads {
        sanitize_thread(thread);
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
    scope: &MemoryScope,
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
        if thread_id.is_empty() || thread_id.contains('/') {
            return native_json(StatusCode::NOT_FOUND, json!({"error":"Not found"}), headers);
        }
        return working_memory(pool, scope, Some(thread_id), agent_id, query, headers).await;
    }
    if let Some(thread_id) = thread_path.strip_suffix("/messages") {
        if thread_id.is_empty() || thread_id.contains('/') {
            return native_json(StatusCode::NOT_FOUND, json!({"error":"Not found"}), headers);
        }
        return read_messages(pool, scope, thread_id, query, headers).await;
    }
    if let Some(agent_id) = agent_id
        && let Some(response) = agent_gate(pool, agent_id, headers).await
    {
        return response;
    }
    if thread_path.contains('/') {
        return native_json(StatusCode::NOT_FOUND, json!({"error":"Not found"}), headers);
    }
    read_thread(
        pool,
        scope,
        thread_path,
        value(query, "resourceId"),
        headers,
    )
    .await
}

async fn read_thread(
    pool: &PgPool,
    scope: &MemoryScope,
    thread_id: &str,
    resource_id: Option<&str>,
    headers: &axum::http::HeaderMap,
) -> Response {
    match read_thread_by_id(pool, scope, thread_id).await {
        Ok(Some(thread))
            if resource_id.is_some_and(|resource| thread["resourceId"] != resource) =>
        {
            resource_forbidden(headers)
        }
        Ok(Some(mut thread)) => {
            sanitize_thread(&mut thread);
            native_json(StatusCode::OK, thread, headers)
        }
        Ok(None) => thread_not_found(headers),
        Err(_) => match threads_table_exists(pool).await {
            Ok(false) => thread_not_found(headers),
            Ok(true) | Err(()) => storage_failure(headers),
        },
    }
}

fn sanitize_thread(thread: &mut Value) {
    omit_invalid_metadata(thread);
    if let Some(thread) = thread.as_object_mut()
        && let Some(Value::Object(metadata)) = thread.get_mut("metadata")
    {
        for key in [
            "__scarlett_thread_branch",
            "__scarlett_thread_branch_parent",
            "__scarlett_thread_branch_state",
        ] {
            metadata.remove(key);
        }
        if metadata.is_empty() {
            thread.remove("metadata");
        }
    }
}

fn omit_invalid_metadata(thread: &mut Value) {
    if !thread.get("metadata").is_some_and(Value::is_object)
        && let Some(object) = thread.as_object_mut()
    {
        object.remove("metadata");
    }
}

async fn read_thread_by_id(
    pool: &PgPool,
    scope: &MemoryScope,
    thread_id: &str,
) -> Result<Option<Value>, ()> {
    memory_api::get_thread(pool, scope, thread_id)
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
    scope: &MemoryScope,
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
    let per_page = match value(query, "perPage") {
        Some("false") => None,
        raw => match parse_number(raw, 40) {
            Ok(number) => Some(number.clamp(1, 500)),
            Err(message) => return invalid_pagination(query, headers, message),
        },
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
    let include = match value(query, "include") {
        Some(raw) => match include_filter::parse_include_query(raw) {
            Ok(include) => include,
            Err(()) => return invalid_query_field(headers, "include"),
        },
        None => None,
    };
    let filter = match value(query, "filter") {
        Some(raw) => match include_filter::parse_filter_query(raw) {
            Ok(filter) => filter,
            Err(()) => return invalid_query_field(headers, "filter"),
        },
        None => None,
    };
    match load_messages(pool, scope, thread_id, resource_id, page, per_page, order, include, filter).await {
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
    scope: &MemoryScope,
    thread_id: &str,
    resource_id: Option<&str>,
    page: i64,
    per_page: Option<i64>,
    order: Order,
    include: Option<Vec<memory_api::IncludeSpec>>,
    filter: Option<include_filter::Filter>,
) -> Result<Option<Value>, MessageLoadError> {
    let thread = match memory_api::get_thread(pool, scope, thread_id).await {
        Ok(thread) => thread,
        Err(_) => return Err(MessageLoadError::Storage),
    };
    let Some(thread) = thread else {
        return Ok(None);
    };
    let owner = thread["resourceId"].as_str().unwrap_or_default().to_owned();
    if resource_id.is_some_and(|resource_id| resource_id != owner) {
        return Err(MessageLoadError::ResourceMismatch);
    }
    let all = branch::reachable_messages(pool, scope, thread_id)
        .await
        .map_err(|_| MessageLoadError::Storage)?;
    let filtered = match &filter {
        Some(filter) => include_filter::apply_filter(all.clone(), filter),
        None => all.clone(),
    };
    let total = filtered.len() as i64;
    let offset = per_page.map_or(0, |per_page| page.saturating_mul(per_page).max(0));
    let page_count = per_page.map_or(filtered.len(), |per_page| filtered.len().min(per_page as usize));
    let mut messages = match (order, per_page) {
        (_, None) => filtered,
        (Order::Asc, Some(per_page)) => filtered
            .into_iter()
            .skip(offset as usize)
            .take(per_page as usize)
            .collect(),
        (Order::Desc, Some(per_page)) => filtered
            .into_iter()
            .rev()
            .skip(offset as usize)
            .take(per_page as usize)
            .collect(),
    };
    if let Some(include) = include {
        let (mut included, elsewhere) = include_filter::lineage_windows(&all, include);
        if !elsewhere.is_empty() {
            let mut lineage_threads = vec![thread_id.to_owned()];
            for id in all.iter().filter_map(|message| message["threadId"].as_str()) {
                if !lineage_threads.iter().any(|known| known == id) {
                    lineage_threads.push(id.to_owned());
                }
            }
            included.extend(
                memory_api::include_messages(pool, scope, &owner, &elsewhere, &lineage_threads)
                    .await
                    .map_err(|_| MessageLoadError::Storage)?,
            );
        }
        messages = include_filter::apply_include_to_page(messages, included, matches!(order, Order::Desc));
    }
    Ok(Some(json!({
        "messages":messages,
        "uiMessages":null,
        "total":total,
        "page":page,
        "perPage":per_page.map_or(json!(false),|value|json!(value)),
        "hasMore":per_page.is_some_and(|_|offset.saturating_add(page_count as i64) < total)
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
    scope: &MemoryScope,
    path: &str,
    method: &axum::http::Method,
    query: &[QueryPair],
    body: Value,
    headers: &axum::http::HeaderMap,
) -> Response {
    if path == "/api/memory/observational-memory/buffer-status"
        && *method == axum::http::Method::POST
    {
        return observations::buffer(pool, scope, &body, headers).await;
    }
    let agent_id = value(query, "agentId");
    // agentId is required per route (contract sections 20/21/23); only the
    // branch and transfer routes accept an agent-less call (sections 15/19).
    // Gate by the exact route shape, never by path suffix.
    macro_rules! required_agent {
        () => {
            match agent_id {
                Some(agent_id) => agent_id,
                None => return invalid_agent_id(headers),
            }
        };
    }
    if path == "/api/memory/threads" && *method == axum::http::Method::POST {
        return create_thread(pool, scope, required_agent!(), &body, headers).await;
    }
    if path == "/api/memory/save-messages" && *method == axum::http::Method::POST {
        return save_messages(pool, scope, required_agent!(), &body, headers).await;
    }
    if path == "/api/memory/messages/delete" && *method == axum::http::Method::POST {
        let agent_id = required_agent!();
        if let Some(response) = agent_gate(pool, agent_id, headers).await {
            return response;
        }
        return delete_messages(pool, scope, &body, headers).await;
    }
    if let Some(suffix) = path.strip_prefix("/api/memory/threads/") {
        if let Some(thread_id) = suffix.strip_suffix("/working-memory")
            && *method == axum::http::Method::POST
        {
            if thread_id.is_empty() || thread_id.contains('/') {
                return native_json(StatusCode::NOT_FOUND, json!({"error":"Not found"}), headers);
            }
            let agent_id = required_agent!();
            if let Some(response) = agent_gate(pool, agent_id, headers).await {
                return response;
            }
            return update_working_memory(pool, scope, thread_id, agent_id, query, &body, headers)
                .await;
        }
        if let Some(thread_id) = suffix.strip_suffix("/branch")
            && *method == axum::http::Method::POST
        {
            if thread_id.is_empty() || thread_id.contains('/') {
                return native_json(StatusCode::NOT_FOUND, json!({"error":"Not found"}), headers);
            }
            if let Some(agent_id) = agent_id
                && let Some(response) = agent_gate(pool, agent_id, headers).await
            {
                return response;
            }
            return branch_thread(pool, scope, thread_id, &body, headers).await;
        }
        if let Some(thread_id) = suffix.strip_suffix("/clone")
            && *method == axum::http::Method::POST
        {
            if thread_id.is_empty() || thread_id.contains('/') {
                return native_json(StatusCode::NOT_FOUND, json!({"error":"Not found"}), headers);
            }
            let agent_id = required_agent!();
            if let Some(response) = agent_gate(pool, agent_id, headers).await {
                return response;
            }
            return clone_thread(
                pool,
                scope,
                thread_id,
                value(query, "resourceId"),
                &body,
                headers,
            )
            .await;
        }
        if let Some(thread_id) = suffix.strip_suffix("/transfer")
            && *method == axum::http::Method::POST
        {
            if thread_id.is_empty() || thread_id.contains('/') {
                return native_json(StatusCode::NOT_FOUND, json!({"error":"Not found"}), headers);
            }
            if let Some(agent_id) = agent_id
                && let Some(response) = agent_gate(pool, agent_id, headers).await
            {
                return response;
            }
            return transfer_thread(
                pool,
                scope,
                thread_id,
                value(query, "resourceId"),
                &body,
                headers,
            )
            .await;
        }
        if suffix.contains('/') {
            return native_json(StatusCode::NOT_FOUND, json!({"error":"Not found"}), headers);
        }
        if *method == axum::http::Method::PATCH {
            return update_thread(
                pool,
                scope,
                required_agent!(),
                suffix,
                query,
                &body,
                headers,
            )
            .await;
        }
        if *method == axum::http::Method::DELETE {
            let agent_id = required_agent!();
            if let Some(response) = agent_gate(pool, agent_id, headers).await {
                return response;
            }
            return delete_thread(pool, scope, suffix, value(query, "resourceId"), headers).await;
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
    if super::agents::agent_is_registered(agent_id) {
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

const RESERVED_THREAD_METADATA_KEYS: &[&str] = &[
    "__scarlett_thread_branch",
    "__scarlett_thread_branch_parent",
    "__scarlett_thread_branch_state",
    "memoryTokenLimiter",
];

fn server_owned_metadata_key(key: &str) -> bool {
    key == "permissionRules" || key == "toolGrants" || key.starts_with("sessionPreferences")
}

fn reserved_metadata_key<'a>(supplied: &'a Value, stored: Option<&Value>) -> Option<&'a str> {
    let metadata = supplied.as_object()?;
    RESERVED_THREAD_METADATA_KEYS.iter().copied().find(|key| {
        metadata.get(*key).is_some()
            && stored
                .and_then(Value::as_object)
                .and_then(|stored| stored.get(*key))
                != metadata.get(*key)
    })
}

pub(super) fn prepared_metadata(
    supplied: Option<&Value>,
    stored: Option<&Value>,
) -> Result<Option<Value>, String> {
    if let Some(key) = supplied.and_then(|value| reserved_metadata_key(value, stored)) {
        return Err(key.to_owned());
    }
    let carried = stored.and_then(Value::as_object).map(|stored| {
        stored
            .iter()
            .filter(|(key, _)| server_owned_metadata_key(key))
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect::<serde_json::Map<_, _>>()
    });
    if supplied.is_none() && carried.as_ref().is_none_or(serde_json::Map::is_empty) {
        return Ok(None);
    }
    let mut result = Value::Object(
        supplied
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default(),
    );
    if let Some(object) = result.as_object_mut() {
        object.retain(|key, _| !server_owned_metadata_key(key));
        if let Some(carried) = carried {
            object.extend(carried);
        }
    }
    Ok(Some(result))
}

fn reserved_metadata(headers: &axum::http::HeaderMap, key: &str) -> Response {
    native_json(
        StatusCode::CONFLICT,
        json!({"error":{"code":"BRANCH_MUTATION_CONFLICT","message":format!("Thread metadata key \"{key}\" is reserved for Scarlett-managed memory state.")}}),
        headers,
    )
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
    scope: &MemoryScope,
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
    let submitted_at = chrono::Utc::now();
    let timestamps: Vec<_> = prepared.iter().enumerate().map(|(index, message)| {
        message.created_at.is_none().then(|| {
            (submitted_at + chrono::Duration::microseconds(index as i64)).to_rfc3339()
        })
    }).collect();
    let rows: Vec<_> = prepared
        .iter()
        .zip(&timestamps)
        .map(|(message, timestamp)| NewMessage {
            id: &message.id,
            thread_id: message.thread_id,
            resource_id: message.resource_id,
            role: message.role,
            content: &message.content,
            created_at: message.created_at.or(timestamp.as_deref()),
        })
        .collect();
    match memory_api::save_messages(pool, scope, &rows).await {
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
        Err(MemoryError::BranchConflict) => native_json(
            StatusCode::CONFLICT,
            json!({"error":"BRANCH_MUTATION_CONFLICT: A message mutation cannot rewrite a referenced branch prefix."}),
            headers,
        ),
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

async fn delete_messages(
    pool: &PgPool,
    scope: &MemoryScope,
    body: &Value,
    headers: &axum::http::HeaderMap,
) -> Response {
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
    match memory_api::delete_messages(pool, scope, &ids).await {
        Ok(()) => native_json(
            StatusCode::OK,
            json!({"success":true,"message":format!("{count} message{} deleted successfully", if count == 1 { "" } else { "s" })}),
            headers,
        ),
        Err(MemoryError::MessageScope) => session_not_found(headers),
        Err(MemoryError::BranchConflict) => native_json(
            StatusCode::CONFLICT,
            json!({"error":"BRANCH_MUTATION_CONFLICT: Referenced branch-prefix messages cannot be deleted."}),
            headers,
        ),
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
#[path = "memory-branch-tests.rs"]
mod branch_tests;
#[cfg(test)]
#[path = "memory-mounted-message-tests.rs"]
mod mounted_message_tests;

#[cfg(test)]
pub(crate) mod scope_testing {
    use super::memory_scope::{MemoryPrincipal, trusted_scope};
    use std::sync::Arc;

    pub fn principal(org_id: &str, project_id: &str) -> Arc<dyn MemoryPrincipal> {
        trusted_scope(org_id, project_id)
    }
}
