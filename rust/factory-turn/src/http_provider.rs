//! The HTTP adapter behind `ChatProvider`: one POST per request to
//! `{base_url}/chat/completions`, with the original's bearer auth and JSON body.
//! A 2xx answer is read lazily as server-sent events, one parsed chunk per
//! event, ending at `data: [DONE]`. A non-2xx answer is returned whole as
//! `ChatReply::Status`, as the controller expects. Only transport failures are
//! errors.
//!
//! Retries follow the original's `retryWithExponentialBackoffRespectingRetryHeaders`
//! (`@mastra/core`): a 408, 409, 429 or 5xx answer is posted again with the same
//! body, at most twice, after a delay that starts at 2000 ms and doubles, unless
//! the `retry-after-ms` or `retry-after` header gives a shorter wait. An HTTP-date
//! `retry-after` is read against the clock (see `retry.rs`).

use std::sync::atomic::Ordering;
use std::sync::mpsc::RecvTimeoutError;
use std::thread;
use std::time::{Duration, Instant};

use reqwest::header::{HeaderName, HeaderValue};
use serde_json::Value;

use crate::FactoryError;
use crate::controller_chat::{CancelFlag, ChatProvider, ChatReply};
use crate::controller_title::ControllerTitle;
use crate::http_transport::{
    HttpTransport, MAX_SSE_EVENT_BYTES, ResolvedEndpoint, ResponseBody, StreamBody, TransportError,
};
use crate::retry::{RetryPolicy, now_epoch_ms};

/// How often a stream waiting on the network checks the cancel flag.
const CANCEL_POLL: Duration = Duration::from_millis(20);

/// Posts chat-completions requests to an OpenAI-compatible endpoint. The
/// endpoint is resolved once at construction; `with_endpoint` accepts a
/// pre-resolved endpoint carrying raw auth or custom header names.
pub struct HttpChatProvider {
    transport: HttpTransport,
    endpoint: ResolvedEndpoint,
}

impl HttpChatProvider {
    pub fn new(base_url: &str, api_key: &str) -> Result<Self, FactoryError> {
        Ok(Self {
            transport: HttpTransport::new(),
            endpoint: openai_endpoint(base_url, api_key)?,
        })
    }

    pub fn with_endpoint(endpoint: ResolvedEndpoint) -> Self {
        Self {
            transport: HttpTransport::new(),
            endpoint,
        }
    }

    pub fn title_generator(&self) -> ControllerTitle {
        ControllerTitle::paired(self.transport.clone(), self.endpoint.clone())
    }

    fn post(&self, payload: &str, cancel: &CancelFlag) -> Result<ChatReply, FactoryError> {
        let response = match self.transport.post(
            self.endpoint.url().clone(),
            self.endpoint.headers().clone(),
            payload,
            Some(cancel.clone()),
        ) {
            Ok(response) => response,
            Err(TransportError::Cancelled) => return Ok(empty_chat_stream()),
            Err(error) => return Err(error.into_factory_error()),
        };
        let status = response.status;
        let headers = response.headers;
        match response.body {
            ResponseBody::Stream(stream) => Ok(ChatReply::Stream(Box::new(SseChunks::new(
                stream,
                cancel.clone(),
            )))),
            ResponseBody::Text(_) if (200..300).contains(&status) => {
                Err(FactoryError::new("transport: expected streaming response"))
            }
            ResponseBody::Text(body) => Ok(ChatReply::Status {
                status,
                url: self.endpoint.redacted_url(),
                headers,
                body,
            }),
        }
    }
}

pub(crate) fn openai_endpoint(
    base_url: &str,
    api_key: &str,
) -> Result<ResolvedEndpoint, FactoryError> {
    let authorization = HeaderValue::from_str(&format!("Bearer {api_key}"))
        .map_err(|error| FactoryError::new(format!("provider authorization: {error}")))?;
    let content_type = HeaderValue::from_str("application/json")
        .map_err(|error| FactoryError::new(format!("provider content type: {error}")))?;
    Ok(ResolvedEndpoint::resolve(base_url, "/chat/completions")?
        .with_header(HeaderName::from_static("authorization"), authorization)
        .with_header(HeaderName::from_static("content-type"), content_type))
}

