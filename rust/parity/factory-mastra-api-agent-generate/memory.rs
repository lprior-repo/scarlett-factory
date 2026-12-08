//! Memory-backed `generate`: thread history feeds the provider input, and the
//! turn plus the reply are stored after the provider call succeeds.

use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use chrono::{DateTime, SecondsFormat, Utc};
use mastra_pg::mastra_memory::{self, NewMessage, NewThread, Order};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use uuid::Uuid;

use super::super::native_json;
use super::provider::provider_url;
use super::request::{Turn, provider_message};
use super::usage::usage;
use super::{STABLE_UUID, output_text, tokenx};

const TASKLIST: &str = include_str!("memory-tasklist.txt");
const RECALL: &str = include_str!("memory-recall.txt");

/// Number of prior messages Mastra replays into the provider input.
const HISTORY_LIMIT: i64 = 10;

/// A memory-backed turn ready for the provider call.
pub(super) struct Run {
    input: Vec<Value>,
    thread: String,
    resource: String,
    user_text: String,
    history: Vec<Value>,
}

impl Run {
    pub(super) fn provider_input(&self) -> &[Value] {
        &self.input
    }
}

/// Reads thread state and builds the provider input. `Ok(None)` means the request
/// falls back to the proxy; no row has been written at that point.
pub(super) async fn prepare(
    pool: &PgPool,
    input: &Value,
    instructions: &str,
    turns: &[Turn<'_>],
    headers: &HeaderMap,
) -> Result<Option<Run>, Response> {
    let Some(memory) = input.get("memory").and_then(Value::as_object) else {
        return Ok(None);
    };
    let (Some(thread), Some(resource)) = (
        memory
            .get("thread")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty()),
        memory
            .get("resource")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty()),
    ) else {
        return Ok(None);
    };
    let [turn] = turns else {
        return Ok(None);
    };
    if turn.role != "user" || provider_url(&openai_base_url(), "/responses").is_none() {
        return Ok(None);
    }
    let Ok(exists) = mastra_memory::thread_exists(pool, thread, resource).await else {
        return Ok(None);
    };
    let history = if exists {
        match last_messages(pool, thread, resource).await {
            Ok(history) => history,
            Err(_) => return Ok(None),
        }
    } else {
        Vec::new()
    };
    let Some(provider_input) = provider_input(instructions, &history, turn) else {
        return Ok(None);
    };
    if !exists {
        let metadata = Value::Null;
        let created = mastra_memory::create_thread(
            pool,
            NewThread {
                id: thread,
                resource_id: resource,
                title: "",
                metadata: &metadata,
            },
        )
        .await;
        if created.is_err() {
            return Err(storage_failure(headers));
        }
    }
    Ok(Some(Run {
        input: provider_input,
        thread: thread.to_owned(),
        resource: resource.to_owned(),
        user_text: turn.text.to_owned(),
        history,
    }))
}

fn openai_base_url() -> String {
    std::env::var("OPENAI_BASE_URL").unwrap_or_default()
}

fn provider_input(instructions: &str, history: &[Value], turn: &Turn<'_>) -> Option<Vec<Value>> {
    let mut input = Vec::with_capacity(history.len() + 4);
    if !instructions.is_empty() {
        input.push(json!({"role":"system","content":instructions}));
    }
    input.push(json!({"role":"system","content":TASKLIST}));
    input.push(json!({"role":"system","content":RECALL}));
    for message in history {
        let content = &message["content"];
        match message["role"].as_str()? {
            "user" => {
                let text = content["content"].as_str()?;
                input.push(provider_message(&Turn { role: "user", text }));
            }
            "assistant" => {
                let item_id =
                    content["parts"][0]["providerMetadata"]["openai"]["itemId"].as_str()?;
                input.push(json!({"type":"item_reference","id":item_id}));
            }
            _ => return None,
        }
    }
    input.push(provider_message(turn));
    Some(input)
}

