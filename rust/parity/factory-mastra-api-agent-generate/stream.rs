use std::{ops::ControlFlow, sync::LazyLock};

use axum::body::{Body, Bytes};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::Response;
use factory_turn::{
    provider::WireRequest,
    rig_http::{BodyStream, RigHttp, StreamReply},
};
use futures_util::{StreamExt, future, stream};
use mastra_contracts::js_json::write_js_value;
use rig_core::http_client::framing::SseFramer;
use rig_core::providers::anthropic::{streaming::MessagesDecoder, wire::Quirks};
use rig_core::providers::openai::responses_api::streaming::{
    ResponsesEvent, classify_responses_payload,
};
use rig_core::wire::{Decoder, WireEvent, WireFrame};
use serde_json::{Value, json};

use super::anthropic::{anthropic_stream_payload, anthropic_text};
use super::completion::provider_headers;
use super::memory::{StreamFinish, StreamOutcome, StreamTurn};
use super::openai::{FailedEvent, failed_stream_payload, output_text, stream_payload};
use super::request::{Turn, turn_messages};
use super::usage::js_numbers;
use super::{STABLE_UUID, native_json, native_raw_json};
use factory_turn::turn_wire::WireKind;

#[path = "task_stream.rs"]
mod tasks;

const DONE: &str = "data: [DONE]\n\n";

pub(super) struct StreamContext {
    pub(super) model_id: String,
    pub(super) timestamp: i64,
    pub(super) timestamp_string: String,
    pub(super) provider_headers: Value,
    input_messages: Vec<Value>,
    history_messages: Vec<Value>,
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
    ctx: StreamContext,
    agent_id: String,
    provider: WireKind,
    started: bool,
    text_id: Option<String>,
    step_started: bool,
    status: Option<Value>,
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
                json!({"type":"start","runId":STABLE_UUID,"from":"AGENT","payload":{"id":self.agent_id,"messageId":STABLE_UUID}}),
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
        let provider = match self.provider {
            WireKind::OpenAi => "openai",
            WireKind::Anthropic => "anthropic",
        };
        event(
            out,
            json!({"runId":STABLE_UUID,"from":"AGENT","type":"step-start","payload":{"warnings":[],"messageId":STABLE_UUID,"startedAt":self.ctx.timestamp,"modelId":self.ctx.model_id,"provider":provider,"request":{}}}),
        );
    }

    fn text(&mut self, out: &mut String, id: &str, text: &str) {
        match self.text_id.as_deref() {
            Some(current) if current != id => return,
            Some(_) => {}
            None => {
                self.start(out);
                with_item(out, self.provider, "text-start", json!({"id":id}), id);
                self.text_id = Some(id.to_owned());
            }
        }
        event(
            out,
            json!({"type":"text-delta","runId":STABLE_UUID,"from":"AGENT","payload":{"id":id,"text":text}}),
        );
    }

    fn finish(
        &mut self,
        out: &mut String,
        mut response: Value,
        anthropic_text: &str,
        memory: Option<StreamFinish<'_>>,
    ) {
        self.start(out);
        js_numbers(&mut response);
        let step = match self.provider {
            WireKind::OpenAi => {
                if self.text_id.is_none() {
                    let id = response
                        .pointer("/output/0/id")
                        .and_then(Value::as_str)
                        .map_or("", |id| id);
                    self.text(out, id, output_text(&response).map_or("", |text| text));
                }
                stream_payload(&self.ctx, &response)
            }
            WireKind::Anthropic => {
                if self.text_id.is_none() && !anthropic_text.is_empty() {
                    self.text(out, STABLE_UUID, anthropic_text);
                }
                anthropic_stream_payload(&self.ctx, &response, anthropic_text)
            }
        };
        self.end_text(out);
        self.finish_step(out, step, memory);
    }

    fn end_text(&mut self, out: &mut String) {
        if let Some(id) = self.text_id.take().as_deref() {
            with_item(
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
            json!({"type":"step-finish","runId":STABLE_UUID,"from":"AGENT","payload":step}),
        );
        let mut finish = step;
        if let Some(tasks) = &self.tasks {
            tasks.steps.finish(&mut finish);
        }
        finish["stopCause"] = json!(cause);
        if let Some(memory) = memory {
            finish["response"] = memory.response(&finish["metadata"]);
        }
        event(
            out,
            json!({"type":"finish","runId":STABLE_UUID,"from":"AGENT","payload":finish}),
        );
        out.push_str(DONE);
    }

    fn failure(&self, mut out: String, failure: StreamFailure) -> Result<String, StreamFailure> {
        if !self.started {
            return Err(failure);
        }
        event(
            &mut out,
            json!({"type":"error","runId":STABLE_UUID,"from":"AGENT","payload":{"error":{"message":failure.message()}}}),
        );
        out.push_str(DONE);
        Ok(out)
    }
}

