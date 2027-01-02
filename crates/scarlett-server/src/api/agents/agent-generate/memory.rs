use std::borrow::Cow;

use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use chrono::{DateTime, SecondsFormat, Utc};
use scarlett_runtime::auth::credentials::{credential_label, get_auth_provider_id};
use scarlett_runtime::pg::memory_api::MemoryScope;
use scarlett_runtime::pg::scarlett_memory::{self, NewMessage, Order};
use scarlett_runtime::turn::provider::WireRequest;
use scarlett_runtime::turn::reply_credential::RunCredential;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use uuid::Uuid;

use super::super::agent_lifecycle_runtime::Claim;
use super::super::request_auth::RequestAuth;
use super::super::native_json;
use super::completion::{invalid_request, provider_headers};
use super::openai::output_text_item;
use super::provider::openai_responses_wire;
use super::received_type;
use super::request::{Turn, provider_request, stored_message_content};
#[path = "memory_images.rs"]
mod images;
use super::task_wire::TaskText;
use super::text_completion::{anthropic_provider_metadata, anthropic_text, anthropic_warnings};
use super::tokenx;
use super::usage::{anthropic_usage, usage};
use scarlett_runtime::turn::turn_wire::WireKind;

#[path = "notification.rs"]
pub(in crate::units) mod notification;

#[path = "memory_observer.rs"]
pub(super) mod observer;

#[path = "memory_temporal.rs"]
mod temporal;

const RECALL: &str = include_str!("memory-recall.txt");
const ACTIVE_RECALL: &str = concat!(
    include_str!("memory-context.txt"),
    "\n\n",
    include_str!("memory-recall.txt")
);
const CONTINUATION: &str = include_str!("memory-continuation.txt");

const RESOURCE_REQUIRED: &str = "A resource ID is required when using memory. Provide memory.resource in the request body, or configure server auth with mapUserToResourceId to derive it from the authenticated user.";

const HISTORY_LIMIT: i64 = 10;

pub(super) struct Call<'a> {
    pub(super) provider: WireKind,
    pub(super) agent_id: &'a str,
    pub(super) model_id: &'a str,
    pub(super) instructions: &'a [&'a str],
    pub(super) stream: bool,
    pub(super) read_only: bool,
}

pub(super) enum Memory {
    Stored { run: Box<Run>, wire: WireRequest },
}

pub(super) struct Run {
    scope: MemoryScope,
    lease: Option<super::super::agent_subscribe::lease::ThreadLease>,
    credential: Option<RunCredential>,
    provider: WireKind,
    model_id: String,
    thread: String,
    resource: String,
    inputs: Vec<InputMessage>,
    observed_inputs: usize,
    history: Vec<Value>,
    active_observations: bool,
    observation_parts: Vec<Value>,
    observer_config: Option<Value>,
    estimated: bool,
    task_steps: Vec<TaskStep>,
    incoming: Option<temporal::Input>,
    read_only: bool,
    owns_thread: bool,
}

impl Run {
    pub(super) fn thread_scope(&self) -> (&str, &str) {
        (&self.resource, &self.thread)
    }

    pub(super) fn has_active_observations(&self) -> bool {
        self.active_observations
    }

    pub(super) fn tool_lease(&self) -> Option<&super::super::agent_subscribe::lease::ThreadLease> {
        self.lease.as_ref()
    }

    pub(super) fn task_thread(&self) -> Option<&str> {
        self.owns_thread.then_some(&self.thread)
    }

    pub(super) fn task_tenant(&self) -> &MemoryScope {
        &self.scope
    }

    pub(super) fn read_only(&self) -> bool {
        self.read_only
    }

    pub(super) fn append_follow_ups(
        &mut self,
        assistant: &str,
        pending: Vec<super::super::agent_subscribe::FollowUp>,
    ) {
        if !assistant.is_empty() {
            self.inputs.push(InputMessage {
                id: Uuid::new_v4().to_string(),
                role: "assistant".into(),
                text: assistant.to_owned(),
                media: None,
                metadata: None,
                signal: None,
                remember: true,
            });
        }
        for item in pending {
            self.inputs.push(InputMessage {
                id: item.signal["id"].as_str().unwrap_or_default().to_owned(),
                role: "user".into(),
                text: item.text,
                media: None,
                metadata: None,
                signal: Some(item.signal),
                remember: true,
            });
        }
    }

    pub(super) fn attach_signal(&mut self, signal: Value) {
        if let Some(input) = self.inputs.first_mut() {
            input.signal = Some(signal);
        }
    }
}

struct InputMessage {
    id: String,
    role: String,
    text: String,
    media: Option<Value>,
    metadata: Option<Value>,
    signal: Option<Value>,
    remember: bool,
}

struct TaskStep {
    id: String,
    lead: String,
    tail: String,
    segments: Option<Vec<String>>,
    invocations: Vec<Value>,
    signal: Option<Value>,
    created_at: i64,
}

pub(super) fn semantic_recall_requested(memory: &Value) -> bool {
    memory
        .get("config")
        .and_then(|config| config.pointer("/options/semanticRecall"))
        .or_else(|| {
            memory
                .get("options")
                .and_then(|options| options.get("semanticRecall"))
        })
        .is_some_and(|value| value == true || value.is_object())
}

pub(super) fn read_only_requested(request: &Value, config: &Value) -> bool {
    read_only_option(request, config) == Some(true)
}

pub(super) fn read_only_option(request: &Value, config: &Value) -> Option<bool> {
    fn configured(memory: &Value) -> Option<&Value> {
        memory
            .get("readOnly")
            .or_else(|| memory.pointer("/config/options/readOnly"))
            .or_else(|| memory.pointer("/options/readOnly"))
    }
    let requested = configured(request).and_then(Value::as_bool);
    let inherited = configured(config).and_then(Value::as_bool);
    if requested == Some(true) || inherited == Some(true) {
        Some(true)
    } else {
        requested.or(inherited)
    }
}

pub(super) fn semantic_recall_error(headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::NOT_IMPLEMENTED,
        json!({"error":"Semantic recall is on for this agent but no embedder is configured; turn off memory.config.options.semanticRecall to use it."}),
        headers,
    )
}

