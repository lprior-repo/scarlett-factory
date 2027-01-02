use std::future::Future;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use futures::StreamExt;
use rig_core::completion::CompletionResponse;
use rig_core::http_client::{self, Bytes, HttpClientExt, Request, RequestBody, Response, ResponseBody};
use rig_core::operation::Completion;
use rig_core::streaming::Streamed;
use rig_core::wire::Mode;
use serde_json::Value;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::time::Instant;

use super::{CapturedReceipt, prompt_cache_key};

pub(super) type CapturedUsage = Arc<Mutex<serde_json::Map<String, Value>>>;

const MAX_IN_FLIGHT_REQUESTS: usize = 16;
const REQUEST_RESPONSE_TIMEOUT: Duration = Duration::from_secs(180);
pub(super) const MAX_BUFFERED_BODY_BYTES: usize = 1024 * 1024;

pub(super) const ROUTER_SESSION_HEADER: &str = "x-ai-deals-session";

#[derive(Debug, thiserror::Error)]
enum RequestLimitError {
    #[error("transport: request/response timed out")]
    Timeout,
    #[error("response body exceeds {max} bytes")]
    BodyTooLarge { max: usize },
}

fn request_timeout() -> http_client::Error {
    http_client::Error::transient(RequestLimitError::Timeout)
}

async fn within<T, F>(deadline: Instant, future: F) -> Result<T, http_client::Error>
where
    F: Future<Output = Result<T, http_client::Error>>,
{
    match tokio::time::timeout_at(deadline, future).await {
        Ok(result) => result,
        Err(_) => Err(request_timeout()),
    }
}

#[derive(Clone)]
pub(super) struct RequestLimits {
    in_flight: Arc<Semaphore>,
    timeout: Duration,
    max_buffered_body_bytes: usize,
}

impl RequestLimits {
    pub(super) fn new(in_flight: usize, timeout: Duration, max_buffered_body_bytes: usize) -> Self {
        Self {
            in_flight: Arc::new(Semaphore::new(in_flight)),
            timeout,
            max_buffered_body_bytes,
        }
    }

    fn live() -> Arc<Self> {
        static LIMITS: LazyLock<Arc<RequestLimits>> = LazyLock::new(|| {
            Arc::new(RequestLimits::new(
                MAX_IN_FLIGHT_REQUESTS,
                REQUEST_RESPONSE_TIMEOUT,
                MAX_BUFFERED_BODY_BYTES,
            ))
        });
        Arc::clone(&LIMITS)
    }

    async fn acquire(&self, deadline: Instant) -> Result<OwnedSemaphorePermit, http_client::Error> {
        match tokio::time::timeout_at(deadline, Arc::clone(&self.in_flight).acquire_owned()).await {
            Ok(Ok(permit)) => Ok(permit),
            Ok(Err(error)) => Err(http_client::Error::transient(error)),
            Err(_) => Err(request_timeout()),
        }
    }
}

struct BoundedResponse {
    body: ResponseBody,
    deadline: Instant,
    _permit: OwnedSemaphorePermit,
    limit: Option<(usize, usize)>,
    usage: Option<SseUsageParser>,
    first: Option<Result<Bytes, http_client::Error>>,
}

impl BoundedResponse {
    async fn next(&mut self) -> Result<Option<Bytes>, http_client::Error> {
        if let Some(first) = self.first.take() {
            return first.map(Some);
        }
        let next = within(self.deadline, async { self.body.next().await.transpose() }).await?;
        let Some(bytes) = next else {
            return Ok(None);
        };
        if let Some((max, remaining)) = &mut self.limit {
            *remaining = remaining.checked_sub(bytes.len()).ok_or_else(|| {
                http_client::Error::transient(RequestLimitError::BodyTooLarge { max: *max })
            })?;
        }
        if let Some(parser) = &mut self.usage {
            parser.push(&bytes);
        }
        Ok(Some(bytes))
    }