/// Stores the turn and reply, then builds the memory-shaped generate response.
pub(super) async fn complete(
    pool: &PgPool,
    run: Run,
    model_id: &str,
    provider_body: &Value,
    provider_response: &Value,
    response_headers: &HeaderMap,
    headers: &HeaderMap,
) -> Response {
    let text = output_text(provider_response).unwrap_or_default();
    let item_id = provider_response["output"][0]["id"]
        .as_str()
        .unwrap_or_default();
    let response_id = provider_response["id"].as_str().unwrap_or_default();
    let user_at = Utc::now();
    let asst_at = user_at + chrono::Duration::milliseconds(1);
    let (user_ms, user_iso) = stamp(user_at);
    let (asst_ms, asst_iso) = stamp(asst_at);
    let user_id = Uuid::new_v4().to_string();
    let asst_id = Uuid::new_v4().to_string();
    let user_content = user_content(&run.user_text, user_ms).to_string();
    let asst_content = assistant_content(text, model_id, item_id, asst_ms);
    let asst_content_json = asst_content.to_string();
    let saved = mastra_memory::save_messages(
        pool,
        &[
            NewMessage {
                id: &user_id,
                thread_id: &run.thread,
                resource_id: &run.resource,
                role: "user",
                content: &user_content,
                created_at: Some(&user_iso),
            },
            NewMessage {
                id: &asst_id,
                thread_id: &run.thread,
                resource_id: &run.resource,
                role: "assistant",
                content: &asst_content_json,
                created_at: Some(&asst_iso),
            },
        ],
    )
    .await;
    if saved.is_err() {
        return storage_failure(headers);
    }
    let stored = match last_messages(pool, &run.thread, &run.resource).await {
        Ok(stored) => stored,
        Err(_) => return storage_failure(headers),
    };

    let usage_value = usage(provider_response);
    let provider_meta = json!({"openai":{"responseId":response_id}});
    let request_data = json!({"body":provider_body});
    let model_meta = json!({"modelId":model_id,"modelVersion":"v2","modelProvider":"openai"});
    let estimate = token_estimate(text);
    let step_part = json!({"type":"text","text":text,"providerOptions":{"mastra":{"createdAt":asst_ms},"openai":{"itemId":item_id}}});
    let step_ui = json!({"type":"text","text":text,"providerMetadata":{"mastra":{"createdAt":asst_ms},"openai":{"itemId":item_id}}});
    let final_ai = json!({"type":"text","text":text,"providerOptions":{"mastra":{"createdAt":asst_ms,"tokenEstimate":estimate},"openai":{"itemId":item_id}}});
    let final_ui = json!({"type":"text","text":text,"providerMetadata":{"mastra":{"createdAt":asst_ms,"tokenEstimate":estimate},"openai":{"itemId":item_id}}});
    let response_data = |ai: Value, ui: Value| {
        json!({
            "id":response_id,
            "modelId":model_id,
            "modelMetadata":model_meta,
            "timestamp":asst_iso,
            "headers":super::completion::provider_headers(response_headers),
            "body":provider_response,
            "messages":[{"role":"assistant","content":[ai]}],
            "uiMessages":[{
                "id":asst_id,
                "role":"assistant",
                "metadata":{"createdAt":asst_ms,"modelId":model_id,"provider":"openai","resourceId":run.resource,"threadId":run.thread},
                "parts":[ui]
            }],
            "dbMessages":[{
                "id":asst_id,
                "role":"assistant",
                "content":asst_content,
                "createdAt":asst_iso,
                "resourceId":run.resource,
                "threadId":run.thread
            }]
        })
    };
    let step_response = response_data(step_part.clone(), step_ui);
    let final_response = response_data(final_ai, final_ui);
    let step = json!({
        "stepType":"initial",
        "content":[step_part],
        "dynamicToolCalls":[],"dynamicToolResults":[],"files":[],"finishReason":"stop",
        "providerMetadata":provider_meta,"reasoning":[],"reasoningText":"","sources":[],
        "staticToolCalls":[],"staticToolResults":[],"text":text,"toolCalls":[],"toolResults":[],
        "usage":usage_value,"warnings":[],"request":request_data,"response":step_response
    });
    let body = json!({
        "files":[],"finishReason":"stop","messages":stored,
        "providerMetadata":provider_meta,"reasoning":[],"rememberedMessages":run.history,
        "request":request_data,"response":final_response,"runId":STABLE_UUID,"sources":[],
        "steps":[step],"text":text,"toolCalls":[],"toolResults":[],"totalUsage":usage_value,
        "usedFallbackValue":false,"usage":usage_value,"warnings":[]
    });
    native_json(StatusCode::OK, body, headers)
}

/// The last ten messages of the thread, oldest first.
async fn last_messages(
    pool: &PgPool,
    thread: &str,
    resource: &str,
) -> Result<Vec<Value>, mastra_memory::MemoryError> {
    let mut messages =
        mastra_memory::list_messages(pool, thread, resource, 0, HISTORY_LIMIT, Order::Desc).await?;
    messages.reverse();
    Ok(messages)
}

fn stamp(at: DateTime<Utc>) -> (i64, String) {
    (
        at.timestamp_millis(),
        at.to_rfc3339_opts(SecondsFormat::Millis, true),
    )
}

fn sha256_hex(text: &str) -> String {
    format!("{:x}", Sha256::digest(text.as_bytes()))
}

fn token_estimate(text: &str) -> Value {
    json!({
        "v":8,
        "source":"v8:tokenx",
        "key":format!("text:{}", sha256_hex(text)),
        "tokens":tokenx::estimate_token_count(text),
    })
}

fn user_content(text: &str, created_at: i64) -> Value {
    json!({
        "format":2,
        "content":text,
        "parts":[{
            "type":"text",
            "text":text,
            "createdAt":created_at,
            "providerMetadata":{"mastra":{"tokenEstimate":token_estimate(text)}}
        }]
    })
}

fn assistant_content(text: &str, model_id: &str, item_id: &str, created_at: i64) -> Value {
    json!({
        "format":2,
        "content":text,
        "metadata":{"modelId":model_id,"provider":"openai"},
        "parts":[{
            "type":"text",
            "text":text,
            "createdAt":created_at,
            "providerMetadata":{
                "openai":{"itemId":item_id},
                "mastra":{"tokenEstimate":token_estimate(text)}
            }
        }]
    })
}

fn storage_failure(headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error":"Internal Server Error"}),
        headers,
    )
}