fn event(out: &mut String, data: Value) {
    event_ref(out, &data);
}

fn event_ref(out: &mut String, data: &Value) {
    out.push_str("data: ");
    write_js_value(data, out);
    out.push_str("\n\n");
}

fn with_item(out: &mut String, provider: WireKind, kind: &str, mut payload: Value, id: &str) {
    if matches!(provider, WireKind::OpenAi) {
        payload["providerMetadata"] = json!({"openai":{"itemId":id}});
    }
    event(
        out,
        json!({"type":kind,"runId":STABLE_UUID,"from":"AGENT","payload":payload}),
    );
}

#[derive(Default)]
struct ResponsesState {
    response_id: String,
    text: String,
}

#[derive(Default)]
struct AnthropicState {
    message: Value,
    text: String,
}

enum ProviderDecoder {
    Responses(ResponsesState),
    Messages(AnthropicState),
}

static ANTHROPIC_CLASSIFIER: LazyLock<MessagesDecoder> =
    LazyLock::new(|| MessagesDecoder::new(Quirks::anthropic()));

enum End {
    Complete(Completion),
    OpenAiFailed(Option<FailedEvent>),
    Failure(StreamFailure),
}

enum Completion {
    Responses(Value),
    Messages { response: Value, text: String },
    LegacyMessages,
}

impl Completion {
    fn outcome(&self) -> StreamOutcome<'_> {
        match self {
            Self::Responses(response) => StreamOutcome::Reply {
                response,
                text: output_text(response).unwrap_or_default(),
            },
            Self::Messages { response, text } => StreamOutcome::Reply { response, text },
            Self::LegacyMessages => StreamOutcome::NoReply,
        }
    }

    fn project(
        self,
        projection: &mut Projection,
        out: &mut String,
        memory: Option<StreamFinish<'_>>,
    ) {
        match self {
            Self::Responses(response) => projection.finish(out, response, "", memory),
            Self::Messages { response, text } => projection.finish(out, response, &text, memory),
            Self::LegacyMessages => projection.finish(out, json!({}), "", memory),
        }
    }
}

type Progress = ControlFlow<End>;

impl ProviderDecoder {
    fn new(provider: WireKind) -> Self {
        match provider {
            WireKind::OpenAi => Self::Responses(ResponsesState::default()),
            WireKind::Anthropic => Self::Messages(AnthropicState::default()),
        }
    }