    fn into_body(self) -> ResponseBody {
        ResponseBody::stream(futures::stream::unfold(Some(self), |state| async move {
            let mut state = state?;
            match state.next().await {
                Ok(Some(bytes)) => Some((Ok(bytes), Some(state))),
                Ok(None) => None,
                Err(error) => Some((Err(error), None)),
            }
        }))
    }
}

/// A transport wrapper that injects the unique `x-ai-deals-session` header
/// on chat-route requests. Anthropic requests can also retain numeric usage
/// counters as a fallback for rig-core partial responses on cancellation.
#[derive(Clone)]
pub(super) struct SessionHeaderClient<C> {
    inner: C,
    limits: Arc<RequestLimits>,
    router_session_id: Option<String>,
    router_scope: Option<http::HeaderValue>,
    captured_usage: Option<CapturedUsage>,
    receipt: CapturedReceipt,
}

impl<C> SessionHeaderClient<C> {
    #[cfg(test)]
    pub(super) fn new(inner: C) -> Self {
        Self {
            inner,
            limits: Arc::new(RequestLimits::new(
                MAX_IN_FLIGHT_REQUESTS,
                REQUEST_RESPONSE_TIMEOUT,
                MAX_BUFFERED_BODY_BYTES,
            )),
            router_session_id: None,
            router_scope: None,
            captured_usage: None,
            receipt: CapturedReceipt::default(),
        }
    }

    pub(super) fn live(inner: C) -> Self {
        Self {
            inner,
            limits: RequestLimits::live(),
            router_session_id: None,
            router_scope: None,
            captured_usage: None,
            receipt: CapturedReceipt::default(),
        }
    }

    #[cfg(test)]
    pub(super) fn with_limits(inner: C, limits: RequestLimits) -> Self {
        Self {
            inner,
            limits: Arc::new(limits),
            router_session_id: None,
            router_scope: None,
            captured_usage: None,
            receipt: CapturedReceipt::default(),
        }
    }

    pub(super) fn with_receipt_capture(mut self, receipt: CapturedReceipt) -> Self {
        self.receipt = receipt;
        self
    }

    pub(super) fn with_usage_capture(mut self, captured_usage: CapturedUsage) -> Self {
        self.captured_usage = Some(captured_usage);
        self
    }

    pub(super) fn with_router_session_id(mut self, router_session_id: Option<String>) -> Self {
        self.router_session_id = router_session_id;
        self
    }

    pub(super) fn with_router_scope(mut self, scope: Option<http::HeaderValue>) -> Self {
        self.router_scope = scope;
        self
    }

    fn apply_router_session_header<T>(&self, mut request: Request<T>) -> Request<T> {
        if let Some(scope) = &self.router_scope {
            request.headers_mut().insert("x-scarlett-router-scope", scope.clone());
        }
        if let Some(session_id) = self.router_session_id.as_deref()
            && !request.headers().contains_key(ROUTER_SESSION_HEADER)
            && let Some(value) = router_session_header_value(session_id)
        {
            request.headers_mut().insert(
                http::header::HeaderName::from_static(ROUTER_SESSION_HEADER),
                value,
            );
        }
        request
    }
}

fn router_session_header_value(session_id: &str) -> Option<http::HeaderValue> {
    let trimmed = session_id.trim();
    if trimmed.is_empty() {
        return None;
    }
    http::HeaderValue::from_str(trimmed)
        .ok()
        .or_else(|| http::HeaderValue::from_str(&prompt_cache_key(trimmed)).ok())
}

