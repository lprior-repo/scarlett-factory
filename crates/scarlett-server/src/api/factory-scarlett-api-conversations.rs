use axum::extract::Request;
use axum::http::{Extensions, HeaderMap, Method, StatusCode};
use axum::response::Response;
use serde_json::{Value, json};
use sqlx::Row;

use super::ProjectReads;
use super::factory_js_text::{JsValue, json_stringify, json_value};
use super::factory_scarlett_api_agent_generate::{RESERVED_QUEUE_THREAD_ERROR, queue_reserved};
use super::factory_scarlett_api_agents::{agent_is_registered, registry};
use super::factory_scarlett_api_auth::{
    BODY_LIMIT, payload_too_large, received_type, root_object_error,
};
use super::factory_scarlett_api_observability::media;
use super::factory_scarlett_api_stored_agents::hono_param;
use super::native_json;
use scarlett_runtime::pg::locale_order::id_collator;
use scarlett_runtime::pg::memory_threads::{
    MemoryThread, MemoryThreadError, NewMemoryThread, delete_thread_for_project,
    get_thread_for_project, save_thread_for_project, thread_exists,
};
use uuid::Uuid;

const PREFIX: &str = "/api/v1/conversations";
const ITEMS_SUFFIX: &str = "/items";
const ITEMS_LIMIT: i64 = 1000;
const ITEMS_BYTES: usize = 8 * 1024 * 1024;

#[derive(Clone)]
pub(super) struct ConversationScope(pub(super) String);

#[cfg(test)]
#[derive(Clone)]
pub(super) struct MountedPrincipal {
    pub org_id: String,
    pub projects: Vec<Uuid>,
}

#[cfg(test)]
fn project_unknown(headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::NOT_FOUND,
        json!({"error":"Project not found."}),
        headers,
    )
}

pub(super) async fn resolve_project(
    headers: &HeaderMap,
    extensions: &Extensions,
) -> Result<Uuid, Response> {
    #[cfg(not(test))]
    {
        let _ = extensions;
        Err(native_json(
            StatusCode::NOT_IMPLEMENTED,
            json!({
                "error":"Not implemented",
                "operation":"PROJECT_PRINCIPAL_RESOLUTION",
                "slice":"F2"
            }),
            headers,
        ))
    }
    #[cfg(test)]
    {
        resolve_mounted_project(headers, extensions).await
    }
}

#[cfg(test)]
async fn resolve_mounted_project(
    headers: &HeaderMap,
    extensions: &Extensions,
) -> Result<Uuid, Response> {
    let Some(value) = headers
        .get("x-scarlett-project")
        .and_then(|value| value.to_str().ok())
        .filter(|value| !value.is_empty())
    else {
        return Err(native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Select a project with X-Scarlett-Project."}),
            headers,
        ));
    };
    let Ok(project_id) = Uuid::parse_str(value) else {
        return Err(project_unknown(headers));
    };
    let Some(principal) = extensions.get::<MountedPrincipal>() else {
        return Err(native_json(
            StatusCode::NOT_IMPLEMENTED,
            json!({
                "error":"Not implemented",
                "operation":"PROJECT_PRINCIPAL_RESOLUTION",
                "slice":"F2"
            }),
            headers,
        ));
    };
    if !principal.projects.contains(&project_id) {
        return Err(project_unknown(headers));
    }
    let Some(pool) = extensions.get::<ProjectReads>() else {
        return Err(internal_error(headers));
    };
    match sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS (SELECT 1 FROM public.factory_projects WHERE org_id = $1 AND id = $2)",
    )
    .bind(&principal.org_id)
    .bind(project_id)
    .fetch_one(&pool.pool)
    .await
    {
        Ok(true) => Ok(project_id),
        Ok(false) => Err(project_unknown(headers)),
        Err(error) => {
            tracing::warn!(%error, "project lookup failed");
            Err(internal_error(headers))
        }
    }
}

