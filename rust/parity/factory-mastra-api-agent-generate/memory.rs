//! Memory-backed `generate`: thread history feeds the provider input, and the
//! turn plus the reply are stored after the provider call succeeds. Anthropic
//! generate outside `code-agent` is not stored; it only echoes the ids.

use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use chrono::{DateTime, SecondsFormat, Utc};
use factory_turn::provider::WireRequest;
use mastra_pg::mastra_memory::{self, NewMessage, Order};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use uuid::Uuid;

use super::super::native_json;
use super::anthropic::{anthropic_provider_metadata, anthropic_text, anthropic_warnings};
use super::completion::provider_headers;
use super::provider::{Provider, openai_responses_wire};
use super::request::{Turn, provider_request};
use super::usage::{anthropic_usage, usage};
use super::{STABLE_UUID, output_text, tokenx};

const TASKLIST: &str = include_str!("memory-tasklist.txt");
const RECALL: &str = include_str!("memory-recall.txt");

const RESOURCE_REQUIRED: &str = "A resource ID is required when using memory. Provide memory.resource in the request body, or configure server auth with mapUserToResourceId to derive it from the authenticated user.";

/// Number of prior messages Mastra replays into the provider input.
const HISTORY_LIMIT: i64 = 10;

/// The agent call a memory-bearing request resolves to.
pub(super) struct Call<'a> {
    pub(super) provider: Provider,
    pub(super) agent_id: &'a str,
    pub(super) model_id: &'a str,
    pub(super) instructions: &'a str,
}

/// How a memory-bearing generate request is served.
pub(super) enum Memory {
    /// The turn and reply are stored; the provider wire carries the thread history.
    Stored { run: Run, wire: WireRequest },
    /// The thread ids are echoed on the reply and nothing is stored.
    Ephemeral { thread: String, resource: String },
}

pub(super) struct Run {
    provider: Provider,
    model_id: String,
    thread: String,
    resource: String,
    user_text: String,
    history: Vec<Value>,
}

/// Decides how a memory-bearing generate request is served. `Ok(None)` means the
/// request falls back to the proxy; no row has been written at that point.
pub(super) async fn prepare(
    pool: &PgPool,
    input: &Value,
    call: &Call<'_>,
    turns: &[Turn<'_>],
    headers: &HeaderMap,
) -> Result<Option<Memory>, Response> {
    let Some(memory) = input.get("memory").and_then(Value::as_object) else {
        return Ok(None);
    };
    let resource = match memory.get("resource") {
        None => "",
        Some(Value::String(resource)) => resource.as_str(),
        Some(other) => {
            return Err(super::completion::invalid_request(
                headers,
                "memory.resource",
                &format!(
                    "Invalid input: expected string, received {}",
                    super::received_type(other)
                ),
            ));
        }
    };
    if resource.is_empty() {
        return Err(native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":RESOURCE_REQUIRED}),
            headers,
        ));
    }
    let thread = match memory.get("thread") {
        Some(Value::String(thread)) if thread.is_empty() => {
            return Err(native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":format!(
                    "A resourceId and a threadId must be provided when using Memory. Saw threadId \"undefined\" and resourceId \"{resource}\""
                )}),
                headers,
            ));
        }
        Some(Value::String(thread)) => thread.as_str(),
        Some(Value::Number(_)) => {
            return Err(super::completion::invalid_request(
                headers,
                "memory.thread",
                "Invalid input",
            ));
        }
        _ => return Ok(None),
    };
    let [turn] = turns else {
        return Ok(None);
    };
    if turn.role != "user" || !call.provider.reachable() {
        return Ok(None);
    }
    if matches!(call.provider, Provider::Anthropic) && call.agent_id != "code-agent" {
        return Ok(Some(Memory::Ephemeral {
            thread: thread.to_owned(),
            resource: resource.to_owned(),
        }));
    }
    let Ok(exists) = mastra_memory::thread_exists(pool, thread, resource).await else {
        return Err(storage_failure(headers));
    };
    let history = if exists {
        match last_messages(pool, thread, resource).await {
            Ok(history) => history,
            Err(_) => return Err(storage_failure(headers)),
        }
    } else {
        Vec::new()
    };
    let Some(wire) = memory_wire(call, &history, turn) else {
        return Ok(None);
    };
    if !exists {
        match mastra_memory::ensure_thread(pool, thread, resource).await {
            Ok(true) => {}
            Ok(false) => {
                return Err(native_json(
                    StatusCode::NOT_FOUND,
                    json!({"error":"Session not found"}),
                    headers,
                ));
            }
            Err(_) => return Err(storage_failure(headers)),
        }
    }
    Ok(Some(Memory::Stored {
        wire,
        run: Run {
            provider: call.provider,
            model_id: call.model_id.to_owned(),
            thread: thread.to_owned(),
            resource: resource.to_owned(),
            user_text: turn.text.to_owned(),
            history,
        },
    }))
}

