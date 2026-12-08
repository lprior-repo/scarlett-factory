//! Memory-backed agent turns: scoped history feeds the provider and the turn
//! is persisted at the terminal boundary.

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
use super::completion::{invalid_request, provider_headers};
use factory_turn::provider_endpoint::openai_responses_wire;
use super::received_type;
use super::request::{Turn, provider_request};
use super::usage::{anthropic_usage, usage};
use super::{STABLE_UUID, output_text, tokenx};
use factory_turn::turn_wire::WireKind;

#[path = "memory_observer.rs"]
mod observer;

const TASKLIST: &str = include_str!("memory-tasklist.txt");
const RECALL: &str = include_str!("memory-recall.txt");

const RESOURCE_REQUIRED: &str = "A resource ID is required when using memory. Provide memory.resource in the request body, or configure server auth with mapUserToResourceId to derive it from the authenticated user.";

/// Number of prior messages Mastra replays into the provider input.
const HISTORY_LIMIT: i64 = 10;

/// The agent call a memory-bearing request resolves to.
pub(super) struct Call<'a> {
    pub(super) provider: WireKind,
    pub(super) agent_id: &'a str,
    pub(super) model_id: &'a str,
    pub(super) instructions: &'a [&'a str],
    pub(super) stream: bool,
}

/// How a memory-bearing generate request is served.
pub(super) enum Memory {
    /// The turn and reply are stored; the provider wire carries the thread history.
    Stored { run: Run, wire: WireRequest },
    /// The thread ids are echoed on the reply and nothing is stored.
    Ephemeral { thread: String, resource: String },
}

pub(super) struct Run {
    provider: WireKind,
    model_id: String,
    thread: String,
    resource: String,
    inputs: Vec<(String, String)>,
    history: Vec<Value>,
    estimated: bool,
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
            return Err(invalid_request(
                headers,
                "memory.resource",
                &format!(
                    "Invalid input: expected string, received {}",
                    received_type(other)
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
        None => return Ok(None),
        Some(_) => return Err(invalid_request(headers, "memory.thread", "Invalid input")),
    };
    let single_user_turn = matches!(turns, [turn] if turn.role == "user");
    if call.agent_id != "code-agent"
        && (call.stream || (matches!(call.provider, WireKind::Anthropic) && single_user_turn))
    {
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
    let Some(wire) = memory_wire(call, &history, turns) else {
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
            inputs: turns
                .iter()
                .filter(|turn| turn.role != "system")
                .map(|turn| (turn.role.to_owned(), turn.text().into_owned()))
                .collect(),
            history,
            estimated: call.agent_id == "code-agent",
        },
    }))
}

/// Context the agent adds to a stored turn: code-agent scaffolding only.
fn scaffolding(call: &Call<'_>) -> &'static [&'static str] {
    if call.agent_id == "code-agent" {
        &[TASKLIST, RECALL]
    } else {
        &[]
    }
}

/// The provider request for a stored turn: thread history, then the turns.
fn memory_wire(call: &Call<'_>, history: &[Value], turns: &[Turn<'_>]) -> Option<WireRequest> {
    match call.provider {
        WireKind::OpenAi => {
            let mut body = json!({
                "input": openai_input(call, history, turns)?,
                "model": call.model_id,
            });
            if call.stream {
                body["stream"] = json!(true);
            }
            Some(openai_responses_wire(body))
        }
        WireKind::Anthropic => {
            let mut all = Vec::with_capacity(history.len() + turns.len() + 2);
            all.extend(
                scaffolding(call)
                    .iter()
                    .map(|&text| Turn::from_text("system", text)),
            );
            for message in history {
                let role = message["role"].as_str()?;
                if !matches!(role, "user" | "assistant") {
                    return None;
                }
                all.push(Turn::from_text(
                    role,
                    message["content"]["content"].as_str()?,
                ));
            }
            all.extend(turns.iter().cloned());
            provider_request(
                call.provider,
                call.model_id,
                call.instructions,
                &all,
                call.stream,
                &[],
            )
            .ok()
        }
    }
}

