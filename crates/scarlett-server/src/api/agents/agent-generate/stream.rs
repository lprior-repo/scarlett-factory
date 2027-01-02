use std::ops::ControlFlow;

use axum::body::{Body, Bytes};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::Response;
use futures_util::{StreamExt, future, stream};
use rig_core::http_client::framing::SseFramer;
use rig_core::providers::openai::responses_api::streaming::{
    ResponsesEvent, classify_responses_payload,
};
use rig_core::wire::WireEvent;
use scarlett_core::contracts::js_json::write_js_value;
use scarlett_runtime::turn::anthropic_stream::Message as AnthropicState;
use scarlett_runtime::turn::{
    provider::WireRequest,
    rig_http::{BodyStream, RigHttp, StreamReply},
};
use serde_json::{Value, json};

use super::super::agent_lifecycle_runtime::Journal;
use super::super::agent_subscribe::ThreadRunGuard;
use super::AgentProvider;
use super::completion::provider_headers;
use super::memory::{StreamFinish, StreamOutcome, StreamTurn};
use super::openai::{
    FailedEvent, failed_stream_payload, output_text, output_text_item, stream_payload,
};
use super::request::{Turn, turn_messages};
use super::text_completion;
use super::usage::js_numbers;
use super::{native_json, native_raw_json};
use scarlett_runtime::turn::turn_wire::WireKind;

#[path = "task_stream.rs"]
mod tasks;

const DONE: &str = "data: [DONE]\n\n";

pub(super) struct StreamContext {
    pub(super) model_id: String,
    pub(super) timestamp: i64,
    pub(super) timestamp_string: String,
    pub(super) provider_headers: Value,
    pub(super) message_id: String,
    input_messages: Vec<Value>,
    history_messages: Vec<Value>,
}

#[derive(Clone, Copy)]
enum TextPartId<'a> {
    Provider(&'a str),
    Generated,
}

impl StreamContext {
    pub(super) fn messages(&self, non_user: &[Value]) -> Value {
        let all = self
            .history_messages
            .iter()
            .chain(&self.input_messages)
            .chain(non_user)
            .collect::<Vec<_>>();
        json!({"all":all,"user":self.input_messages,"nonUser":non_user})
    }
}

#[derive(Clone, Copy)]
enum StreamFailure {
    Transport,
    Invalid,
    Storage,
}

impl StreamFailure {
    fn message(self) -> &'static str {
        match self {
            Self::Transport => "Model provider response failed",
            Self::Invalid => "Invalid streaming response from model provider",
            Self::Storage => "Internal Server Error",
        }
    }
}

struct Projection {
    run_id: String,
    ctx: StreamContext,
    agent_id: String,
    provider: AgentProvider,
    started: bool,
    text_id: Option<String>,
    emitted_text: bool,
    step_started: bool,
    attachment_retry: bool,
    status: Option<Value>,
    observation_parts: Vec<Value>,
    reminder: Option<Value>,
    boundary: Vec<Value>,
    tasks: Option<Box<tasks::Turn>>,
}

fn prepend_boundary(payload: &mut Value, boundary: &[Value]) {
    if boundary.is_empty() {
        return;
    }
    if let Some(non_user) = payload["messages"]["nonUser"].as_array_mut() {
        non_user.splice(..0, boundary.iter().cloned());
    }
    for step in payload["output"]["steps"]
        .as_array_mut()
        .into_iter()
        .flatten()
    {
        if let Some(messages) = step["response"]["messages"].as_array_mut() {
            messages.splice(..0, boundary.iter().cloned());
        }
    }
}

impl Projection {
    fn start(&mut self, out: &mut String) {
        if !self.started {
            self.started = true;
            event(
                out,
                json!({"type":"start","runId":self.run_id,"from":"AGENT","payload":{"id":self.agent_id,"messageId":self.ctx.message_id}}),
            );
        }
        if self.step_started {
            return;
        }
        if let Some(signal) = self.reminder.take() {
            event(
                out,
                json!({"type":"data-signal","data":signal,"transient":true}),
            );
        }
        for mut part in self.observation_parts.drain(..) {
            part["transient"] = true.into();
            event(out, part);
        }
        if let Some(status) = &self.status {
            event_ref(out, status);
        }
        if let Some(signal) = self.tasks.as_mut().and_then(|t| t.signal.take()) {
            event(
                out,
                json!({"type":"data-signal","data":signal,"transient":true}),
            );
        }
        self.step_started = true;
        let provider = self.provider.name();
        let step = json!({"runId":self.run_id,"from":"AGENT","type":"step-start","payload":{"warnings":[],"messageId":self.ctx.message_id,"startedAt":self.ctx.timestamp,"modelId":self.ctx.model_id,"provider":provider,"request":{}}});
        if std::mem::take(&mut self.attachment_retry) {
            event_ref(out, &step);
        }
        event(out, step);
    }