pub(super) async fn dispatch(request: Request, path: &str) -> Response {
    let project_id = match resolve_project(request.headers(), request.extensions()).await {
        Ok(project_id) => project_id,
        Err(response) => return response,
    };
    let method = request.method().clone();
    if path == PREFIX {
        return match method {
            Method::POST => create(request, project_id).await,
            _ => not_found(request.headers()),
        };
    }
    let rest = match path.strip_prefix(&format!("{PREFIX}/")) {
        Some(rest) if !rest.is_empty() => rest,
        _ => return not_found(request.headers()),
    };
    let (id_segment, items) = match rest.strip_suffix(ITEMS_SUFFIX) {
        Some(id) => (id, true),
        None => (rest, false),
    };
    if id_segment.is_empty() || id_segment.contains('/') {
        return not_found(request.headers());
    }
    let conversation_id = hono_param(id_segment);
    match (method, items) {
        (Method::GET, true) => list_items(request, &conversation_id, project_id).await,
        (Method::GET, false) => fetch_thread(request, &conversation_id, project_id).await,
        (Method::DELETE, false) => remove_thread(request, &conversation_id, project_id).await,
        _ => not_found(request.headers()),
    }
}

async fn create(request: Request, project_id: Uuid) -> Response {
    let headers = request.headers().clone();
    let caller = context_resource(&request).map(str::to_owned);
    let Some(pool) = request
        .extensions()
        .get::<ProjectReads>()
        .map(|reads| reads.pool.clone())
    else {
        return internal_error(&headers);
    };
    let bytes = match axum::body::to_bytes(request.into_body(), BODY_LIMIT).await {
        Ok(bytes) => bytes,
        Err(_) => return payload_too_large(&headers),
    };
    let value = match media::parse(&headers, bytes).await {
        Ok(value) => value,
        Err(error) => return media::bad_request(&headers, error),
    };
    let Some(object) = value.as_ref().and_then(Value::as_object) else {
        return root_object_error(&headers, received_type(value.as_ref()));
    };
    let issues = body_issues(object);
    if !issues.is_empty() {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error": "Invalid request body", "issues": issues}),
            &headers,
        );
    }
    let agent_id = object.get("agent_id").and_then(Value::as_str).unwrap_or("");
    if agent_id.is_empty() {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error": "Agent ID is required"}),
            &headers,
        );
    }
    if !agent_is_registered(agent_id) {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error": format!("Agent with id {agent_id} not found")}),
            &headers,
        );
    }
    if agent_memory_resolution(agent_id) == Some("none") {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error": format!("Agent \"{agent_id}\" does not have memory configured")}),
            &headers,
        );
    }
    let conversation_id = object
        .get("conversation_id")
        .and_then(Value::as_str)
        .filter(|conversation_id| !conversation_id.is_empty());
    if conversation_id.is_some_and(queue_reserved) {
        return reserved_thread(&headers);
    }
    let thread_id = conversation_id
        .map(str::to_owned)
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let resource_id = caller.or_else(|| {
        object
            .get("resource_id")
            .and_then(Value::as_str)
            .map(str::to_owned)
    });
    let resource_id = resource_id.unwrap_or_else(|| thread_id.clone());
    let existing = match get_thread_for_project(
        &pool,
        conversation_id.unwrap_or(&thread_id),
        project_id,
    )
    .await
    {
        Ok(existing) => existing,
        Err(error) => return internal_error_message(&headers, &error.to_string()),
    };
    if existing.is_none() && conversation_id.is_some() {
        match thread_exists(&pool, &thread_id).await {
            Ok(true) => return conversation_exists(&headers),
            Ok(false) => {}
            Err(error) => return internal_error_message(&headers, &error.to_string()),
        }
    }
    if existing
        .as_ref()
        .is_some_and(|thread| !thread.resource_id.is_empty() && thread.resource_id != resource_id)
    {
        return ownership_denied(&headers);
    }
    let title = object.get("title").and_then(Value::as_str).unwrap_or("");
    let metadata = match prepared_metadata(
        object.get("metadata"),
        existing
            .as_ref()
            .and_then(|thread| thread.metadata.as_ref()),
    ) {
        Ok(metadata) => metadata,
        Err(key) => return reserved_metadata(&headers, key),
    };
    let now = format!("{:.3}", jiff::Timestamp::now());
    let saved = match save_thread_for_project(
        &pool,
        NewMemoryThread {
            id: &thread_id,
            resource_id: &resource_id,
            title,
            metadata: metadata.as_ref(),
            created_at: &now,
            updated_at: &now,
        },
        project_id,
    )
    .await
    {
        Ok(thread) => thread,
        Err(MemoryThreadError::ResourceMismatch { .. }) => return conversation_exists(&headers),
        Err(error) => return internal_error_message(&headers, &error.to_string()),
    };
    let thread = thread_json(&saved, false);
    native_json(
        StatusCode::OK,
        json!({"id": saved.id, "object": "conversation", "thread": thread}),
        &headers,
    )
}