impl<C> HttpClientExt for SessionHeaderClient<C>
where
    C: HttpClientExt + Clone + 'static,
{
    fn send(
        &self,
        request: Request<RequestBody>,
    ) -> impl Future<Output = Result<Response<ResponseBody>, http_client::Error>> + 'static {
        let this = self.clone();
        let request = self.apply_router_session_header(request);
        async move {
            let deadline = Instant::now() + this.limits.timeout;
            let permit = this.limits.acquire(deadline).await?;
            let streaming = request.extensions().get::<Mode>() == Some(&Mode::Streaming);
            let anthropic = streaming && request.headers().contains_key("anthropic-version");
            let response = within(deadline, this.inner.send(request)).await?;
            if streaming {
                this.receipt.capture(response.headers());
            }
            let success = response.status().is_success();
            let (parts, mut body) = response.into_parts();
            let max = this.limits.max_buffered_body_bytes;
            let limit = (success && !streaming).then_some((max, max));
            let mut usage = this
                .captured_usage
                .filter(|_| success && anthropic)
                .map(SseUsageParser::new);
            let mut first = None;
            if let Some(parser) = &mut usage {
                first = within(deadline, async { Ok(body.next().await) }).await?;
                match &first {
                    Some(Ok(bytes)) => parser.push(bytes),
                    Some(Err(_)) => {}
                    None => body = ResponseBody::Empty,
                }
            }
            let bounded = BoundedResponse {
                body,
                deadline,
                _permit: permit,
                limit,
                usage,
                first,
            };
            Ok(Response::from_parts(parts, bounded.into_body()))
        }
    }
}

pub(super) fn partial_response(
    streamed: &Streamed<Completion>,
    captured: &CapturedUsage,
) -> CompletionResponse {
    let mut response = streamed.partial();
    if response.origin.api.as_str() == "anthropic.messages" {
        let mut usage = response
            .raw
            .get("usage")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let captured = captured
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for (field, value) in captured.iter() {
            if usage.get(field).and_then(Value::as_u64).is_none() {
                usage.insert(field.clone(), value.clone());
            }
        }
        if !usage.is_empty() {
            response.raw["usage"] = Value::Object(usage);
        }
    }
    response
}

struct SseUsageParser {
    target: CapturedUsage,
    line: Vec<u8>,
    event: Vec<u8>,
    data: Vec<u8>,
}

impl SseUsageParser {
    fn new(target: CapturedUsage) -> Self {
        Self {
            target,
            line: Vec::new(),
            event: Vec::new(),
            data: Vec::new(),
        }
    }

    fn push(&mut self, bytes: &[u8]) {
        for byte in bytes {
            if *byte == b'\n' {
                if self.line.last() == Some(&b'\r') {
                    self.line.pop();
                }
                self.line();
                self.line.clear();
            } else if self.line.len() < 8192 {
                self.line.push(*byte);
            } else {
                self.line.clear();
                self.event.clear();
                self.data.clear();
            }
        }
    }

    fn line(&mut self) {
        if self.line.is_empty() {
            if matches!(self.event.as_slice(), b"message_start" | b"message_delta")
                && let Ok(value) = serde_json::from_slice::<Value>(&self.data)
            {
                let usage = match self.event.as_slice() {
                    b"message_start" => value.pointer("/message/usage"),
                    b"message_delta" => value.get("usage"),
                    _ => None,
                };
                if let Some(usage) = usage.and_then(Value::as_object) {
                    let mut captured = self
                        .target
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    for (key, value) in usage {
                        if matches!(value, Value::Number(number) if number.as_u64().is_some()) {
                            captured.insert(key.clone(), value.clone());
                        }
                    }
                }
            }
            self.event.clear();
            self.data.clear();
        } else if let Some(value) = self.line.strip_prefix(b"event:") {
            self.event = value
                .iter()
                .copied()
                .skip_while(|byte| byte.is_ascii_whitespace())
                .collect();
        } else if let Some(value) = self.line.strip_prefix(b"data:")
            && matches!(self.event.as_slice(), b"message_start" | b"message_delta")
        {
            let value = value.strip_prefix(b" ").unwrap_or(value);
            if self.data.len().saturating_add(value.len()) <= 8192 {
                self.data.extend_from_slice(value);
            } else {
                self.data.clear();
                self.event.clear();
            }
        }
    }
}