    fn text(&mut self, out: &mut String, id: TextPartId<'_>, text: &str) {
        if self.text_id.is_none() {
            let owned = match id {
                TextPartId::Provider(id) => id.to_owned(),
                TextPartId::Generated => self.ctx.message_id.clone(),
            };
            self.start(out);
            with_item(
                self.run_id.as_str(),
                out,
                self.provider,
                "text-start",
                json!({"id":&owned}),
                &owned,
            );
            self.text_id = Some(owned);
        } else if !self.text_matches(id) {
            return;
        }
        if let Some(id) = self.text_id.as_deref() {
            self.emitted_text = true;
            event(
                out,
                json!({"type":"text-delta","runId":self.run_id,"from":"AGENT","payload":{"id":id,"text":text}}),
            );
        }
    }

    fn text_matches(&self, id: TextPartId<'_>) -> bool {
        let Some(current) = self.text_id.as_deref() else {
            return false;
        };
        match id {
            TextPartId::Provider(id) => current == id,
            TextPartId::Generated => current == self.ctx.message_id.as_str(),
        }
    }

    fn finish(
        &mut self,
        out: &mut String,
        mut response: Value,
        reply_text: &str,
        memory: Option<StreamFinish<'_>>,
        continuing: bool,
    ) {
        self.start(out);
        js_numbers(&mut response);
        let step = match self.provider {
            AgentProvider::Native(WireKind::OpenAi) => {
                if self.text_id.is_none() {
                    let (text, id) = output_text_item(&response).unwrap_or_default();
                    self.text(
                        out,
                        id.as_deref()
                            .map_or(TextPartId::Generated, TextPartId::Provider),
                        text,
                    );
                }
                stream_payload(&self.ctx, &response)
            }
            AgentProvider::Native(WireKind::Anthropic) | AgentProvider::Chat(_) => {
                if self.text_id.is_none() && !reply_text.is_empty() {
                    self.text(out, TextPartId::Generated, reply_text);
                }
                text_completion::stream_payload(self.provider, &self.ctx, &response, reply_text)
            }
        };
        self.end_text(out);
        if continuing {
            event(
                out,
                json!({"type":"step-finish","runId":self.run_id,"from":"AGENT","payload":step}),
            );
            self.step_started = false;
        } else {
            self.finish_step(out, step, memory);
        }
    }

    fn end_text(&mut self, out: &mut String) {
        if let Some(id) = self.text_id.take().as_deref() {
            with_item(
                &self.run_id,
                out,
                self.provider,
                "text-end",
                json!({"type":"text-end","id":id}),
                id,
            );
        }
    }

    fn finish_step(&self, out: &mut String, mut step: Value, memory: Option<StreamFinish<'_>>) {
        if let Some(stored) = &memory {
            stored.merge_continuation(&mut step);
        }
        if let Some(tasks) = &self.tasks {
            tasks.steps.text(&self.ctx, &mut step);
        }
        self.finish_run(out, step, memory, "model_finished");
    }

    fn finish_run(
        &self,
        out: &mut String,
        mut step: Value,
        memory: Option<StreamFinish<'_>>,
        cause: &str,
    ) {
        prepend_boundary(&mut step, &self.boundary);
        event(
            out,
            json!({"type":"step-finish","runId":self.run_id,"from":"AGENT","payload":step}),
        );
        let mut finish = step;
        if let Some(tasks) = &self.tasks {
            tasks.steps.finish(&mut finish);
        }
        finish["stopCause"] = json!(cause);
        if let Some(memory) = memory {
            let response = memory.response(&finish["metadata"]);
            finish["threadId"] = response["threadId"].clone();
            finish["resourceId"] = response["resourceId"].clone();
            finish["response"] = response;
        }
        event(
            out,
            json!({"type":"finish","runId":self.run_id,"from":"AGENT","payload":finish}),
        );
        out.push_str(DONE);
    }

    fn failure(&self, mut out: String, failure: StreamFailure) -> Result<String, StreamFailure> {
        if !self.started {
            return Err(failure);
        }
        event(
            &mut out,
            json!({"type":"error","runId":self.run_id,"from":"AGENT","payload":{"error":{"message":failure.message()}}}),
        );
        out.push_str(DONE);
        Ok(out)
    }
}