/// The provider request for a stored turn: thread history, then the turn.
fn memory_wire(call: &Call<'_>, history: &[Value], turn: &Turn<'_>) -> Option<WireRequest> {
    match call.provider {
        Provider::OpenAi => Some(openai_responses_wire(json!({
            "input": openai_input(call.instructions, history, turn)?,
            "model": call.model_id,
        }))),
        Provider::Anthropic => {
            let mut turns = Vec::with_capacity(history.len() + 3);
            turns.extend([TASKLIST, RECALL].map(|text| Turn {
                role: "system",
                text,
            }));
            for message in history {
                let role = message["role"].as_str()?;
                if !matches!(role, "user" | "assistant") {
                    return None;
                }
                turns.push(Turn {
                    role,
                    text: message["content"]["content"].as_str()?,
                });
            }
            turns.push(Turn {
                role: turn.role,
                text: turn.text,
            });
            provider_request(
                call.provider,
                call.model_id,
                call.instructions,
                &turns,
                false,
            )
            .ok()
        }
    }
}

fn openai_input(instructions: &str, history: &[Value], turn: &Turn<'_>) -> Option<Vec<Value>> {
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
                input.push(openai_user(text));
            }
            "assistant" => {
                let item_id =
                    content["parts"][0]["providerMetadata"]["openai"]["itemId"].as_str()?;
                input.push(json!({"type":"item_reference","id":item_id}));
            }
            _ => return None,
        }
    }
    input.push(openai_user(turn.text));
    Some(input)
}

fn openai_user(text: &str) -> Value {
    json!({"role":"user","content":[{"type":"input_text","text":text}]})
}

/// The provider-specific pieces of a reply.
struct Reply {
    provider: &'static str,
    text: String,
    item_id: Option<String>,
    usage: Value,
    provider_meta: Value,
    warnings: Value,
}

impl Reply {
    fn new(provider: Provider, model_id: &str, response: &Value) -> Self {
        match provider {
            Provider::OpenAi => Self {
                provider: "openai",
                text: output_text(response).unwrap_or_default().to_owned(),
                item_id: Some(
                    response["output"][0]["id"]
                        .as_str()
                        .unwrap_or_default()
                        .to_owned(),
                ),
                usage: usage(response),
                provider_meta: json!({"openai":{"responseId":response["id"].as_str().unwrap_or_default()}}),
                warnings: json!([]),
            },
            Provider::Anthropic => Self {
                provider: "anthropic",
                text: anthropic_text(response),
                item_id: None,
                usage: anthropic_usage(response),
                provider_meta: anthropic_provider_metadata(response),
                warnings: anthropic_warnings(model_id),
            },
        }
    }
}

