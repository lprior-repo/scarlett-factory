use axum::{http::StatusCode, response::Response};
use mastra_pg::mastra_memory::{self, Order};
use serde_json::{Value, json};
use sqlx::{PgPool, Row};

use super::super::factory_mastra_api_agents::{agent_is_registered, registry};
use super::super::native_json;
use super::{agent_gate, issue, storage_failure};

const INVALID_QUERY: &str = "Invalid query parameters";
const SESSION_NOT_FOUND: &str = "Session not found";
const AGENT_NOT_FOUND: &str = "Agent not found";
const MEMORY_NOT_INITIALIZED: &str = "Memory is not initialized";
const EMBEDDER_ERROR: &str =
    "Tried to embed message content but this Memory instance doesn't have an attached embedder.";
const DEFAULT_LAST_MESSAGES: f64 = 10.0;
const CONTEXT_PER_PAGE: i64 = 10;
const VIEWER_ORG_ID: &str = "local";
const VIEWER_USER_ID: &str = "local";
const LEGACY_SYSTEM_REMINDER_KEY: &str = "dynamicAgentsMdReminder";

/// Parity with `SEARCH_MEMORY_ROUTE` in `@mastra/server/dist/memory-DxnBHWL1.js:1836-2010`,
/// reached through the factory session-access guard
/// (`@mastra/factory/dist/routes/session-access.js:112-192`) and the memory recall engine
/// (`@mastra/memory/dist/src-CHDmfrJu.js:41655-41835`).
///
/// The configured code-agent carries `semanticRecall: false` defaults, so the reachable path is
/// resource-scoped text search over the newest thread of the guard-derived resource. A truthy
/// `semanticRecall` falls through to the embedder-missing 500 because the factory wires PgVector
/// memory without an embedder. Stored agents additionally pass the native
/// `assertReadAccess` authorship gate; the registry `memoryResolution: "none"` agent yields the
/// native `Memory is not initialized` 400.
pub(super) async fn memory_search(
    pool: &PgPool,
    query: &[(std::borrow::Cow<'_, str>, std::borrow::Cow<'_, str>)],
    headers: &axum::http::HeaderMap,
) -> Response {
    // --- session-access guard (runs before route dispatch) -------------------------
    let resource_query = first_value(query, "resourceId");
    let effective_resource_id = match resource_query.filter(|value| !value.is_empty()) {
        Some(value) => value,
        None => VIEWER_USER_ID,
    };
    match can_reach_resource(pool, effective_resource_id).await {
        Ok(true) => {}
        Ok(false) => return native_json(StatusCode::NOT_FOUND, json!({"error":SESSION_NOT_FOUND}), headers),
        Err(()) => return storage_failure(headers),
    }

    // --- zod query parse (schema shape order) ------------------------------------
    // normalizeQueryParams replica: bracket keys collapse into a JSON string under the
    // parent only when no direct key exists; repeated direct keys become an array.
    let normalized = normalize_query(query);
    let mut issues: Vec<Value> = Vec::new();
    let agent_id = required_string(&normalized, "agentId", &mut issues);
    let search_query = required_string(&normalized, "searchQuery", &mut issues);
    let _resource_id = required_string(&normalized, "resourceId", &mut issues);

    let mut limit: f64 = 20.0;
    match norm_get(&normalized, "limit") {
        None => {}
        Some(QueryVal::Str(raw)) => limit = js_number(raw).unwrap_or(f64::NAN),
        Some(QueryVal::Arr(values)) => {
            let joined = values.join(",");
            limit = js_number(&joined).unwrap_or(f64::NAN);
        }
    }
    if limit.is_nan() {
        issues.push(issue("limit", "Invalid input: expected number, received NaN"));
    }

    let mut memory_config: Option<Value> = None;
    match norm_get(&normalized, "memoryConfig") {
        None => {}
        Some(QueryVal::Arr(_)) => {
            issues.push(issue("memoryConfig", "Invalid input: expected record, received array"));
        }
        Some(QueryVal::Str(raw)) => memory_config = match serde_json::from_str::<Value>(raw) {
            Ok(object @ Value::Object(_)) => Some(object),
            Ok(other) => {
                issues.push(issue(
                    "memoryConfig",
                    &format!("Invalid input: expected record, received {}", zod_record_type(&other)),
                ));
                None
            }
            Err(_) => {
                issues.push(issue("memoryConfig", "Invalid input: expected record, received string"));
                None
            }
        },
    }

    let thread_id = match norm_get(&normalized, "threadId") {
        None => None,
        Some(QueryVal::Str(raw)) => Some(raw.clone()),
        Some(QueryVal::Arr(_)) => {
            issues.push(issue("threadId", "Invalid input: expected string, received array"));
            None
        }
    };

    if !issues.is_empty() {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":INVALID_QUERY,"issues":issues}),
            headers,
        );
    }

    // --- validateBody (searchQuery first; effectiveResourceId is always truthy) ---
    if search_query.is_empty() {
        return argument_required(headers, "searchQuery");
    }

    // --- agent resolution + authorship ------------------------------------------
    let registered = agent_is_registered(&agent_id);
    if let Some(response) = agent_gate(pool, &agent_id, headers).await {
        return response;
    }
    if !registered {
        match stored_agent_readable(pool, &agent_id, effective_resource_id).await {
            Ok(true) => {}
            Ok(false) => return native_json(StatusCode::NOT_FOUND, json!({"error":AGENT_NOT_FOUND}), headers),
            Err(()) => return storage_failure(headers),
        }
    } else if registry_memory_resolution_none(&agent_id) {
        return native_json(StatusCode::BAD_REQUEST, json!({"error":MEMORY_NOT_INITIALIZED}), headers);
    }

    // --- merged thread config (agent defaults deep-merged with memoryConfig) -----
    let config = memory_config.clone().unwrap_or_default();
    let last_messages = config.get("lastMessages").cloned().unwrap_or(json!(DEFAULT_LAST_MESSAGES));
    let semantic_recall = config.get("semanticRecall").cloned().unwrap_or(json!(false));
    let message_history = config.get("messageHistory").cloned();

    let has_semantic_recall = is_truthy(&semantic_recall);
    let resource_scope = match &semantic_recall {
        Value::Object(map) => map.get("scope").and_then(Value::as_str).is_none_or(|scope| scope != "thread"),
        _ => true,
    };
    let (before_range, after_range) = context_ranges(&semantic_recall);

    // --- gate: no history and no semantic recall yields the scope-less empty -----
    let gate_open = !matches!(last_messages, Value::Bool(false))
        && (is_truthy(&last_messages) || message_history.as_ref().is_some_and(is_truthy));
    if !gate_open && !has_semantic_recall {
        return native_json(StatusCode::OK, json!({"results":[],"count":0,"query":search_query}), headers);
    }

    // --- effective thread resolution --------------------------------------------
    let effective_thread_id = thread_id.as_deref();
    if let Some(thread_id_value) = effective_thread_id
        && !resource_scope
    {
        match fetch_thread_resource(pool, thread_id_value).await {
            Ok(None) => return search_empty(headers, &search_query, resource_scope, has_semantic_recall),
            Ok(Some(thread_resource)) => {
                if thread_resource.as_deref().is_some_and(|rid| rid != effective_resource_id) {
                    return native_json(
                        StatusCode::FORBIDDEN,
                        json!({"error":"Access denied: thread belongs to a different resource"}),
                        headers,
                    );
                }
            }
            Err(()) => return storage_failure(headers),
        }
    }

    let search_thread_id = match effective_thread_id {
        Some(value) => value.to_owned(),
        None => match newest_thread_id(pool, effective_resource_id).await {
            Ok(Some(thread_id)) => thread_id,
            Ok(None) => return search_empty(headers, &search_query, resource_scope, has_semantic_recall),
            Err(()) => return storage_failure(headers),
        },
    };

    // --- recall: normalize message history -------------------------------------
    let history = match normalize_history(&last_messages, message_history.as_ref()) {
        Ok(history) => history,
        Err(message) => return error_response(headers, StatusCode::INTERNAL_SERVER_ERROR, &message),
    };
    let history_disabled = !history.enabled;
    let vector_search_string = if has_semantic_recall && !search_query.is_empty() {
        Some(search_query.clone())
    } else {
        None
    };
    // The factory always attaches PgVector, so a disabled history with no semantic recall
    // short-circuits to the scoped empty shape; semantic recall reaches the embedder 500.
    if history_disabled && (!has_semantic_recall || vector_search_string.is_none()) {
        return search_empty(headers, &search_query, resource_scope, has_semantic_recall);
    }

    // --- recall: thread ownership (resource-scoped recall is off by default) -----
    let resource_scope_recall = match &semantic_recall {
        Value::Object(map) => map.get("scope").and_then(Value::as_str).is_some_and(|scope| scope != "thread"),
        Value::Bool(true) => true,
        _ => false,
    };
    if !resource_scope_recall {
        match fetch_thread_resource(pool, &search_thread_id).await {
            Ok(None) => {
                return error_response(
                    headers,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    &format!("No thread found with id {search_thread_id}"),
                )
            }
            Ok(Some(thread_resource)) => {
                if thread_resource.as_deref() != Some(effective_resource_id) {
                    let queried = thread_resource.as_deref().unwrap_or("null");
                    return error_response(
                        headers,
                        StatusCode::INTERNAL_SERVER_ERROR,
                        &format!(
                            "Thread with id {search_thread_id} is for resource with id {queried} but resource {effective_resource_id} was queried."
                        ),
                    );
                }
            }
            Err(()) => return storage_failure(headers),
        }
    }

    // --- semantic recall reaches the missing embedder ---------------------------
    if has_semantic_recall {
        return error_response(headers, StatusCode::INTERNAL_SERVER_ERROR, EMBEDDER_ERROR);
    }

    // --- text recall: newest perPage, reversed to ascending ---------------------
    let per_page = match history_per_page(&last_messages) {
        Ok(value) => value,
        Err(()) => return storage_failure(headers),
    };
    let messages = match mastra_memory::list_messages(
        pool,
        &search_thread_id,
        effective_resource_id,
        0,
        per_page,
        Order::Desc,
    )
    .await
    {
        Ok(mut messages) => {
            messages.reverse();
            messages
        }
        Err(_) => return storage_failure(headers),
    };
    let messages = filter_recall_messages(messages);
    if messages.is_empty() {
        return search_empty(headers, &search_query, resource_scope, has_semantic_recall);
    }

    // --- thread title (resource-agnostic getThreadById) -------------------------
    let thread_title = match fetch_thread_title(pool, &search_thread_id).await {
        Ok(title) => title.flatten().unwrap_or_else(|| search_thread_id.clone()),
        Err(()) => return storage_failure(headers),
    };

    // --- context window recall (no resource filter, defaults) -------------------
    let context_messages = match list_thread_messages_unscoped(pool, &search_thread_id, CONTEXT_PER_PAGE).await {
        Ok(mut messages) => {
            messages.reverse();
            filter_recall_messages(messages)
        }
        Err(()) => return storage_failure(headers),
    };

    let mut results: Vec<Value> = Vec::with_capacity(messages.len());
    for message in &messages {
        let message_id = message.get("id").and_then(Value::as_str).unwrap_or_default().to_owned();
        let mut result = json!({
            "id":message_id,
            "role":message.get("role").and_then(Value::as_str).unwrap_or_default(),
            "content":text_content(message.get("content")),
            "createdAt":message.get("createdAt").cloned().unwrap_or(Value::Null),
            "threadId":search_thread_id.as_str(),
            "threadTitle":thread_title.as_str(),
        });
        if let Some(index) = context_messages
            .iter()
            .position(|candidate| candidate.get("id").and_then(Value::as_str) == Some(message_id.as_str()))
        {
            let before: Vec<Value> = context_messages[index.saturating_sub(before_range)..index]
                .iter()
                .map(context_entry)
                .collect();
            let after_end = (index + after_range + 1).min(context_messages.len());
            let after: Vec<Value> = if index + 1 < after_end {
                context_messages[(index + 1)..after_end].iter().map(context_entry).collect()
            } else {
                Vec::new()
            };
            result["context"] = json!({"before":before,"after":after});
        }
        results.push(result);
    }

    results.sort_by(|left, right| {
        right
            .get("createdAt")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .cmp(left.get("createdAt").and_then(Value::as_str).unwrap_or_default())
    });
    results = slice_limit(results, limit);

    native_json(
        StatusCode::OK,
        json!({
            "results":results,
            "count":results.len(),
            "query":search_query,
            "searchScope":if resource_scope {"resource"} else {"thread"},
            "searchType":if has_semantic_recall {"semantic"} else {"text"}
        }),
        headers,
    )
}

