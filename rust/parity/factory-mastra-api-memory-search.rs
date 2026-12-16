use axum::{http::StatusCode, response::Response};
use mastra_pg::mastra_memory::{self, Order};
use serde_json::{Value, json};
use sqlx::PgPool;

use super::super::factory_mastra_api_stored_agents::received;
use super::super::native_json;
use super::{agent_gate, issue, storage_failure, value};

const INVALID_QUERY: &str = "Invalid query parameters";
const DEFAULT_LAST_MESSAGES: f64 = 10.0;
const CONTEXT_PER_PAGE: i64 = 10;
const EMBEDDER_ERROR: &str =
    "Tried to embed message content but this Memory instance doesn't have an attached embedder.";

/// Parity with `SEARCH_MEMORY_ROUTE` in `@mastra/server/dist/memory-DxnBHWL1.js:1835-2010`.
/// The configured code-agent carries `semanticRecall: false` defaults, so the reachable
/// path is resource-scoped text search over the newest thread; the semantic override
/// falls through to the embedder-missing 500 because the factory wires PgVector memory
/// without an embedder.
pub(super) async fn memory_search(
    pool: &PgPool,
    query: &[(std::borrow::Cow<'_, str>, std::borrow::Cow<'_, str>)],
    headers: &axum::http::HeaderMap,
) -> Response {
    let mut issues: Vec<Value> = Vec::new();
    let agent_id = required_string(query, "agentId", &mut issues);
    let search_query = required_string(query, "searchQuery", &mut issues);
    let resource_id = required_string(query, "resourceId", &mut issues);

    let mut limit: f64 = 20.0;
    if let Some(raw) = value(query, "limit") {
        match raw.parse::<f64>() {
            Ok(number) if number.is_finite() => limit = number,
            _ => issues.push(issue("limit", "Invalid input: expected number, received NaN")),
        }
    }

    let mut memory_config: Option<Value> = None;
    if let Some(raw) = value(query, "memoryConfig") {
        match serde_json::from_str::<Value>(raw) {
            Ok(object @ Value::Object(_)) => memory_config = Some(object),
            Ok(other) => issues.push(issue(
                "memoryConfig",
                &format!(
                    "Invalid input: expected object, received {}",
                    received(&other)
                ),
            )),
            Err(_) => issues.push(issue(
                "memoryConfig",
                "Invalid input: expected object, received string",
            )),
        }
    }

    if !issues.is_empty() {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":INVALID_QUERY,"issues":issues}),
            headers,
        );
    }

    if search_query.is_empty() {
        return argument_required(headers, "searchQuery");
    }
    if resource_id.is_empty() {
        return argument_required(headers, "resourceId");
    }

    if let Some(response) = agent_gate(pool, &agent_id, headers).await {
        return response;
    }

    let last_messages = memory_config
        .as_ref()
        .and_then(|config| config.get("lastMessages"))
        .cloned()
        .unwrap_or(json!(DEFAULT_LAST_MESSAGES));
    let semantic_recall = memory_config
        .as_ref()
        .and_then(|config| config.get("semanticRecall"))
        .cloned();
    let message_history = memory_config
        .as_ref()
        .and_then(|config| config.get("messageHistory"));

    let per_page = match normalize_last_messages(&last_messages) {
        Ok(per_page) => per_page,
        Err(message) => return error_response(headers, StatusCode::INTERNAL_SERVER_ERROR, &message),
    };
    if let Err(message) = validate_message_history(message_history) {
        return error_response(headers, StatusCode::INTERNAL_SERVER_ERROR, &message);
    }

    let has_semantic_recall = is_truthy(semantic_recall.as_ref());
    let gate_closed = !matches!(last_messages, Value::Bool(false))
        && (is_truthy(Some(&last_messages)) || is_truthy(message_history));
    if !gate_closed && !has_semantic_recall {
        return native_json(
            StatusCode::OK,
            json!({"results":[],"count":0,"query":search_query}),
            headers,
        );
    }

    let resource_scope = match semantic_recall.as_ref() {
        Some(Value::Object(map)) => map
            .get("scope")
            .and_then(Value::as_str)
            .is_none_or(|scope| scope != "thread"),
        _ => true,
    };

    let effective_thread_id = value(query, "threadId").map(str::to_owned);
    if let Some(thread_id) = effective_thread_id.as_deref()
        && !resource_scope
    {
        match fetch_thread_resource(pool, thread_id).await {
            Ok(None) => {
                return search_empty(headers, &search_query, "thread", has_semantic_recall);
            }
            Ok(Some(_)) => {}
            Err(_) => return storage_failure(headers),
        }
    }

    let search_thread_id = match effective_thread_id {
        Some(thread_id) => thread_id,
        None => match newest_thread_id(pool, &resource_id).await {
            Ok(Some(thread_id)) => thread_id,
            Ok(None) => {
                let scope = if resource_scope { "resource" } else { "thread" };
                return search_empty(headers, &search_query, scope, has_semantic_recall);
            }
            Err(_) => return storage_failure(headers),
        },
    };

    let resource_scope_recall = match semantic_recall.as_ref() {
        Some(Value::Object(map)) => map
            .get("scope")
            .and_then(Value::as_str)
            .is_some_and(|scope| scope != "thread"),
        Some(Value::Bool(true)) => true,
        _ => false,
    };
    if !resource_scope_recall {
        match fetch_thread_resource(pool, &search_thread_id).await {
            Ok(None) => {
                return error_response(
                    headers,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    &format!("No thread found with id {search_thread_id}"),
                );
            }
            Ok(Some(thread_resource)) => {
                if thread_resource != resource_id {
                    return error_response(
                        headers,
                        StatusCode::INTERNAL_SERVER_ERROR,
                        &format!(
                            "Thread with id {search_thread_id} is for resource with id {thread_resource} but resource {resource_id} was queried."
                        ),
                    );
                }
            }
            Err(_) => return storage_failure(headers),
        }
    }

    if has_semantic_recall {
        return error_response(headers, StatusCode::INTERNAL_SERVER_ERROR, EMBEDDER_ERROR);
    }

    let messages = match mastra_memory::list_messages(
        pool,
        &search_thread_id,
        &resource_id,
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
    if messages.is_empty() {
        let scope = if resource_scope { "resource" } else { "thread" };
        return search_empty(headers, &search_query, scope, has_semantic_recall);
    }

    let thread_title = match mastra_memory::get_thread(pool, &search_thread_id, &resource_id).await {
        Ok(Some(thread)) => thread
            .get("title")
            .and_then(Value::as_str)
            .filter(|title| !title.is_empty())
            .unwrap_or(search_thread_id.as_str())
            .to_owned(),
        Ok(None) => search_thread_id.clone(),
        Err(_) => return storage_failure(headers),
    };

    let context_messages =
        match mastra_memory::list_messages(pool, &search_thread_id, &resource_id, 0, CONTEXT_PER_PAGE, Order::Desc).await
        {
            Ok(mut messages) => {
                messages.reverse();
                messages
            }
            Err(_) => return storage_failure(headers),
        };

    let mut results: Vec<Value> = Vec::with_capacity(messages.len());
    for message in &messages {
        let message_id = message.get("id").and_then(Value::as_str).unwrap_or_default();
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
            .position(|candidate| candidate.get("id").and_then(Value::as_str) == Some(message_id))
        {
            let before: Vec<Value> = context_messages[index.saturating_sub(2)..index]
                .iter()
                .map(context_entry)
                .collect();
            let after: Vec<Value> = if index + 1 < context_messages.len() {
                context_messages[(index + 1)..(index + 3).min(context_messages.len())]
                    .iter()
                    .map(context_entry)
                    .collect()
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

    let limit_trunc = limit.trunc() as i64;
    let end = if limit_trunc < 0 {
        (results.len() as i64 + limit_trunc).max(0) as usize
    } else {
        (limit_trunc as usize).min(results.len())
    };
    results.truncate(end);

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

fn required_string(
    query: &[(std::borrow::Cow<'_, str>, std::borrow::Cow<'_, str>)],
    name: &str,
    issues: &mut Vec<Value>,
) -> String {
    match value(query, name) {
        Some(raw) => raw.to_owned(),
        None => {
            issues.push(issue(
                name,
                "Invalid input: expected string, received undefined",
            ));
            String::new()
        }
    }
}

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

fn search_empty(
    headers: &axum::http::HeaderMap,
    query: &str,
    scope: &str,
    semantic: bool,
) -> Response {
    native_json(
        StatusCode::OK,
        json!({
            "results":[],
            "count":0,
            "query":query,
            "searchScope":scope,
            "searchType":if semantic {"semantic"} else {"text"}
        }),
        headers,
    )
}

async fn newest_thread_id(pool: &PgPool, resource_id: &str) -> Result<Option<String>, ()> {
    sqlx::query_scalar::<_, String>(
        r#"SELECT id FROM mastra_threads WHERE "resourceId" = $1 ORDER BY COALESCE("updatedAtZ", "updatedAt") DESC, id DESC LIMIT 1"#,
    )
    .bind(resource_id)
    .fetch_optional(pool)
    .await
    .map_err(|_| ())
}

async fn fetch_thread_resource(pool: &PgPool, thread_id: &str) -> Result<Option<String>, ()> {
    sqlx::query_scalar::<_, String>(
        r#"SELECT "resourceId" FROM mastra_threads WHERE id = $1"#,
    )
    .bind(thread_id)
    .fetch_optional(pool)
    .await
    .map_err(|_| ())
}

fn normalize_last_messages(last_messages: &Value) -> Result<i64, String> {
    let number = match last_messages {
        Value::Number(number) => number
            .as_f64()
            .filter(|number| number.is_finite() && *number >= 0.0)
            .ok_or("lastMessages must be a finite non-negative integer")?,
        Value::Bool(false) => 0.0,
        Value::Bool(true) => 1.0,
        _ => return Err("lastMessages must be a finite non-negative integer".to_string()),
    };
    Ok(number.trunc() as i64)
}

fn validate_message_history(message_history: Option<&Value>) -> Result<(), String> {
    let Some(Value::Object(map)) = message_history else {
        return Ok(());
    };
    if let Some(max_tokens) = map.get("maxTokens")
        && (!max_tokens.is_number()
            || !max_tokens
                .as_f64()
                .is_some_and(|number| number.is_finite() && number >= 0.0))
    {
        return Err(
            "messageHistory.maxTokens must be a finite non-negative number".to_string(),
        );
    }
    if let Some(remove_tokens) = map.get("atMaxRemoveTokens")
        && (!remove_tokens.is_number()
            || !remove_tokens
                .as_f64()
                .is_some_and(|number| number.is_finite() && number >= 0.0))
    {
        return Err("atMaxRemoveTokens must be a finite non-negative number".to_string());
    }
    Ok(())
}

fn is_truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(number)) => number.as_f64().is_some_and(|number| number != 0.0),
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Array(items)) => !items.is_empty(),
        Some(Value::Object(_)) => true,
    }
}

fn text_content(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Object(map)) => map
            .get("parts")
            .and_then(Value::as_array)
            .and_then(|parts| {
                parts.iter().find(|part| {
                    part.get("type").and_then(Value::as_str) == Some("text")
                })
            })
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