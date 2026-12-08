//! Drive Rig's incremental SSE framer and provider decoders at the HTTP edge.
//! Only the projection from provider events to the Mastra public stream lives here.

use std::{
    fmt::{Display, Write},
    ops::ControlFlow,
    sync::LazyLock,
};

use axum::body::{Body, Bytes};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::Response;
use futures_util::{Stream, StreamExt, future, stream};
use rig_core::http_client::framing::SseFramer;
use rig_core::providers::anthropic::{streaming::MessagesDecoder, wire::Quirks};
use rig_core::providers::openai::responses_api::streaming::{
    ResponsesEvent, classify_responses_payload,
};
use rig_core::wire::{Decoder, WireEvent, WireFrame};
use serde_json::{Value, json};

use super::anthropic::{anthropic_stream_payload, anthropic_text};
use super::completion::provider_headers;
use super::openai::{output_text, stream_payload};
use super::provider::Provider;
use super::request::{Turn, turn_messages};
use super::usage::js_numbers;
use super::{STABLE_UUID, native_json, native_raw_json};

const DONE: &str = "data: [DONE]\n\n";
// The terminal Mastra payload includes the full assistant text. Bound the collected
// Anthropic text separately from Rig's bound on any individual provider event.
const MAX_TEXT_BYTES: usize = 4 * 1024 * 1024;

pub(super) struct StreamContext {
    pub(super) model_id: String,
    pub(super) timestamp: i64,
    pub(super) timestamp_string: String,
    pub(super) provider_headers: Value,
    pub(super) input_messages: Vec<Value>,
}

#[derive(Clone, Copy)]
enum StreamFailure {
    Transport,
    Invalid,
}

impl StreamFailure {
    fn message(self) -> &'static str {
        match self {
            Self::Transport => "Model provider response failed",
            Self::Invalid => "Invalid streaming response from model provider",
        }
    }
}

struct Projection {
    ctx: StreamContext,
    agent_id: String,
    provider: Provider,
    started: bool,
    text_id: Option<String>,
}