// --- session-access guard ------------------------------------------------------

async fn can_reach_resource(pool: &PgPool, resource_id: &str) -> Result<bool, ()> {
    if resource_id == VIEWER_USER_ID {
        return Ok(true);
    }
    let session = sqlx::query(
        r#"SELECT org_id, user_id, visibility FROM source_control_sessions WHERE session_id = $1"#,
    )
    .bind(resource_id)
    .fetch_optional(pool)
    .await
    .map_err(|_| ())?;
    if let Some(row) = session {
        let org_id: Option<String> = row.get("org_id");
        let user_id: Option<String> = row.get("user_id");
        let visibility: Option<String> = row.get("visibility");
        let same_org = org_id.as_deref() == Some(VIEWER_ORG_ID);
        let viewable = visibility.as_deref() != Some("private") || user_id.as_deref() == Some(VIEWER_USER_ID);
        return Ok(same_org && viewable);
    }
    if !is_uuid(resource_id) {
        return Ok(false);
    }
    let exists: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM factory_projects WHERE id = $1::uuid AND org_id = $2)",
    )
    .bind(resource_id)
    .bind(VIEWER_ORG_ID)
    .fetch_one(pool)
    .await
    .map_err(|_| ())?;
    Ok(exists)
}

fn is_uuid(value: &str) -> bool {
    let parts: Vec<&str> = value.split('-').collect();
    parts.len() == 5
        && parts[0].len() == 8
        && parts[1].len() == 4
        && parts[2].len() == 4
        && parts[3].len() == 4
        && parts[4].len() == 12
        && parts.iter().all(|part| part.bytes().all(|byte| byte.is_ascii_hexdigit()))
}