async fn fetch_thread(request: Request, conversation_id: &str, project_id: Uuid) -> Response {
    let headers = request.headers().clone();
    let Some(pool) = request
        .extensions()
        .get::<ProjectReads>()
        .map(|reads| &reads.pool)
    else {
        return internal_error(&headers);
    };
    let thread = match get_thread_for_project(pool, conversation_id, project_id).await {
        Ok(Some(thread)) => thread,
        Ok(None) => {
            return native_json(
                StatusCode::NOT_FOUND,
                json!({"error": format!("Conversation {conversation_id} was not found")}),
                &headers,
            );
        }
        Err(error) => return internal_error_message(&headers, &error.to_string()),
    };
    if let Some(context_resource) = context_resource(&request)
        && !thread.resource_id.is_empty()
        && thread.resource_id != context_resource
    {
        return ownership_denied(&headers);
    }
    let body = thread_json(&thread, true);
    native_json(
        StatusCode::OK,
        json!({"id": thread.id, "object": "conversation", "thread": body}),
        &headers,
    )
}

async fn list_items(request: Request, conversation_id: &str, project_id: Uuid) -> Response {
    let headers = request.headers().clone();
    let Some(pool) = request
        .extensions()
        .get::<ProjectReads>()
        .map(|reads| &reads.pool)
    else {
        return internal_error(&headers);
    };
    let caller = context_resource(&request);
    let rows = match sqlx::query(
        r#"WITH page AS MATERIALIZED (
            SELECT t."resourceId" AS resource_id, m.id, m.content, m.role,
                   m."createdAt" AS ordered_at,
                   to_char(COALESCE(m."createdAtZ" AT TIME ZONE 'UTC', m."createdAt"), 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"') AS created_at
            FROM public.scarlett_threads t
            LEFT JOIN public.scarlett_messages m
                ON m.thread_id = t.id AND ($3::text IS NULL OR NULLIF(t."resourceId", '') IS NULL OR t."resourceId" = $3)
            WHERE t.id = $1 AND t.project_id = $5
            ORDER BY m."createdAt" ASC NULLS LAST, m.id ASC NULLS LAST
            LIMIT $2
        ), sized AS (
            SELECT *, sum(coalesce(octet_length(content), 0)::bigint + coalesce(octet_length(id), 0)) OVER () AS total_bytes FROM page
        )
        SELECT resource_id, id, CASE WHEN total_bytes <= $4 THEN content END AS content, role, created_at, (total_bytes > $4) AS too_large
        FROM sized ORDER BY ordered_at ASC NULLS LAST, id ASC NULLS LAST"#,
    )
    .bind(conversation_id)
    .bind(ITEMS_LIMIT)
    .bind(caller)
    .bind(ITEMS_BYTES as i64)
    .bind(project_id)
    .fetch_all(pool)
    .await
    {
        Ok(rows) => rows,
        Err(error) => return internal_error_message(&headers, &error.to_string()),
    };
    let mut resource_id: Option<String> = None;
    let mut messages: Vec<StoredMessage> = Vec::new();
    for row in rows {
        resource_id = match row.try_get::<Option<String>, _>("resource_id") {
            Ok(resource_id) => resource_id,
            Err(error) => return internal_error_message(&headers, &error.to_string()),
        };
        let id: Option<String> = match row.try_get("id") {
            Ok(id) => id,
            Err(error) => return internal_error_message(&headers, &error.to_string()),
        };
        let Some(id) = id else {
            continue;
        };
        match row.try_get::<bool, _>("too_large") {
            Ok(true) => return items_too_large(&headers),
            Ok(false) => {}
            Err(error) => return internal_error_message(&headers, &error.to_string()),
        }
        let content = match row.try_get::<String, _>("content") {
            Ok(content) => content,
            Err(error) => return internal_error_message(&headers, &error.to_string()),
        };
        let role = match row.try_get::<String, _>("role") {
            Ok(role) => role,
            Err(error) => return internal_error_message(&headers, &error.to_string()),
        };
        let created_at = match row.try_get::<String, _>("created_at") {
            Ok(created_at) => created_at,
            Err(error) => return internal_error_message(&headers, &error.to_string()),
        };
        messages.push(StoredMessage {
            id,
            content,
            role,
            created_at,
        });
    }
    let Some(resource_id) = resource_id else {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error": format!("Conversation {conversation_id} was not found")}),
            &headers,
        );
    };
    if let Some(context_resource) = caller
        && !resource_id.is_empty()
        && resource_id != context_resource
    {
        return ownership_denied(&headers);
    }
    let collator = match id_collator() {
        Ok(collator) => collator,
        Err(error) => return internal_error_message(&headers, &error.to_string()),
    };
    let collator = collator.as_borrowed();
    messages.sort_by(|left, right| {
        left.created_at
            .cmp(&right.created_at)
            .then_with(|| collator.compare(&left.id, &right.id))
    });
    let items = project_items(&messages);
    let first_id = items
        .first()
        .and_then(|item| item.get("id").cloned())
        .unwrap_or(Value::Null);
    let last_id = items
        .last()
        .and_then(|item| item.get("id").cloned())
        .unwrap_or(Value::Null);
    let body = json!({
        "object": "list",
        "data": items,
        "first_id": first_id,
        "last_id": last_id,
        "has_more": false,
    })
    .to_string();
    if body.len() > ITEMS_BYTES {
        return items_too_large(&headers);
    }
    super::native_raw_json(StatusCode::OK, body, &headers)
}