pub(super) fn event(out: &mut String, data: Value) {
    event_ref(out, &data);
}

pub(super) fn event_ref(out: &mut String, data: &Value) {
    out.push_str("data: ");
    write_js_value(data, out);
    out.push_str("\n\n");
}

fn with_item(
    run_id: &str,
    out: &mut String,
    provider: AgentProvider,
    kind: &str,
    mut payload: Value,
    id: &str,
) {
    if matches!(provider, AgentProvider::Native(WireKind::OpenAi)) {
        payload["providerMetadata"] = json!({"openai":{"itemId":id}});
    }
    event(
        out,
        json!({"type":kind,"runId":run_id,"from":"AGENT","payload":payload}),
    );
}

#[derive(Default)]
struct ResponsesState {
    response_id: String,
    text: String,
}

enum ProviderDecoder {
    Responses(ResponsesState),
    Messages(AnthropicState),
    Chat(ChatState),
}

#[derive(Default)]
struct ChatState {
    id: Value,
    text: String,
    usage: Value,
    finish_reason: Option<String>,
}

enum End {
    Complete(Completion),
    OpenAiFailed(Option<FailedEvent>),
    Failure(StreamFailure),
}

enum Completion {
    Responses(Value),
    Messages { response: Value, text: String },
    OlderMessages,
}

impl Completion {
    fn outcome(&self) -> StreamOutcome<'_> {
        match self {
            Self::Responses(response) => StreamOutcome::Reply {
                response,
                text: output_text(response).unwrap_or_default(),
            },
            Self::Messages { response, text } => StreamOutcome::Reply { response, text },
            Self::OlderMessages => StreamOutcome::NoReply,
        }
    }

    fn project(
        self,
        projection: &mut Projection,
        out: &mut String,
        memory: Option<StreamFinish<'_>>,
    ) {
        match self {
            Self::Responses(response) => projection.finish(out, response, "", memory, false),
            Self::Messages { response, text } => {
                projection.finish(out, response, &text, memory, false)
            }
            Self::OlderMessages => projection.finish(out, json!({}), "", memory, false),
        }
    }
}

type Progress = ControlFlow<End>;

impl ProviderDecoder {
    fn new(provider: AgentProvider) -> Self {
        match provider {
            AgentProvider::Native(WireKind::OpenAi) => Self::Responses(ResponsesState::default()),
            AgentProvider::Native(WireKind::Anthropic) => Self::Messages(AnthropicState::default()),
            AgentProvider::Chat(_) => Self::Chat(ChatState::default()),
        }
    }

    fn frame(&mut self, data: String, projection: &mut Projection, out: &mut String) -> Progress {
        match self {
            Self::Responses(state) => {
                state.event(classify_responses_payload(&data), projection, out)
            }
            Self::Messages(state) => match serde_json::from_str::<Value>(&data) {
                Ok(event) => {
                    if event["content_block"]["type"] == "tool_use"
                        && let Some(turn) = &mut projection.tasks
                    {
                        turn.tool_positions.push(state.text_len());
                    }
                    if projection.tool_frame(&event, out).is_err() {
                        return invalid();
                    }
                    match state.event(event, |text| {
                        projection.text(out, TextPartId::Generated, text)
                    }) {
                        Ok(Some((response, text))) => {
                            ControlFlow::Break(End::Complete(Completion::Messages {
                                response,
                                text,
                            }))
                        }
                        Ok(None) => ControlFlow::Continue(()),
                        Err(_) => invalid(),
                    }
                }
                _ => ControlFlow::Continue(()),
            },
            Self::Chat(state) => state.event(data, projection, out),
        }
    }
}

impl ChatState {
    fn finish(&mut self) -> Progress {
        if self.finish_reason.is_none() && self.text.is_empty() {
            return invalid();
        }
        ControlFlow::Break(End::Complete(Completion::Messages {
            response: json!({"id":self.id,"usage":self.usage,"choices":[{"finish_reason":self.finish_reason}]}),
            text: std::mem::take(&mut self.text),
        }))
    }