// --- agent authorship + registry memory resolution ----------------------------

async fn stored_agent_readable(pool: &PgPool, agent_id: &str, effective_resource_id: &str) -> Result<bool, ()> {
    let row = sqlx::query(r#"SELECT "authorId", visibility FROM mastra_agents WHERE id = $1"#)
        .bind(agent_id)
        .fetch_optional(pool)
        .await
        .map_err(|_| ())?;
    let Some(row) = row else {
        return Ok(false);
    };
    let author_id: Option<String> = row.get("authorId");
    let visibility: Option<String> = row.get("visibility");
    Ok(author_id.is_none()
        || visibility.as_deref() == Some("public")
        || author_id.as_deref() == Some(effective_resource_id))
}

fn registry_memory_resolution_none(agent_id: &str) -> bool {
    registry()
        .get("memoryResolution")
        .and_then(|map| map.get(agent_id))
        .and_then(Value::as_str)
        == Some("none")
}

// --- query parsing helpers ----------------------------------------------------

enum QueryVal {
    Str(String),
    Arr(Vec<String>),
}

fn first_value<'a>(query: &'a [(std::borrow::Cow<'_, str>, std::borrow::Cow<'_, str>)], name: &str) -> Option<&'a str> {
    query.iter().find(|(key, _)| key == name).map(|(_, value)| value.as_ref())
}