/// Stores the turn and reply, then builds the memory-shaped generate response.
pub(super) async fn complete(
    pool: &PgPool,
    run: Run,
    request: &Value,
    provider_response: &Value,
    response_headers: &HeaderMap,
    headers: &HeaderMap,
) -> Response {
    let reply = Reply::new(run.provider, &run.model_id, provider_response);
    let model_id = run.model_id.as_str();
    let text = reply.text.as_str();
    let item_id = reply.item_id.as_deref();
    let response_id = provider_response["id"].as_str().unwrap_or_default();
    let user_at = Utc::now();
    let asst_at = user_at + chrono::Duration::milliseconds(1);
    let (user_ms, user_iso) = stamp(user_at);
    let (asst_ms, asst_iso) = stamp(asst_at);
    let user_id = Uuid::new_v4().to_string();
    let asst_id = Uuid::new_v4().to_string();
    let user_content = user_content(&run.user_text, user_ms).to_string();
    let asst_content = assistant_content(&reply, model_id, asst_ms);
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

    let request_data = json!({"body":request});
    let estimate = token_estimate(text);
    let step_part = json!({"type":"text","text":text,"providerOptions":part_keys(json!({"createdAt":asst_ms}), item_id)});
    let step_ui = json!({"type":"text","text":text,"providerMetadata":part_keys(json!({"createdAt":asst_ms}), item_id)});
    let final_ai = json!({"type":"text","text":text,"providerOptions":part_keys(json!({"createdAt":asst_ms,"tokenEstimate":estimate}), item_id)});
    let final_ui = json!({"type":"text","text":text,"providerMetadata":part_keys(json!({"createdAt":asst_ms,"tokenEstimate":estimate}), item_id)});
    let response_data = |ai: Value, ui: Value| {
        json!({
            "id":response_id,
            "modelId":model_id,
            "modelMetadata":{"modelId":model_id,"modelVersion":"v2","modelProvider":reply.provider},
            "timestamp":asst_iso,
            "headers":provider_headers(response_headers),
            "body":provider_response,
            "messages":[{"role":"assistant","content":[ai]}],
            "uiMessages":[{
                "id":asst_id,
                "role":"assistant",
                "metadata":{"createdAt":asst_ms,"modelId":model_id,"provider":reply.provider,"resourceId":run.resource,"threadId":run.thread},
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
        "providerMetadata":reply.provider_meta.clone(),"reasoning":[],"reasoningText":"","sources":[],
        "staticToolCalls":[],"staticToolResults":[],"text":text,"toolCalls":[],"toolResults":[],
        "usage":reply.usage.clone(),"warnings":[],"request":request_data,"response":step_response
    });
    let body = json!({
        "files":[],"finishReason":"stop","messages":stored,
        "providerMetadata":reply.provider_meta,"reasoning":[],"rememberedMessages":run.history,
        "request":request_data,"response":final_response,"runId":STABLE_UUID,"sources":[],
        "steps":[step],"text":text,"toolCalls":[],"toolResults":[],"totalUsage":reply.usage.clone(),
        "usedFallbackValue":false,"usage":reply.usage,"warnings":reply.warnings
    });
    native_json(StatusCode::OK, body, headers)
}

/// Echoes the request's thread and resource ids on a reply that is not stored.
pub(super) fn attach_ids(mut body: Value, thread: &str, resource: &str) -> Value {
    let ids = |value: &mut Value| {
        value["resourceId"] = json!(resource);
        value["threadId"] = json!(thread);
    };
    if let Some(messages) = body["messages"].as_array_mut() {
        messages.iter_mut().for_each(ids);
    }
    ids(&mut body["response"]["dbMessages"][0]);
    ids(&mut body["response"]["uiMessages"][0]["metadata"]);
    ids(&mut body["steps"][0]["response"]["dbMessages"][0]);
    ids(&mut body["steps"][0]["response"]["uiMessages"][0]["metadata"]);
    body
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

/// Provider keys on a stored part: OpenAI parts carry their item id, Anthropic none.
fn part_keys(mastra: Value, item_id: Option<&str>) -> Value {
    let mut keys = json!({"mastra": mastra});
    if let Some(item_id) = item_id {
        keys["openai"] = json!({"itemId": item_id});
    }
    keys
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

fn assistant_content(reply: &Reply, model_id: &str, created_at: i64) -> Value {
    json!({
        "format":2,
        "content":reply.text,
        "metadata":{"modelId":model_id,"provider":reply.provider},
        "parts":[{
            "type":"text",
            "text":reply.text,
            "createdAt":created_at,
            "providerMetadata":part_keys(
                json!({"tokenEstimate":token_estimate(&reply.text)}),
                reply.item_id.as_deref(),
            )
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
