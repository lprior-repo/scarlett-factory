use axum::extract::Request;
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::Response;
use serde_json::{Value, json};
use sqlx::Row;

use super::ProjectReads;
use super::factory_mastra_api_agents::{agent_is_registered, registry};
use super::factory_mastra_api_auth::{
    BODY_LIMIT, parse_json_body, payload_too_large, received_type, root_object_error,
};
use super::factory_mastra_api_stored_agents::hono_routed_path;
use super::native_json;
use mastra_pg::memory_threads::{
    MemoryThread, MemoryThreadError, NewMemoryThread, delete_thread, get_thread_by_id, save_thread,
};

const PREFIX: &str = "/api/v1/conversations";
const ITEMS_SUFFIX: &str = "/items";
const ITEMS_LIMIT: i64 = 1000;

pub(super) async fn dispatch(request: Request, path: &str) -> Response {
    let method = request.method().clone();
    if path == PREFIX {
        return match method {
            Method::POST => create(request).await,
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
    let conversation_id = hono_routed_path(id_segment);
    match (method, items) {
        (Method::GET, true) => list_items(request, &conversation_id).await,
        (Method::GET, false) => fetch_thread(request, &conversation_id).await,
        (Method::DELETE, false) => remove_thread(request, &conversation_id).await,
        _ => not_found(request.headers()),
    }
}

async fn create(request: Request) -> Response {
    let headers = request.headers().clone();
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
    let value = match parse_json_body(&headers, &bytes) {
        Ok(value) => value,
        Err(response) => return response,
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
    let agent_id = object
        .get("agent_id")
        .and_then(Value::as_str)
        .unwrap_or("");
    if agent_id.is_empty() {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error": "Agent ID is required"}),
            &headers,
        );
    }
    if !agent_is_registered(agent_id) && !stored_agent_exists(&pool, agent_id).await {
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
    let thread_id = object
        .get("conversation_id")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let resource_id = object
        .get("resource_id")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| thread_id.clone());
    let title = object.get("title").and_then(Value::as_str).unwrap_or("");
    let metadata = object.get("metadata");
    let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let saved = match save_thread(
        &pool,
        NewMemoryThread {
            id: &thread_id,
            resource_id: &resource_id,
            title,
            metadata,
            created_at: &now,
            updated_at: &now,
        },
        None,
    )
    .await
    {
        Ok(thread) => thread,
        Err(MemoryThreadError::ResourceMismatch { thread_id }) => {
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error": format!("Thread {thread_id} already exists and belongs to a different resource. Use updateThreadResourceId to move a thread and its messages to another resource.")}),
                &headers,
            );
        }
        Err(error) => return internal_error_message(&headers, &error.to_string()),
    };
    let thread = thread_json(&saved, false);
    native_json(
        StatusCode::OK,
        json!({"id": saved.id, "object": "conversation", "thread": thread}),
        &headers,
    )
}

async fn fetch_thread(request: Request, conversation_id: &str) -> Response {
    let headers = request.headers().clone();
    let Some(pool) = request.extensions().get::<ProjectReads>().map(|reads| &reads.pool) else {
        return internal_error(&headers);
    };
    let thread = match get_thread_by_id(pool, conversation_id, None).await {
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
    // Canonical requests carry no trusted mastra__resourceId, so the original
    // validateThreadOwnership 403 path cannot fire here.
    let body = thread_json(&thread, true);
    native_json(
        StatusCode::OK,
        json!({"id": thread.id, "object": "conversation", "thread": body}),
        &headers,
    )
}

async fn list_items(request: Request, conversation_id: &str) -> Response {
    let headers = request.headers().clone();
    let Some(pool) = request.extensions().get::<ProjectReads>().map(|reads| &reads.pool) else {
        return internal_error(&headers);
    };
    match get_thread_by_id(pool, conversation_id, None).await {
        Ok(None) => {
            return native_json(
                StatusCode::NOT_FOUND,
                json!({"error": format!("Conversation {conversation_id} was not found")}),
                &headers,
            );
        }
        Ok(Some(_)) => {}
        Err(error) => return internal_error_message(&headers, &error.to_string()),
    }
    let rows = match sqlx::query(
        r#"SELECT id, content, role FROM public.mastra_messages
           WHERE thread_id = $1 ORDER BY "createdAt" ASC, "id" ASC LIMIT $2"#,
    )
    .bind(conversation_id)
    .bind(ITEMS_LIMIT)
    .fetch_all(pool)
    .await
    {
        Ok(rows) => rows,
        Err(error) => return internal_error_message(&headers, &error.to_string()),
    };
    let messages: Vec<StoredMessage> = rows
        .iter()
        .filter_map(|row| {
            Some(StoredMessage {
                id: row.try_get::<String, _>("id").ok()?,
                content: row.try_get::<String, _>("content").ok()?,
                role: row.try_get::<String, _>("role").ok()?,
            })
        })
        .collect();
    let items = project_items(&messages);
    let first_id = items
        .first()
        .and_then(|item| item.get("id").cloned())
        .unwrap_or(Value::Null);
    let last_id = items
        .last()
        .and_then(|item| item.get("id").cloned())
        .unwrap_or(Value::Null);
    native_json(
        StatusCode::OK,
        json!({
            "object": "list",
            "data": items,
            "first_id": first_id,
            "last_id": last_id,
            "has_more": false,
        }),
        &headers,
    )
}

async fn remove_thread(request: Request, conversation_id: &str) -> Response {
    let headers = request.headers().clone();
    let Some(pool) = request.extensions().get::<ProjectReads>().map(|reads| &reads.pool) else {
        return internal_error(&headers);
    };
    match get_thread_by_id(pool, conversation_id, None).await {
        Ok(None) => {
            return native_json(
                StatusCode::NOT_FOUND,
                json!({"error": format!("Conversation {conversation_id} was not found")}),
                &headers,
            );
        }
        Ok(Some(_)) => {}
        Err(error) => return internal_error_message(&headers, &error.to_string()),
    }
    match delete_thread(pool, conversation_id).await {
        Ok(()) => native_json(
            StatusCode::OK,
            json!({"id": conversation_id, "object": "conversation.deleted", "deleted": true}),
            &headers,
        ),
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
    if let Some(value) = object.get("metadata") {
        if !value.is_object() {
            issues.push(json!({
                "field": "metadata",
                "message": format!("Invalid input: expected record, received {}", received_type(Some(value)))
            }));
        }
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

async fn stored_agent_exists(pool: &sqlx::PgPool, agent_id: &str) -> bool {
    match sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM public.mastra_agents WHERE id = $1)",
    )
    .bind(agent_id)
    .fetch_one(pool)
    .await
    {
        Ok(present) => present,
        Err(_) => false,
    }
}

fn agent_memory_resolution(agent_id: &str) -> Option<&'static str> {
    registry()
        .get("memoryResolution")?
        .get(agent_id)?
        .as_str()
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
}

fn project_items(messages: &[StoredMessage]) -> Vec<Value> {
    if messages.is_empty() {
        return Vec::new();
    }
    let mut tool_result_call_ids = std::collections::HashSet::new();
    for message in messages {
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
    for message in messages {
        let parts = content_parts(&message.content);
        for (index, part) in parts.iter().enumerate() {
            let Some(invocation) = tool_invocation(part) else {
                continue;
            };
            let call_id = invocation_call_id(&message.id, index, invocation);
            let tool_name = invocation.get("toolName").and_then(Value::as_str);
            if message.role == "assistant" {
                if let Some(name) = tool_name {
                    if !emitted_calls.contains(&call_id) {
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
                }
            }
            if let Some(result) = invocation.get("result") {
                if !emitted_results.contains(&call_id)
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
        if role == "assistant" && text.is_empty() && parts.iter().all(|part| tool_invocation(part).is_some()) {
            continue;
        }
        if role == "tool" {
            continue;
        }
    }
    items
}

fn content_parts(content: &str) -> Vec<Value> {
    match serde_json::from_str::<Value>(content) {
        Ok(Value::Object(map)) => map
            .get("parts")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default(),
        _ => Vec::new(),
    }
}

fn tool_invocation(part: &Value) -> Option<&Value> {
    let part = part.as_object()?;
    if part.get("type").and_then(Value::as_str) != Some("tool-invocation") {
        return None;
    }
    part.get("toolInvocation").filter(|value| value.is_object())
}

fn invocation_call_id(message_id: &str, index: usize, invocation: &Value) -> String {
    invocation
        .get("toolCallId")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| format!("{message_id}:{index}"))
}

fn joined_text(parts: &[Value]) -> String {
    parts
        .iter()
        .filter(|part| part.get("type").and_then(Value::as_str) == Some("text"))
        .filter_map(|part| part.get("text").and_then(Value::as_str))
        .collect::<Vec<_>>()
        .join("")
}

fn stringify_tool_arguments(value: Option<&Value>) -> String {
    if let Some(Value::Object(map)) = value {
        if let Some(raw) = map.get("__raw").and_then(Value::as_str) {
            return raw.to_owned();
        }
    }
    match value {
        None | Some(Value::Null) => "{}".to_owned(),
        Some(other) => stringify_tool_payload(other),
    }
}

fn stringify_tool_payload(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => "null".to_owned(),
        other => js_stringify(other),
    }
}

fn js_stringify(value: &Value) -> String {
    match value {
        Value::Number(number) => {
            if let Some(integer) = number.as_i64() {
                integer.to_string()
            } else if let Some(float) = number.as_f64() {
                if float.is_finite() && float.fract() == 0.0 && float.abs() < 9.007199254740992e15 {
                    format!("{}", float as i64)
                } else {
                    format!("{float}")
                }
            } else {
                String::new()
            }
        }
        other => serde_json::to_string(other).unwrap_or_default(),
    }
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