fn norm_get<'a>(normalized: &'a [(String, QueryVal)], name: &str) -> Option<&'a QueryVal> {
    normalized.iter().find(|(key, _)| key == name).map(|(_, value)| value)
}

fn is_safe_object_key(key: &str) -> bool {
    !matches!(key, "__proto__" | "prototype" | "constructor")
}

/// Replica of the server adapter's `normalizeQueryParams`: bracket keys
/// `parent[child]=value` collapse to `parent=JSON.stringify({child:value})` only when no
/// direct `parent` key exists; repeated direct keys become an array, a single value stays a
/// string. Key order follows first appearance.
fn normalize_query(query: &[(std::borrow::Cow<'_, str>, std::borrow::Cow<'_, str>)]) -> Vec<(String, QueryVal)> {
    let mut direct_order: Vec<String> = Vec::new();
    let mut direct: Vec<(String, Vec<String>)> = Vec::new();
    let mut bracket_order: Vec<String> = Vec::new();
    let mut brackets: Vec<(String, Vec<(String, String)>)> = Vec::new();

    for (key, value) in query {
        let value = value.as_ref();
        if let Some((parent, child)) = split_bracket_key(key) {
            if is_safe_object_key(parent) && is_safe_object_key(child) {
                if !bracket_order.iter().any(|name| name.as_str() == parent) {
                    bracket_order.push(parent.to_string());
                    brackets.push((parent.to_string(), Vec::new()));
                }
                if let Some(group) = brackets.iter_mut().find(|(name, _)| name.as_str() == parent) {
                    if let Some(slot) = group.1.iter_mut().find(|(name, _)| name.as_str() == child) {
                        slot.1 = value.to_owned();
                    } else {
                        group.1.push((child.to_owned(), value.to_owned()));
                    }
                }
            }
            continue;
        }
        if !is_safe_object_key(key) {
            continue;
        }
        if !direct_order.iter().any(|name| name.as_str() == key) {
            direct_order.push(key.to_string());
            direct.push((key.to_string(), Vec::new()));
        }
        if let Some(group) = direct.iter_mut().find(|(name, _)| name.as_str() == key) {
            group.1.push(value.to_owned());
        }
    }

    let mut normalized: Vec<(String, QueryVal)> = Vec::new();
    for (key, values) in direct {
        let value = if values.len() == 1 {
            QueryVal::Str(values.into_iter().next().unwrap_or_default())
        } else {
            QueryVal::Arr(values)
        };
        normalized.push((key, value));
    }
    for parent in bracket_order {
        if normalized.iter().any(|(name, _)| name == &parent) {
            continue;
        }
        let children = brackets
            .iter()
            .find(|(name, _)| name == &parent)
            .map(|(_, group)| group.clone())
            .unwrap_or_default();
        let mut map = serde_json::Map::new();
        for (child, value) in children {
            map.insert(child, Value::String(value));
        }
        normalized.push((parent, QueryVal::Str(Value::Object(map).to_string())));
    }
    normalized
}