impl ChatProvider for HttpChatProvider {
    fn stream(&self, body: &Value, cancel: &CancelFlag) -> Result<ChatReply, FactoryError> {
        let payload = serde_json::to_string(body)
            .map_err(|e| FactoryError::new(format!("request body: {e}")))?;
        let mut policy = RetryPolicy::new();
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Ok(empty_chat_stream());
            }
            let reply = self.post(&payload, cancel)?;
            if cancel.load(Ordering::Relaxed) {
                return Ok(empty_chat_stream());
            }
            if let ChatReply::Status {
                status, headers, ..
            } = &reply
                && let Some(wait) = policy.wait_after(*status, headers, now_epoch_ms())
            {
                if !wait_for_retry(wait, cancel) {
                    return Ok(empty_chat_stream());
                }
                continue;
            }
            return Ok(reply);
        }
    }
}

fn empty_chat_stream() -> ChatReply {
    ChatReply::Stream(Box::new(std::iter::empty()))
}

fn wait_for_retry(wait: Duration, cancel: &CancelFlag) -> bool {
    let deadline = Instant::now() + wait;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return false;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return true;
        }
        thread::sleep(remaining.min(CANCEL_POLL));
    }
}

struct SseChunks {
    stream: StreamBody,
    cancel: CancelFlag,
    data: Option<String>,
    event_bytes: usize,
    done: bool,
}
impl SseChunks {
    fn new(stream: StreamBody, cancel: CancelFlag) -> Self {
        Self {
            stream,
            cancel,
            data: None,
            event_bytes: 0,
            done: false,
        }
    }

    /// Takes one line. An event completes at its blank line.
    fn feed(&mut self, line: &str) -> Option<Result<Value, FactoryError>> {
        self.event_bytes = match self.event_bytes.checked_add(line.len()) {
            Some(bytes) if bytes <= MAX_SSE_EVENT_BYTES => bytes,
            _ => {
                self.data = None;
                self.event_bytes = 0;
                self.done = true;
                self.stream.stop();
                return Some(Err(FactoryError::new(format!(
                    "transport: SSE event exceeds {MAX_SSE_EVENT_BYTES} bytes"
                ))));
            }
        };
        let text = line.trim_end_matches(['\r', '\n']);
        if text.is_empty() {
            self.event_bytes = 0;
            let event = self.data.take()?;
            if event == "[DONE]" {
                self.done = true;
                return None;
            }
            return Some(event_value(&event));
        }
        if let Some(value) = text.strip_prefix("data:") {
            let value = value.strip_prefix(' ').unwrap_or(value);
            match self.data.as_mut() {
                Some(joined) => {
                    joined.push('\n');
                    joined.push_str(value);
                }
                None => self.data = Some(value.to_owned()),
            }
        }
        None
    }
}

impl Iterator for SseChunks {
    type Item = Result<Value, FactoryError>;

    fn next(&mut self) -> Option<Self::Item> {
        while !self.done {
            if self.cancel.load(Ordering::Relaxed) {
                self.stream.stop();
                self.done = true;
                return None;
            }
            match self.stream.recv_timeout(CANCEL_POLL) {
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => self.done = true,
                Ok(Err(error)) => {
                    self.done = true;
                    self.stream.stop();
                    return Some(Err(FactoryError::new(format!("transport: {error}"))));
                }
                Ok(Ok(line)) => {
                    if let Some(item) = self.feed(&line) {
                        return Some(item);
                    }
                    if self.done {
                        self.stream.stop();
                    }
                }
            }
        }
        None
    }
}

/// The parsed JSON of one event's data. Data that is not JSON is an error.
fn event_value(data: &str) -> Result<Value, FactoryError> {
    serde_json::from_str(data).map_err(|e| FactoryError::new(format!("stream chunk: {e}")))
}