pub(super) async fn prepare(
    pool: &PgPool,
    auth: &RequestAuth,
    scope: &MemoryScope,
    input: &Value,
    thread_target: Option<&Value>,
    call: &Call<'_>,
    run_id: &str,
    lease: Option<super::super::agent_subscribe::lease::ThreadLease>,
    turns: &[Turn<'_>],
    headers: &HeaderMap,
) -> Result<Option<Memory>, Response> {
    if input.get("memory").is_some_and(semantic_recall_requested) {
        return Err(semantic_recall_error(headers));
    }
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
    let thread = match thread_target {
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
    let metadata = super::thread_metadata::for_request(&input["memory"]["thread"], headers)?;
    let Ok(stored_thread) =
        scarlett_runtime::pg::memory_api::get_thread_resource(pool, scope, thread, resource).await
    else {
        return Err(storage_failure(headers));
    };
    let exists = stored_thread.is_some();
    if !exists
        && thread_owned_by_another_resource(pool, scope, thread, resource)
            .await
            .map_err(|_| storage_failure(headers))?
    {
        return Err(native_json(
            StatusCode::NOT_FOUND,
            json!({"error":"Session not found"}),
            headers,
        ));
    }
    let mut history = if !exists {
        Vec::new()
    } else if call.agent_id == "code-agent" {
        scarlett_runtime::pg::memory_api::unobserved_messages(pool, scope, thread, resource)
            .await
            .map_err(|_| storage_failure(headers))?
    } else {
        last_messages(pool, scope, thread, resource)
            .await
            .map_err(|_| storage_failure(headers))?
    };
    let incoming = (call.agent_id == "code-agent" && call.stream && single_user_turn)
        .then(|| temporal::prepare(input, &mut history, &message_identity(thread, run_id, 0)));
    let turns = if incoming.as_ref().is_some_and(|i| i.recalled) {
        &[]
    } else {
        turns
    };
    let context = if call.agent_id == "code-agent" {
        observer::context(pool, scope, thread, resource, stored_thread.as_ref())
            .await
            .map_err(|_| storage_failure(headers))?
    } else {
        Vec::new()
    };
    let Some(wire) = memory_wire(call, &history, turns, &context) else {
        return Ok(None);
    };
    if !call.read_only {
        let mut tx = pool.begin().await.map_err(|_| storage_failure(headers))?;
        if let Some(lease) = &lease {
            super::super::agent_subscribe::lease::renew_in(&mut tx, lease)
                .await.map_err(|_| storage_failure(headers))?;
        }
        if call.agent_id == "code-agent" {
            estimate_history(&mut tx, scope, thread, resource, &mut history,
                incoming.as_ref().and_then(|i| i.boundary))
                .await.map_err(|_| storage_failure(headers))?;
        }
        if !exists && !super::thread_metadata::ensure(&mut tx, scope, thread, resource, metadata)
            .await.map_err(|_| storage_failure(headers))? {
            return Err(native_json(StatusCode::NOT_FOUND, json!({"error":"Session not found"}), headers));
        }
        tx.commit().await.map_err(|_| storage_failure(headers))?;
    }
    let observer_config = if !call.read_only && call.agent_id == "code-agent" && call.stream {
        observer::scoped_config(pool, auth, resource)
            .await
            .map_err(|_| storage_failure(headers))?
    } else {
        None
    };
    let credential = if call.agent_id == "code-agent" {
        let provider = super::AgentProvider::from(call.provider).name();
        sqlx::query_scalar::<_, String>(
            "SELECT type FROM model_provider_credentials WHERE org_id = $1 AND user_id = $2 AND provider = $3",
        )
        .bind(&auth.org_id)
        .bind(&auth.user_id)
        .bind(get_auth_provider_id(provider))
        .fetch_optional(pool)
        .await
        .map_err(|_| storage_failure(headers))?
        .and_then(|kind| credential_label(provider, &kind))
        .map(|label| RunCredential {
            label,
            owner_id: Some(auth.user_id.clone()),
        })
    } else {
        None
    };
    Ok(Some(Memory::Stored {
        wire,
        run: Box::new(Run {
            scope: scope.clone(),
            lease,
            credential,
            provider: call.provider,
            model_id: call.model_id.to_owned(),
            thread: thread.to_owned(),
            resource: resource.to_owned(),
            observed_inputs: 0,
            inputs: turns
                .iter()
                .filter(|turn| turn.role != "system")
                .enumerate()
                .map(|(index, turn)| InputMessage {
                    id: incoming
                        .as_ref()
                        .map_or_else(|| message_identity(thread, run_id, index), |input| input.id.clone()),
                    role: turn.role.to_owned(),
                    text: turn.text().into_owned(),
                    media: turn.has_files().then(|| stored_message_content(turn, 0)),
                    metadata: turn.metadata.cloned(),
                    signal: None,
                    remember: turn.metadata.and_then(|metadata| metadata.get("remember")) != Some(&Value::Bool(false)),
                })
                .collect(),
            history,
            active_observations: !context.is_empty(),
            observation_parts: Vec::new(),
            observer_config,
            estimated: call.agent_id == "code-agent",
            task_steps: Vec::new(),
            incoming,
            read_only: call.read_only,
            owns_thread: exists || !call.read_only,
        }),
    }))
}

fn message_identity(thread: &str, run_id: &str, index: usize) -> String {
    let mut hash = Sha256::new();
    hash.update((thread.len() as u64).to_be_bytes());
    hash.update(thread.as_bytes());
    hash.update(run_id.as_bytes());
    hash.update((index as u64).to_be_bytes());
    format!("turn-{:x}", hash.finalize())
}

async fn thread_owned_by_another_resource(
    pool: &PgPool,
    scope: &MemoryScope,
    thread: &str,
    resource: &str,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT EXISTS (SELECT 1 FROM scarlett_threads WHERE id=$1 AND "resourceId" IS DISTINCT FROM $2 AND org_id=$3 AND project_id=$4)"#,
    )
    .bind(thread)
    .bind(resource)
    .bind(scope.org_id())
    .bind(scope.project_id())
    .fetch_one(pool)
    .await
}

async fn estimate_history(
    tx: &mut sqlx::PgConnection,
    scope: &MemoryScope,
    thread: &str,
    resource: &str,
    history: &mut [Value],
    boundary: Option<usize>,
) -> Result<(), sqlx::Error> {
    let mut changes = Vec::new();
    for (position, message) in history.iter_mut().enumerate() {
        let content = &mut message["content"];
        let Some(parts) = content["parts"].as_array() else {
            continue;
        };
        let mut updated = (boundary == Some(position)).then(|| {
            let mut metadata = scarlett_runtime::settings::js::spread(content.get("metadata"));
            let mut scarlett = scarlett_runtime::settings::js::spread(metadata.get("scarlett"));
            scarlett.insert("responseBoundary".into(), true.into());
            metadata.insert("scarlett".into(), Value::Object(scarlett));
            let mut changed = content.clone();
            changed["metadata"] = Value::Object(metadata);
            changed
        });
        for (index, part) in parts.iter().enumerate() {
            let metadata = &part["providerMetadata"];
            if part["type"] == "text"
                && matches!(metadata, Value::Null | Value::Object(_))
                && matches!(metadata["scarlett"], Value::Null | Value::Object(_))
                && metadata["scarlett"]["tokenEstimate"].is_null()
                && let Some(text) = part["text"].as_str()
            {
                let next = updated.get_or_insert_with(|| content.clone());
                next["parts"][index]["providerMetadata"]["scarlett"]["tokenEstimate"] =
                    token_estimate("text", text);
            }
        }
        if let Some(updated) = updated {
            let original = std::mem::replace(content, updated);
            changes.push(json!({"id":message["id"],"original":original,"replacement":message["content"].to_string()}));
        }
    }
    if !changes.is_empty() {
        sqlx::query(
            r#"UPDATE scarlett_messages m SET content = c.replacement
            FROM jsonb_to_recordset($3) AS c(id text, original jsonb, replacement text)
            WHERE m.thread_id = $1 AND m."resourceId" = $2 AND m.id = c.id
              AND m.org_id=$4 AND m.project_id=$5
              AND public.scarlett_message_content(m.content) = c.original"#,
        )
        .bind(thread)
        .bind(resource)
        .bind(Value::Array(changes))
        .bind(scope.org_id())
        .bind(scope.project_id())
        .execute(&mut *tx)
        .await?;
    }
    Ok(())
}

fn memory_wire(
    call: &Call<'_>,
    history: &[Value],
    turns: &[Turn<'_>],
    context: &[String],
) -> Option<WireRequest> {
    let active = !context.is_empty();
    let mut instructions = call.instructions.to_vec();
    let mut static_instruction_count = instructions.len();
    if call.agent_id == "code-agent" {
        instructions.push(super::super::scarlett_task_state::INPUT_NOTICE);
        instructions.push(if active { ACTIVE_RECALL } else { RECALL });
        static_instruction_count = instructions.len();
        instructions.extend(context.iter().map(String::as_str));
    }
    match call.provider {
        WireKind::OpenAi => {
            let mut body = json!({
                "input": openai_input(call.model_id, &instructions, history, turns, active)?,
                "model": call.model_id,
            });
            if call.stream {
                body["stream"] = json!(true);
            }
            Some(openai_responses_wire(body))
        }
        WireKind::Anthropic => {
            let mut wire = provider_request(
                call.provider,
                call.model_id,
                &instructions,
                turns,
                call.stream,
                &[],
                None,
            )
            .ok()?;
            if active
                && static_instruction_count > 0
                && static_instruction_count < instructions.len()
                && let Some(system_blocks) =
                    wire.body.get_mut("system").and_then(Value::as_array_mut)
                && let Some(last_static) = system_blocks.get_mut(static_instruction_count - 1)
                && last_static.is_object()
                && last_static.get("cache_control").is_none()
            {
                last_static["cache_control"] = json!({"type": "ephemeral"});
            }
            if active || !history.is_empty() {
                let mut messages = anthropic_history(call.model_id, history)?;
                if active {
                    messages.insert(
                        0,
                        json!({"role":"user","content":[{"type":"text","text":CONTINUATION}]}),
                    );
                }
                messages.append(wire.body["messages"].as_array_mut()?);
                messages.dedup_by(|next, previous| {
                    if previous["role"] != next["role"] {
                        return false;
                    }
                    match (
                        previous["content"].as_array_mut(),
                        next["content"].as_array_mut(),
                    ) {
                        (Some(left), Some(right)) => {
                            left.append(right);
                            true
                        }
                        _ => false,
                    }
                });
                wire.body["messages"] = Value::Array(messages);
            }
            Some(wire)
        }
    }
}

fn anthropic_history(model_id: &str, history: &[Value]) -> Option<Vec<Value>> {
    let mut messages: Vec<Value> = Vec::new();
    for message in history {
        let content = &message["content"];
        let role = message["role"].as_str()?;
        if role == "signal" {
            let signal = signal_value(content)?;
            let text = super::super::scarlett_task_state::to_llm_message(&signal);
            let part = json!({"type":"text","text":text["content"]});
            messages.push(json!({"role":"user","content":[part]}));
        } else if role == "assistant"
            && content["parts"]
                .as_array()?
                .iter()
                .any(|p| p.get("toolInvocation").is_some())
        {
            for group in content["parts"]
                .as_array()?
                .split(|p| p["type"] == "step-start")
            {
                let mut segments = vec![String::new()];
                let mut calls = Vec::new();
                for part in group {
                    if part["type"] == "text" {
                        segments.last_mut()?.push_str(part["text"].as_str()?);
                    } else {
                        calls.push(stored_tool_call(part.get("toolInvocation")?));
                        segments.push(String::new());
                    }
                }
                if !calls.is_empty() {
                    let ordered = segments.iter().map(String::as_str).collect::<Vec<_>>();
                    super::task_wire::continue_turn(
                        WireKind::Anthropic,
                        &mut messages,
                        TaskText {
                            lead: &segments[0],
                            tail: &segments[1],
                            segments: (calls.len() > 1).then_some(ordered.as_slice()),
                        },
                        &calls,
                        None,
                    );
                } else if !segments[0].is_empty() {
                    messages.push(
                        json!({"role":"assistant","content":[{"type":"text","text":segments[0]}]}),
                    );
                }
            }
        } else if role == "user"
            && let Some(items) = images::history(WireKind::Anthropic, model_id, content)
        {
            messages.extend(items);
        } else if matches!(role, "user" | "assistant") {
            messages.push(json!({"role":role,"content":[{"type":"text","text":stored_message_text(content)?}]}));
        } else {
            return None;
        }
    }
    Some(messages)
}

fn openai_input(
    model_id: &str,
    instructions: &[&str],
    history: &[Value],
    turns: &[Turn<'_>],
    active: bool,
) -> Option<Vec<Value>> {
    let mut input = Vec::with_capacity(history.len() + turns.len() + 4);
    for text in instructions {
        input.push(json!({"role":"system","content":text}));
    }
    if active {
        input.push(openai_user(CONTINUATION));
    }
    for message in history {
        let content = &message["content"];
        match message["role"].as_str()? {
            "user" => match images::history(WireKind::OpenAi, model_id, content) {
                Some(items) => input.extend(items),
                None => input.push(openai_user(&stored_message_text(content)?)),
            },
            "signal" => {
                let signal = signal_value(content)?;
                let text =
                    super::super::scarlett_task_state::to_llm_message(&signal)["content"]
                        .as_str()?
                        .to_owned();
                input.push(openai_user(&text));
            }
            "assistant" => {
                for part in content["parts"].as_array()? {
                    if part["type"] == "tool-invocation" {
                        super::task_wire::append(
                            &mut input,
                            &stored_tool_call(&part["toolInvocation"]),
                        );
                    } else if part["type"] == "text" {
                        let item_id = part["providerMetadata"]["openai"]["itemId"].as_str();
                        match item_id {
                            Some(item_id) => {
                                input.push(json!({"type":"item_reference","id":item_id}))
                            }
                            None => input.push(json!({
                                "role":"assistant",
                                "content":part["text"].as_str()?
                            })),
                        }
                    }
                }
            }
            _ => return None,
        }
    }
    for turn in turns {
        if turn.has_images() {
            input.extend(images::provider_items(WireKind::OpenAi, model_id, turn)?);
            continue;
        }
        let text = turn.text();
        input.push(match turn.role {
            "user" => openai_user(&text),
            role => json!({"role":role,"content":text}),
        });
    }
    Some(input)
}

fn stored_message_text(content: &Value) -> Option<Cow<'_, str>> {
    if let Some(text) = content.as_str().or_else(|| content["content"].as_str()) {
        return Some(Cow::Borrowed(text));
    }
    let mut parts = content["parts"].as_array()?.iter().filter_map(|part| {
        (part["type"] == "text")
            .then(|| part["text"].as_str())
            .flatten()
    });
    let first = parts.next()?;
    let Some(second) = parts.next() else {
        return Some(Cow::Borrowed(first));
    };
    let mut text = String::with_capacity(first.len() + second.len());
    text.push_str(first);
    text.push_str(second);
    for part in parts {
        text.push_str(part);
    }
    Some(Cow::Owned(text))
}

fn openai_user(text: &str) -> Value {
    json!({"role":"user","content":[{"type":"input_text","text":text}]})
}

fn signal_value(content: &Value) -> Option<Value> {
    let mut signal = content["metadata"]["signal"].clone();
    signal["contents"] = content["parts"].as_array()?.first()?.get("text")?.clone();
    Some(signal)
}

fn tool_part(call: &Value, at: i64) -> Value {
    let mut invocation = call.clone();
    let mut options = invocation
        .as_object_mut()
        .and_then(|m| m.shift_remove("providerMetadata"))
        .unwrap_or_default();
    options["scarlett"] = super::task_events::call_token_estimates(call);
    invocation["state"] = if tool_error(call).is_some() {
        json!("output-error")
    } else {
        json!("result")
    };
    json!({"type":"tool-invocation","toolInvocation":invocation,"providerMetadata":options,"updatedAt":at})
}

fn tool_error(call: &Value) -> Option<&str> {
    call["errorText"].as_str()
}

fn stored_tool_call(call: &Value) -> Value {
    let mut invocation = call.clone();
    if tool_error(call).is_some() {
        invocation["state"] = json!("output-error");
    }
    invocation
}

struct Reply {
    provider: &'static str,
    text: String,
    item_id: Option<String>,
    usage: Value,
    provider_meta: Value,
}

impl Reply {
    fn new(provider: WireKind, response: &Value) -> Self {
        match provider {
            WireKind::OpenAi => {
                let (text, item_id) = output_text_item(response).unwrap_or_default();
                Self {
                    provider: "openai",
                    text: text.to_owned(),
                    item_id: Some(item_id.unwrap_or_default().to_owned()),
                    usage: usage(response),
                    provider_meta: json!({"openai":{"responseId":response["id"].as_str().unwrap_or_default()}}),
                }
            }
            WireKind::Anthropic => Self {
                provider: "anthropic",
                text: anthropic_text(response),
                item_id: None,
                usage: anthropic_usage(response),
                provider_meta: anthropic_provider_metadata(response),
            },
        }
    }
}

struct AssistantMessage<'a> {
    id: &'a str,
    content: &'a Value,
    created_at: &'a str,
}

struct Row {
    id: String,
    role: String,
    content: String,
    created_at: String,
}

impl Run {
    fn input_rows(
        &self,
        started_at: DateTime<Utc>,
    ) -> impl Iterator<Item = (&InputMessage, DateTime<Utc>, Value)> {
        self.inputs.iter().enumerate().map(move |(index, input)| {
            let at = started_at + chrono::Duration::milliseconds(index as i64);
            let mut content = match &input.media {
                Some(content) => images::with_timestamp(content.clone(), at.timestamp_millis()),
                None => self.input_content(&input.text, at.timestamp_millis()),
            };
            if input.media.is_none() && let Some(metadata) = &input.metadata {
                content["metadata"] = metadata.clone();
            }
            (input, at, content)
        })
    }

    fn recalled(&self, role: &str) -> Option<&Value> {
        let input = self.incoming.as_ref().filter(|i| i.recalled)?;
        self.history
            .last()
            .filter(|m| m["role"] == role && m["id"] == input.id)
    }

    fn message_id(&self) -> String {
        self.continuation()
            .and_then(|message| message["id"].as_str())
            .map_or_else(|| Uuid::new_v4().to_string(), str::to_owned)
    }

    fn continuation(&self) -> Option<&Value> {
        self.recalled("assistant").filter(|m| {
            self.task_steps.is_empty()
                && m["content"]["parts"]
                    .as_array()
                    .is_some_and(|parts| parts.iter().all(|p| p["type"] == "text"))
        })
    }

    fn boundary(&self) -> Option<&Value> {
        self.history.get(self.incoming.as_ref()?.boundary?)
    }

    fn reminder(&self) -> Option<&Value> {
        self.incoming.as_ref().filter(|i| i.inserted)?;
        self.history.last()
    }

    fn input_content(&self, text: &str, created_at: i64) -> Value {
        if !self.estimated {
            return stored_content(text, created_at);
        }
        let mut content = user_content(text, created_at);
        if let Some(ms) = self.incoming.as_ref().and_then(|i| i.part_ms) {
            content["parts"][0]["createdAt"] = ms.into();
            content["parts"][0]["providerMetadata"]["scarlett"]["createdAt"] = ms.into();
        }
        content
    }

    pub(super) fn estimator(&self) -> Option<fn(&Value) -> Value> {
        self.estimated
            .then_some(super::task_events::call_token_estimates)
    }

    pub(super) async fn complete_tools(
        self,
        pool: &PgPool,
        user_at: DateTime<Utc>,
        ctx: &scarlett_runtime::turn::responses_tool_projection::Context<'_>,
        body: Value,
        headers: &HeaderMap,
    ) -> Result<Value, Response> {
        let mut body = attach_ids(body, &self.thread, &self.resource);
        let mut content = body["messages"][1]["content"].take();
        for part in content["parts"].as_array_mut().into_iter().flatten() {
            if part["type"] == "tool-invocation"
                && let Some(fields) = part.as_object_mut()
            {
                fields.shift_remove("createdAt");
            }
        }
        let assistant = AssistantMessage {
            id: ctx.message_id,
            content: &content,
            created_at: ctx.created_at,
        };
        let Ok(mut stored) = self.save_and_list(pool, user_at, assistant).await else {
            return Err(storage_failure(headers));
        };
        if let Some(saved) = stored.iter_mut().find(|row| row["id"] == ctx.message_id) {
            for part in saved["content"]["parts"]
                .as_array_mut()
                .into_iter()
                .flatten()
            {
                if part["type"] == "tool-invocation" {
                    part["createdAt"] = part["updatedAt"].clone();
                }
            }
        }
        body["rememberedMessages"] = if body["steps"]
            .as_array()
            .is_some_and(|steps| steps.len() > 1)
        {
            Value::Array(
                stored
                    .iter()
                    .take_while(|row| row["id"] != ctx.message_id)
                    .cloned()
                    .collect(),
            )
        } else {
            Value::Array(self.history)
        };
        body["messages"] = Value::Array(stored);
        Ok(body)
    }

    async fn save_and_list(
        &self,
        pool: &PgPool,
        user_at: DateTime<Utc>,
        assistant: AssistantMessage<'_>,
    ) -> Result<Vec<Value>, scarlett_memory::MemoryError> {
        if self.read_only {
            let mut messages = self.history.clone();
            messages.push(json!({
                "id": assistant.id,
                "role": "assistant",
                "content": assistant.content,
                "createdAt": assistant.created_at,
                "resourceId": self.resource,
                "threadId": self.thread,
            }));
            return Ok(messages);
        }
        self.save(pool, user_at, Some(assistant)).await?;
        last_messages(pool, &self.scope, &self.thread, &self.resource).await
    }

    pub(super) fn reply_at(&self, user_at: DateTime<Utc>) -> DateTime<Utc> {
        user_at
            + chrono::Duration::milliseconds(
                (self.inputs.len() + self.task_steps.len() * 2).max(1) as i64
            )
    }

    fn trailing_assistant(&self, user_at: DateTime<Utc>) -> Option<(&str, i64)> {
        let input = self.inputs.last()?;
        (input.role == "assistant" && input.remember).then(|| {
            let index = self.inputs.len() - 1;
            let (ms, _) = stamp(user_at + chrono::Duration::milliseconds(index as i64));
            (input.text.as_str(), ms)
        })
    }

    async fn save(
        &self,
        pool: &PgPool,
        user_at: DateTime<Utc>,
        assistant: Option<AssistantMessage<'_>>,
    ) -> Result<(), scarlett_memory::MemoryError> {
        let mut tx = pool.begin().await?;
        if let Some(lease) = &self.lease {
            super::super::agent_subscribe::lease::renew_in(&mut tx, lease).await?;
        }
        self.save_in(&mut tx, user_at, assistant).await?;
        tx.commit().await?;
        Ok(())
    }

    async fn save_in(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        user_at: DateTime<Utc>,
        assistant: Option<AssistantMessage<'_>>,
    ) -> Result<(), scarlett_memory::MemoryError> {
        if self.read_only {
            return Ok(());
        }
        let merge = assistant.is_some()
            && self
                .inputs
                .last()
                .is_some_and(|input| input.role == "assistant" && input.remember);
        let plain = self.inputs.len() - usize::from(merge);
        let mut rows = Vec::with_capacity(
            plain + usize::from(!self.task_steps.is_empty()) + self.task_steps.len() + 1,
        );
        if self.observation_parts.is_empty()
            && let Some(marker) = self.reminder()
        {
            rows.push(Row {
                id: marker["id"].as_str().unwrap_or_default().to_owned(),
                role: "signal".to_owned(),
                content: marker["content"].to_string(),
                created_at: marker["createdAt"].as_str().unwrap_or_default().to_owned(),
            });
        }
        for (input, at, mut content) in self
            .input_rows(user_at)
            .take(plain)
            .skip(self.observed_inputs)
        {
            if !input.remember || input
                .signal
                .as_ref()
                .is_some_and(|signal| signal["transient"] == true)
            {
                continue;
            }
            if let Some(signal) = &input.signal {
                content["metadata"]["signal"] = signal.clone();
            }
            rows.push(Row {
                id: input.id.clone(),
                role: input.role.clone(),
                content: content.to_string(),
                created_at: stamp(at).1,
            });
        }
        if let Some(tools) = self.tool_content() {
            rows.push(Row {
                id: tools.id,
                role: "assistant".to_owned(),
                content: tools.content.to_string(),
                created_at: stamp(user_at + chrono::Duration::milliseconds(plain as i64)).1,
            });
        }
        for (index, step) in self.task_steps.iter().enumerate() {
            if let Some(signal) = &step.signal {
                let (created_at, created_at_iso) =
                    stamp(user_at + chrono::Duration::milliseconds((plain + index + 1) as i64));
                let mut stored_signal = signal.clone();
                if let Some(object) = stored_signal.as_object_mut() {
                    object.shift_remove("contents");
                }
                stored_signal["acceptedAt"] = json!(created_at_iso);
                stored_signal["createdAt"] = json!(created_at);
                let signal_content = json!({
                    "format": 2,
                    "metadata": {"signal": stored_signal},
                    "parts": [{"type":"text","text":signal["contents"],"createdAt":created_at}]
                });
                rows.push(Row {
                    id: signal["id"]
                        .as_str()
                        .map_or_else(|| Uuid::new_v4().to_string(), str::to_owned),
                    role: "signal".to_owned(),
                    content: signal_content.to_string(),
                    created_at: created_at_iso,
                });
            }
        }
        if let Some(assistant) = assistant {
            let mut content = assistant.content.clone();
            if merge {
                let (ms, _) = stamp(user_at + chrono::Duration::milliseconds(plain as i64));
                let mut parts =
                    vec![json!({"type":"text","text":self.inputs[plain].text,"createdAt":ms})];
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
        scarlett_runtime::pg::memory_api::append_turn_in(
            tx,
            &self.scope,
            &messages,
            self.continuation(),
        )
        .await
    }

    fn provider_name(&self) -> &'static str {
        super::AgentProvider::from(self.provider).name()
    }

    fn assistant_metadata(&self) -> Value {
        let mut metadata = json!({"modelId":self.model_id,"provider":self.provider_name()});
        if let Some(credential) = &self.credential {
            credential.stamp(&mut metadata);
        }
        metadata
    }

    fn tool_content(&self) -> Option<StreamAssistant> {
        let first = self.task_steps.first()?;
        let mut parts = Vec::new();
        let mut metadata = self.assistant_metadata();
        for (index, step) in self.task_steps.iter().enumerate() {
            if let Some(segments) = &step.segments {
                for (index, call) in step.invocations.iter().enumerate() {
                    if let Some(text) = segments.get(index).filter(|text| !text.is_empty()) {
                        parts.push(assistant_text_part(text, None, step.created_at, true));
                    }
                    parts.push(tool_part(call, step.created_at));
                }
                if let Some(text) = segments.last().filter(|text| !text.is_empty()) {
                    parts.push(assistant_text_part(text, None, step.created_at, true));
                }
            } else {
                if !step.lead.is_empty() {
                    parts.push(assistant_text_part(&step.lead, None, step.created_at, true));
                }
                parts.extend(
                    step.invocations
                        .iter()
                        .map(|call| tool_part(call, step.created_at)),
                );
            }
            let next_step = || json!({"type":"step-start","createdAt":step.created_at,"model":format!("{}/{}",self.provider_name(),self.model_id)});
            if step.segments.is_none() && !step.tail.is_empty() {
                parts.push(next_step());
                parts.push(assistant_text_part(&step.tail, None, step.created_at, true));
            }
            if step.signal.is_some() {
                metadata["scarlett"] = json!({"responseBoundary":true});
                parts.push(json!({"type":"step-start","createdAt":step.created_at}));
            } else if index + 1 < self.task_steps.len() {
                parts.push(next_step());
            }
        }
        let mut content = json!({"format":2,"metadata":metadata,"parts":parts});
        let text = self
            .task_steps
            .iter()
            .flat_map(|s| [s.lead.as_str(), s.tail.as_str()])
            .collect::<String>();
        if !text.is_empty() {
            content["content"] = text.into();
        }
        Some(StreamAssistant {
            id: first.id.clone(),
            timestamp: first.created_at,
            content,
        })
    }
}

pub(super) enum StreamOutcome<'a> {
    Reply { response: &'a Value, text: &'a str },
    Failure { text: &'a str, error: &'a Value },
    NoReply,
    Tools,
}

impl Run {
    fn stream_messages(&self, started_at: DateTime<Utc>) -> (Vec<Value>, Vec<Value>) {
        let mut history = self
            .history
            .iter()
            .flat_map(|message| {
                projected_messages(
                    message["role"].as_str().unwrap_or_default(),
                    &message["content"],
                )
            })
            .collect::<Vec<_>>();
        if self.active_observations {
            history.insert(
                0,
                json!({"role":"user","content":[{"type":"text","text":CONTINUATION}]}),
            );
        }
        if self.recalled("user").is_some() {
            let input = history.pop().into_iter().collect();
            return (history, input);
        }
        let input = self
            .input_rows(started_at)
            .map(|(input, _, content)| stream_message(&input.role, &content))
            .collect();
        (history, input)
    }

    async fn save_stream(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        user_at: DateTime<Utc>,
        outcome: StreamOutcome<'_>,
        message_id: &str,
    ) -> Result<Option<StreamAssistant>, scarlett_memory::MemoryError> {
        let (assistant_ms, created_at) = stamp(self.reply_at(user_at));
        let (text, item_id, error) = match outcome {
            StreamOutcome::Tools | StreamOutcome::NoReply => {
                self.save_in(tx, user_at, None).await?;
                return Ok(None);
            }
            StreamOutcome::Reply { response, text } => {
                let item_id = match self.provider {
                    WireKind::OpenAi => output_text_item(response).and_then(|(_, id)| id),
                    WireKind::Anthropic => None,
                };
                (text, item_id, None)
            }
            StreamOutcome::Failure { text, error } => (text, None, Some(error)),
        };
        let prior = self.continuation().filter(|_| error.is_none());
        let mut parts = prior
            .and_then(|m| m["content"]["parts"].as_array())
            .cloned()
            .unwrap_or_default();
        parts.extend_from_slice(&self.observation_parts);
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
            "metadata":self.assistant_metadata(),
            "parts":parts,
        });
        let (id, timestamp, created_at) = match prior {
            Some(message) => (
                message["id"].as_str().unwrap_or_default().to_owned(),
                message["createdAt"]
                    .as_str()
                    .and_then(|at| DateTime::parse_from_rfc3339(at).ok())
                    .map_or(assistant_ms, |at| at.timestamp_millis()),
                message["createdAt"]
                    .as_str()
                    .unwrap_or(&created_at)
                    .to_owned(),
            ),
            None => (message_id.to_owned(), assistant_ms, created_at),
        };
        self.save_in(
            tx,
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
            timestamp,
        }))
    }
}