fn split_bracket_key(key: &str) -> Option<(&str, &str)> {
    let open = key.find('[')?;
    let close = key.find(']')?;
    if close < open {
        return None;
    }
    let parent = &key[..open];
    let child = &key[open + 1..close];
    if parent.is_empty() || child.is_empty() || parent.contains('[') || child.contains(']') {
        return None;
    }
    Some((parent, child))
}

fn required_string(normalized: &[(String, QueryVal)], name: &str, issues: &mut Vec<Value>) -> String {
    match normalized.iter().find(|(key, _)| key == name).map(|(_, value)| value) {
        None => {
            issues.push(issue(name, "Invalid input: expected string, received undefined"));
            String::new()
        }
        Some(QueryVal::Str(raw)) => raw.clone(),
        Some(QueryVal::Arr(_)) => {
            issues.push(issue(name, "Invalid input: expected string, received array"));
            String::new()
        }
    }
}

/// JavaScript `Number(raw)` semantics for the `z.coerce.number()` limit field.
fn js_number(raw: &str) -> Option<f64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Some(0.0);
    }
    let lower = trimmed.to_lowercase();
    match lower.as_str() {
        "inf" | "+inf" | "infinity" | "+infinity" => return Some(f64::INFINITY),
        "-inf" | "-infinity" => return Some(f64::NEG_INFINITY),
        "nan" | "+nan" | "-nan" => return None,
        _ => {}
    }
    let (sign, digits) = match trimmed.strip_prefix('-') {
        Some(rest) => (-1.0, rest),
        None => match trimmed.strip_prefix('+') {
            Some(rest) => (1.0, rest),
            None => (1.0, trimmed),
        },
    };
    for (prefix, radix) in [("0x", 16u32), ("0X", 16), ("0o", 8), ("0O", 8), ("0b", 2), ("0B", 2)] {
        if let Some(body) = digits.strip_prefix(prefix) {
            return u64::from_str_radix(body, radix).ok().map(|value| sign * value as f64);
        }
    }
    trimmed.parse::<f64>().ok()
}

fn zod_record_type(value: &Value) -> &'static str {
    match value {
        Value::Array(_) => "array",
        Value::Number(_) => "number",
        Value::Bool(_) => "boolean",
        Value::Null => "null",
        Value::String(_) => "string",
        Value::Object(_) => "object",
    }
}

// --- recall config ------------------------------------------------------------

struct NormalizedHistory {
    enabled: bool,
}