async fn remove_thread(request: Request, conversation_id: &str, project_id: Uuid) -> Response {
    let headers = request.headers().clone();
    let caller = context_resource(&request).map(str::to_owned);
    let Some(pool) = request
        .extensions()
        .get::<ProjectReads>()
        .map(|reads| reads.pool.clone())
    else {
        return internal_error(&headers);
    };
    let bytes = match axum::body::to_bytes(request.into_body(), BODY_LIMIT).await {
        Ok(bytes) => bytes,
        Err(_) => return payload_too_large(&headers),
    };
    if let Err(error) = media::parse(&headers, bytes).await {
        return media::bad_request(&headers, error);
    }
    if queue_reserved(conversation_id) {
        return reserved_thread(&headers);
    }
    match delete_thread_for_project(&pool, conversation_id, caller.as_deref(), project_id).await {
        Ok(true) => native_json(
            StatusCode::OK,
            json!({"id": conversation_id, "object": "conversation.deleted", "deleted": true}),
            &headers,
        ),
        Ok(false) => native_json(
            StatusCode::NOT_FOUND,
            json!({"error": format!("Conversation {conversation_id} was not found")}),
            &headers,
        ),
        Err(MemoryThreadError::ResourceDenied) => ownership_denied(&headers),
        Err(error) => internal_error_message(&headers, &error.to_string()),
    }
}

fn body_issues(object: &serde_json::Map<String, Value>) -> Vec<Value> {
    let mut issues = Vec::new();
    match object.get("agent_id") {
        None => issues.push(json!({
            "field": "agent_id",
            "message": "Invalid input: expected string, received undefined"
        })),
        Some(value) => push_string_issue(&mut issues, "agent_id", value),
    }
    for field in ["conversation_id", "resource_id", "title"] {
        if let Some(value) = object.get(field) {
            push_string_issue(&mut issues, field, value);
        }
    }
    if let Some(value) = object.get("metadata")
        && !value.is_object()
    {
        issues.push(json!({
                "field": "metadata",
                "message": format!("Invalid input: expected record, received {}", received_type(Some(value)))
            }));
    }
    issues
}

fn push_string_issue(issues: &mut Vec<Value>, field: &str, value: &Value) {
    if !value.is_string() {
        issues.push(json!({
            "field": field,
            "message": format!("Invalid input: expected string, received {}", received_type(Some(value)))
        }));
    }
}

fn agent_memory_resolution(agent_id: &str) -> Option<&'static str> {
    registry().get("memoryResolution")?.get(agent_id)?.as_str()
}

fn thread_json(thread: &MemoryThread, always_metadata: bool) -> Value {
    let mut object = serde_json::Map::new();
    object.insert("id".to_owned(), json!(thread.id));
    object.insert("resourceId".to_owned(), json!(thread.resource_id));
    object.insert("title".to_owned(), json!(thread.title));
    object.insert("createdAt".to_owned(), json!(thread.created_at));
    object.insert("updatedAt".to_owned(), json!(thread.updated_at));
    match thread.metadata.clone() {
        Some(metadata) => {
            object.insert("metadata".to_owned(), metadata);
        }
        None if always_metadata => {
            object.insert("metadata".to_owned(), Value::Null);
        }
        None => {}
    }
    Value::Object(object)
}