    fn frame(&mut self, data: String, projection: &mut Projection, out: &mut String) -> Progress {
        match self {
            Self::Responses(state) => {
                state.event(classify_responses_payload(&data), projection, out)
            }
            Self::Messages(state) => match ANTHROPIC_CLASSIFIER.classify(WireFrame::Text(data)) {
                WireEvent::Known(event) => state.event(event.fields, projection, out),
                _ => ControlFlow::Continue(()),
            },
        }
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
                            projection.text(out, id, text);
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

impl AnthropicState {
    fn event(
        &mut self,
        mut event: Value,
        projection: &mut Projection,
        out: &mut String,
    ) -> Progress {
        if event["content_block"]["type"] == "tool_use"
            && let Some(turn) = &mut projection.tasks
        {
            turn.first_tool.get_or_insert(self.text.len());
        }
        if projection.tool_frame(&event, out).is_err() {
            return invalid();
        }
        match event["type"].as_str() {
            Some("message_start") if event["message"].is_object() => {
                self.message = event["message"].take();
            }
            Some("content_block_delta") => {
                if let Some(text) = event
                    .pointer("/delta/text")
                    .and_then(Value::as_str)
                    .filter(|text| !text.is_empty())
                {
                    self.text.push_str(text);
                    projection.text(out, STABLE_UUID, text);
                }
            }
            Some("message_delta") => self.update_usage(&mut event),
            Some("message_stop") if self.message.is_object() => {
                let text = if self.text.is_empty() {
                    anthropic_text(&self.message)
                } else {
                    std::mem::take(&mut self.text)
                };
                return ControlFlow::Break(End::Complete(Completion::Messages {
                    response: self.message.take(),
                    text,
                }));
            }
            Some("message_stop" | "error") => return invalid(),
            _ => {}
        }
        ControlFlow::Continue(())
    }

    fn update_usage(&mut self, event: &mut Value) {
        let Some(message) = self.message.as_object_mut() else {
            return;
        };
        let delta = &mut event["delta"];
        message.insert(
            "stop_reason".into(),
            delta
                .get_mut("stop_reason")
                .map_or(Value::Null, Value::take),
        );
        message.insert(
            "stop_sequence".into(),
            delta
                .get_mut("stop_sequence")
                .map_or(Value::Null, Value::take),
        );
        if let Some(usage) = message.get_mut("usage").and_then(Value::as_object_mut) {
            usage.insert(
                "output_tokens".into(),
                event
                    .pointer_mut("/usage/output_tokens")
                    .map_or(Value::Null, Value::take),
            );
        }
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
    legacy_anthropic_json: bool,
    retry: Option<Retry>,
    memory: Option<StreamTurn>,
}

impl Relay {
    async fn next(mut self) -> (Result<String, StreamFailure>, Option<Self>) {
        let mut out = String::new();
        if let Err(error) = self.restart_pending().await {
            return (self.projection.failure(out, error), None);
        }
        let progress = match self.upstream.next().await {
            Some(Ok(bytes)) => self.feed(&bytes, &mut out),
            None if self.legacy_anthropic_json => {
                ControlFlow::Break(End::Complete(Completion::LegacyMessages))
            }
            None => invalid(),
            Some(Err(error)) => {
                tracing::warn!(%error, "native model provider stream read failed");
                ControlFlow::Break(End::Failure(StreamFailure::Transport))
            }
        };
        match progress {
            ControlFlow::Continue(()) => (Ok(out), Some(self)),
            ControlFlow::Break(End::Complete(completion))
                if self
                    .projection
                    .tasks
                    .as_ref()
                    .is_some_and(|tasks| !tasks.calls.is_empty()) =>
            {
                match self.run_tasks(completion, &mut out).await {
                    Ok(more) => (Ok(out), more.then_some(self)),
                    Err(error) => (self.projection.failure(out, error), None),
                }
            }
            ControlFlow::Break(End::Complete(completion)) => {
                let memory = match Self::persist(self.memory.as_ref(), completion.outcome()).await {
                    Ok(memory) => memory,
                    Err(error) => return (self.projection.failure(out, error), None),
                };
                completion.project(&mut self.projection, &mut out, memory);
                (Ok(out), None)
            }
            ControlFlow::Break(End::OpenAiFailed(failure)) => {
                if self.schedule_retry(failure.as_ref()) {
                    return (Ok(out), Some(self));
                }
                if self.finish_openai_failure(&mut out, failure).await.is_err() {
                    return (self.projection.failure(out, StreamFailure::Storage), None);
                }
                (Ok(out), None)
            }
            ControlFlow::Break(End::Failure(error)) => (self.projection.failure(out, error), None),
        }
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
        self.legacy_anthropic_json =
            matches!(self.projection.provider, WireKind::Anthropic) && is_json(&reply.headers);
        self.projection.step_started = false;
        Ok(())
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
                    json!({"type":"error","runId":STABLE_UUID,"from":"AGENT","payload":failure.payload}),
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
        if self.legacy_anthropic_json {
            return ControlFlow::Continue(());
        }
        self.framer.push(bytes).try_for_each(|frame| match frame {
            Ok(event) if event.data.trim().is_empty() => ControlFlow::Continue(()),
            Ok(event) => self.decoder.frame(event.data, &mut self.projection, out),
            Err(_) => invalid(),
        })
    }
}

#[derive(Clone, Copy)]
pub(super) enum Framing {
    Sse,
    RecordSeparator,
}

impl Framing {
    fn apply(self, chunk: String) -> String {
        match self {
            Self::Sse => chunk,
            Self::RecordSeparator => chunk
                .split("\n\n")
                .filter_map(|frame| frame.strip_prefix("data: "))
                .filter(|data| *data != "[DONE]")
                .flat_map(|data| [data, "\u{1e}"])
                .collect(),
        }
    }

    fn content_type(self) -> &'static str {
        match self {
            Self::Sse => "text/event-stream",
            Self::RecordSeparator => "text/plain",
        }
    }
}

pub(super) struct RelayInput<'a> {
    pub(super) provider: WireKind,
    pub(super) upstream: StreamReply,
    pub(super) agent_id: &'a str,
    pub(super) model_id: &'a str,
    pub(super) turns: &'a [Turn<'a>],
    pub(super) headers: &'a HeaderMap,
    pub(super) retry: Option<(RigHttp, WireRequest)>,
    pub(super) memory: Option<StreamTurn>,
    pub(super) framing: Framing,
}