fn normalize_history(last_messages: &Value, message_history: Option<&Value>) -> Result<NormalizedHistory, String> {
    if let Value::Number(number) = last_messages {
        let value = number.as_f64().ok_or("lastMessages must be a finite non-negative integer")?;
        if !value.is_finite() || value < 0.0 || value.fract() != 0.0 {
            return Err("lastMessages must be a finite non-negative integer".to_string());
        }
    }
    let max_messages_zero = is_zero_messages(last_messages);
    let enabled = match message_history {
        None => !max_messages_zero,
        Some(history) => {
            let max_tokens = match history.get("maxTokens") {
                Some(Value::Number(number)) => {
                    let value = number
                        .as_f64()
                        .ok_or("messageHistory.maxTokens must be a finite non-negative number")?;
                    if !value.is_finite() || value < 0.0 {
                        return Err("messageHistory.maxTokens must be a finite non-negative number".to_string());
                    }
                    value
                }
                _ => return Err("messageHistory.maxTokens must be a finite non-negative number".to_string()),
            };
            if let Some(remove_tokens) = history.get("atMaxRemoveTokens") {
                let value = match remove_tokens {
                    Value::Number(number) => number
                        .as_f64()
                        .ok_or("messageHistory.atMaxRemoveTokens must be a finite non-negative number no greater than maxTokens")?,
                    _ => {
                        return Err(
                            "messageHistory.atMaxRemoveTokens must be a finite non-negative number no greater than maxTokens"
                                .to_string(),
                        )
                    }
                };
                if !value.is_finite() || value < 0.0 || value > max_tokens {
                    return Err(
                        "messageHistory.atMaxRemoveTokens must be a finite non-negative number no greater than maxTokens"
                            .to_string(),
                    );
                }
            }
            !max_messages_zero && max_tokens != 0.0
        }
    };
    Ok(NormalizedHistory { enabled })
}

fn is_zero_messages(last_messages: &Value) -> bool {
    matches!(last_messages, Value::Bool(false))
        || matches!(last_messages, Value::Number(number) if number.as_f64() == Some(0.0))
}

fn history_per_page(last_messages: &Value) -> Result<i64, ()> {
    match last_messages {
        Value::Number(number) => number.as_f64().map(|value| value.trunc() as i64).ok_or(()),
        Value::Bool(true) => Ok(1),
        Value::String(text) => text.trim().parse::<f64>().ok().map(|value| value.trunc() as i64).ok_or(()),
        _ => Err(()),
    }
}

fn context_ranges(semantic_recall: &Value) -> (usize, usize) {
    match semantic_recall {
        Value::Bool(_) => (2, 2),
        Value::Object(map) => match map.get("messageRange") {
            Some(Value::Number(number)) => {
                let value = number.as_f64().map(|number| number.max(0.0) as usize).unwrap_or(2);
                (value, value)
            }
            Some(Value::Object(range)) => (
                range.get("before").and_then(Value::as_u64).map(|value| value as usize).unwrap_or(2),
                range.get("after").and_then(Value::as_u64).map(|value| value as usize).unwrap_or(2),
            ),
            _ => (2, 2),
        },
        _ => (2, 2),
    }
}

// --- recall message projection -------------------------------------------------

/// `MessageList.add(..., "memory")` drops `role === "system"`, then
/// `filterSystemReminderMessages` removes system-reminder signals.
fn filter_recall_messages(messages: Vec<Value>) -> Vec<Value> {
    messages
        .into_iter()
        .filter(|message| message.get("role").and_then(Value::as_str) != Some("system"))
        .filter(|message| !is_system_reminder(message))
        .collect()
}

fn is_system_reminder(message: &Value) -> bool {
    let Some(content) = message.get("content").filter(|content| content.is_object()) else {
        return false;
    };
    let role = message.get("role").and_then(Value::as_str).unwrap_or_default();
    let metadata = content.get("metadata").filter(|metadata| metadata.is_object());
    if role == "signal" {
        return metadata
            .and_then(|meta| meta.get("signal"))
            .and_then(|signal| signal.get("type"))
            .and_then(Value::as_str)
            .is_some_and(|signal_type| signal_type == "system-reminder" || signal_type == "reactive");
    }
    if role != "user" {
        return false;
    }
    if let Some(meta) = metadata {
        if meta.get("systemReminder").is_some_and(is_truthy) || meta.get(LEGACY_SYSTEM_REMINDER_KEY).is_some() {
            return true;
        }
    }
    content
        .get("parts")
        .and_then(Value::as_array)
        .and_then(|parts| parts.iter().find(|part| part.get("type").and_then(Value::as_str) == Some("text")))
        .and_then(|part| part.get("text").and_then(Value::as_str))
        .is_some_and(|text| text.starts_with("<system-reminder"))
}