    fn event(&mut self, data: String, projection: &mut Projection, out: &mut String) -> Progress {
        if data.trim() == "[DONE]" {
            return self.finish();
        }
        let Ok(mut frame) = serde_json::from_str::<Value>(&data) else {
            return invalid();
        };
        if frame["id"].is_string() {
            self.id = frame["id"].take();
        }
        let usage = frame["usage"].is_object();
        if usage {
            self.usage = frame["usage"].take();
        }
        let Some(choices) = frame["choices"].as_array() else {
            return invalid();
        };
        if choices.is_empty() && usage {
            return ControlFlow::Continue(());
        }
        let Some(choice) = choices.first() else {
            return invalid();
        };
        let delta = &choice["delta"];
        if self.finish_reason.is_some()
            || !delta.is_object()
            || text_completion::has_tool_calls(delta)
        {
            return invalid();
        }
        let offset = self.text.len();
        match &delta["content"] {
            Value::Null => {}
            Value::String(text) => self.text.push_str(text),
            Value::Array(parts) => {
                for part in parts {
                    match part["type"].as_str() {
                        Some("text") => {
                            let Some(text) = part["text"].as_str() else {
                                return invalid();
                            };
                            self.text.push_str(text);
                        }
                        Some("image_url" | "reference") => {}
                        _ => return invalid(),
                    }
                }
            }
            _ => return invalid(),
        }
        if self.text.len() > offset {
            let id = match projection.provider {
                AgentProvider::Chat(super::ChatProvider::OpenRouter) => self
                    .id
                    .as_str()
                    .map_or(TextPartId::Generated, TextPartId::Provider),
                AgentProvider::Chat(super::ChatProvider::Mistral) => TextPartId::Generated,
                _ => TextPartId::Provider("txt-0"),
            };
            projection.text(out, id, &self.text[offset..]);
        }
        if !choice["finish_reason"].is_null() {
            let Some(reason) = choice["finish_reason"].as_str() else {
                return invalid();
            };
            self.finish_reason = Some(reason.to_owned());
        }
        ControlFlow::Continue(())
    }
}

impl ResponsesState {
    fn event(
        &mut self,
        event: WireEvent<ResponsesEvent>,
        projection: &mut Projection,
        out: &mut String,
    ) -> Progress {
        match event {
            WireEvent::Known(ResponsesEvent::Frame {
                kind, mut frame, ..
            }) => {
                if projection.tool_frame(&frame, out).is_err() {
                    return invalid();
                }
                match kind.as_str() {
                    "response.created" => {
                        if let Some(Value::String(id)) =
                            frame.pointer_mut("/response/id").map(Value::take)
                        {
                            self.response_id = id;
                        }
                    }
                    "response.output_text.delta" => {
                        if let Some((id, text)) =
                            frame["item_id"].as_str().zip(frame["delta"].as_str())
                            && projection
                                .text_id
                                .as_deref()
                                .is_none_or(|current| current == id)
                        {
                            self.text.push_str(text);
                            projection.text(out, TextPartId::Provider(id), text);
                        }
                    }
                    "response.completed" | "response.incomplete"
                        if frame["response"].is_object() =>
                    {
                        return ControlFlow::Break(End::Complete(Completion::Responses(
                            frame["response"].take(),
                        )));
                    }
                    "response.failed" => return Self::terminal(projection, out, frame),
                    "response.completed" | "response.incomplete" => {
                        return invalid();
                    }
                    _ => {}
                }
            }
            WireEvent::Known(ResponsesEvent::Failure(data)) => {
                let Ok(frame) = serde_json::from_str::<Value>(&data) else {
                    return invalid();
                };
                if frame["type"] != "error" {
                    return invalid();
                }
                return Self::terminal(projection, out, frame);
            }
            WireEvent::Known(ResponsesEvent::Sentinel) => return invalid(),
            _ => {}
        }
        ControlFlow::Continue(())
    }

    fn terminal(projection: &mut Projection, out: &mut String, frame: Value) -> Progress {
        projection.start(out);
        projection.end_text(out);
        ControlFlow::Break(End::OpenAiFailed(FailedEvent::from_frame(frame)))
    }
}

fn invalid() -> Progress {
    ControlFlow::Break(End::Failure(StreamFailure::Invalid))
}

struct Retry {
    http: RigHttp,
    wire: WireRequest,
    remaining: u8,
    pending: bool,
}

struct Relay {
    upstream: BodyStream,
    decoder: ProviderDecoder,
    framer: SseFramer,
    projection: Projection,
    older_anthropic_json: bool,
    retry: Option<Retry>,
    memory: Option<StreamTurn>,
    subscription: Option<ThreadRunGuard>,
    journal: Option<Journal>,
    builder: Option<super::BuilderStore>,
    approval: Option<super::approval::Gate>,
    resume: Option<super::approval::Cursor>,
    suspended: bool,
}

