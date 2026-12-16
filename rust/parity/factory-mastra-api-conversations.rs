use axum::extract::Request;
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::Response;
use serde_json::{Value, json};
use sqlx::Row;

use super::ProjectReads;
use super::factory_mastra_api_agents::{agent_is_registered, registry};
use super::factory_mastra_api_auth::{
    parse_json_body, payload_too_large, received_type, root_object_error,
};
use super::factory_mastra_api_stored_agents::hono_param;
use super::factory_router::BODY_LIMIT;
use super::native_json;
use mastra_pg::locale_order::id_collator;
use mastra_pg::memory_threads::{
    MemoryThread, MemoryThreadError, NewMemoryThread, delete_thread_locked, get_thread_by_id,
    save_thread,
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
    let conversation_id = hono_param(id_segment);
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
    let thread_id = object
        .get("conversation_id")
        .and_then(Value::as_str)
        .filter(|conversation_id| !conversation_id.is_empty())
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
    let rows = match sqlx::query(
        r#"SELECT s.thread_exists,
                  m.id, m.content, m.role,
                  to_char(COALESCE(m."createdAtZ" AT TIME ZONE 'UTC', m."createdAt"), 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"') AS created_at
          FROM (SELECT EXISTS(SELECT 1 FROM public.mastra_threads t WHERE t.id = $1) AS thread_exists) AS s
           LEFT JOIN public.mastra_messages m ON m.thread_id = $1
           ORDER BY m."createdAt" ASC NULLS LAST, m.id ASC NULLS LAST
           LIMIT $2"#,
    )
    .bind(conversation_id)
    .bind(ITEMS_LIMIT)
    .fetch_all(pool)
    .await
    {
        Ok(rows) => rows,
        Err(error) => return internal_error_message(&headers, &error.to_string()),
    };
    let mut thread_exists = false;
    let mut messages: Vec<StoredMessage> = Vec::new();
    for row in rows {
        thread_exists |= match row.try_get::<bool, _>("thread_exists") {
            Ok(exists) => exists,
            Err(error) => return internal_error_message(&headers, &error.to_string()),
        };
        let id: Option<String> = match row.try_get("id") {
            Ok(id) => id,
            Err(error) => return internal_error_message(&headers, &error.to_string()),
        };
        let Some(id) = id else {
            continue;
        };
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
        messages.push(StoredMessage { id, content, role, created_at });
    }
    if !thread_exists {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error": format!("Conversation {conversation_id} was not found")}),
            &headers,
        );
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
    if let Err(response) = parse_json_body(&headers, &bytes) {
        return response;
    }
    match delete_thread_locked(&pool, conversation_id).await {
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
    created_at: String,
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
                if let Some(name) = tool_name.filter(|name| !name.is_empty()) {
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

/// Mirrors mastra-pg `listed()`: format-2 documents keep their parts; anything
/// else becomes a single text part (parsed string content or the raw text).
fn content_parts(content: &str) -> Vec<Value> {
    let parsed = serde_json::from_str::<Value>(content).ok();
    let is_v2 = parsed
        .as_ref()
        .and_then(|value| value.get("format"))
        .and_then(Value::as_f64)
        == Some(2.0);
    if is_v2 {
        return parsed
            .as_ref()
            .and_then(|value| value.get("parts"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
    }
    match parsed {
        Some(Value::String(text)) => vec![json!({"type": "text", "text": text})],
        None => vec![json!({"type": "text", "text": content})],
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

/// JSON.stringify semantics: integer-like object keys sort numerically first,
/// remaining keys keep insertion order; whole floats print without decimals.
fn js_stringify(value: &Value) -> String {
    match value {
        Value::Number(number) => number_js(number),
        Value::String(text) => js_quote(text),
        Value::Array(items) => format!(
            "[{}]",
            items.iter().map(js_stringify).collect::<Vec<_>>().join(",")
        ),
        Value::Object(map) => {
            let mut integer_keys: Vec<(i128, &String)> = Vec::new();
            let mut ordered_keys: Vec<(&String, &Value)> = Vec::new();
            for (key, entry) in map {
                match js_integer_key(key) {
                    Some(index) => integer_keys.push((index, key)),
                    None => ordered_keys.push((key, entry)),
                }
            }
            integer_keys.sort_by_key(|(index, _)| *index);
            let mut parts: Vec<String> = integer_keys
                .into_iter()
                .map(|(_, key)| {
                    let entry = &map[key];
                    format!("{}:{}", js_quote(key), js_stringify(entry))
                })
                .collect();
            parts.extend(ordered_keys.into_iter().map(|(key, entry)| {
                format!("{}:{}", js_quote(key), js_stringify(entry))
            }));
            format!("{{{}}}", parts.join(","))
        }
        Value::Null => "null".to_owned(),
        Value::Bool(flag) => {
            if *flag { "true".to_owned() } else { "false".to_owned() }
        }
    }
}

fn number_js(number: &serde_json::Number) -> String {
    if let Some(integer) = number.as_i64() {
        return integer.to_string();
    }
    match number.as_f64() {
        Some(float) if float.is_finite() && float.fract() == 0.0 && float.abs() < 9.007199254740992e15 => {
            format!("{}", float as i64)
        }
        Some(float) => format!("{float}"),
        None => String::new(),
    }
}

fn js_quote(text: &str) -> String {
    serde_json::Value::String(text.to_owned()).to_string()
}

fn js_integer_key(key: &str) -> Option<i128> {
    if key.is_empty() || !key.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    if key.len() > 1 && key.starts_with('0') {
        return None;
    }
    key.parse::<i128>().ok()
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