impl Projection {
    fn start(&mut self, out: &mut String) {
        if self.started {
            return;
        }
        self.started = true;
        let provider = match self.provider {
            Provider::OpenAi => "openai",
            Provider::Anthropic => "anthropic",
        };
        event(
            out,
            json!({"type":"start","runId":STABLE_UUID,"from":"AGENT","payload":{"id":self.agent_id,"messageId":STABLE_UUID}}),
        );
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

    fn finish(&mut self, out: &mut String, mut response: Value, anthropic_text: &str) {
        self.start(out);
        js_numbers(&mut response);
        let step = match self.provider {
            Provider::OpenAi => {
                if self.text_id.is_none() {
                    let id = response
                        .pointer("/output/0/id")
                        .and_then(Value::as_str)
                        .map_or("", |id| id);
                    self.text(out, id, output_text(&response).map_or("", |text| text));
                }
                stream_payload(&self.ctx, &response)
            }
            Provider::Anthropic => {
                if self.text_id.is_none() && !anthropic_text.is_empty() {
                    self.text(out, "0", anthropic_text);
                }
                anthropic_stream_payload(&self.ctx, &response, anthropic_text)
            }
        };
        if let Some(id) = self.text_id.as_deref() {
            with_item(
                out,
                self.provider,
                "text-end",
                json!({"type":"text-end","id":id}),
                id,
            );
        }
        event(
            out,
            json!({"type":"step-finish","runId":STABLE_UUID,"from":"AGENT","payload":step}),
        );
        let mut finish = step;
        finish["stopCause"] = json!("model_finished");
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
    // Formatting a serde_json::Value into an in-memory String cannot fail.
    let _: std::fmt::Result = write!(out, "data: {data}\n\n");
}

fn with_item(out: &mut String, provider: Provider, kind: &str, mut payload: Value, id: &str) {
    if matches!(provider, Provider::OpenAi) {
        payload["providerMetadata"] = json!({"openai":{"itemId":id}});
    }
    event(
        out,
        json!({"type":kind,"runId":STABLE_UUID,"from":"AGENT","payload":payload}),
    );
}

#[derive(Default)]
struct AnthropicState {
    message: Value,
    text: String,
}

enum ProviderDecoder {
    Responses,
    Messages(AnthropicState),
}

// Classification is read-only and does not use a decoder's per-reply state.
static ANTHROPIC_CLASSIFIER: LazyLock<MessagesDecoder> =
    LazyLock::new(|| MessagesDecoder::new(Quirks::anthropic()));

enum End {
    Complete,
    Failure(StreamFailure),
}

type Progress = ControlFlow<End>;

impl ProviderDecoder {
    fn frame(&mut self, data: String, projection: &mut Projection, out: &mut String) -> Progress {
        match self {
            Self::Responses => responses_event(classify_responses_payload(&data), projection, out),
            Self::Messages(state) => match ANTHROPIC_CLASSIFIER.classify(WireFrame::Text(data)) {
                WireEvent::Known(event) => state.event(event.fields, projection, out),
                _ => ControlFlow::Continue(()),
            },
        }
    }
}

fn responses_event(
    event: WireEvent<ResponsesEvent>,
    projection: &mut Projection,
    out: &mut String,
) -> Progress {
    match event {
        WireEvent::Known(ResponsesEvent::Frame {
            kind, mut frame, ..
        }) => match kind.as_str() {
            "response.output_text.delta" => {
                if let Some((id, text)) = frame["item_id"].as_str().zip(frame["delta"].as_str()) {
                    projection.text(out, id, text);
                }
            }
            "response.completed" => {
                if !frame["response"].is_object() {
                    return invalid();
                }
                projection.finish(out, frame["response"].take(), "");
                return ControlFlow::Break(End::Complete);
            }
            "response.failed" | "response.incomplete" => return invalid(),
            _ => {}
        },
        WireEvent::Known(ResponsesEvent::Failure(_) | ResponsesEvent::Sentinel) => {
            return invalid();
        }
        _ => {}
    }
    ControlFlow::Continue(())
}

impl AnthropicState {
    fn event(
        &mut self,
        mut event: Value,
        projection: &mut Projection,
        out: &mut String,
    ) -> Progress {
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
                    if self.text.len().saturating_add(text.len()) > MAX_TEXT_BYTES {
                        return invalid();
                    }
                    self.text.push_str(text);
                    projection.text(out, "0", text);
                }
            }
            Some("message_delta") => self.update_usage(&mut event),
            Some("message_stop") if self.message.is_object() => {
                let text = if self.text.is_empty() {
                    anthropic_text(&self.message)
                } else {
                    std::mem::take(&mut self.text)
                };
                projection.finish(out, self.message.take(), &text);
                return ControlFlow::Break(End::Complete);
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

struct Relay<S> {
    upstream: S,
    decoder: ProviderDecoder,
    framer: SseFramer,
    projection: Projection,
    // The original Anthropic SDK yields an empty SSE result for an HTTP 200 JSON
    // body on a stream request; a truncated genuine SSE response is not success.
    legacy_anthropic_json: bool,
}

impl<S, E> Relay<S>
where
    S: Stream<Item = Result<Bytes, E>> + Unpin,
    E: Display,
{
    async fn next(mut self) -> (Result<String, StreamFailure>, Option<Self>) {
        let mut out = String::new();
        let progress = match self.upstream.next().await {
            Some(Ok(bytes)) => self.feed(&bytes, &mut out),
            None if self.legacy_anthropic_json => {
                self.projection.finish(&mut out, json!({}), "");
                ControlFlow::Break(End::Complete)
            }
            None => invalid(),
            Some(Err(error)) => {
                tracing::warn!(%error, "native model provider stream read failed");
                ControlFlow::Break(End::Failure(StreamFailure::Transport))
            }
        };
        match progress {
            ControlFlow::Continue(()) => (Ok(out), Some(self)),
            ControlFlow::Break(End::Complete) => (Ok(out), None),
            ControlFlow::Break(End::Failure(error)) => (self.projection.failure(out, error), None),
        }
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

pub(super) fn response_chunks(
    response: reqwest::Response,
) -> (
    HeaderMap,
    impl Stream<Item = reqwest::Result<Bytes>> + Unpin,
) {
    let headers = response.headers().clone();
    let chunks = stream::unfold(Some(response), |state| async {
        let mut response = state?;
        match response.chunk().await {
            Ok(Some(chunk)) => Some((Ok(chunk), Some(response))),
            Ok(None) => None,
            Err(error) => Some((Err(error), None)),
        }
    });
    (headers, Box::pin(chunks))
}

pub(super) async fn relay<S, E>(
    provider: Provider,
    (headers_upstream, upstream): (HeaderMap, S),
    agent_id: &str,
    model_id: &str,
    turns: &[Turn<'_>],
    headers: &HeaderMap,
) -> Response
where
    S: Stream<Item = Result<Bytes, E>> + Unpin + Send + 'static,
    E: Display + Send + 'static,
{
    let now = chrono::Utc::now();
    let provider_headers = provider_headers(&headers_upstream);
    let legacy_anthropic_json = matches!(provider, Provider::Anthropic)
        && headers_upstream
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| {
                value
                    .split(';')
                    .next()
                    .is_some_and(|mime| mime.trim().eq_ignore_ascii_case("application/json"))
            });
    let decoder = match provider {
        Provider::OpenAi => ProviderDecoder::Responses,
        Provider::Anthropic => ProviderDecoder::Messages(AnthropicState::default()),
    };
    let relay = Relay {
        upstream,
        decoder,
        framer: SseFramer::new(),
        projection: Projection {
            ctx: StreamContext {
                model_id: model_id.to_owned(),
                timestamp: now.timestamp_millis(),
                timestamp_string: now.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
                provider_headers,
                input_messages: turn_messages(turns, now.timestamp_millis()),
            },
            agent_id: agent_id.to_owned(),
            provider,
            started: false,
            text_id: None,
        },
        legacy_anthropic_json,
    };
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
    let first = match chunks.next().await {
        Some(Ok(chunk)) => chunk,
        Some(Err(error)) => {
            return native_json(
                StatusCode::BAD_GATEWAY,
                json!({"error":error.message()}),
                headers,
            );
        }
        None => {
            return native_json(
                StatusCode::BAD_GATEWAY,
                json!({"error":StreamFailure::Invalid.message()}),
                headers,
            );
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
        HeaderValue::from_static("text/event-stream"),
    );
    downstream
}

#[cfg(test)]
#[path = "stream_tests.rs"]
mod tests;