pub(super) async fn network_context(
    pool: &PgPool,
    scope: &MemoryScope,
    thread: &str,
    resource: &str,
    history_limit: i64,
) -> Result<Vec<Value>, scarlett_memory::MemoryError> {
    if thread_owned_by_another_resource(pool, scope, thread, resource).await? {
        return Err(scarlett_memory::MemoryError::ThreadNotFound(
            thread.to_owned(),
        ));
    }
    if history_limit == 0 {
        return Ok(Vec::new());
    }
    let mut rows = scarlett_runtime::pg::memory_api::list_messages(
        pool,
        scope,
        thread,
        resource,
        0,
        history_limit,
        Order::Desc,
    )
    .await?;
    rows.reverse();
    Ok(rows)
}

pub(super) async fn append_network(
    pool: &PgPool,
    scope: &MemoryScope,
    thread: &str,
    resource: &str,
    role: &str,
    text: &str,
    ensure_thread: bool,
) -> Result<(), scarlett_memory::MemoryError> {
    if ensure_thread
        && !scarlett_runtime::pg::memory_api::ensure_thread(pool, scope, thread, resource).await?
    {
        return Err(scarlett_memory::MemoryError::ThreadNotFound(
            thread.to_owned(),
        ));
    }
    let mut tx = pool.begin().await?;
    append_network_in(&mut tx, scope, thread, resource, role, text).await?;
    Ok(tx.commit().await?)
}