fn openai_input(call: &Call<'_>, history: &[Value], turns: &[Turn<'_>]) -> Option<Vec<Value>> {
    let mut input = Vec::with_capacity(history.len() + turns.len() + 4);
    for text in call.instructions {
        input.push(json!({"role":"system","content":text}));
    }
    input.extend(
        scaffolding(call)
            .iter()
            .map(|text| json!({"role":"system","content":text})),
    );
    for message in history {
        let content = &message["content"];
        match message["role"].as_str()? {
            "user" => input.push(openai_user(content["content"].as_str()?)),
            "assistant" => {
                let item_id = content["parts"]
                    .as_array()?
                    .iter()
                    .find_map(|part| part["providerMetadata"]["openai"]["itemId"].as_str());
                match item_id {
                    Some(item_id) => input.push(json!({"type":"item_reference","id":item_id})),
                    None => input
                        .push(json!({"role":"assistant","content":content["content"].as_str()?})),
                }
            }
            _ => return None,
        }
    }
    for turn in turns {
        let text = turn.text();
        input.push(match turn.role {
            "user" => openai_user(&text),
            role => json!({"role":role,"content":text}),
        });
    }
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
    fn new(provider: WireKind, model_id: &str, response: &Value) -> Self {
        match provider {
            WireKind::OpenAi => Self {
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
            WireKind::Anthropic => Self {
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

struct AssistantMessage<'a> {
    id: &'a str,
    content: &'a Value,
    created_at: &'a str,
}

/// A stored row, owned so the insert can borrow it.
struct Row {
    id: String,
    role: String,
    content: String,
    created_at: String,
}

impl Run {
    /// The request's non-system turns as stored content, timestamped from `base_ms`.
    fn input_rows(&self, base_ms: i64) -> impl Iterator<Item = (&str, Value)> + '_ {
        self.inputs
            .iter()
            .enumerate()
            .map(move |(index, (role, text))| {
                (
                    role.as_str(),
                    self.input_content(text, base_ms + index as i64),
                )
            })
    }

    /// The stored form of one input turn; code-agent turns carry the token estimate.
    fn input_content(&self, text: &str, created_at: i64) -> Value {
        if self.estimated {
            user_content(text, created_at)
        } else {
            stored_content(text, created_at)
        }
    }

    /// The reply lands after the last input row.
    fn reply_at(&self, user_at: DateTime<Utc>) -> DateTime<Utc> {
        user_at + chrono::Duration::milliseconds(self.inputs.len().max(1) as i64)
    }

    /// The trailing assistant input turn and its stored timestamp, when the reply continues it.
    fn trailing_assistant(&self, user_at: DateTime<Utc>) -> Option<(&str, i64)> {
        let (role, text) = self.inputs.last()?;
        (role == "assistant").then(|| {
            let index = self.inputs.len() - 1;
            let (ms, _) = stamp(user_at + chrono::Duration::milliseconds(index as i64));
            (text.as_str(), ms)
        })
    }

    async fn save(
        &self,
        pool: &PgPool,
        user_at: DateTime<Utc>,
        assistant: Option<AssistantMessage<'_>>,
    ) -> Result<(), mastra_memory::MemoryError> {
        // A reply to a trailing assistant turn continues that turn's row.
        let merge = assistant.is_some()
            && self
                .inputs
                .last()
                .is_some_and(|(role, _)| role == "assistant");
        let plain = self.inputs.len() - usize::from(merge);
        let mut rows = Vec::with_capacity(plain + 1);
        for (index, (role, text)) in self.inputs[..plain].iter().enumerate() {
            let (ms, iso) = stamp(user_at + chrono::Duration::milliseconds(index as i64));
            rows.push(Row {
                id: Uuid::new_v4().to_string(),
                role: role.clone(),
                content: self.input_content(text, ms).to_string(),
                created_at: iso,
            });
        }
        if let Some(assistant) = assistant {
            let mut content = assistant.content.clone();
            if merge {
                let (ms, _) = stamp(user_at + chrono::Duration::milliseconds(plain as i64));
                let mut parts =
                    vec![json!({"type":"text","text":self.inputs[plain].1,"createdAt":ms})];
                parts.extend(content["parts"].as_array().cloned().unwrap_or_default());
                content["parts"] = Value::Array(parts);
            }
            rows.push(Row {
                id: assistant.id.to_owned(),
                role: "assistant".to_owned(),
                content: content.to_string(),
                created_at: assistant.created_at.to_owned(),
            });
        }
        let messages: Vec<NewMessage<'_>> = rows
            .iter()
            .map(|row| NewMessage {
                id: &row.id,
                thread_id: &self.thread,
                resource_id: &self.resource,
                role: &row.role,
                content: &row.content,
                created_at: Some(&row.created_at),
            })
            .collect();
        mastra_memory::save_messages(pool, &messages).await
    }
}

pub(super) enum StreamOutcome<'a> {
    Reply { response: &'a Value, text: &'a str },
    Failure { text: &'a str, error: &'a Value },
    NoReply,
}

impl Run {
    fn stream_messages(&self, timestamp: i64) -> (Vec<Value>, Vec<Value>) {
        let history = self
            .history
            .iter()
            .filter_map(|message| {
                let role = message["role"].as_str()?;
                Some(stream_message(role, &message["content"]))
            })
            .collect();
        let input = self
            .input_rows(timestamp)
            .map(|(role, content)| stream_message(role, &content))
            .collect();
        (history, input)
    }

    async fn save_stream(
        &self,
        pool: &PgPool,
        user_at: DateTime<Utc>,
        outcome: StreamOutcome<'_>,
    ) -> Result<Option<StreamAssistant>, mastra_memory::MemoryError> {
        let (assistant_ms, created_at) = stamp(self.reply_at(user_at));
        let (text, item_id, error) = match outcome {
            StreamOutcome::NoReply => {
                self.save(pool, user_at, None).await?;
                return Ok(None);
            }
            StreamOutcome::Reply { response, text } => {
                let item_id = match self.provider {
                    WireKind::OpenAi => response.pointer("/output/0/id").and_then(Value::as_str),
                    WireKind::Anthropic => None,
                };
                (text, item_id, None)
            }
            StreamOutcome::Failure { text, error } => (text, None, Some(error)),
        };
        let mut parts = Vec::with_capacity(if error.is_some() { 2 } else { 1 });
        if error.is_none() || !text.is_empty() {
            parts.push(assistant_text_part(
                text,
                item_id,
                assistant_ms,
                self.estimated,
            ));
        }
        if let Some(error) = error {
            parts.push(assistant_error_part(error, assistant_ms));
        }
        let content = json!({
            "format":2,
            "content":text,
            "metadata":{
                "modelId":self.model_id,
                "provider": match self.provider {
                    WireKind::OpenAi => "openai",
                    WireKind::Anthropic => "anthropic",
                },
            },
            "parts":parts,
        });
        let id = Uuid::new_v4().to_string();
        self.save(
            pool,
            user_at,
            Some(AssistantMessage {
                id: &id,
                content: &content,
                created_at: &created_at,
            }),
        )
        .await?;
        Ok(Some(StreamAssistant {
            id,
            content,
            timestamp: assistant_ms,
        }))
    }
}

pub(super) struct StreamTurn {
    pool: PgPool,
    run: Run,
    started_at: DateTime<Utc>,
    observation: observer::Prepared,
}

impl StreamTurn {
    pub(super) async fn start(pool: &PgPool, run: Run) -> Result<Self, observer::Error> {
        let started_at = Utc::now();
        let observation = observer::prepare(pool, &run, started_at).await?;
        Ok(Self {
            pool: pool.clone(),
            run,
            started_at,
            observation,
        })
    }

    pub(super) fn started_at(&self) -> DateTime<Utc> {
        self.started_at
    }

    pub(super) fn take_projection(&mut self) -> (Vec<Value>, Vec<Value>, Option<Value>) {
        let (history, input) = self.run.stream_messages(self.started_at.timestamp_millis());
        (history, input, self.observation.status.take())
    }
    pub(super) async fn save(
        &self,
        outcome: StreamOutcome<'_>,
    ) -> Result<StreamFinish<'_>, observer::Error> {
        let assistant = self
            .run
            .save_stream(&self.pool, self.started_at, outcome)
            .await?;
        self.observation.commit(&self.pool).await?;
        Ok(StreamFinish {
            run: &self.run,
            assistant,
        })
    }
}

struct StreamAssistant {
    id: String,
    content: Value,
    timestamp: i64,
}

pub(super) struct StreamFinish<'a> {
    run: &'a Run,
    assistant: Option<StreamAssistant>,
}