struct StoredMessage {
    id: String,
    content: String,
    role: String,
    created_at: String,
}

fn js_str_value(value: &JsValue) -> Option<String> {
    match value {
        JsValue::String(units) => Some(String::from_utf16_lossy(units)),
        _ => None,
    }
}

fn project_items(messages: &[StoredMessage]) -> Vec<Value> {
    if messages.is_empty() {
        return Vec::new();
    }
    let mut tool_result_call_ids = std::collections::HashSet::new();
    for message in messages.iter().filter(|message| message.role != "system") {
        let parts = content_parts(&message.content);
        for (index, part) in parts.iter().enumerate() {
            let Some(invocation) = tool_invocation(part) else {
                continue;
            };
            let call_id = invocation_call_id(&message.id, index, invocation);
            if message.role == "tool" && invocation.get("result").is_some() {
                tool_result_call_ids.insert(call_id);
            }
        }
    }
    let mut items = Vec::new();
    let mut emitted_calls = std::collections::HashSet::new();
    let mut emitted_results = std::collections::HashSet::new();
    for message in messages.iter().filter(|message| message.role != "system") {
        let parts = content_parts(&message.content);
        for (index, part) in parts.iter().enumerate() {
            let Some(invocation) = tool_invocation(part) else {
                continue;
            };
            let call_id = invocation_call_id(&message.id, index, invocation);
            let tool_name = invocation.get("toolName").and_then(js_str_value);
            if message.role == "assistant"
                && let Some(name) = tool_name.filter(|name| !name.is_empty())
                && !emitted_calls.contains(&call_id)
            {
                items.push(json!({
                    "id": call_id,
                    "type": "function_call",
                    "call_id": call_id,
                    "name": name,
                    "arguments": stringify_tool_arguments(invocation.get("args")),
                    "status": "completed",
                }));
                emitted_calls.insert(call_id.clone());
            }
            if let Some(result) = invocation.get("result")
                && !emitted_results.contains(&call_id)
                && (message.role == "tool" || !tool_result_call_ids.contains(&call_id))
            {
                items.push(json!({
                    "id": format!("{call_id}:output"),
                    "type": "function_call_output",
                    "call_id": call_id,
                    "output": stringify_tool_payload(result),
                }));
                emitted_results.insert(call_id.clone());
            }
        }
        let text = joined_text(&parts);
        let role = message.role.as_str();
        if matches!(role, "user" | "system" | "assistant") && !text.is_empty() {
            items.push(json!({
                "id": message.id,
                "type": "message",
                "role": role,
                "status": "completed",
                "content": [if role == "assistant" {
                    json!({"type": "output_text", "text": text, "annotations": [], "logprobs": []})
                } else {
                    json!({"type": "input_text", "text": text})
                }],
            }));
            continue;
        }
        if role == "assistant"
            && text.is_empty()
            && parts.iter().all(|part| tool_invocation(part).is_some())
        {
            continue;
        }
        if role == "tool" {
            continue;
        }
    }
    items
}

fn content_parts(content: &str) -> Vec<JsValue> {
    match json_value(content.as_bytes()) {
        Ok(value @ JsValue::Object(_)) => {
            let is_v2 = value
                .get("format")
                .is_some_and(|field| matches!(field, JsValue::Number(number) if *number == 2.0));
            if is_v2 {
                return value
                    .get("parts")
                    .and_then(|field| match field {
                        JsValue::Array(items) => Some(
                            items
                                .iter()
                                .filter(|part| matches!(part, JsValue::Object(_)))
                                .cloned()
                                .collect(),
                        ),
                        _ => None,
                    })
                    .unwrap_or_default();
            }
            Vec::new()
        }
        Ok(text_part @ JsValue::String(_)) => vec![text_part],
        Ok(_) => Vec::new(),
        Err(_) => vec![JsValue::String(content.encode_utf16().collect())],
    }
}

fn tool_invocation(part: &JsValue) -> Option<&JsValue> {
    let part_type = part.get("type").and_then(js_str_value);
    if part_type.as_deref() != Some("tool-invocation") {
        return None;
    }
    part.get("toolInvocation")
        .filter(|value| matches!(value, JsValue::Object(_)))
}