#[derive(Clone, Copy)]
enum Delivery {
    More,
    Suspended,
    Complete,
    ProviderFailed,
    Failed,
    Aborted,
}

impl Relay {
    async fn next(mut self) -> (Result<String, StreamFailure>, Option<Self>) {
        let (mut result, mut delivery) = if let Some(guard) = self.subscription.as_ref() {
            let cancelled = guard.cancelled();
            tokio::select! {
                biased;
                _=cancelled=>{
                    let mut out=String::new();
                    event(&mut out,json!({"type":"abort","runId":self.projection.run_id,"from":"AGENT","payload":{}}));
                    out.push_str(DONE);
                    (Ok(out),Delivery::Aborted)
                }
                result=self.advance()=>result,
            }
        } else {
            self.advance().await
        };
        let status = match delivery {
            Delivery::More => "running",
            Delivery::Suspended => "suspended",
            Delivery::Complete => "success",
            Delivery::ProviderFailed | Delivery::Failed => "failed",
            Delivery::Aborted => "aborted",
        };
        if let Some(journal) = &mut self.journal {
            let mut empty = String::new();
            if let Err(error) = journal
                .append(result.as_mut().unwrap_or(&mut empty), status)
                .await
            {
                tracing::error!(%error,"Agent journal append failed");
                if let Some(guard) = self.subscription.take() {
                    guard.finish("failed");
                }
                return (Err(StreamFailure::Storage), None);
            }
        }
        if matches!(delivery, Delivery::Complete | Delivery::ProviderFailed)
            && let Some(approval) = &self.approval
            && let Err(error) = approval.release_checkpoint().await
        {
            tracing::warn!(%error, "Agent approval settlement could not be persisted");
            if matches!(delivery, Delivery::Complete) {
                result = self
                    .projection
                    .failure(String::new(), StreamFailure::Storage);
                delivery = Delivery::Failed;
            }
        }
        if matches!(delivery, Delivery::More) {
            return (result, Some(self));
        }
        if let Some(guard) = self.subscription.take() {
            guard.finish(if matches!(delivery, Delivery::Complete) {
                "completed"
            } else {
                status
            });
        }
        (result, None)
    }