impl StreamFinish<'_> {
    pub(super) fn response(self, metadata: &Value) -> Value {
        let mut response = metadata.clone();
        if let Some(metadata) = response.as_object_mut() {
            metadata.shift_remove("providerMetadata");
        }
        let (messages, ui_messages) = self.assistant.map_or_else(
            || (vec![], vec![]),
            |mut assistant| {
                let message = stream_message("assistant", &assistant.content);
                let messages = if message["content"].as_array().is_some_and(Vec::is_empty) {
                    vec![]
                } else {
                    vec![message]
                };
                let mut parts = assistant.content["parts"].take();
                if let Some(parts) = parts.as_array_mut() {
                    for part in parts.iter_mut().filter(|part| part["type"] == "text") {
                        if let Some(created_at) = part
                            .as_object_mut()
                            .and_then(|part| part.shift_remove("createdAt"))
                        {
                            part["providerMetadata"]["mastra"]["createdAt"] = created_at;
                        }
                    }
                }
                let ui = json!({
                    "id": assistant.id,
                    "role": "assistant",
                    "metadata": {
                        "modelId": self.run.model_id,
                        "provider": metadata["modelMetadata"]["modelProvider"],
                        "createdAt": assistant.timestamp,
                        "threadId": self.run.thread,
                        "resourceId": self.run.resource
                    },
                    "parts": parts
                });
                (messages, vec![ui])
            },
        );
        response["messages"] = json!(messages);
        response["uiMessages"] = json!(ui_messages);
        response
    }
}