pub(super) async fn append_network_in(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    scope: &MemoryScope,
    thread: &str,
    resource: &str,
    role: &str,
    text: &str,
) -> Result<(), scarlett_memory::MemoryError> {
    let id = Uuid::new_v4().to_string();
    let content = json!({"format":2,"parts":[{"type":"text","text":text}]}).to_string();
    scarlett_runtime::pg::memory_api::append_turn_in(
        tx,
        scope,
        &[NewMessage {
            id: &id,
            thread_id: thread,
            resource_id: resource,
            role,
            content: &content,
            created_at: None,
        }],
        None,
    )
    .await
}

pub(super) use observer::Error as StreamStartError;

pub(super) struct StreamTurn {
    pool: PgPool,
    run: Run,
    started_at: DateTime<Utc>,
    message_id: String,
    observation: Option<observer::Prepared>,
    lease: Option<super::super::agent_subscribe::lease::ThreadLease>,
}

impl StreamTurn {
    pub(super) fn run_mut(&mut self) -> &mut Run {
        &mut self.run
    }

    pub(super) async fn start(
        pool: &PgPool,
        mut run: Run,
        http: &super::RigHttp,
        call: &Call<'_>,
        turns: &[Turn<'_>],
        wire: &mut WireRequest,
        claim: &mut Claim<'_>,
    ) -> Result<Self, observer::Error> {
        let started_at = Utc::now();
        let message_id = run.message_id();
        let observation = if run.read_only || call.agent_id != "code-agent" {
            None
        } else {
            Some(observer::prepare(pool, &mut run, started_at, http, wire, claim).await?)
        };
        if !run.observation_parts.is_empty() {
            run.observed_inputs = run.inputs.len();
            let stored = scarlett_runtime::pg::memory_api::get_thread_resource(
                pool,
                &run.scope,
                &run.thread,
                &run.resource,
            )
            .await?;
            let context = observer::context(
                pool,
                &run.scope,
                &run.thread,
                &run.resource,
                stored.as_ref(),
            )
            .await?;
            run.active_observations = !context.is_empty();
            wire.body = memory_wire(call, &run.history, turns, &context)
                .ok_or(observer::Error::History)?
                .body;
        }
        Ok(Self {
            pool: pool.clone(),
            run,
            started_at,
            message_id,
            observation,
            lease: claim.lease(),
        })
    }

    pub(super) fn observation_parts(&self) -> Vec<Value> {
        self.run.observation_parts.clone()
    }

    pub(super) fn thread_scope(&self) -> (&str, &str) {
        self.run.thread_scope()
    }

    pub(super) fn has_active_observations(&self) -> bool {
        self.run.has_active_observations()
    }

    pub(super) fn started_at(&self) -> DateTime<Utc> {
        self.started_at
    }

    pub(super) fn message_id(&self) -> &str {
        &self.message_id
    }

    pub(super) fn tool_message_id(&self) -> Option<&str> {
        self.run.task_steps.first().map(|step| step.id.as_str())
    }

    pub(super) fn tool_lease(&self) -> Option<&super::super::agent_subscribe::lease::ThreadLease> {
        self.lease.as_ref()
    }

    pub(super) fn task_scope(&self) -> Option<(&PgPool, &MemoryScope, &str)> {
        self.run.task_thread().map(|thread| (&self.pool, self.run.task_tenant(), thread))
    }

    pub(super) fn read_only(&self) -> bool {
        self.run.read_only()
    }

    pub(super) fn has_recorded_tools(&self) -> bool {
        !self.run.task_steps.is_empty()
    }

    pub(super) fn boundary(&self) -> Vec<Value> {
        self.run.boundary().map_or_else(Vec::new, |msg| {
            projected_messages("assistant", &msg["content"])
        })
    }

    pub(super) fn reminder(&self) -> Option<Value> {
        signal_value(&self.run.reminder()?["content"])
    }

    pub(super) fn task_history(&self) -> &[Value] {
        &self.run.history
    }

    pub(super) fn observation_mut(&mut self) -> Option<&mut observer::Prepared> {
        self.observation.as_mut()
    }

    pub(super) fn record_tools(
        &mut self,
        TaskText {
            lead,
            tail,
            segments,
        }: TaskText<'_>,
        invocations: &[Value],
        signal: Option<&Value>,
    ) {
        let created_at = (self.started_at.timestamp_millis()
            + self.run.inputs.len() as i64
            + self.run.task_steps.len() as i64 * 2)
            .max(Utc::now().timestamp_millis());
        self.run.task_steps.push(TaskStep {
            lead: lead.to_owned(),
            tail: tail.to_owned(),
            segments: segments.map(|parts| parts.iter().map(|part| (*part).to_owned()).collect()),
            id: Uuid::new_v4().to_string(),
            invocations: invocations.to_vec(),
            signal: signal.cloned(),
            created_at,
        });
    }

    pub(super) fn take_projection(&mut self) -> (Vec<Value>, Vec<Value>, Option<Value>) {
        let (history, input) = self.run.stream_messages(self.started_at);
        (
            history,
            input,
            self.observation
                .as_mut()
                .and_then(|observation| observation.status.take()),
        )
    }
    pub(super) async fn save(
        &self,
        outcome: StreamOutcome<'_>,
    ) -> Result<StreamFinish<'_>, observer::Error> {
        let mut tx = self.pool.begin().await?;
        if let Some(lease) = &self.lease {
            super::super::agent_subscribe::lease::renew_in(&mut tx, lease).await?;
        }
        let assistant = self
            .run
            .save_stream(&mut tx, self.started_at, outcome, &self.message_id)
            .await?;
        if let Some(observation) = &self.observation {
            observation.commit_in(&mut tx).await?;
        }
        tx.commit().await?;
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
    pub(super) fn merge_continuation(&self, payload: &mut Value) {
        let Some(prior) = self.run.continuation() else {
            return;
        };
        if !self.assistant.as_ref().is_some_and(|a| prior["id"] == a.id) {
            return;
        }
        let Some(all) = payload["messages"]["all"].as_array_mut() else {
            return;
        };
        let [.., previous, reply] = all.as_mut_slice() else {
            return;
        };
        if let (Some(head), Some(tail)) = (
            previous["content"].as_array_mut(),
            reply["content"].as_array_mut(),
        ) {
            head.append(tail);
            let merged = json!([previous]);
            all.pop();
            payload["messages"]["nonUser"] = merged.clone();
            let step = &mut payload["output"]["steps"][0];
            step["content"] = json!([]);
            step["response"]["messages"] = merged;
        }
    }

    pub(super) fn response(self, metadata: &Value) -> Value {
        let mut response = metadata.clone();
        if let Some(fields) = response.as_object_mut() {
            fields.shift_remove("providerMetadata");
            fields.insert("threadId".into(), json!(self.run.thread));
            fields.insert("resourceId".into(), json!(self.run.resource));
        }
        let mut messages = Vec::new();
        let mut ui_messages = Vec::new();
        let previous = self.run.boundary().and_then(|msg| {
            Some(StreamAssistant {
                id: msg["id"].as_str()?.to_owned(),
                timestamp: DateTime::parse_from_rfc3339(msg["createdAt"].as_str()?)
                    .ok()?
                    .timestamp_millis(),
                content: msg["content"].clone(),
            })
        });
        for mut assistant in previous
            .into_iter()
            .chain(self.run.tool_content())
            .chain(self.assistant)
        {
            messages.extend(
                projected_messages("assistant", &assistant.content)
                    .into_iter()
                    .filter(|m| {
                        m["content"]
                            .as_array()
                            .is_some_and(|parts| !parts.is_empty())
                    }),
            );
            let mut parts = assistant.content["parts"].take();
            for part in parts.as_array_mut().into_iter().flatten() {
                if part["type"] == "text" {
                    if let Some(at) = part
                        .as_object_mut()
                        .and_then(|p| p.shift_remove("createdAt"))
                    {
                        part["providerMetadata"]["scarlett"]["createdAt"] = at;
                    }
                } else if matches!(
                    part["type"].as_str(),
                    Some("data-om-observation-start" | "data-om-observation-end")
                ) {
                    part["createdAt"] = assistant.timestamp.into();
                } else if let Some(call) = part.get("toolInvocation") {
                    let mut projected = json!({"type":format!("tool-{}",call["toolName"].as_str().unwrap_or_default()),"toolCallId":call["toolCallId"],"input":call["args"],"callProviderMetadata":part["providerMetadata"]});
                    if let Some(error) = tool_error(call) {
                        projected["state"] = json!("output-error");
                        projected["errorText"] = json!(error);
                    } else {
                        projected["state"] = json!("output-available");
                        projected["output"] = call["result"].clone();
                    }
                    *part = projected;
                }
            }
            let mut meta = assistant.content["metadata"].take();
            if !meta["modelId"].is_null() {
                meta["provider"] = metadata["modelMetadata"]["modelProvider"].clone();
            }
            meta["createdAt"] = assistant.timestamp.into();
            meta["threadId"] = json!(self.run.thread);
            meta["resourceId"] = json!(self.run.resource);
            ui_messages
                .push(json!({"id":assistant.id,"role":"assistant","metadata":meta,"parts":parts}));
        }
        response["messages"] = Value::Array(messages);
        response["uiMessages"] = Value::Array(ui_messages);
        response
    }
}

fn projected_messages(role: &str, content: &Value) -> Vec<Value> {
    if role == "signal"
        && let Some(signal) = signal_value(content)
    {
        let mut message = stream_message("user", content);
        message["content"][0]["text"] =
            super::super::scarlett_task_state::to_llm_message(&signal)["content"].take();
        return vec![message];
    }
    let mut messages = Vec::new();
    for group in content["parts"]
        .as_array()
        .into_iter()
        .flat_map(|parts| parts.split(|p| p["type"] == "step-start"))
    {
        let calls = group
            .iter()
            .filter_map(|part| {
                let mut call = stored_tool_call(part.get("toolInvocation")?);
                call["providerMetadata"] = part["providerMetadata"].clone();
                Some(call)
            })
            .collect::<Vec<_>>();
        if !calls.is_empty() {
            let mut seen_call = false;
            let interleaved = group.iter().any(|part| {
                seen_call |= part.get("toolInvocation").is_some();
                seen_call && part["type"] == "text"
            });
            if interleaved {
                let [mut assistant, tool] = super::task_events::pair(&calls, Vec::new());
                let mut ordered = Vec::new();
                for part in group {
                    if let Some(mut call) = part.get("toolInvocation").cloned() {
                        call["providerMetadata"] = part["providerMetadata"].clone();
                        ordered.push(super::task_events::call_part(&call));
                    } else {
                        ordered.extend(text_parts(std::slice::from_ref(part)));
                    }
                }
                assistant["content"] = Value::Array(ordered);
                messages.extend([assistant, tool]);
            } else {
                messages.extend(super::task_events::pair(&calls, text_parts(group)));
            }
        } else if !messages.is_empty() && !group.is_empty() {
            let parts = text_parts(group);
            if !parts.is_empty() {
                messages.push(json!({"role":role,"content":parts}));
            }
        }
    }
    if messages.is_empty() {
        messages.push(stream_message(role, content));
    } else if let Some(metadata) = content.get("metadata") {
        for message in &mut messages {
            if message["role"] == role {
                message["metadata"] = metadata.clone();
            }
        }
    }
    messages
}

fn stream_message(role: &str, content: &Value) -> Value {
    let parts = content["parts"].as_array().map_or_else(Vec::new, |parts| {
        parts
            .iter()
            .filter_map(|part| images::stream_part(part).or_else(|| text_part(part)))
            .collect()
    });
    let mut message = json!({"role":role,"content":parts});
    if let Some(metadata) = content.get("metadata") {
        message["metadata"] = metadata.clone();
    }
    message
}

fn text_parts(parts: &[Value]) -> Vec<Value> {
    parts.iter().filter_map(text_part).collect()
}

fn text_part(part: &Value) -> Option<Value> {
    let text = part.get("text")?.as_str()?;
    let mut options = part["providerMetadata"].clone();
    if let Some(timestamp) = part.get("createdAt") {
        options["scarlett"]["createdAt"] = timestamp.clone();
    }
    Some(json!({"type":"text","text":text,"providerOptions":options}))
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn complete(
    pool: &PgPool,
    run: Run,
    request: &Value,
    provider_response: &Value,
    response_headers: &HeaderMap,
    headers: &HeaderMap,
    cache_warnings: Vec<Value>,
    run_id: &str,
) -> Result<Value, Response> {
    let reply = Reply::new(run.provider, provider_response);
    let warnings = match run.provider {
        WireKind::Anthropic => anthropic_warnings(&run.model_id, cache_warnings),
        WireKind::OpenAi => Vec::new(),
    };
    let model_id = run.model_id.as_str();
    let text = reply.text.as_str();
    let item_id = reply.item_id.as_deref();
    let response_id = provider_response["id"].as_str().unwrap_or_default();
    let user_at = Utc::now();
    let asst_at = run.reply_at(user_at);
    let (asst_ms, asst_iso) = stamp(asst_at);
    let asst_id = Uuid::new_v4().to_string();
    let mut ui_metadata = run.assistant_metadata();
    let asst_content = assistant_content(&reply, &ui_metadata, asst_ms, run.estimated);
    ui_metadata["createdAt"] = json!(asst_ms);
    ui_metadata["resourceId"] = json!(run.resource);
    ui_metadata["threadId"] = json!(run.thread);
    let stored = run
        .save_and_list(
            pool,
            user_at,
            AssistantMessage {
                id: &asst_id,
                content: &asst_content,
                created_at: &asst_iso,
            },
        )
        .await;
    let Ok(stored) = stored else {
        return Err(storage_failure(headers));
    };

    let request_data = json!({"body":request});
    let mut final_scarlett = json!({"createdAt":asst_ms});
    if run.estimated {
        final_scarlett["tokenEstimate"] = token_estimate("text", text);
    }
    let step_part = json!({"type":"text","text":text,"providerOptions":part_keys(json!({"createdAt":asst_ms}), item_id)});
    let step_ui = json!({"type":"text","text":text,"providerMetadata":part_keys(json!({"createdAt":asst_ms}), item_id)});
    let final_ai = json!({"type":"text","text":text,"providerOptions":part_keys(final_scarlett.clone(), item_id)});
    let final_ui =
        json!({"type":"text","text":text,"providerMetadata":part_keys(final_scarlett, item_id)});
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
                "metadata":ui_metadata,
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
        "usage":reply.usage.clone(),"warnings":warnings,"request":request_data,"response":step_response
    });
    Ok(json!({
        "files":[],"finishReason":"stop","messages":stored,
        "providerMetadata":reply.provider_meta,"reasoning":[],"rememberedMessages":run.history,
        "request":request_data,"response":final_response,"runId":run_id,"sources":[],
        "steps":[step],"text":text,"toolCalls":[],"toolResults":[],"totalUsage":reply.usage.clone(),
        "usedFallbackValue":false,"usage":reply.usage,"warnings":warnings
    }))
}