    async fn advance(&mut self) -> (Result<String, StreamFailure>, Delivery) {
        let mut out = String::new();
        if let Err(error) = self.restart_pending().await {
            return self.fail_provider(out, error).await;
        }
        let progress = if let Some(state) = self.resume.take() {
            self.projection.start(&mut out);
            match self.restore(state) {
                Ok(completion) => ControlFlow::Break(End::Complete(completion)),
                Err(error) => return (self.projection.failure(out, error), Delivery::Failed),
            }
        } else {
            match self.upstream.next().await {
                Some(Ok(bytes)) => self.feed(&bytes, &mut out),
                None if self.older_anthropic_json => {
                    ControlFlow::Break(End::Complete(Completion::OlderMessages))
                }
                None => match &mut self.decoder {
                    ProviderDecoder::Chat(state) => state.finish(),
                    _ => ControlFlow::Break(End::Failure(StreamFailure::Transport)),
                },
                Some(Err(error)) => {
                    tracing::warn!(%error, "native model provider stream read failed");
                    ControlFlow::Break(End::Failure(StreamFailure::Transport))
                }
            }
        };
        match progress {
            ControlFlow::Continue(()) => (Ok(out), Delivery::More),
            ControlFlow::Break(End::Complete(completion))
                if self
                    .projection
                    .tasks
                    .as_ref()
                    .is_some_and(|tasks| !tasks.calls.is_empty()) =>
            {
                match self.run_tasks(completion, &mut out).await {
                    Ok(more) => (
                        Ok(out),
                        if more {
                            Delivery::More
                        } else if self.suspended {
                            Delivery::Suspended
                        } else {
                            Delivery::Complete
                        },
                    ),
                    Err(error) => (self.projection.failure(out, error), Delivery::Failed),
                }
            }
            ControlFlow::Break(End::Complete(completion)) => {
                let pending = self
                    .subscription
                    .as_ref()
                    .map(ThreadRunGuard::take_follow_ups)
                    .unwrap_or_default();
                if !pending.is_empty() {
                    let (Some(retry), StreamOutcome::Reply { response, text }) =
                        (self.retry.as_mut(), completion.outcome())
                    else {
                        return (
                            self.projection.failure(out, StreamFailure::Invalid),
                            Delivery::Failed,
                        );
                    };
                    if super::follow_up::extend(
                        &mut retry.wire,
                        self.projection.provider,
                        text,
                        &pending,
                    )
                    .is_err()
                    {
                        return (
                            self.projection.failure(out, StreamFailure::Invalid),
                            Delivery::Failed,
                        );
                    }
                    self.projection
                        .finish(&mut out, response.clone(), text, None, true);
                    if !text.is_empty() {
                        self.projection.ctx.input_messages.push(
                            json!({"role":"assistant","content":[{"type":"text","text":text}]}),
                        );
                    }
                    for item in &pending {
                        event(
                            &mut out,
                            json!({"type":"data-signal","data":item.signal,"transient":true}),
                        );
                        self.projection.ctx.input_messages.push(
                            json!({"role":"user","content":[{"type":"text","text":item.text}]}),
                        );
                    }
                    if let Some(memory) = &mut self.memory {
                        memory.run_mut().append_follow_ups(text, pending);
                    }
                    retry.pending = true;
                    return (Ok(out), Delivery::More);
                }
                let memory = match Self::persist(self.memory.as_ref(), completion.outcome()).await {
                    Ok(memory) => memory,
                    Err(error) => return (self.projection.failure(out, error), Delivery::Failed),
                };
                completion.project(&mut self.projection, &mut out, memory);
                (Ok(out), Delivery::Complete)
            }
            ControlFlow::Break(End::OpenAiFailed(failure)) => {
                if self.schedule_retry(failure.as_ref()) {
                    return (Ok(out), Delivery::More);
                }
                if self.finish_openai_failure(&mut out, failure).await.is_err() {
                    return (
                        self.projection.failure(out, StreamFailure::Storage),
                        Delivery::Failed,
                    );
                }
                (Ok(out), Delivery::ProviderFailed)
            }
            ControlFlow::Break(End::Failure(StreamFailure::Storage)) => (
                self.projection.failure(out, StreamFailure::Storage),
                Delivery::Failed,
            ),
            ControlFlow::Break(End::Failure(StreamFailure::Transport)) => {
                if self.schedule_transport_retry() {
                    (Ok(out), Delivery::More)
                } else {
                    self.fail_provider(out, StreamFailure::Transport).await
                }
            }
            ControlFlow::Break(End::Failure(error)) => self.fail_provider(out, error).await,
        }
    }

    async fn fail_provider(
        &mut self,
        out: String,
        error: StreamFailure,
    ) -> (Result<String, StreamFailure>, Delivery) {
        let memory = self
            .memory
            .as_ref()
            .filter(|memory| memory.has_recorded_tools());
        let delivery = if Self::persist(memory, StreamOutcome::Tools).await.is_ok() {
            Delivery::ProviderFailed
        } else {
            Delivery::Failed
        };
        (self.projection.failure(out, error), delivery)
    }

    async fn restart_pending(&mut self) -> Result<(), StreamFailure> {
        let Some(retry) = self.retry.as_mut().filter(|retry| retry.pending) else {
            return Ok(());
        };
        self.upstream = Box::pin(stream::empty());
        retry.pending = false;
        let reply = retry
            .http
            .send_stream(&retry.wire)
            .await
            .map_err(|_| StreamFailure::Transport)?;
        if !(200..300).contains(&reply.status) {
            return Err(StreamFailure::Transport);
        }
        self.upstream = reply.body;
        self.projection.ctx.provider_headers = provider_headers(&reply.headers);
        self.framer = SseFramer::new();
        self.decoder = ProviderDecoder::new(self.projection.provider);
        self.older_anthropic_json = matches!(
            self.projection.provider,
            AgentProvider::Native(WireKind::Anthropic)
        ) && is_json(&reply.headers);
        self.projection.step_started = false;
        Ok(())
    }

    fn schedule_transport_retry(&mut self) -> bool {
        if self.projection.started
            || self.memory.as_ref().is_some_and(StreamTurn::has_recorded_tools)
        {
            return false;
        }
        let Some(retry) = self.retry.as_mut().filter(|retry| retry.remaining > 0) else {
            return false;
        };
        if let Some(tasks) = &mut self.projection.tasks {
            tasks.clear_pending();
        }
        retry.remaining -= 1;
        retry.pending = true;
        true
    }