fn stream_message(role: &str, content: &Value) -> Value {
    let parts = content["parts"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|part| {
            let text = part.get("text")?.as_str()?;
            let mut options = part["providerMetadata"].clone();
            if let Some(timestamp) = part.get("createdAt") {
                options["mastra"]["createdAt"] = timestamp.clone();
            }
            Some(json!({"type":"text","text":text,"providerOptions":options}))
        })
        .collect::<Vec<_>>();
    json!({"role":role,"content":parts})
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
    let asst_at = run.reply_at(user_at);
    let (asst_ms, asst_iso) = stamp(asst_at);
    let asst_id = Uuid::new_v4().to_string();
    let asst_content = assistant_content(&reply, model_id, asst_ms, run.estimated);
    let saved = run
        .save(
            pool,
            user_at,
            Some(AssistantMessage {
                id: &asst_id,
                content: &asst_content,
                created_at: &asst_iso,
            }),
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
    let mut final_mastra = json!({"createdAt":asst_ms});
    if run.estimated {
        final_mastra["tokenEstimate"] = token_estimate("text", text);
    }
    let step_part = json!({"type":"text","text":text,"providerOptions":part_keys(json!({"createdAt":asst_ms}), item_id)});
    let step_ui = json!({"type":"text","text":text,"providerMetadata":part_keys(json!({"createdAt":asst_ms}), item_id)});
    let final_ai = json!({"type":"text","text":text,"providerOptions":part_keys(final_mastra.clone(), item_id)});
    let final_ui =
        json!({"type":"text","text":text,"providerMetadata":part_keys(final_mastra, item_id)});
    let [lead_db, lead_ai, lead_ui] = lead_parts(run.trailing_assistant(user_at));
    let mut db_content = asst_content.clone();
    db_content["parts"] = Value::Array(with_lead(&lead_db, asst_content["parts"][0].clone()));
    let response_data = |ai: Vec<Value>, ui: Vec<Value>| {
        json!({
            "id":response_id,
            "modelId":model_id,
            "modelMetadata":{"modelId":model_id,"modelVersion":"v2","modelProvider":reply.provider},
            "timestamp":asst_iso,
            "headers":provider_headers(response_headers),
            "body":provider_response,
            "messages":[{"role":"assistant","content":ai}],
            "uiMessages":[{
                "id":asst_id,
                "role":"assistant",
                "metadata":{"createdAt":asst_ms,"modelId":model_id,"provider":reply.provider,"resourceId":run.resource,"threadId":run.thread},
                "parts":ui
            }],
            "dbMessages":[{
                "id":asst_id,
                "role":"assistant",
                "content":db_content,
                "createdAt":asst_iso,
                "resourceId":run.resource,
                "threadId":run.thread
            }]
        })
    };
    let step_response = response_data(
        with_lead(&lead_ai, step_part.clone()),
        with_lead(&lead_ui, step_ui),
    );
    let final_response =
        response_data(with_lead(&lead_ai, final_ai), with_lead(&lead_ui, final_ui));
    let step = json!({
        "stepType":"initial",
        "content":with_lead(&lead_ai, step_part),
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

fn token_estimate(kind: &str, text: &str) -> Value {
    json!({
        "v":8,
        "source":"v8:tokenx",
        "key":format!("{kind}:{}", sha256_hex(text)),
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

/// The trailing assistant input a reply continues, as leading parts of the stored, message and UI shapes.
fn lead_parts(lead: Option<(&str, i64)>) -> [Vec<Value>; 3] {
    let Some((text, ms)) = lead else {
        return [Vec::new(), Vec::new(), Vec::new()];
    };
    [
        vec![json!({"type":"text","text":text,"createdAt":ms})],
        vec![json!({"type":"text","text":text,"providerOptions":{"mastra":{"createdAt":ms}}})],
        vec![json!({"type":"text","text":text,"providerMetadata":{"mastra":{"createdAt":ms}}})],
    ]
}

/// A reply part preceded by the leading parts of its message.
fn with_lead(lead: &[Value], part: Value) -> Vec<Value> {
    lead.iter().cloned().chain(std::iter::once(part)).collect()
}

fn user_content(text: &str, created_at: i64) -> Value {
    json!({
        "format":2,
        "content":text,
        "parts":[{
            "type":"text",
            "text":text,
            "createdAt":created_at,
            "providerMetadata":{"mastra":{"tokenEstimate":token_estimate("text", text)}}
        }]
    })
}

fn stored_content(text: &str, created_at: i64) -> Value {
    json!({
        "format":2,
        "content":text,
        "parts":[{"type":"text","text":text,"createdAt":created_at}]
    })
}

fn assistant_content(reply: &Reply, model_id: &str, created_at: i64, estimated: bool) -> Value {
    json!({
        "format":2,
        "content":reply.text,
        "metadata":{"modelId":model_id,"provider":reply.provider},
        "parts":[assistant_text_part(&reply.text, reply.item_id.as_deref(), created_at, estimated)]
    })
}

fn assistant_text_part(
    text: &str,
    item_id: Option<&str>,
    created_at: i64,
    estimated: bool,
) -> Value {
    let mut part = json!({"type":"text","text":text,"createdAt":created_at});
    let mut metadata = json!({});
    if estimated {
        metadata["mastra"] = json!({"tokenEstimate":token_estimate("text", text)});
    }
    if let Some(item_id) = item_id {
        metadata["openai"] = json!({"itemId":item_id});
    }
    if metadata.as_object().is_some_and(|keys| !keys.is_empty()) {
        part["providerMetadata"] = metadata;
    }
    part
}

fn assistant_error_part(error: &Value, created_at: i64) -> Value {
    let mut stored = json!({"name":error["name"],"message":error["message"]});
    if let Some(status) = error.get("statusCode") {
        stored["statusCode"] = status.clone();
    }
    if let Some(code) = error.get("code").and_then(Value::as_str) {
        stored["codes"] = json!([code]);
    }
    let mut part = json!({"type":"error","error":stored,"createdAt":created_at});
    let mut serialized = String::new();
    mastra_contracts::js_json::write_js_value(&part, &mut serialized);
    part["providerMetadata"]["mastra"]["tokenEstimate"] = token_estimate("part-error", &serialized);
    part
}

pub(super) fn storage_failure(headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error":"Internal Server Error"}),
        headers,
    )
}