fn attach_ids(mut body: Value, thread: &str, resource: &str) -> Value {
    let ids = |value: &mut Value| {
        value["resourceId"] = json!(resource);
        value["threadId"] = json!(thread);
    };
    if let Some(messages) = body["messages"].as_array_mut() {
        messages.iter_mut().for_each(ids);
    }
    ids(&mut body["response"]["dbMessages"][0]);
    ids(&mut body["response"]["uiMessages"][0]["metadata"]);
    for step in body["steps"].as_array_mut().into_iter().flatten() {
        ids(&mut step["response"]["dbMessages"][0]);
        ids(&mut step["response"]["uiMessages"][0]["metadata"]);
    }
    body
}

async fn last_messages(
    pool: &PgPool,
    scope: &MemoryScope,
    thread: &str,
    resource: &str,
) -> Result<Vec<Value>, scarlett_memory::MemoryError> {
    let mut messages = scarlett_runtime::pg::memory_api::list_messages(
        pool,
        scope,
        thread,
        resource,
        0,
        HISTORY_LIMIT,
        Order::Desc,
    )
    .await?;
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

pub(super) fn token_estimate(kind: &str, text: &str) -> Value {
    json!({
        "v":8,
        "source":"v8:tokenx",
        "key":format!("{kind}:{}", sha256_hex(text)),
        "tokens":tokenx::estimate_token_count(text),
    })
}

fn part_keys(scarlett: Value, item_id: Option<&str>) -> Value {
    let mut keys = json!({"scarlett": scarlett});
    if let Some(item_id) = item_id {
        keys["openai"] = json!({"itemId": item_id});
    }
    keys
}

fn lead_parts(lead: Option<(&str, i64)>) -> [Vec<Value>; 3] {
    let Some((text, ms)) = lead else {
        return [Vec::new(), Vec::new(), Vec::new()];
    };
    [
        vec![json!({"type":"text","text":text,"createdAt":ms})],
        vec![json!({"type":"text","text":text,"providerOptions":{"scarlett":{"createdAt":ms}}})],
        vec![json!({"type":"text","text":text,"providerMetadata":{"scarlett":{"createdAt":ms}}})],
    ]
}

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
            "providerMetadata":{"scarlett":{"tokenEstimate":token_estimate("text", text)}}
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

fn assistant_content(reply: &Reply, metadata: &Value, created_at: i64, estimated: bool) -> Value {
    json!({
        "format":2,
        "content":reply.text,
        "metadata":metadata,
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
        metadata["scarlett"] = json!({"tokenEstimate":token_estimate("text", text)});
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
    estimated_part(
        json!({"type":"error","error":stored,"createdAt":created_at}),
        "part-error",
    )
}

fn estimated_part(mut part: Value, kind: &str) -> Value {
    let mut serialized = String::new();
    scarlett_core::contracts::js_json::write_js_value(&part, &mut serialized);
    part["providerMetadata"]["scarlett"]["tokenEstimate"] = token_estimate(kind, &serialized);
    part
}

pub(super) fn storage_failure(headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error":"Internal Server Error"}),
        headers,
    )
}
#[cfg(test)]
mod ordered_tool_tests {
    use super::{
        Run, StreamFinish, TaskStep, anthropic_history, openai_input, projected_messages, temporal,
    };
    use scarlett_runtime::pg::memory_api::MemoryScope;
    use scarlett_runtime::turn::turn_wire::WireKind;
    use serde_json::{Value, json};

    fn call(id: &str, name: &str) -> Value {
        json!({"toolCallId":id,"toolName":name,"args":{},"result":{"ok":true}})
    }

    fn run(step: TaskStep) -> Run {
        Run {
            scope: MemoryScope::new("local", uuid::Uuid::nil()),
            lease: None,
            credential: None,
            provider: WireKind::Anthropic,
            model_id: "claude-test".into(),
            thread: "thread".into(),
            resource: "resource".into(),
            inputs: Vec::new(),
            observed_inputs: 0,
            history: Vec::new(),
            active_observations: false,
            observation_parts: Vec::new(),
            observer_config: None,
            estimated: false,
            task_steps: vec![step],
            incoming: None,
            read_only: false,
            owns_thread: true,
        }
    }

    fn identity_run() -> Run {
        Run {
            scope: MemoryScope::new("local", uuid::Uuid::nil()),
            lease: None,
            credential: None,
            provider: WireKind::Anthropic,
            model_id: "claude-test".into(),
            thread: "thread".into(),
            resource: "resource".into(),
            inputs: Vec::new(),
            observed_inputs: 0,
            history: Vec::new(),
            active_observations: false,
            observation_parts: Vec::new(),
            observer_config: None,
            estimated: false,
            task_steps: Vec::new(),
            incoming: None,
            read_only: true,
            owns_thread: false,
        }
    }

    #[test]
    fn fresh_runs_generate_a_distinct_message_id_per_reply() {
        let first = identity_run().message_id();
        let second = identity_run().message_id();
        assert_ne!(first, second);
        assert!(uuid::Uuid::parse_str(&first).is_ok());
        assert!(uuid::Uuid::parse_str(&second).is_ok());
    }

    #[test]
    fn remembered_replies_reuse_their_stored_message_id() {
        let mut run = identity_run();
        run.history.push(json!({
            "id":"stored-message-id",
            "role":"assistant",
            "createdAt":"2027-01-01T00:00:00.000Z",
            "content":{"format":2,"content":"previous","parts":[{"type":"text","text":"previous"}]}
        }));
        run.incoming = Some(temporal::Input {
            id: "stored-message-id".into(),
            part_ms: None,
            inserted: false,
            recalled: true,
            boundary: None,
        });
        assert!(run.continuation().is_some());
        assert_eq!(run.message_id(), "stored-message-id");
        run.task_steps.push(TaskStep {
            id: "tool-message".into(),
            lead: String::new(),
            tail: String::new(),
            segments: None,
            invocations: Vec::new(),
            signal: None,
            created_at: 1,
        });
        assert!(run.continuation().is_none());
        assert_ne!(run.message_id(), "stored-message-id");
    }

    #[test]
    fn saved_multi_tool_parts_reload_with_their_original_order() {
        let run = run(TaskStep {
            id: "message".into(),
            lead: "before".into(),
            tail: "betweenafter".into(),
            segments: Some(vec!["before".into(), "between".into(), "after".into()]),
            invocations: vec![call("toolu_a", "task_write"), call("toolu_b", "task_check")],
            signal: None,
            created_at: 42,
        });
        let saved = run.tool_content().unwrap().content;
        let stored: Value = serde_json::from_str(&saved.to_string()).unwrap();
        let parts = stored["parts"].as_array().unwrap();
        assert_eq!(
            parts
                .iter()
                .map(|part| part["type"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["text", "tool-invocation", "text", "tool-invocation", "text"]
        );
        let history = anthropic_history("claude-test", &[json!({"role":"assistant","content":stored})]).unwrap();
        assert_eq!(
            history[0]["content"],
            json!([
                {"type":"text","text":"before"},
                {"type":"tool_use","id":"toolu_a","name":"task_write","input":{}},
                {"type":"text","text":"between"},
                {"type":"tool_use","id":"toolu_b","name":"task_check","input":{}},
                {"type":"text","text":"after"}
            ])
        );
        assert_eq!(
            history[1]["content"],
            json!([
                {"type":"tool_result","tool_use_id":"toolu_a","content":"{\"ok\":true}"},
                {"type":"tool_result","tool_use_id":"toolu_b","content":"{\"ok\":true}"}
            ])
        );
        let projected = projected_messages("assistant", &saved);
        let types = projected[0]["content"]
            .as_array()
            .unwrap()
            .iter()
            .map(|part| part["type"].as_str().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(types, ["text", "tool-call", "text", "tool-call", "text"]);
    }

    #[test]
    fn failed_task_survives_transcript_reload_and_finish_projection() {
        let run = run(TaskStep {
            id: "failed-tool".into(),
            lead: String::new(),
            tail: String::new(),
            segments: Some(vec![String::new(), String::new()]),
            invocations: vec![json!({"toolCallId":"toolu_failed","toolName":"task_check",
                "args":{},"state":"output-error","errorText":"task storage unavailable"})],
            signal: None,
            created_at: 42,
        });
        let mut stored = run.tool_content().unwrap().content;
        assert_eq!(
            stored["parts"][0]["toolInvocation"]["state"],
            "output-error"
        );
        stored["parts"][0]["toolInvocation"]["state"] = json!("result");
        let history = anthropic_history("claude-test", &[json!({"role":"assistant","content":stored})]).unwrap();
        assert_eq!(
            history[1]["content"][0],
            json!({"type":"tool_result","tool_use_id":"toolu_failed",
            "content":"task storage unavailable","is_error":true})
        );
        let messages = projected_messages("assistant", &stored);
        assert_eq!(
            messages[1]["content"][0]["output"],
            json!({"type":"error-text","value":"task storage unavailable"})
        );
        let openai = openai_input(
            "gpt-4o-mini",
            &[],
            &[json!({"role":"assistant","content":stored})],
            &[],
            false,
        )
        .unwrap();
        let output = openai
            .iter()
            .find(|item| item["type"] == "function_call_output")
            .unwrap();
        assert_eq!(output["call_id"], "toolu_failed");
        assert_eq!(
            serde_json::from_str::<Value>(output["output"].as_str().unwrap()).unwrap(),
            json!({"error":"task storage unavailable"})
        );
        let finish = StreamFinish {
            run: &run,
            assistant: None,
        }
        .response(&json!({}));
        let tool = &finish["uiMessages"][0]["parts"][0];
        assert_eq!(tool["state"], "output-error");
        assert_eq!(tool["errorText"], "task storage unavailable");
        assert!(tool.get("output").is_none());
    }

    #[test]
    fn older_single_tool_tail_remains_a_separate_assistant_message() {
        let run = run(TaskStep {
            id: "message".into(),
            lead: "before".into(),
            tail: "after".into(),
            segments: None,
            invocations: vec![call("toolu_a", "task_write")],
            signal: None,
            created_at: 42,
        });
        let saved = run.tool_content().unwrap().content;
        let history = anthropic_history("claude-test", &[json!({"role":"assistant","content":saved})]).unwrap();
        assert_eq!(
            history[0]["content"],
            json!([
                {"type":"text","text":"before"},
                {"type":"tool_use","id":"toolu_a","name":"task_write","input":{}}
            ])
        );
        assert_eq!(history[1]["content"][0]["tool_use_id"], "toolu_a");
        assert_eq!(
            history[2],
            json!({"role":"assistant","content":[{"type":"text","text":"after"}]})
        );
    }

    #[tokio::test]
    async fn history_estimates_persist_alongside_older_plain_text()
    -> Result<(), Box<dyn std::error::Error>> {
        let db = replay_db_rs::ReplayDb::start(replay_db_rs::ToolPaths::from_path()?).await?;
        let pool = sqlx::PgPool::connect(&db.url()).await?;
        crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
        let scope = MemoryScope::new("local", uuid::Uuid::nil());
        for thread in ["target", "foreign"] {
            scarlett_runtime::pg::memory_api::ensure_thread(&pool, &scope, thread, "resource")
                .await?;
        }
        sqlx::query(
            r#"INSERT INTO public.scarlett_messages
                 (id, thread_id, content, role, type, "createdAt", "createdAtZ", "resourceId", org_id, project_id)
               VALUES ('structured', 'target', $1, 'assistant', 'v2', now(), now(), 'resource', 'local', $2),
                      ('same-raw', 'target', 'legacy plain text', 'assistant', 'v2', now(), now(), 'resource', 'local', $2),
                      ('foreign-raw', 'foreign', 'other thread plain text', 'assistant', 'v2', now(), now(), 'resource', 'local', $2)"#,
        )
        .bind(json!({"format":2,"parts":[{"type":"text","text":"Estimate this transcript."}]}).to_string())
        .bind(scope.project_id())
        .execute(&pool)
        .await?;

        let mut history = super::last_messages(&pool, &scope, "target", "resource").await?;
        assert_eq!(history.len(), 2);
        let mut tx = pool.begin().await?;
        super::estimate_history(&mut tx, &scope, "target", "resource", &mut history, None).await?;
        tx.commit().await?;

        let stored = super::last_messages(&pool, &scope, "target", "resource").await?;
        let structured = stored
            .iter()
            .find(|row| row["id"] == "structured")
            .ok_or("missing structured message")?;
        assert!(
            structured["content"]["parts"][0]["providerMetadata"]["scarlett"]["tokenEstimate"]["tokens"]
                .as_u64()
                .is_some_and(|tokens| tokens > 0)
        );
        let older_data = stored
            .iter()
            .find(|row| row["id"] == "same-raw")
            .ok_or("missing same-thread message")?;
        assert_eq!(older_data["content"], "legacy plain text");
        let foreign = super::last_messages(&pool, &scope, "foreign", "resource").await?;
        assert_eq!(foreign[0]["content"], "other thread plain text");
        pool.close().await;
        db.stop().await?;
        Ok(())
    }

    #[tokio::test]
    async fn multi_tool_parts_survive_postgres_restart_and_reload()
    -> Result<(), Box<dyn std::error::Error>> {
        let tools = replay_db_rs::ToolPaths::from_path()?;
        let database = replay_db_rs::ReplayDb::start(tools.clone()).await?;
        let schema = include_str!("../../../../../../migrations/whole-schema-scarlett.sql");
        let start = schema
            .find("CREATE TABLE IF NOT EXISTS public.scarlett_threads")
            .ok_or("missing thread schema")?;
        let end = schema
            .find("CREATE TABLE IF NOT EXISTS public.scarlett_resources")
            .ok_or("missing resources schema")?;
        database.apply(&schema[start..end]).await?;
        let pool = sqlx::PgPool::connect(&database.url()).await?;
        let scope = MemoryScope::new("local", uuid::Uuid::nil());
        assert!(
            scarlett_runtime::pg::memory_api::ensure_thread(&pool, &scope, "thread", "resource")
                .await?
        );
        let run = run(TaskStep {
            id: "message".into(),
            lead: "before".into(),
            tail: "betweenafter".into(),
            segments: Some(vec!["before".into(), "between".into(), "after".into()]),
            invocations: vec![call("toolu_a", "task_write"), call("toolu_b", "task_check")],
            signal: None,
            created_at: 42,
        });
        run.save(&pool, chrono::Utc::now(), None).await?;
        let before = super::last_messages(&pool, &scope, "thread", "resource").await?;
        assert_eq!(before.len(), 1);
        pool.close().await;
        let restart = std::process::Command::new(&tools.pg_ctl)
            .arg("-D")
            .arg(database.data_dir())
            .arg("-l")
            .arg(database.data_dir().join("restart.log"))
            .args(["-w", "-t", "30", "-m", "fast", "restart"])
            .output()?;
        assert!(
            restart.status.success(),
            "PostgreSQL restart failed: {}",
            String::from_utf8_lossy(&restart.stderr)
        );
        let pool = sqlx::PgPool::connect(&database.url()).await?;
        let after = super::last_messages(&pool, &scope, "thread", "resource").await?;
        assert_eq!(after, before);
        let history = anthropic_history("claude-test", &after).ok_or("stored history did not reconstruct")?;
        assert_eq!(
            history[0]["content"],
            json!([
                {"type":"text","text":"before"},
                {"type":"tool_use","id":"toolu_a","name":"task_write","input":{}},
                {"type":"text","text":"between"},
                {"type":"tool_use","id":"toolu_b","name":"task_check","input":{}},
                {"type":"text","text":"after"}
            ])
        );
        assert_eq!(history[1]["content"][0]["tool_use_id"], "toolu_a");
        assert_eq!(history[1]["content"][1]["tool_use_id"], "toolu_b");
        let responses =
            super::openai_input("gpt-4o-mini", &[], &after, &[], false).ok_or("OpenAI history failed")?;
        assert_eq!(
            responses
                .iter()
                .map(|item| item["type"].as_str().unwrap_or("message"))
                .collect::<Vec<_>>(),
            [
                "message",
                "function_call",
                "function_call_output",
                "message",
                "function_call",
                "function_call_output",
                "message"
            ]
        );
        assert_eq!(responses[1]["call_id"], "toolu_a");
        assert_eq!(responses[2]["call_id"], "toolu_a");
        assert_eq!(responses[4]["call_id"], "toolu_b");
        assert_eq!(responses[5]["call_id"], "toolu_b");
        pool.close().await;
        database.stop().await?;
        Ok(())
    }

    #[test]
    fn memory_wire_keeps_static_instructions_first_with_breakpoint_before_dynamic_recall() {
        let call = super::Call {
            agent_id: "code-agent",
            provider: WireKind::Anthropic,
            model_id: "claude-sonnet-4-5",
            instructions: &["Static system prompt."],
            stream: false,
            read_only: false,
        };
        let turns = [super::Turn::from_text("user", "Continue the task.")];
        let context = vec![
            "<observations>Observed fact.</observations>".to_owned(),
            "<current-task>Working on tests.</current-task>".to_owned(),
        ];
        let wire = super::memory_wire(&call, &[], &turns, &context).expect("memory wire");
        let system = wire.body["system"].as_array().expect("system blocks");
        assert_eq!(system.len(), 5);
        assert_eq!(system[0]["text"], "Static system prompt.");
        assert_eq!(
            system[1]["text"],
            super::super::super::scarlett_task_state::INPUT_NOTICE
        );
        assert_eq!(system[2]["text"], super::ACTIVE_RECALL);
        assert_eq!(system[2]["cache_control"], json!({"type": "ephemeral"}));
        assert_eq!(system[3]["text"], context[0]);
        assert!(system[3].get("cache_control").is_none());
        assert_eq!(system[4]["text"], context[1]);
        assert!(system[4].get("cache_control").is_none());
    }
}