fn start_relay(input: RelayInput<'_>) -> Relay {
    let RelayInput {
        provider,
        upstream: StreamReply { headers, body, .. },
        agent_id,
        model_id,
        turns,
        retry,
        mut memory,
        ..
    } = input;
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
    let provider_headers = provider_headers(&headers);
    let legacy_anthropic_json = matches!(provider, WireKind::Anthropic) && is_json(&headers);
    let decoder = ProviderDecoder::new(provider);
    Relay {
        upstream: body,
        decoder,
        framer: SseFramer::new(),
        projection: Projection {
            ctx: StreamContext {
                model_id: model_id.to_owned(),
                timestamp: now.timestamp_millis(),
                timestamp_string: now.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
                provider_headers,
                input_messages,
                history_messages,
            },
            agent_id: agent_id.to_owned(),
            provider,
            started: false,
            text_id: None,
            step_started: false,
            status,
            reminder: memory.as_ref().and_then(StreamTurn::reminder),
            boundary: memory.as_ref().map_or_else(Vec::new, StreamTurn::boundary),
            tasks: retry
                .as_ref()
                .zip(memory.as_ref())
                .and_then(|((_, wire), memory)| tasks::Turn::new(wire, memory)),
        },
        legacy_anthropic_json,
        retry: retry.map(|(http, wire)| Retry {
            http,
            wire,
            remaining: if memory.is_some() { 1 } else { 2 },
            pending: false,
        }),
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

pub(super) async fn relay(input: RelayInput<'_>) -> Response {
    let headers = input.headers;
    let framing = input.framing;
    let relay = start_relay(input);
    let chunks = stream::unfold(
        Some(relay),
        |state| async move { Some(state?.next().await) },
    )
    .map(move |chunk| chunk.map(|chunk| framing.apply(chunk)))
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
    let body = Body::from_stream(stream::once(future::ready(Ok(first))).chain(chunks).map(
        |chunk| {
            chunk
                .map(Bytes::from)
                .map_err(|error| std::io::Error::other(error.message()))
        },
    ));
    let mut downstream = native_raw_json(StatusCode::OK, body, headers);
    downstream.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static(framing.content_type()),
    );
    downstream
}

#[cfg(test)]
#[path = "stream_tests.rs"]
mod tests;