    fn schedule_retry(&mut self, failure: Option<&FailedEvent>) -> bool {
        if failure.is_some_and(|failure| {
            failure.retryable
                || (self.memory.is_some() && failure.payload["error"]["statusCode"].is_number())
        }) && let Some(retry) = self.retry.as_mut().filter(|retry| retry.remaining > 0)
        {
            if let Some(tasks) = &mut self.projection.tasks {
                tasks.clear_pending();
            }
            retry.remaining -= 1;
            retry.pending = true;
            return true;
        }
        false
    }

    async fn persist<'a>(
        memory: Option<&'a StreamTurn>,
        outcome: StreamOutcome<'_>,
    ) -> Result<Option<StreamFinish<'a>>, StreamFailure> {
        let Some(memory) = memory else {
            return Ok(None);
        };
        memory.save(outcome).await.map(Some).map_err(|error| {
            tracing::warn!(%error, "native agent stream memory save failed");
            StreamFailure::Storage
        })
    }

    async fn finish_openai_failure(
        &mut self,
        out: &mut String,
        failure: Option<FailedEvent>,
    ) -> Result<(), StreamFailure> {
        if let ProviderDecoder::Responses(state) = &self.decoder {
            let outcome =
                failure
                    .as_ref()
                    .map_or(StreamOutcome::NoReply, |failure| StreamOutcome::Failure {
                        text: &state.text,
                        error: &failure.payload["error"],
                    });
            let memory = Self::persist(self.memory.as_ref(), outcome).await?;
            if let Some(failure) = failure {
                event(
                    out,
                    json!({"type":"error","runId":self.projection.run_id,"from":"AGENT","payload":failure.payload}),
                );
            }
            self.projection.finish_step(
                out,
                failed_stream_payload(&self.projection.ctx, &state.response_id, &state.text),
                memory,
            );
        }
        Ok(())
    }

    fn feed(&mut self, bytes: &[u8], out: &mut String) -> Progress {
        if self.older_anthropic_json {
            return ControlFlow::Continue(());
        }
        self.framer.push(bytes).try_for_each(|frame| match frame {
            Ok(event) if event.data.trim().is_empty() => ControlFlow::Continue(()),
            Ok(event) => self.decoder.frame(event.data, &mut self.projection, out),
            Err(_) => invalid(),
        })
    }
}

pub(super) struct RelayInput<'a> {
    pub(super) provider: AgentProvider,
    pub(super) upstream: Option<StreamReply>,
    pub(super) approval: Option<super::approval::Gate>,
    pub(super) resume: Option<super::approval::Cursor>,
    pub(super) agent_id: &'a str,
    pub(super) model_id: &'a str,
    pub(super) turns: &'a [Turn<'a>],
    pub(super) headers: &'a HeaderMap,
    pub(super) retry: Option<(RigHttp, WireRequest)>,
    pub(super) memory: Option<StreamTurn>,
    pub(super) subscription: Option<ThreadRunGuard>,
    pub(super) journal: Option<Journal>,
    pub(super) builder: Option<super::BuilderStore>,
    pub(super) run_id: &'a str,
}

fn start_relay(input: RelayInput<'_>) -> Relay {
    let RelayInput {
        provider,
        upstream,
        agent_id,
        model_id,
        turns,
        retry,
        mut memory,
        subscription,
        run_id,
        ..
    } = input;
    let message_id = memory.as_ref().map_or_else(
        || uuid::Uuid::new_v4().to_string(),
        |memory| memory.message_id().to_owned(),
    );
    let now = memory
        .as_ref()
        .map_or_else(chrono::Utc::now, StreamTurn::started_at);
    let (history_messages, input_messages, status) = match &mut memory {
        Some(memory) => memory.take_projection(),
        None => (
            Vec::new(),
            turn_messages(turns, now.timestamp_millis()),
            None,
        ),
    };
    let (headers, body): (_, BodyStream) = match upstream {
        Some(reply) => (reply.headers, reply.body),
        None => (HeaderMap::new(), Box::pin(stream::empty())),
    };
    let provider_headers = provider_headers(&headers);
    let older_anthropic_json =
        matches!(provider, AgentProvider::Native(WireKind::Anthropic)) && is_json(&headers);
    let decoder = ProviderDecoder::new(provider);
    Relay {
        upstream: body,
        decoder,
        framer: SseFramer::new(),
        projection: Projection {
            run_id: run_id.to_owned(),
            ctx: StreamContext {
                model_id: model_id.to_owned(),
                timestamp: now.timestamp_millis(),
                timestamp_string: now.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
                provider_headers,
                message_id,
                input_messages,
                history_messages,
            },
            agent_id: agent_id.to_owned(),
            provider,
            started: false,
            text_id: None,
            emitted_text: false,
            step_started: false,
            attachment_retry: provider == AgentProvider::Native(WireKind::OpenAi)
                && turns.iter().any(Turn::retries_attachment),
            status,
            observation_parts: memory
                .as_ref()
                .map_or_else(Vec::new, StreamTurn::observation_parts),
            reminder: memory.as_ref().and_then(StreamTurn::reminder),
            boundary: memory.as_ref().map_or_else(Vec::new, StreamTurn::boundary),
            tasks: retry
                .as_ref()
                .and_then(|(_, wire)| tasks::Turn::new(wire, memory.as_ref())),
        },
        older_anthropic_json,
        retry: retry.map(|(http, wire)| Retry {
            http,
            wire,
            remaining: if memory.is_some() { 1 } else { 2 },
            pending: false,
        }),
        subscription,
        journal: input.journal,
        builder: input.builder,
        approval: input.approval,
        resume: input.resume,
        suspended: false,
        memory,
    }
}