fn text_content(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Object(map)) => map
            .get("parts")
            .and_then(Value::as_array)
            .and_then(|parts| parts.iter().find(|part| part.get("type").and_then(Value::as_str) == Some("text")))
            .and_then(|part| part.get("text").and_then(Value::as_str))
            .unwrap_or_default()
            .to_owned(),
        _ => String::new(),
    }
}

fn context_entry(message: &Value) -> Value {
    json!({
        "id":message.get("id").and_then(Value::as_str).unwrap_or_default(),
        "role":message.get("role").and_then(Value::as_str).unwrap_or_default(),
        "content":text_content(message.get("content")),
        "createdAt":message.get("createdAt").cloned().unwrap_or(Value::Null),
    })
}

fn is_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|value| value != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(_) => true,
    }
}

// --- thread lookups ------------------------------------------------------------

async fn newest_thread_id(pool: &PgPool, resource_id: &str) -> Result<Option<String>, ()> {
    sqlx::query_scalar(
        r#"SELECT id FROM mastra_threads WHERE "resourceId" = $1 ORDER BY COALESCE("updatedAtZ", "updatedAt") DESC, id DESC LIMIT 1"#,
    )
    .bind(resource_id)
    .fetch_optional(pool)
    .await
    .map_err(|_| ())
}

/// `getThreadById` with no resource filter; `None` when absent, `Some(None)` when the row
/// exists with a null `resourceId`.
async fn fetch_thread_resource(pool: &PgPool, thread_id: &str) -> Result<Option<Option<String>>, ()> {
    sqlx::query_scalar(r#"SELECT "resourceId" FROM mastra_threads WHERE id = $1"#)
        .bind(thread_id)
        .fetch_optional(pool)
        .await
        .map_err(|_| ())
}

async fn fetch_thread_title(pool: &PgPool, thread_id: &str) -> Result<Option<Option<String>>, ()> {
    sqlx::query_scalar(r#"SELECT title FROM mastra_threads WHERE id = $1"#)
        .bind(thread_id)
        .fetch_optional(pool)
        .await
        .map_err(|_| ())
}

async fn list_thread_messages_unscoped(pool: &PgPool, thread_id: &str, limit: i64) -> Result<Vec<Value>, ()> {
    let messages = sqlx::query_scalar(
        r#"SELECT json_build_object('id', id, 'content', content::json, 'role', role, 'createdAt', to_char(COALESCE("createdAtZ", "createdAt") AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"'), 'threadId', thread_id, 'resourceId', "resourceId", 'type', type) FROM mastra_messages WHERE thread_id = $1 ORDER BY "createdAt" DESC, id DESC LIMIT $2"#,
    )
    .bind(thread_id)
    .bind(limit)
    .fetch_all(pool)
    .await
    .map_err(|_| ())?;
    Ok(messages)
}

// --- response shaping ----------------------------------------------------------

fn argument_required(headers: &axum::http::HeaderMap, key: &str) -> Response {
    native_json(
        StatusCode::BAD_REQUEST,
        json!({"error":format!("Argument \"{key}\" is required")}),
        headers,
    )
}

fn error_response(headers: &axum::http::HeaderMap, status: StatusCode, message: &str) -> Response {
    native_json(status, json!({"error":message}), headers)
}

fn search_empty(headers: &axum::http::HeaderMap, query: &str, resource_scope: bool, semantic: bool) -> Response {
    native_json(
        StatusCode::OK,
        json!({
            "results":[],
            "count":0,
            "query":query,
            "searchScope":if resource_scope {"resource"} else {"thread"},
            "searchType":if semantic {"semantic"} else {"text"}
        }),
        headers,
    )
}

/// JavaScript `Array.prototype.slice(0, limit)` end-index semantics.
fn slice_limit(mut results: Vec<Value>, limit: f64) -> Vec<Value> {
    let length = results.len() as i64;
    let end = limit.trunc() as i64;
    let start = if end < 0 { (length + end).max(0) as usize } else { 0 };
    let stop = if end < 0 { results.len() } else { (end as usize).min(results.len()) };
    results.truncate(stop);
    results.drain(..start);
    results
}