fn invocation_call_id(message_id: &str, index: usize, invocation: &JsValue) -> String {
    invocation
        .get("toolCallId")
        .and_then(js_str_value)
        .unwrap_or_else(|| format!("{message_id}:{index}"))
}

fn joined_text(parts: &[JsValue]) -> String {
    parts
        .iter()
        .filter_map(|part| match part {
            JsValue::String(units) => Some(String::from_utf16_lossy(units)),
            JsValue::Object(_) => {
                let kind = part.get("type").and_then(js_str_value);
                if kind.as_deref() == Some("text") {
                    part.get("text").and_then(js_str_value)
                } else {
                    None
                }
            }
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("")
}

fn stringify_tool_arguments(value: Option<&JsValue>) -> String {
    if let Some(raw) = value
        .and_then(|value| value.get("__raw"))
        .and_then(js_str_value)
    {
        return raw;
    }
    match value {
        None | Some(JsValue::Null) => "{}".to_owned(),
        Some(other) => stringify_tool_payload(other),
    }
}

fn stringify_tool_payload(value: &JsValue) -> String {
    match value {
        JsValue::String(units) => String::from_utf16_lossy(units),
        JsValue::Null => "null".to_owned(),
        other => json_stringify(other),
    }
}

fn prepared_metadata(
    supplied: Option<&Value>,
    stored: Option<&Value>,
) -> Result<Option<Value>, &'static str> {
    const RESERVED: [&str; 4] = [
        "__mastra_thread_branch",
        "__mastra_thread_branch_parent",
        "__mastra_thread_branch_state",
        "memoryTokenLimiter",
    ];
    let supplied = supplied.and_then(Value::as_object);
    if let Some(metadata) = supplied {
        for key in RESERVED {
            if metadata.contains_key(key)
                && stored
                    .and_then(Value::as_object)
                    .and_then(|stored| stored.get(key))
                    != metadata.get(key)
            {
                return Err(key);
            }
        }
    }
    let carried = stored.and_then(Value::as_object).map(|stored| {
        stored
            .iter()
            .filter(|(key, _)| {
                key.as_str() == "permissionRules"
                    || key.as_str() == "toolGrants"
                    || key.starts_with("sessionPreferences")
            })
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect::<serde_json::Map<_, _>>()
    });
    if supplied.is_none() && carried.as_ref().is_none_or(serde_json::Map::is_empty) {
        return Ok(None);
    }
    let mut result = Value::Object(supplied.cloned().unwrap_or_default());
    if let Some(object) = result.as_object_mut() {
        object.retain(|key, _| {
            key != "permissionRules"
                && key != "toolGrants"
                && !key.starts_with("sessionPreferences")
        });
        if let Some(carried) = carried {
            object.extend(carried);
        }
    }
    Ok(Some(result))
}

fn reserved_metadata(headers: &HeaderMap, key: &str) -> Response {
    native_json(
        StatusCode::CONFLICT,
        json!({"error":{"code":"BRANCH_MUTATION_CONFLICT","message":format!("Thread metadata key \"{key}\" is reserved for Mastra-managed memory state.")}}),
        headers,
    )
}

fn conversation_exists(headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::CONFLICT,
        json!({"error":{"code":"BRANCH_MUTATION_CONFLICT","message":"A conversation with the requested ID already exists."}}),
        headers,
    )
}

fn context_resource(request: &Request) -> Option<&str> {
    request
        .extensions()
        .get::<ConversationScope>()
        .map(|scope| scope.0.as_str())
        .filter(|resource| !resource.is_empty())
}

fn reserved_thread(headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::CONFLICT,
        json!({"error": RESERVED_QUEUE_THREAD_ERROR}),
        headers,
    )
}

fn items_too_large(headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::SERVICE_UNAVAILABLE,
        json!({"error": "Conversation items exceed the response budget"}),
        headers,
    )
}

fn ownership_denied(headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::FORBIDDEN,
        json!({"error": "Access denied: thread belongs to a different resource"}),
        headers,
    )
}

fn internal_error(headers: &HeaderMap) -> Response {
    internal_error_message(headers, "Internal Server Error")
}

fn internal_error_message(headers: &HeaderMap, message: &str) -> Response {
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error": message}),
        headers,
    )
}

fn not_found(headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::NOT_FOUND,
        json!({"error": "Not found"}),
        headers,
    )
}