fn is_json(headers: &HeaderMap) -> bool {
    headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .is_some_and(|mime| mime.trim().eq_ignore_ascii_case("application/json"))
}

#[cfg(test)]
#[tokio::test]
async fn slow_receiver_does_not_stop_the_relay() {
    let (tx, mut rx) = tokio::sync::mpsc::channel(1);
    let processed = std::cell::Cell::new(0);
    let chunks = stream::iter(0..4).inspect(|_| processed.set(processed.get() + 1));
    drain_relay(chunks, tx, std::time::Duration::ZERO).await;
    assert_eq!(processed.get(), 4);
    assert_eq!(rx.recv().await, Some(0));
    assert_eq!(rx.recv().await, None);
}

async fn drain_relay<T>(
    mut chunks: impl futures_util::Stream<Item = T> + Unpin,
    tx: tokio::sync::mpsc::Sender<T>,
    idle: std::time::Duration,
) {
    let mut output = Some(tx);
    while let Ok(Some(chunk)) = tokio::time::timeout(idle, chunks.next()).await {
        if let Some(tx) = &output
            && (tx.is_closed()
                || !matches!(tokio::time::timeout(idle, tx.send(chunk)).await, Ok(Ok(()))))
        {
            output = None;
        }
    }
}

pub(super) async fn relay(input: RelayInput<'_>, pacing: Option<super::stream_pacing::Pacing>, batching: Option<super::stream_batch::StreamBatch>) -> Response {
    let headers = input.headers;
    let relay = start_relay(input);
    let chunks = stream::unfold(
        Some(relay),
        |state| async move { Some(state?.next().await) },
    )
    .filter_map(|chunk| {
        future::ready(match chunk {
            Ok(chunk) if chunk.is_empty() => None,
            chunk => Some(chunk),
        })
    });
    let mut chunks = Box::pin(chunks);
    let first = match chunks.next().await.unwrap_or(Err(StreamFailure::Invalid)) {
        Ok(chunk) => chunk,
        Err(error) => {
            let status = match error {
                StreamFailure::Storage => StatusCode::INTERNAL_SERVER_ERROR,
                StreamFailure::Transport | StreamFailure::Invalid => StatusCode::BAD_GATEWAY,
            };
            return native_json(status, json!({"error":error.message()}), headers);
        }
    };
    let (tx, rx) = tokio::sync::mpsc::channel(8);
    scarlett_runtime::background::spawn(drain_relay(chunks, tx, std::time::Duration::from_secs(300)));
    let remaining = stream::unfold(rx, |mut rx| async move { Some((rx.recv().await?, rx)) });
    let chunks = stream::once(future::ready(Ok(first))).chain(remaining).map(|chunk| {
        chunk.map_err(|error| std::io::Error::other(error.message()))
    });
    let chunks: std::pin::Pin<Box<dyn futures_util::Stream<Item = Result<Bytes, std::io::Error>> + Send>> = match pacing {
        Some(pacing) => Box::pin(pacing.apply(chunks)),
        None => Box::pin(chunks.map(|chunk| chunk.map(Bytes::from))),
    };
    let body = match batching {
        Some(batching) => Body::from_stream(batching.apply(chunks)),
        None => Body::from_stream(chunks),
    };
    let mut downstream = native_raw_json(StatusCode::OK, body, headers);
    downstream.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream"),
    );
    downstream
}

#[cfg(test)]
#[path = "stream_tests.rs"]
mod tests;
