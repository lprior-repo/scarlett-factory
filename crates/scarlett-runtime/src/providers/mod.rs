#![cfg_attr(test, allow(clippy::panic))]

use std::future::Future;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, SystemTime};

use futures::StreamExt;
use rig_core::catalog::ModelFacts;
use rig_core::completion::message::ToolChoice;
use rig_core::completion::{
    CachePoint, CacheRetention, CompletionRequest, CompletionResponse, Effort, FinishReason,
    GenerationOptions, OnUnsupported, Reasoning,
};
use rig_core::http_client::{
    self, BoxedStream, Bytes, HttpClientExt, LazyBody, MultipartForm, Request, Response,
    StreamingResponse,
};
use rig_core::prelude::{Message, ProviderError, Tool};
use rig_core::providers::anthropic::{
    AnthropicConfig, completion::CacheTtl, wire::Messages as AnthropicMessagesWire,
};
use rig_core::providers::openai::extension::{OpenAiOptions, ReasoningSummary};
use rig_core::providers::openai::{OpenAIConfig, wire::Auth};
use rig_core::tool::{ToolContext, decode_args, tool_definition};
use rig_reqwest::ReqwestClient;
use rig_reqwest::reqwest::{self, header::HeaderMap};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::time::Instant;

use crate::sandbox::AllowedRoots;
use crate::turn::FactoryError;
use crate::turn::controller_chat::CancelFlag;
use crate::turn::controller_turn::AsyncToolRunner;
use crate::turn::sandbox_tool_runner::{RUN_CARGO_TEST, SandboxToolRunner};

type ErrorRedactor = Arc<dyn Fn(&str) -> String + Send + Sync>;
type StreamRedactorFactory = Arc<dyn Fn() -> Box<dyn StreamingTextRedactor> + Send + Sync>;
type CapturedUsage = Arc<Mutex<serde_json::Map<String, Value>>>;

const MAX_IN_FLIGHT_REQUESTS: usize = 16;
const REQUEST_RESPONSE_TIMEOUT: Duration = Duration::from_secs(180);
const MAX_BUFFERED_BODY_BYTES: usize = 1024 * 1024;

const ROUTER_SESSION_HEADER: &str = "x-ai-deals-session";
const PROMPT_CACHE_KEY_PREFIX: &str = "scarlett:";
const PROMPT_CACHE_KEY_HASH_PREFIX: &str = "scarlett:sha256:";
const PROMPT_CACHE_KEY_MAX_LEN: usize = 64;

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

async fn within<T, F>(deadline: Instant, future: F) -> http_client::Result<T>
where
    F: Future<Output = http_client::Result<T>>,
{
    match tokio::time::timeout_at(deadline, future).await {
        Ok(result) => result,
        Err(_) => Err(request_timeout()),
    }
}

#[derive(Clone)]
struct RequestLimits {
    in_flight: Arc<Semaphore>,
    timeout: Duration,
    max_buffered_body_bytes: usize,
}

impl RequestLimits {
    fn new(in_flight: usize, timeout: Duration, max_buffered_body_bytes: usize) -> Self {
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

    async fn acquire(&self, deadline: Instant) -> http_client::Result<OwnedSemaphorePermit> {
        match tokio::time::timeout_at(deadline, Arc::clone(&self.in_flight).acquire_owned()).await {
            Ok(Ok(permit)) => Ok(permit),
            Ok(Err(error)) => Err(http_client::Error::transient(error)),
            Err(_) => Err(request_timeout()),
        }
    }
}

fn bounded_body(
    body: LazyBody,
    limits: Arc<RequestLimits>,
    deadline: Instant,
    permit: OwnedSemaphorePermit,
) -> LazyBody {
    Box::pin(async move {
        let _permit = permit;
        let bytes = within(deadline, body).await?;
        if bytes.len() > limits.max_buffered_body_bytes {
            return Err(http_client::Error::transient(
                RequestLimitError::BodyTooLarge {
                    max: limits.max_buffered_body_bytes,
                },
            ));
        }
        Ok(bytes)
    })
}

fn bounded_stream(
    body: BoxedStream,
    deadline: Instant,
    permit: OwnedSemaphorePermit,
) -> BoxedStream {
    Box::pin(futures::stream::unfold(
        (body, permit, deadline, false),
        |(mut body, permit, deadline, failed)| async move {
            if failed {
                return None;
            }
            match tokio::time::timeout_at(deadline, body.next()).await {
                Ok(Some(item)) => Some((item, (body, permit, deadline, false))),
                Ok(None) => None,
                Err(_) => Some((Err(request_timeout()), (body, permit, deadline, true))),
            }
        },
    ))
}

/// A transport wrapper that injects the unique `x-ai-deals-session` header
/// on chat-route requests. Anthropic requests can also retain numeric usage
/// counters as a fallback for rig-core partial responses on cancellation.
#[derive(Clone)]
struct SessionHeaderClient<C> {
    inner: C,
    limits: Arc<RequestLimits>,
    router_session_id: Option<String>,
    captured_usage: Option<CapturedUsage>,
    receipt: CapturedReceipt,
}

impl<C> SessionHeaderClient<C> {
    fn new(inner: C) -> Self {
        Self {
            inner,
            limits: Arc::new(RequestLimits::new(
                MAX_IN_FLIGHT_REQUESTS,
                REQUEST_RESPONSE_TIMEOUT,
                MAX_BUFFERED_BODY_BYTES,
            )),
            router_session_id: None,
            captured_usage: None,
            receipt: CapturedReceipt::default(),
        }
    }

    fn live(inner: C) -> Self {
        Self {
            inner,
            limits: RequestLimits::live(),
            router_session_id: None,
            captured_usage: None,
            receipt: CapturedReceipt::default(),
        }
    }

    #[cfg(test)]
    fn with_limits(inner: C, limits: RequestLimits) -> Self {
        Self {
            inner,
            limits: Arc::new(limits),
            router_session_id: None,
            captured_usage: None,
            receipt: CapturedReceipt::default(),
        }
    }

    fn with_receipt_capture(mut self, receipt: CapturedReceipt) -> Self {
        self.receipt = receipt;
        self
    }

    fn with_usage_capture(mut self, captured_usage: CapturedUsage) -> Self {
        self.captured_usage = Some(captured_usage);
        self
    }

    fn with_router_session_id(mut self, router_session_id: Option<String>) -> Self {
        self.router_session_id = router_session_id;
        self
    }

    fn apply_router_session_header<T>(&self, mut request: Request<T>) -> Request<T> {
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
        request: Request<Bytes>,
    ) -> impl Future<Output = http_client::Result<Response<LazyBody>>> + 'static {
        let this = self.clone();
        let request = self.apply_router_session_header(request);
        async move {
            let deadline = Instant::now() + this.limits.timeout;
            let permit = this.limits.acquire(deadline).await?;
            let response = within(deadline, this.inner.send(request)).await?;
            let (parts, body) = response.into_parts();
            let body = bounded_body(body, Arc::clone(&this.limits), deadline, permit);
            Ok(Response::from_parts(parts, body))
        }
    }

    fn send_multipart(
        &self,
        request: Request<MultipartForm>,
    ) -> impl Future<Output = http_client::Result<Response<LazyBody>>> + 'static {
        let this = self.clone();
        let request = self.apply_router_session_header(request);
        async move {
            let deadline = Instant::now() + this.limits.timeout;
            let permit = this.limits.acquire(deadline).await?;
            let response = within(deadline, this.inner.send_multipart(request)).await?;
            let (parts, body) = response.into_parts();
            let body = bounded_body(body, Arc::clone(&this.limits), deadline, permit);
            Ok(Response::from_parts(parts, body))
        }
    }

    async fn send_streaming(
        &self,
        request: Request<Bytes>,
    ) -> http_client::Result<StreamingResponse> {
        let deadline = Instant::now() + self.limits.timeout;
        let permit = self.limits.acquire(deadline).await?;
        let request = self.apply_router_session_header(request);
        let anthropic = request.headers().contains_key("anthropic-version");
        let response = within(deadline, self.inner.send_streaming(request)).await;
        if let Some(headers) = match &response {
            Ok(response) => Some(response.headers()),
            Err(error) => error.non_success_headers(),
        } {
            self.receipt.capture(headers);
        }
        let response = response?;
        let (parts, body) = response.into_parts();
        let Some(captured_usage) = self.captured_usage.clone().filter(|_| anthropic) else {
            return Ok(Response::from_parts(
                parts,
                bounded_stream(body, deadline, permit),
            ));
        };
        let parser = Arc::new(Mutex::new(SseUsageParser::new(captured_usage)));
        let mut body = body;
        let first = within(deadline, async { Ok(body.next().await) }).await?;
        let Some(first) = first else {
            return Ok(Response::from_parts(
                parts,
                bounded_stream(Box::pin(futures::stream::empty()), deadline, permit),
            ));
        };
        if let Ok(bytes) = &first {
            parser
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(bytes);
        }
        let parser_for_stream = Arc::clone(&parser);
        let rest = body.map(move |item| {
            if let Ok(bytes) = &item {
                parser_for_stream
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push(bytes);
            }
            item
        });
        let parsed: BoxedStream = Box::pin(futures::stream::iter([first]).chain(rest));
        Ok(Response::from_parts(
            parts,
            bounded_stream(parsed, deadline, permit),
        ))
    }
}

fn partial_response(streamed: &CompletionStream, captured: &CapturedUsage) -> CompletionResponse {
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

#[derive(serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct RunCargoTestArgs {
    pub package: String,
    pub filter: Option<String>,
}

pub struct RunCargoTestTool {
    runner: tokio::sync::Mutex<SandboxToolRunner>,
}

impl RunCargoTestTool {
    pub fn new(runner: SandboxToolRunner) -> Self {
        Self {
            runner: tokio::sync::Mutex::new(runner),
        }
    }
}

impl Tool for RunCargoTestTool {
    const NAME: &'static str = RUN_CARGO_TEST;

    type Args = RunCargoTestArgs;
    type Output = Value;
    type Error = FactoryError;

    fn description(&self) -> String {
        "Run cargo test for one package inside the locked build sandbox. \
         Sandbox paths come from the runner configuration, never from the arguments."
            .to_string()
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "package": {
                    "type": "string",
                    "description": "Cargo package name whose tests run in the sandbox"
                },
                "filter": {
                    "type": ["string", "null"],
                    "description": "Optional test name filter passed to cargo test"
                }
            },
            "required": ["package"]
        })
    }

    async fn call(
        &self,
        _context: &mut ToolContext,
        args: Self::Args,
    ) -> Result<Self::Output, Self::Error> {
        let encoded =
            serde_json::to_value(&args).map_err(|error| FactoryError::new(error.to_string()))?;
        self.runner.lock().await.run(Self::NAME, &encoded).await
    }
}

#[derive(thiserror::Error, Debug)]
pub enum RigSmokeError {
    #[error("sandbox configuration: {0}")]
    Config(#[from] FactoryError),
    #[error("provider error: {0}")]
    Provider(#[from] ProviderError),
    #[error("the model made no run_cargo_test tool call")]
    NoToolCall,
    #[error("tool arguments were rejected: {0}")]
    BadArgs(#[from] serde_json::Error),
    #[error("tool call failed: {0}")]
    Tool(FactoryError),
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct SmokeReceipt {
    pub tool: &'static str,
    pub args: Value,
    pub filter: Option<String>,
    pub outcome: Value,
}

fn env_or(key: &str, default: &str) -> String {
    match std::env::var(key) {
        Ok(value) if !value.is_empty() => value,
        _ => default.to_owned(),
    }
}

pub async fn smoke(
    worktree: PathBuf,
    temp: PathBuf,
    package: String,
    filter: Option<String>,
) -> Result<SmokeReceipt, RigSmokeError> {
    let roots = AllowedRoots { worktree, temp };
    let runner = SandboxToolRunner::new_with_cancel(
        roots,
        Arc::new(std::sync::atomic::AtomicBool::new(false)),
    )?;
    let tool = RunCargoTestTool::new(runner);
    let api_key = env_or("SCARLETT_RIG_API_KEY", "scarlett");
    let base_url = env_or("SCARLETT_RIG_BASE_URL", "http://127.0.0.1:11001/v1");
    let model_name = env_or("SCARLETT_RIG_MODEL", "qwen4-35b-a3b");
    let client = OpenAIConfig::new(api_key).with_base_url(base_url).client();
    let model = client.chat(model_name);
    let prompt = match &filter {
        Some(filter) => format!(
            "Call run_cargo_test now to run cargo test for package {package} \
             inside the locked build sandbox. Pass package={package} and \
             filter={filter:?} so only matching tests run."
        ),
        None => format!(
            "Call run_cargo_test now to run cargo test for package {package} \
             inside the locked build sandbox. Pass the package argument; \
             add a filter only to narrow the tests that run."
        ),
    };
    let request = CompletionRequest::new(Message::user(prompt))
        .tool(tool_definition(&tool))
        .tool_choice(ToolChoice::Required);
    let response = model.call(request).await?;
    let call = response
        .tool_calls()
        .find(|call| call.function.name == RUN_CARGO_TEST)
        .ok_or(RigSmokeError::NoToolCall)?;
    let args = call.function.arguments_value();
    let mut decoded = decode_args::<RunCargoTestArgs>(&args)?;
    if decoded.filter.is_none() {
        decoded.filter = filter;
    }
    let applied_filter = decoded.filter.clone();
    let mut context = ToolContext::new();
    let outcome = tool
        .call(&mut context, decoded)
        .await
        .map_err(RigSmokeError::Tool)?;
    Ok(SmokeReceipt {
        tool: RUN_CARGO_TEST,
        args,
        filter: applied_filter,
        outcome,
    })
}

use std::collections::HashMap;

use crate::turn::controller_chat::{
    AsyncChatProvider, AsyncChatReply, ChatChunkStream, ChatProvider, ChatReply, TurnFuture,
};
use crate::turn::provider_endpoint::WireEndpoint;
use crate::turn::turn_wire::WireKind;
use rig_core::completion::ToolDefinition;
use rig_core::completion::message::{
    AssistantContent, AssistantMessage, CallId, ToolCall, ToolFunction, ToolName,
};
use rig_core::streaming::{CompletionStream, Item, StreamEvent};

mod call_costs;
pub mod chat_usage;
pub(crate) use call_costs::CallReceipt;
use call_costs::CapturedReceipt;
pub use call_costs::RequestCosts;
mod completed_usage;
pub use completed_usage::{BillableTokens, CompletedUsage, PartialUsage};
use completed_usage::{CompletionObserver, InterruptedCompletionObserver, ObservedInvocation};
pub mod funded_controller;
pub mod provider_usage;
pub use provider_usage::{FundableAsyncChatProvider, ProviderUsageOutcome, UsageHandle};

pub struct RigChatProvider {
    base_url: String,
    api_key: String,
    client: reqwest::Client,
    route: RigChatRoute,
    session_id: Option<String>,
    completion_observer: Option<CompletionObserver>,
    interrupted_completion_observer: Option<InterruptedCompletionObserver>,
}

enum RigChatRoute {
    Chat,
    DedicatedResponsesLow,
    Custom {
        redactor: Option<ErrorRedactor>,
        stream_redactor: Option<StreamRedactorFactory>,
    },
    Selected {
        kind: WireKind,
        thinking: Option<String>,
    },
}

pub trait StreamingTextRedactor: Send {
    fn push(&mut self, text: &str, flush: bool) -> Result<String, String>;
    fn cancel(&mut self) {}
}

fn normalize_base_url(base_url: &str) -> Result<String, FactoryError> {
    if base_url.trim().is_empty() {
        return Err(FactoryError::new(
            "rig chat provider has no base URL".to_owned(),
        ));
    }
    Ok(base_url.trim_end_matches('/').to_owned())
}

fn configured_provider(route: &RigChatRoute) -> Option<&'static str> {
    match route {
        RigChatRoute::Chat | RigChatRoute::DedicatedResponsesLow => None,
        RigChatRoute::Custom { .. } => None,
        RigChatRoute::Selected {
            kind: WireKind::OpenAi,
            ..
        } => Some("openai"),
        RigChatRoute::Selected {
            kind: WireKind::Anthropic,
            ..
        } => Some("anthropic"),
    }
}

impl RigChatProvider {
    pub fn new(base_url: &str, api_key: &str) -> Result<Self, FactoryError> {
        Self::build_unpooled(base_url, api_key, RigChatRoute::Chat)
    }

    fn build_unpooled(
        base_url: &str,
        api_key: &str,
        route: RigChatRoute,
    ) -> Result<Self, FactoryError> {
        let base_url = normalize_base_url(base_url)?;
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(crate::turn::rig_http::same_origin_redirects())
            .retry(reqwest::retry::never())
            .build()
            .map_err(|error| FactoryError::new(error.to_string()))?;
        Ok(Self {
            base_url,
            api_key: api_key.to_owned(),
            client,
            route,
            session_id: None,
            completion_observer: None,
            interrupted_completion_observer: None,
        })
    }

    fn pooled_scoped(
        base_url: &str,
        api_key: &str,
        tenant: &str,
        policy: &str,
        route: RigChatRoute,
    ) -> Result<Self, FactoryError> {
        let base_url = normalize_base_url(base_url)?;
        let client = crate::turn::rig_http::pooled_transport_client(
            &base_url,
            tenant,
            api_key,
            policy,
            "rig-chat-v1:no-proxy:limited-redirects:never-retry",
            || {
                reqwest::Client::builder()
                    .no_proxy()
                    .redirect(crate::turn::rig_http::same_origin_redirects())
                    .retry(reqwest::retry::never())
                    .build()
                    .map_err(|error| FactoryError::new(error.to_string()))
            },
        )?
        .as_ref()
        .clone();
        Ok(Self {
            base_url,
            api_key: api_key.to_owned(),
            client,
            route,
            session_id: None,
            completion_observer: None,
            interrupted_completion_observer: None,
        })
    }

    pub fn scoped_chat(
        base_url: &str,
        api_key: &str,
        tenant: &str,
        policy: &str,
    ) -> Result<Self, FactoryError> {
        Self::pooled_scoped(base_url, api_key, tenant, policy, RigChatRoute::Chat)
    }

    pub fn selected(
        kind: WireKind,
        api_key: &str,
        thinking: Option<&str>,
    ) -> Result<Self, FactoryError> {
        let base_url = kind.configured_base()?;
        Self::build_unpooled(
            &base_url,
            api_key,
            RigChatRoute::Selected {
                kind,
                thinking: thinking.map(str::to_owned),
            },
        )
    }

    pub fn selected_scoped(
        kind: WireKind,
        api_key: &str,
        thinking: Option<&str>,
        tenant: &str,
        policy: &str,
    ) -> Result<Self, FactoryError> {
        let base_url = kind.configured_base()?;
        Self::pooled_scoped(
            &base_url,
            api_key,
            tenant,
            policy,
            RigChatRoute::Selected {
                kind,
                thinking: thinking.map(str::to_owned),
            },
        )
    }

    pub fn dedicated_responses_low(base_url: &str, api_key: &str) -> Result<Self, FactoryError> {
        Self::build_unpooled(base_url, api_key, RigChatRoute::DedicatedResponsesLow)
    }

    pub fn dedicated_responses_low_scoped(
        base_url: &str,
        api_key: &str,
        tenant: &str,
        policy: &str,
    ) -> Result<Self, FactoryError> {
        Self::pooled_scoped(
            base_url,
            api_key,
            tenant,
            policy,
            RigChatRoute::DedicatedResponsesLow,
        )
    }

    pub fn custom(base_url: &str, headers: HeaderMap) -> Result<Self, FactoryError> {
        let base_url = normalize_base_url(base_url)?;
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .default_headers(headers)
            .build()
            .map_err(|error| FactoryError::new(error.to_string()))?;
        Ok(Self {
            base_url,
            api_key: String::new(),
            client,
            route: RigChatRoute::Custom {
                redactor: None,
                stream_redactor: None,
            },
            session_id: None,
            completion_observer: None,
            interrupted_completion_observer: None,
        })
    }

    pub fn custom_scoped(
        base_url: &str,
        headers: HeaderMap,
        tenant: &str,
        policy: &str,
    ) -> Result<Self, FactoryError> {
        let base_url = normalize_base_url(base_url)?;
        let mut credential_hasher = blake3::Hasher::new();
        let mut header_values = headers.iter().collect::<Vec<_>>();
        header_values.sort_unstable_by(|(left_name, left_value), (right_name, right_value)| {
            left_name
                .as_str()
                .cmp(right_name.as_str())
                .then_with(|| left_value.as_bytes().cmp(right_value.as_bytes()))
        });
        for (name, value) in header_values {
            credential_hasher.update(&(name.as_str().len() as u64).to_be_bytes());
            credential_hasher.update(name.as_str().as_bytes());
            credential_hasher.update(&(value.as_bytes().len() as u64).to_be_bytes());
            credential_hasher.update(value.as_bytes());
        }
        let credential = credential_hasher.finalize();
        let client = crate::turn::rig_http::pooled_transport_client(
            &base_url,
            tenant,
            credential.to_hex().as_str(),
            policy,
            "rig-chat-custom-v1:no-proxy:no-redirect:never-retry",
            || {
                reqwest::Client::builder()
                    .no_proxy()
                    .redirect(reqwest::redirect::Policy::none())
                    .retry(reqwest::retry::never())
                    .default_headers(headers)
                    .build()
                    .map_err(|error| FactoryError::new(error.to_string()))
            },
        )?
        .as_ref()
        .clone();
        Ok(Self {
            base_url,
            api_key: String::new(),
            client,
            route: RigChatRoute::Custom {
                redactor: None,
                stream_redactor: None,
            },
            session_id: None,
            completion_observer: None,
            interrupted_completion_observer: None,
        })
    }

    pub fn custom_with_error_redactor(
        base_url: &str,
        headers: HeaderMap,
        redactor: ErrorRedactor,
        stream_redactor: StreamRedactorFactory,
    ) -> Result<Self, FactoryError> {
        let mut provider = Self::custom(base_url, headers)?;
        if let RigChatRoute::Custom {
            redactor: destination,
            stream_redactor: stream_destination,
            ..
        } = &mut provider.route
        {
            *destination = Some(redactor);
            *stream_destination = Some(stream_redactor);
        }
        Ok(provider)
    }

    pub fn custom_with_error_redactor_scoped(
        base_url: &str,
        headers: HeaderMap,
        tenant: &str,
        policy: &str,
        redactor: ErrorRedactor,
        stream_redactor: StreamRedactorFactory,
    ) -> Result<Self, FactoryError> {
        let mut provider = Self::custom_scoped(base_url, headers, tenant, policy)?;
        if let RigChatRoute::Custom {
            redactor: destination,
            stream_redactor: stream_destination,
            ..
        } = &mut provider.route
        {
            *destination = Some(redactor);
            *stream_destination = Some(stream_redactor);
        }
        Ok(provider)
    }

    pub fn with_session_id(mut self, session_id: impl Into<String>) -> Self {
        let session_id = session_id.into();
        let trimmed = session_id.trim();
        self.session_id = (!trimmed.is_empty()).then(|| trimmed.to_owned());
        self
    }

    fn configured_provider(&self) -> Option<&'static str> {
        configured_provider(&self.route)
    }

    fn open_stream(
        &self,
        request: CompletionRequest,
        model_name: &str,
    ) -> Result<OpenedStream, FactoryError> {
        let error_redactor = match &self.route {
            RigChatRoute::Custom { redactor, .. } => redactor.clone(),
            _ => None,
        };
        let stream_redactor = match &self.route {
            RigChatRoute::Custom {
                stream_redactor, ..
            } => stream_redactor.as_ref().map(|factory| factory()),
            _ => None,
        };
        let router_session_id = matches!(self.route, RigChatRoute::Chat)
            .then(|| self.session_id.clone())
            .flatten();
        let captured_usage = CapturedUsage::default();
        let receipt = CapturedReceipt::default();
        let model_client = || {
            SessionHeaderClient::live(ReqwestClient::from(self.client.clone()))
                .with_router_session_id(router_session_id.clone())
                .with_receipt_capture(receipt.clone())
        };
        let openai = || {
            OpenAIConfig::new(self.api_key.clone())
                .with_base_url(self.base_url.clone())
                .connect(model_client())
        };
        let streamed = match &self.route {
            RigChatRoute::Chat => {
                let request = chat_session_request(request, self.session_id.as_deref());
                openai().chat(model_name).stream(request)
            }
            RigChatRoute::Custom { .. } => OpenAIConfig::new("")
                .with_auth(Auth::OptionalBearer)
                .with_base_url(self.base_url.clone())
                .connect(model_client())
                .chat(model_name)
                .stream(request),
            RigChatRoute::DedicatedResponsesLow => {
                let request = dedicated_responses_low_request(
                    request,
                    model_name,
                    self.session_id.as_deref(),
                );
                openai().responses(model_name).stream(request)
            }
            RigChatRoute::Selected {
                kind: WireKind::OpenAi,
                thinking,
            } => {
                let request = openai_session_request(
                    request,
                    model_name,
                    thinking.as_deref(),
                    self.session_id.as_deref(),
                );
                openai().responses(model_name).stream(request)
            }
            RigChatRoute::Selected {
                kind: WireKind::Anthropic,
                thinking,
            } => {
                let request = anthropic_session_request(request, model_name, thinking.as_deref());
                let mut model = AnthropicConfig::new(self.api_key.clone())
                    .with_base_url(&self.base_url)
                    .connect(model_client().with_usage_capture(captured_usage.clone()))
                    .completion(model_name);
                model.wire = configure_anthropic_wire(model.wire);
                model.stream(request)
            }
        }
        .map_err(|error| provider_error(&error_redactor, &error))?;
        Ok(OpenedStream {
            streamed,
            captured_usage,
            receipt,
            error_redactor,
            stream_redactor,
        })
    }

    pub fn observe_completions(
        mut self,
        provider: &str,
        observe: impl Fn(CompletedUsage) + Send + Sync + 'static,
    ) -> Self {
        self.completion_observer = Some(CompletionObserver::new(provider, observe));
        self
    }

    pub fn observe_interrupted_completions(
        mut self,
        provider: &str,
        observe: impl Fn(PartialUsage) + Send + Sync + 'static,
    ) -> Self {
        self.interrupted_completion_observer =
            Some(InterruptedCompletionObserver::new(provider, observe));
        self
    }
}

struct OpenedStream {
    streamed: CompletionStream,
    captured_usage: CapturedUsage,
    receipt: CapturedReceipt,
    error_redactor: Option<ErrorRedactor>,
    stream_redactor: Option<Box<dyn StreamingTextRedactor>>,
}

impl AsyncChatProvider for RigChatProvider {
    fn stream<'a>(
        &'a self,
        body: &'a Value,
        cancel: &'a CancelFlag,
    ) -> TurnFuture<'a, Result<AsyncChatReply, FactoryError>> {
        Box::pin(async move {
            let (reply, _) = self.stream_with_usage(body, cancel).await?;
            Ok(reply)
        })
    }
}

impl FundableAsyncChatProvider for RigChatProvider {
    fn stream_with_usage<'a>(
        &'a self,
        body: &'a Value,
        cancel: &'a CancelFlag,
    ) -> TurnFuture<'a, Result<(AsyncChatReply, UsageHandle), FactoryError>> {
        Box::pin(async move {
            if cancel.load(Ordering::Relaxed) {
                let handle = UsageHandle::default();
                handle.not_sent();
                return Ok((
                    AsyncChatReply::Stream(Box::pin(futures::stream::empty())),
                    handle,
                ));
            }
            let (request, model_name) = rig_request(body)?;
            let opened = self.open_stream(request, model_name)?;
            let handle = UsageHandle::with_receipt(opened.receipt);
            let stream = RigAsyncChatStream::new(
                opened.streamed,
                opened.captured_usage,
                Arc::clone(cancel),
                self.completion_observer.clone(),
                self.interrupted_completion_observer.clone(),
                self.configured_provider(),
                opened.error_redactor,
                opened.stream_redactor,
                handle.clone(),
            );
            let stream: ChatChunkStream = Box::pin(stream);
            Ok((AsyncChatReply::Stream(stream), handle))
        })
    }

    fn request_costs(&self) -> Option<RequestCosts> {
        matches!(self.route, RigChatRoute::Chat)
            .then(|| RequestCosts::new(self.client.clone(), &self.base_url, &self.api_key))
    }
}

impl ChatProvider for RigChatProvider {
    fn stream(
        &self,
        body: &serde_json::Value,
        cancel: &CancelFlag,
    ) -> Result<ChatReply, FactoryError> {
        let (request, model_name) = rig_request(body)?;
        // Use the host executor on blocking workers. Standalone sync callers
        // share one background driver instead of constructing one per stream.
        static DRIVER: std::sync::OnceLock<Result<tokio::runtime::Runtime, String>> =
            std::sync::OnceLock::new();
        let runtime = match tokio::runtime::Handle::try_current() {
            Ok(handle) if handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => {
                handle
            }
            _ => DRIVER
                .get_or_init(|| {
                    tokio::runtime::Builder::new_multi_thread()
                        .worker_threads(2)
                        .enable_all()
                        .build()
                        .map_err(|e| e.to_string())
                })
                .as_ref()
                .map_err(|e| FactoryError::new(e.clone()))?
                .handle()
                .clone(),
        };
        let opened = self.open_stream(request, model_name)?;
        Ok(ChatReply::Stream(Box::new(RigChatStream::new(
            runtime,
            opened.streamed,
            opened.captured_usage,
            Arc::clone(cancel),
            self.completion_observer.clone(),
            self.interrupted_completion_observer.clone(),
            opened.error_redactor,
            opened.stream_redactor,
        ))))
    }
}

fn prompt_cache_key(session_id: &str) -> String {
    let trimmed = session_id.trim();
    let max_raw_len = PROMPT_CACHE_KEY_MAX_LEN - PROMPT_CACHE_KEY_PREFIX.len();
    if !trimmed.is_empty()
        && trimmed.len() <= max_raw_len
        && !trimmed.starts_with("sha256:")
        && trimmed.bytes().all(|byte| byte.is_ascii_graphic())
    {
        return format!("{PROMPT_CACHE_KEY_PREFIX}{trimmed}");
    }
    let digest = Sha256::digest(trimmed.as_bytes());
    let mut key = String::with_capacity(PROMPT_CACHE_KEY_MAX_LEN);
    key.push_str(PROMPT_CACHE_KEY_HASH_PREFIX);
    for byte in &digest[..24] {
        use std::fmt::Write as _;
        let _ = write!(&mut key, "{byte:02x}");
    }
    key
}

fn configure_anthropic_wire(wire: AnthropicMessagesWire) -> AnthropicMessagesWire {
    wire.with_prompt_caching()
        .with_static_prefix_cache_ttl(CacheTtl::OneHour)
}

fn anthropic_session_request(
    mut request: CompletionRequest,
    model: &str,
    thinking: Option<&str>,
) -> CompletionRequest {
    let mut options = std::mem::take(&mut request.options)
        .cache(CacheRetention::Short)
        .on_unsupported(OnUnsupported::Ignore);
    if let Some(level) = thinking {
        let facts = ModelFacts::default();
        let spec = facts.for_model("anthropic", model);
        let option = match spec.map(|s| &s.reasoning) {
            Some(support) if !support.supported() => None,
            Some(support)
                if support.budget().is_some() && support.levels().is_some_and(<[_]>::is_empty) =>
            {
                let tokens = match level {
                    "low" => Some(4096),
                    "medium" => Some(8192),
                    "high" => Some(16384),
                    "xhigh" | "max" => Some(24576),
                    _ => None,
                };
                tokens.map(|tokens| Reasoning::Budget { tokens })
            }
            _ => reasoning(level),
        };
        if let Some(option) = option {
            options = options.reasoning(option);
        }
    }
    request.options(options)
}

/// Keys a Chat Completions request by its session, so the provider routes every round of a turn
/// to the cache that holds its prefix.
fn chat_session_request(
    mut request: CompletionRequest,
    session_id: Option<&str>,
) -> CompletionRequest {
    if let Some(session_id) = session_id {
        request.options = std::mem::take(&mut request.options)
            .cache_key(prompt_cache_key(session_id))
            .on_unsupported(OnUnsupported::Ignore);
    }
    request
}

fn openai_cache_retention(model_name: &str) -> Option<CacheRetention> {
    let lookup_name = model_name.rsplit('/').next().unwrap_or(model_name);
    let facts = ModelFacts::default();
    let spec = facts.for_model("openai", lookup_name)?;
    if spec.caching.retention.contains(&CacheRetention::Long) {
        Some(CacheRetention::Long)
    } else if spec.caching.retention.contains(&CacheRetention::Short) {
        Some(CacheRetention::Short)
    } else {
        None
    }
}

fn populate_openai_cache_points(request: &mut CompletionRequest) {
    let has_system = request
        .chat_history
        .iter()
        .any(|message| matches!(message.as_ref(), Message::System { .. }));
    let non_system_count = request
        .chat_history
        .iter()
        .filter(|message| !matches!(message.as_ref(), Message::System { .. }))
        .count();
    if has_system && !request.cache_points.contains(&CachePoint::System) {
        request.cache_points.push(CachePoint::System);
    }
    if non_system_count > 0 {
        let last_message = CachePoint::Messages(non_system_count);
        if !request.cache_points.contains(&last_message) {
            request.cache_points.push(last_message);
        }
    }
}

fn apply_openai_responses_caching(
    request: &mut CompletionRequest,
    model_name: &str,
    session_id: Option<&str>,
    mut options: GenerationOptions,
) -> GenerationOptions {
    options = options.on_unsupported(OnUnsupported::Ignore);
    if let Some(retention) = openai_cache_retention(model_name) {
        options = options.cache(retention);
    }
    if let Some(session_id) = session_id {
        options = options.cache_key(prompt_cache_key(session_id));
    }
    populate_openai_cache_points(request);
    options
}

fn dedicated_responses_low_request(
    mut request: CompletionRequest,
    model_name: &str,
    session_id: Option<&str>,
) -> CompletionRequest {
    let options = std::mem::take(&mut request.options).reasoning(Reasoning::Effort(Effort::Low));
    let options = apply_openai_responses_caching(&mut request, model_name, session_id, options);
    request.options(options)
}

fn openai_session_request(
    mut request: CompletionRequest,
    model_name: &str,
    thinking: Option<&str>,
    session_id: Option<&str>,
) -> CompletionRequest {
    let mut options = std::mem::take(&mut request.options);
    let mut detailed_summary = false;
    if let Some(value) = thinking.and_then(reasoning) {
        let lookup_name = model_name.rsplit('/').next().unwrap_or(model_name);
        let supported = ModelFacts::default()
            .for_model("openai", lookup_name)
            .map_or_else(
                || model_name.starts_with("gpt-5"),
                |spec| spec.reasoning.supported(),
            );
        if supported {
            options = options.reasoning(value);
            detailed_summary = thinking == Some("high");
        }
    }
    let options = apply_openai_responses_caching(&mut request, model_name, session_id, options);
    let request = request.options(options);
    if detailed_summary {
        request.provider_option(OpenAiOptions::new().reasoning_summary(ReasoningSummary::Detailed))
    } else {
        request
    }
}

fn reasoning(level: &str) -> Option<Reasoning> {
    Some(match level {
        "low" => Reasoning::Effort(Effort::Low),
        "medium" => Reasoning::Effort(Effort::Medium),
        "high" => Reasoning::Effort(Effort::High),
        "xhigh" => Reasoning::Effort(Effort::XHigh),
        "max" => Reasoning::Effort(Effort::Max),
        _ => return None,
    })
}

struct RigAsyncChatStream {
    streamed: Option<CompletionStream>,
    captured_usage: CapturedUsage,
    cancel: CancelFlag,
    invocation: Option<ObservedInvocation>,
    error_redactor: Option<ErrorRedactor>,
    stream_redactor: Option<Box<dyn StreamingTextRedactor>>,
    pending_output: std::collections::VecDeque<Value>,
    finishing: Option<
        crate::turn::controller_chat::TurnFuture<
            'static,
            Result<CompletionResponse, ProviderError>,
        >,
    >,
    pending_partial: Option<CompletionResponse>,
    cancel_wake: std::pin::Pin<Box<tokio::time::Sleep>>,
    usage: UsageHandle,
    terminal: bool,
}

impl RigAsyncChatStream {
    #[allow(clippy::too_many_arguments)]
    fn new(
        streamed: CompletionStream,
        captured_usage: CapturedUsage,
        cancel: CancelFlag,
        observer: Option<CompletionObserver>,
        interrupted_observer: Option<InterruptedCompletionObserver>,
        configured_provider: Option<&str>,
        error_redactor: Option<ErrorRedactor>,
        stream_redactor: Option<Box<dyn StreamingTextRedactor>>,
        usage: UsageHandle,
    ) -> Self {
        let invocation = Some(ObservedInvocation::begin_configured(
            observer,
            interrupted_observer,
            configured_provider,
        ));
        Self {
            streamed: Some(streamed),
            captured_usage,
            cancel,
            invocation,
            error_redactor,
            stream_redactor,
            pending_output: std::collections::VecDeque::new(),
            finishing: None,
            pending_partial: None,
            cancel_wake: Box::pin(tokio::time::sleep(std::time::Duration::from_millis(20))),
            usage,
            terminal: false,
        }
    }

    fn finish(&mut self, response: &CompletionResponse) -> Option<Result<Value, FactoryError>> {
        self.terminal = true;
        if let Some(invocation) = self.invocation.take() {
            let completed =
                invocation.complete(response, SystemTime::now(), self.error_redactor.as_ref());
            self.usage.completed(completed);
        } else {
            self.usage.missing();
        }
        self.finish_chunks(response)
    }

    fn finish_chunks(
        &mut self,
        response: &CompletionResponse,
    ) -> Option<Result<Value, FactoryError>> {
        let refusal = response
            .raw
            .pointer("/choices/0/message/refusal")
            .and_then(Value::as_str)
            .is_some_and(|text| !text.is_empty());
        let content_filtered = response.finish_reason() == Some(FinishReason::ContentFilter);
        if refusal || content_filtered {
            if let Some(redactor) = &mut self.stream_redactor {
                redactor.cancel();
            }
            return Some(Err(FactoryError::new("provider refused completion")));
        }
        let usage = usage_chunk(&response.usage);
        if let Some(redactor) = &mut self.stream_redactor {
            match redactor.push("", true) {
                Ok(text) if !text.is_empty() => {
                    self.pending_output.extend(usage.into_iter().take(1));
                    return Some(Ok(chunk(json!({"content": text}))));
                }
                Ok(_) => {}
                Err(error) => {
                    redactor.cancel();
                    return Some(Err(FactoryError::new(error)));
                }
            }
        }
        usage.map(Ok)
    }

    fn abort(&mut self) {
        if let Some(finishing) = self.finishing.take() {
            drop(finishing);
        }
        if let Some(partial) = self.pending_partial.take()
            && let Some(invocation) = self.invocation.take()
        {
            self.usage.partial(invocation.interrupt(
                &partial,
                SystemTime::now(),
                self.error_redactor.as_ref(),
            ));
        }
        if let Some(streamed) = self.streamed.as_ref() {
            let partial = partial_response(streamed, &self.captured_usage);
            if let Some(invocation) = self.invocation.take() {
                self.usage.partial(invocation.interrupt(
                    &partial,
                    SystemTime::now(),
                    self.error_redactor.as_ref(),
                ));
            } else {
                self.usage.missing();
            }
        }
        self.streamed = None;
        if matches!(self.usage.snapshot(), ProviderUsageOutcome::Pending) {
            self.usage.missing();
        }
        if let Some(redactor) = &mut self.stream_redactor {
            redactor.cancel();
        }
        self.terminal = true;
    }
}

impl futures::Stream for RigAsyncChatStream {
    type Item = Result<Value, FactoryError>;

    fn poll_next(
        mut self: std::pin::Pin<&mut Self>,
        context: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        loop {
            if self.cancel_wake.as_mut().poll(context).is_ready() {
                self.cancel_wake
                    .as_mut()
                    .reset(tokio::time::Instant::now() + std::time::Duration::from_millis(20));
                context.waker().wake_by_ref();
            }
            if self.cancel.load(Ordering::Relaxed) {
                self.abort();
                return std::task::Poll::Ready(Some(Err(FactoryError::new(
                    "chat stream cancelled",
                ))));
            }
            if let Some(output) = self.pending_output.pop_front() {
                return std::task::Poll::Ready(Some(Ok(output)));
            }
            if let Some(finishing) = self.finishing.as_mut() {
                match finishing.as_mut().poll(context) {
                    std::task::Poll::Pending => return std::task::Poll::Pending,
                    std::task::Poll::Ready(Ok(response)) => {
                        self.finishing = None;
                        self.pending_partial = None;
                        if let Some(item) = self.finish(&response) {
                            return std::task::Poll::Ready(Some(item));
                        }
                        continue;
                    }
                    std::task::Poll::Ready(Err(error)) => {
                        self.finishing = None;
                        self.terminal = true;
                        if let (Some(invocation), Some(partial)) =
                            (self.invocation.take(), self.pending_partial.take())
                        {
                            self.usage.partial(invocation.interrupt(
                                &partial,
                                SystemTime::now(),
                                self.error_redactor.as_ref(),
                            ));
                        } else {
                            self.usage.missing();
                        }
                        return std::task::Poll::Ready(Some(Err(provider_error(
                            &self.error_redactor,
                            &error,
                        ))));
                    }
                }
            }
            if self.streamed.is_none() {
                return std::task::Poll::Ready(None);
            }
            if self.cancel.load(Ordering::Relaxed) {
                self.abort();
                return std::task::Poll::Ready(Some(Err(FactoryError::new(
                    "chat stream cancelled",
                ))));
            }
            let Some(streamed) = self.streamed.as_mut() else {
                return std::task::Poll::Ready(None);
            };
            match futures::Stream::poll_next(std::pin::Pin::new(streamed), context) {
                std::task::Poll::Pending => return std::task::Poll::Pending,
                std::task::Poll::Ready(None) => {
                    let Some(streamed) = self.streamed.take() else {
                        self.usage.missing();
                        return std::task::Poll::Ready(None);
                    };
                    let partial = partial_response(&streamed, &self.captured_usage);
                    self.pending_partial = Some(partial);
                    self.finishing = Some(Box::pin(streamed.finish()));
                }
                std::task::Poll::Ready(Some(Err(error))) => {
                    // The transport's own status, never a code from the body.
                    // Outcomes are set once, so this outranks partial usage.
                    if let Some(status) = error.provider_response_status()
                        && !status.is_success()
                    {
                        self.usage.http_failure(status.as_u16());
                    }
                    let partial = self
                        .streamed
                        .as_ref()
                        .map(|streamed| partial_response(streamed, &self.captured_usage));
                    self.streamed = None;
                    self.terminal = true;
                    if let (Some(invocation), Some(partial)) = (self.invocation.take(), partial) {
                        self.usage.partial(invocation.interrupt(
                            &partial,
                            SystemTime::now(),
                            self.error_redactor.as_ref(),
                        ));
                    } else {
                        self.usage.missing();
                    }
                    return std::task::Poll::Ready(Some(Err(provider_error(
                        &self.error_redactor,
                        &error,
                    ))));
                }
                std::task::Poll::Ready(Some(Ok(Item::Event(event)))) => {
                    if let Some(mut delta) = stream_delta(event) {
                        if let Some(text) = delta.get("content").and_then(Value::as_str) {
                            if let Some(redactor) = &mut self.stream_redactor {
                                match redactor.push(text, false) {
                                    Ok(text) if !text.is_empty() => {
                                        return std::task::Poll::Ready(Some(Ok(chunk(
                                            json!({"content": text}),
                                        ))));
                                    }
                                    Ok(_) => continue,
                                    Err(error) => {
                                        self.abort();
                                        return std::task::Poll::Ready(Some(Err(
                                            FactoryError::new(error),
                                        )));
                                    }
                                }
                            }
                        } else if let Some(redactor) = &mut self.stream_redactor {
                            match redactor.push("", true) {
                                Ok(text) if !text.is_empty() => {
                                    if let Err(error) =
                                        sanitize_value(&self.error_redactor, &mut delta)
                                    {
                                        self.abort();
                                        return std::task::Poll::Ready(Some(Err(error)));
                                    }
                                    self.pending_output.push_back(chunk(delta));
                                    return std::task::Poll::Ready(Some(Ok(chunk(
                                        json!({"content": text}),
                                    ))));
                                }
                                Ok(_) => {}
                                Err(error) => {
                                    self.abort();
                                    return std::task::Poll::Ready(Some(Err(FactoryError::new(
                                        error,
                                    ))));
                                }
                            }
                        }
                        if let Err(error) = sanitize_value(&self.error_redactor, &mut delta) {
                            self.abort();
                            return std::task::Poll::Ready(Some(Err(error)));
                        }
                        return std::task::Poll::Ready(Some(Ok(chunk(delta))));
                    }
                }
                std::task::Poll::Ready(Some(Ok(Item::Unknown(_)))) => {}
            }
        }
    }
}

impl Drop for RigAsyncChatStream {
    fn drop(&mut self) {
        if !self.terminal {
            self.cancel.store(true, Ordering::Relaxed);
            if let Some(partial) = self.pending_partial.take() {
                if let Some(invocation) = self.invocation.take() {
                    self.usage.partial(invocation.interrupt(
                        &partial,
                        SystemTime::now(),
                        self.error_redactor.as_ref(),
                    ));
                } else {
                    self.usage.missing();
                }
            } else if let Some(streamed) = self.streamed.as_ref() {
                if let Some(invocation) = self.invocation.take() {
                    let partial = partial_response(streamed, &self.captured_usage);
                    self.usage.partial(invocation.interrupt(
                        &partial,
                        SystemTime::now(),
                        self.error_redactor.as_ref(),
                    ));
                } else {
                    self.usage.missing();
                }
            }
        }
    }
}

struct RigChatStream {
    runtime: tokio::runtime::Handle,
    streamed: Option<CompletionStream>,
    captured_usage: CapturedUsage,
    cancel: CancelFlag,
    observer: Option<CompletionObserver>,
    interrupted_observer: Option<InterruptedCompletionObserver>,
    invocation: Option<ObservedInvocation>,
    error_redactor: Option<ErrorRedactor>,
    stream_redactor: Option<Box<dyn StreamingTextRedactor>>,
    pending_output: std::collections::VecDeque<Value>,
}

impl RigChatStream {
    #[allow(clippy::too_many_arguments)]
    fn new(
        runtime: tokio::runtime::Handle,
        streamed: CompletionStream,
        captured_usage: CapturedUsage,
        cancel: CancelFlag,
        observer: Option<CompletionObserver>,
        interrupted_observer: Option<InterruptedCompletionObserver>,
        error_redactor: Option<ErrorRedactor>,
        stream_redactor: Option<Box<dyn StreamingTextRedactor>>,
    ) -> Self {
        Self {
            runtime,
            streamed: Some(streamed),
            captured_usage,
            cancel,
            observer,
            interrupted_observer,
            invocation: None,
            error_redactor,
            stream_redactor,
            pending_output: std::collections::VecDeque::new(),
        }
    }

    fn finish(&mut self) -> Option<Result<Value, FactoryError>> {
        let streamed = self.streamed.take()?;
        let observed = self.invocation.take();
        let partial = observed
            .as_ref()
            .filter(|invocation| invocation.observes_interruption())
            .map(|_| partial_response(&streamed, &self.captured_usage));
        let result = self.runtime.block_on(streamed.finish());
        let response = match result {
            Ok(response) => response,
            Err(error) => {
                if let (Some(invocation), Some(partial)) = (observed, partial) {
                    invocation.interrupt(&partial, SystemTime::now(), self.error_redactor.as_ref());
                }
                return Some(Err(self.provider_error(error)));
            }
        };
        if let Some(invocation) = observed {
            invocation.complete(&response, SystemTime::now(), self.error_redactor.as_ref());
        }
        self.finish_chunks(&response)
    }

    fn finish_chunks(
        &mut self,
        response: &CompletionResponse,
    ) -> Option<Result<Value, FactoryError>> {
        // Rig normalizes Chat Completions' `delta.refusal` to text events;
        // the completed response's raw document is where its source survives.
        let refusal = response
            .raw
            .pointer("/choices/0/message/refusal")
            .and_then(Value::as_str)
            .is_some_and(|text| !text.is_empty());
        let content_filtered = response.finish_reason() == Some(FinishReason::ContentFilter);
        if refusal || content_filtered {
            if let Some(redactor) = &mut self.stream_redactor {
                redactor.cancel();
            }
            return Some(Err(FactoryError::new(
                "provider refused completion".to_owned(),
            )));
        }

        let usage = usage_chunk(&response.usage);
        if let Some(redactor) = &mut self.stream_redactor {
            match redactor.push("", true) {
                Ok(text) if !text.is_empty() => {
                    self.pending_output.extend(usage.into_iter().take(1));
                    return Some(Ok(chunk(json!({"content": text}))));
                }
                Ok(_) => {}
                Err(error) => {
                    redactor.cancel();
                    return Some(Err(FactoryError::new(error)));
                }
            }
        }
        usage.map(Ok)
    }

    fn abort(&mut self) {
        self.interrupt_pending();
        self.streamed = None;
        if let Some(redactor) = &mut self.stream_redactor {
            redactor.cancel();
        }
    }

    fn interrupt_pending(&mut self) {
        let Some(invocation) = self.invocation.take() else {
            return;
        };
        let Some(streamed) = self.streamed.as_ref() else {
            return;
        };
        let partial = partial_response(streamed, &self.captured_usage);
        invocation.interrupt(&partial, SystemTime::now(), self.error_redactor.as_ref());
    }

    fn provider_error(&self, error: ProviderError) -> FactoryError {
        provider_error(&self.error_redactor, &error)
    }
}

impl Iterator for RigChatStream {
    type Item = Result<serde_json::Value, FactoryError>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if let Some(output) = self.pending_output.pop_front() {
                return Some(Ok(output));
            }
            let streamed = self.streamed.as_mut()?;
            if self.invocation.is_none()
                && (self.observer.is_some() || self.interrupted_observer.is_some())
            {
                self.invocation = Some(ObservedInvocation::begin(
                    self.observer.take(),
                    self.interrupted_observer.take(),
                ));
            }
            if self.cancel.load(Ordering::Relaxed) {
                self.abort();
                return Some(Err(FactoryError::new("chat stream cancelled".to_owned())));
            }
            let next = self.runtime.block_on(async {
                tokio::select! {
                    next = futures::StreamExt::next(streamed) => Some(next),
                    _ = tokio::time::sleep(std::time::Duration::from_millis(100)) => None,
                }
            });
            match next {
                None => continue,
                Some(None) => return self.finish(),
                Some(Some(Err(error))) => {
                    self.interrupt_pending();
                    self.streamed = None;
                    return Some(Err(self.provider_error(error)));
                }
                Some(Some(Ok(Item::Event(event)))) => {
                    if let Some(delta) = stream_delta(event) {
                        if let Some(text) = delta.get("content").and_then(Value::as_str) {
                            if let Some(redactor) = &mut self.stream_redactor {
                                let text = match redactor.push(text, false) {
                                    Ok(text) => text,
                                    Err(error) => {
                                        self.abort();
                                        return Some(Err(FactoryError::new(error)));
                                    }
                                };
                                if !text.is_empty() {
                                    return Some(Ok(chunk(json!({"content": text}))));
                                }
                                continue;
                            }
                        } else if let Some(redactor) = &mut self.stream_redactor {
                            let text = match redactor.push("", true) {
                                Ok(text) => text,
                                Err(error) => {
                                    self.abort();
                                    return Some(Err(FactoryError::new(error)));
                                }
                            };
                            if !text.is_empty() {
                                let mut delta = delta;
                                if let Err(error) = sanitize_value(&self.error_redactor, &mut delta)
                                {
                                    self.abort();
                                    return Some(Err(error));
                                }
                                self.pending_output.push_back(chunk(delta));
                                return Some(Ok(chunk(json!({"content": text}))));
                            }
                        }
                        let mut delta = delta;
                        if let Err(error) = sanitize_value(&self.error_redactor, &mut delta) {
                            self.abort();
                            return Some(Err(error));
                        }
                        return Some(Ok(chunk(delta)));
                    }
                }
                Some(Some(Ok(Item::Unknown(_)))) => {}
            }
        }
    }
}

/// Every reason [`provider_error_text`] can append.
const TRANSPORT_FAILURES: [&str; 6] = [
    "DNS lookup failed",
    "TLS failed",
    "connection refused",
    "connection reset",
    "timed out",
    "unreachable",
];

/// The reason [`provider_error_text`] appended to `text`, if it appended one.
pub fn named_transport_failure(text: &str) -> Option<&'static str> {
    let text = text.strip_suffix(']')?;
    TRANSPORT_FAILURES.into_iter().find(|reason| {
        text.strip_suffix(reason)
            .is_some_and(|text| text.ends_with(" ["))
    })
}

/// Why a request got no reply, from the causes beneath the client's own error,
/// whose text stops at the URL.
fn transport_failure(error: &(dyn std::error::Error + 'static)) -> Option<&'static str> {
    use std::io::ErrorKind;

    let [dns, tls, refused, reset, timed_out, unreachable] = TRANSPORT_FAILURES;
    std::iter::successors(Some(error), |cause| cause.source()).find_map(|cause| {
        let text = cause.to_string();
        if text.starts_with("dns error") {
            return Some(dns);
        }
        if text.starts_with("invalid peer certificate") || text.starts_with("received fatal alert")
        {
            return Some(tls);
        }
        match cause.downcast_ref::<std::io::Error>()?.kind() {
            ErrorKind::ConnectionRefused => Some(refused),
            ErrorKind::ConnectionReset | ErrorKind::ConnectionAborted | ErrorKind::BrokenPipe => {
                Some(reset)
            }
            ErrorKind::TimedOut => Some(timed_out),
            ErrorKind::HostUnreachable | ErrorKind::NetworkUnreachable => Some(unreachable),
            _ => None,
        }
    })
}

fn provider_error(redactor: &Option<ErrorRedactor>, error: &ProviderError) -> FactoryError {
    let text = sanitize_error(redactor, &error.to_string());
    match error {
        ProviderError::Http(cause) => FactoryError::new(match transport_failure(&**cause) {
            Some(reason) => format!("{text} [{reason}]"),
            None => text,
        }),
        ProviderError::ProviderResponse(response)
        | ProviderError::InvalidAuthentication(response) => {
            FactoryError::answered(text, response.status.map(|status| status.as_u16()))
        }
        _ => FactoryError::new(text),
    }
}

fn sanitize_error(redactor: &Option<ErrorRedactor>, message: &str) -> String {
    redactor
        .as_ref()
        .map_or_else(|| message.to_owned(), |redactor| redactor(message))
}

fn sanitize_value(redactor: &Option<ErrorRedactor>, value: &mut Value) -> Result<(), FactoryError> {
    let Some(redactor) = redactor else {
        return Ok(());
    };
    let Some(calls) = value.get("tool_calls").and_then(Value::as_array) else {
        return Ok(());
    };
    for call in calls {
        let id = call.get("id").and_then(Value::as_str).unwrap_or_default();
        let name = call
            .pointer("/function/name")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let arguments = call
            .pointer("/function/arguments")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if redactor(id) != id || redactor(name) != name || redactor(arguments) != arguments {
            return Err(FactoryError::new(
                "custom provider tool call contained a configured secret".to_owned(),
            ));
        }
    }
    Ok(())
}

fn stream_delta(event: StreamEvent) -> Option<Value> {
    match event {
        StreamEvent::End {
            part,
            content: AssistantContent::ToolCall(call),
        } => Some(json!({
            "tool_calls": [{
                "index": part.index(),
                "id": call.id.wire(),
                "type": "function",
                "function": {"name": call.function.name.as_str(), "arguments": call.function.raw_arguments()}
            }]
        })),
        StreamEvent::Text { text, .. } => Some(json!({"content":text})),
        _ => None,
    }
}

fn usage_chunk(usage: &rig_core::completion::Usage) -> Option<Value> {
    if !usage.is_reported() {
        return None;
    }
    let tokens = usage
        .total_tokens
        .or_else(|| Some(usage.input_tokens?.saturating_add(usage.output_tokens?)));
    let cost = usage
        .cost
        .as_ref()
        .filter(|cost| cost.is_complete())
        .map(|cost| cost.total);
    let mut report = chunk(json!({}));
    report["usage"] = json!({"total_tokens": tokens, "cost_usd": cost});
    Some(report)
}

fn chunk(delta: serde_json::Value) -> serde_json::Value {
    json!({
        "object": "chat.completion.chunk",
        "choices": [{"index": 0, "delta": delta, "finish_reason": null}]
    })
}

fn rig_request(body: &serde_json::Value) -> Result<(CompletionRequest, &str), FactoryError> {
    let model = body
        .get("model")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| FactoryError::new("chat request has no model".to_owned()))?;
    let messages = body
        .get("messages")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| FactoryError::new("chat request has no messages".to_owned()))?;
    let tools = body.get("tools").and_then(serde_json::Value::as_array);
    let mut request = CompletionRequest::new(Message::user(""));
    request.model = Some(model.to_owned());
    request.chat_history = rig_messages(messages)?;
    request.tools = rig_tools(tools)?;
    request.tool_choice = Some(ToolChoice::Auto);
    Ok((request, model))
}

fn rig_messages(
    messages: &[serde_json::Value],
) -> Result<Vec<std::sync::Arc<Message>>, FactoryError> {
    let mut history = Vec::with_capacity(messages.len());
    let mut call_names: HashMap<String, ToolName> = HashMap::new();
    for message in messages {
        let role = message
            .get("role")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| FactoryError::new("chat message has no role".to_owned()))?;
        let converted = match role {
            "system" => Message::system(content_text(message)?),
            "user" => Message::user(content_text(message)?),
            "assistant" => {
                let mut parts = Vec::new();
                if let Some(text) = message.get("content").and_then(serde_json::Value::as_str)
                    && !text.is_empty()
                {
                    parts.push(AssistantContent::text(text));
                }
                if let Some(calls) = message
                    .get("tool_calls")
                    .and_then(serde_json::Value::as_array)
                {
                    for call in calls {
                        let id = call
                            .get("id")
                            .and_then(serde_json::Value::as_str)
                            .filter(|id| !id.is_empty())
                            .ok_or_else(|| FactoryError::new("tool call has no id".to_owned()))?;
                        let function = call.get("function").ok_or_else(|| {
                            FactoryError::new("tool call has no function".to_owned())
                        })?;
                        let name = function
                            .get("name")
                            .and_then(serde_json::Value::as_str)
                            .ok_or_else(|| FactoryError::new("tool call has no name".to_owned()))?;
                        let name = ToolName::new(name).map_err(|_| {
                            FactoryError::new("tool call has an empty name".to_owned())
                        })?;
                        let arguments = function
                            .get("arguments")
                            .and_then(serde_json::Value::as_str)
                            .ok_or_else(|| {
                                FactoryError::new("tool call has no arguments".to_owned())
                            })?;
                        let arguments = serde_json::from_str(arguments).map_err(|_| {
                            FactoryError::new("tool call arguments are not valid JSON".to_owned())
                        })?;
                        parts.push(AssistantContent::ToolCall(ToolCall {
                            id: CallId::from_wire(id),
                            function: ToolFunction::new(name.clone(), arguments),
                            native: None,
                        }));
                        call_names.insert(id.to_owned(), name);
                    }
                }
                Message::Assistant(AssistantMessage::new(parts))
            }
            "tool" => {
                let id = message
                    .get("tool_call_id")
                    .and_then(serde_json::Value::as_str)
                    .ok_or_else(|| {
                        FactoryError::new("tool message has no tool_call_id".to_owned())
                    })?;
                let name = call_names.get(id).cloned().ok_or_else(|| {
                    FactoryError::new(format!("tool message names unknown call {id}"))
                })?;
                let content = message
                    .get("content")
                    .map(content_value)
                    .unwrap_or_default();
                Message::tool_result(CallId::from_wire(id), name, content)
            }
            other => {
                return Err(FactoryError::new(format!("unsupported chat role: {other}")));
            }
        };
        history.push(std::sync::Arc::new(converted));
    }
    Ok(history)
}

fn content_text(message: &serde_json::Value) -> Result<String, FactoryError> {
    message
        .get("content")
        .map(content_value)
        .ok_or_else(|| FactoryError::new("chat message has no content".to_owned()))
}

fn content_value(content: &serde_json::Value) -> String {
    content
        .as_str()
        .map_or_else(|| content.to_string(), str::to_owned)
}

fn rig_tools(
    tools: Option<&Vec<serde_json::Value>>,
) -> Result<Vec<std::sync::Arc<ToolDefinition>>, FactoryError> {
    let Some(tools) = tools else {
        return Ok(Vec::new());
    };
    let mut definitions = Vec::with_capacity(tools.len());
    for tool in tools {
        let function = tool
            .get("function")
            .ok_or_else(|| FactoryError::new("tool has no function".to_owned()))?;
        let name = function
            .get("name")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| FactoryError::new("tool has no name".to_owned()))?;
        let name = ToolName::new(name)
            .map_err(|_| FactoryError::new("tool has an empty name".to_owned()))?;
        let description = function
            .get("description")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        let parameters = function
            .get("parameters")
            .cloned()
            .unwrap_or_else(|| json!({"type": "object", "properties": {}}));
        definitions.push(std::sync::Arc::new(ToolDefinition::new(
            name,
            description,
            parameters,
        )));
    }
    Ok(definitions)
}

#[cfg(test)]
mod caching_tests;
#[cfg(test)]
mod completion_tests;
#[cfg(test)]
mod limit_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_status_a_provider_answered_with_is_kept() {
        use rig_core::ProviderResponseError;

        let busy = http::StatusCode::SERVICE_UNAVAILABLE;
        let quoted = ProviderResponseError::without_status("status 503 Service Unavailable");
        for (error, status) in [
            (
                ProviderError::ProviderResponse(ProviderResponseError::new(busy, "busy")),
                Some(503),
            ),
            (ProviderError::ProviderResponse(quoted), None),
        ] {
            assert_eq!(provider_error(&None, &error).answered_status(), status);
        }
    }

    #[test]
    fn openai_thinking_uses_rig_capabilities_before_the_unknown_model_fallback() {
        for (model, supported) in [
            ("o3", true),
            ("gpt-5.3-chat-latest", false),
            ("gpt-5-private-deployment", true),
            ("private-deployment", false),
        ] {
            let request =
                openai_session_request(CompletionRequest::new("hello"), model, Some("high"), None);
            assert_eq!(
                request.options.reasoning,
                supported.then_some(Reasoning::Effort(Effort::High)),
                "{model}"
            );
        }
    }

    #[test]
    fn usage_chunk_reports_tokens_and_only_a_complete_cost() {
        let mut usage = rig_core::completion::Usage::new();
        assert_eq!(usage_chunk(&usage), None);
        usage.input_tokens = Some(30);
        usage.output_tokens = Some(12);
        let Some(report) = usage_chunk(&usage) else {
            panic!("reported usage made no chunk");
        };
        assert_eq!(report["choices"][0]["delta"], json!({}));
        assert_eq!(
            report["usage"],
            json!({"total_tokens": 42, "cost_usd": null})
        );
        usage.total_tokens = Some(50);
        let Some(report) = usage_chunk(&usage) else {
            panic!("reported usage made no chunk");
        };
        assert_eq!(report["usage"]["total_tokens"], 50);
    }

    struct TestStreamRedactor;

    impl StreamingTextRedactor for TestStreamRedactor {
        fn push(&mut self, text: &str, _flush: bool) -> Result<String, String> {
            Ok(text
                .replace("direct-header", "[redacted]")
                .replace("scoped-header", "[redacted]"))
        }
    }

    fn read_provider_request(socket: &mut std::net::TcpStream) -> String {
        use std::io::Read;

        let mut request = Vec::new();
        let mut buffer = [0_u8; 2048];
        loop {
            let count = match socket.read(&mut buffer) {
                Ok(count) => count,
                Err(error) => panic!("loopback request read failed: {error}"),
            };
            assert_ne!(count, 0);
            request.extend_from_slice(&buffer[..count]);
            let Some(head_end) = request.windows(4).position(|window| window == b"\r\n\r\n") else {
                continue;
            };
            let head = String::from_utf8_lossy(&request[..head_end]);
            let content_length = head
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse::<usize>().ok())
                        .flatten()
                })
                .unwrap_or_default();
            let expected = head_end + 4 + content_length;
            while request.len() < expected {
                let count = match socket.read(&mut buffer) {
                    Ok(count) => count,
                    Err(error) => panic!("loopback body read failed: {error}"),
                };
                assert_ne!(count, 0);
                request.extend_from_slice(&buffer[..count]);
            }
            return String::from_utf8_lossy(&request).into_owned();
        }
    }

    fn capture_provider_request() -> (String, std::thread::JoinHandle<String>) {
        use std::io::Write;
        use std::net::TcpListener;

        let listener = match TcpListener::bind(("127.0.0.1", 0)) {
            Ok(listener) => listener,
            Err(error) => panic!("loopback listener failed: {error}"),
        };
        let address = match listener.local_addr() {
            Ok(address) => address,
            Err(error) => panic!("loopback address unavailable: {error}"),
        };
        let server = std::thread::spawn(move || {
            let (mut socket, _) = match listener.accept() {
                Ok(accepted) => accepted,
                Err(error) => panic!("loopback accept failed: {error}"),
            };
            let request = read_provider_request(&mut socket);
            let response = "{\"error\":{\"message\":\"test response\"}}";
            let response_head = format!(
                "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                response.len()
            );
            if let Err(error) = socket.write_all(response_head.as_bytes()) {
                panic!("loopback response header write failed: {error}");
            }
            if let Err(error) = socket.write_all(response.as_bytes()) {
                panic!("loopback response body write failed: {error}");
            }
            request
        });
        (format!("http://{address}/v1"), server)
    }

    fn send_rejected_stream(provider: &RigChatProvider) {
        let body = json!({
            "model": "gpt-6.2-sol",
            "messages": [{"role": "user", "content": "Say pong."}],
            "stream": true
        });
        let result = ChatProvider::stream(
            provider,
            &body,
            &Arc::new(std::sync::atomic::AtomicBool::new(false)),
        );
        match result {
            Ok(ChatReply::Stream(chunks)) => {
                assert!(chunks.collect::<Result<Vec<_>, _>>().is_err());
            }
            Ok(ChatReply::Status { status, .. }) => assert_eq!(status, 400),
            Err(_) => {}
        }
    }

    fn assert_provider_request(
        request: &str,
        path: &str,
        key: &str,
        other_key: &str,
        effort: Option<&str>,
    ) {
        let Some((head, body)) = request.split_once("\r\n\r\n") else {
            panic!("captured request had no HTTP body separator");
        };
        assert!(head.starts_with(&format!("POST {path} ")), "{head}");
        let lower_head = head.to_ascii_lowercase();
        assert!(
            lower_head.contains(&format!("authorization: bearer {key}")),
            "{head}"
        );
        assert!(!lower_head.contains(other_key), "{head}");
        let body: Value = match serde_json::from_str(body) {
            Ok(body) => body,
            Err(error) => panic!("request body was invalid JSON: {error}"),
        };
        assert_eq!(body["model"], "gpt-6.2-sol");
        match effort {
            Some(effort) => assert_eq!(body["reasoning"]["effort"], effort),
            None => assert!(body.get("reasoning").is_none()),
        }
    }

    #[test]
    fn dedicated_responses_low_keeps_endpoint_effort_and_credentials_scoped() {
        let (dedicated_base, dedicated_server) = capture_provider_request();
        let dedicated = match RigChatProvider::dedicated_responses_low(&dedicated_base, "sol-key") {
            Ok(provider) => provider,
            Err(error) => panic!("dedicated Responses provider failed: {error}"),
        };
        send_rejected_stream(&dedicated);
        let dedicated_request = match dedicated_server.join() {
            Ok(request) => request,
            Err(_) => panic!("dedicated loopback server panicked"),
        };
        assert_provider_request(
            &dedicated_request,
            "/v1/responses",
            "sol-key",
            "ordinary-key",
            Some("low"),
        );

        let (ordinary_base, ordinary_server) = capture_provider_request();
        let ordinary = match RigChatProvider::new(&ordinary_base, "ordinary-key") {
            Ok(provider) => provider,
            Err(error) => panic!("ordinary provider failed: {error}"),
        };
        send_rejected_stream(&ordinary);
        let ordinary_request = match ordinary_server.join() {
            Ok(request) => request,
            Err(_) => panic!("ordinary loopback server panicked"),
        };
        assert_provider_request(
            &ordinary_request,
            "/v1/chat/completions",
            "ordinary-key",
            "sol-key",
            None,
        );
    }

    #[test]
    fn rig_custom_transport_preserves_prebuilt_auth_and_headers() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::thread;

        let listener = match TcpListener::bind(("127.0.0.1", 0)) {
            Ok(listener) => listener,
            Err(error) => panic!("loopback listener failed: {error}"),
        };
        let address = match listener.local_addr() {
            Ok(address) => address,
            Err(error) => panic!("loopback address unavailable: {error}"),
        };
        let server = thread::spawn(move || {
            let (mut socket, _) = match listener.accept() {
                Ok(accepted) => accepted,
                Err(error) => panic!("loopback accept failed: {error}"),
            };
            let mut request = Vec::new();
            let mut buffer = [0_u8; 2048];
            let body_end = loop {
                let count = match socket.read(&mut buffer) {
                    Ok(count) => count,
                    Err(error) => panic!("loopback request read failed: {error}"),
                };
                assert_ne!(count, 0);
                request.extend_from_slice(&buffer[..count]);
                if let Some(head_end) = request.windows(4).position(|window| window == b"\r\n\r\n")
                {
                    let head = String::from_utf8_lossy(&request[..head_end]);
                    let content_length = head
                        .lines()
                        .find_map(|line| {
                            let (name, value) = line.split_once(':')?;
                            name.eq_ignore_ascii_case("content-length")
                                .then(|| value.trim().parse::<usize>().ok())
                                .flatten()
                        })
                        .unwrap_or_default();
                    let expected = head_end + 4 + content_length;
                    while request.len() < expected {
                        let count = match socket.read(&mut buffer) {
                            Ok(count) => count,
                            Err(error) => panic!("loopback body read failed: {error}"),
                        };
                        assert_ne!(count, 0);
                        request.extend_from_slice(&buffer[..count]);
                    }
                    break head_end + 4;
                }
            };
            let body = String::from_utf8_lossy(&request[body_end..]);
            assert!(body.contains("selected-custom-model"), "{body}");
            let response = concat!(
                "data: {\"id\":\"chatcmpl-test\",\"object\":\"chat.completion.chunk\",\"model\":\"selected-custom-model\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"pong direct-header scoped-header\"},\"finish_reason\":null}]}\n\n",
                "data: {\"id\":\"chatcmpl-test\",\"object\":\"chat.completion.chunk\",\"model\":\"selected-custom-model\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
                "data: [DONE]\n\n"
            );
            let headers = String::from_utf8_lossy(&request[..body_end]);
            assert!(
                headers
                    .to_ascii_lowercase()
                    .contains("authorization: bearer direct-header"),
                "{headers}"
            );
            assert!(
                headers
                    .to_ascii_lowercase()
                    .contains("x-turn-trace: scoped-header"),
                "{headers}"
            );
            let response_head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                response.len()
            );
            if let Err(error) = socket.write_all(response_head.as_bytes()) {
                panic!("loopback response header write failed: {error}");
            }
            if let Err(error) = socket.write_all(response.as_bytes()) {
                panic!("loopback response body write failed: {error}");
            }
            String::from_utf8_lossy(&request).into_owned()
        });

        let mut headers = HeaderMap::new();
        headers.insert(
            reqwest::header::AUTHORIZATION,
            reqwest::header::HeaderValue::from_static("Bearer direct-header"),
        );
        headers.insert(
            "x-turn-trace",
            reqwest::header::HeaderValue::from_static("scoped-header"),
        );
        let provider = match RigChatProvider::custom_with_error_redactor(
            &format!("http://{address}/v1"),
            headers,
            Arc::new(|message| {
                message
                    .replace("direct-header", "[redacted]")
                    .replace("scoped-header", "[redacted]")
            }),
            Arc::new(|| Box::new(TestStreamRedactor)),
        ) {
            Ok(provider) => provider,
            Err(error) => panic!("custom provider configuration failed: {error}"),
        };
        let body = serde_json::json!({
            "model": "selected-custom-model",
            "messages": [{"role": "user", "content": "Say pong."}],
            "stream": true
        });
        let chunks = match ChatProvider::stream(
            &provider,
            &body,
            &std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        ) {
            Ok(ChatReply::Stream(chunks)) => chunks.collect::<Result<Vec<_>, _>>(),
            Ok(ChatReply::Status { status, .. }) => panic!("unexpected status reply: {status}"),
            Err(error) => panic!("custom provider stream failed: {error}"),
        };
        let chunks = match chunks {
            Ok(chunks) => chunks,
            Err(error) => panic!("custom provider stream chunk failed: {error}"),
        };
        assert!(chunks.iter().any(|chunk| {
            chunk["choices"][0]["delta"]["content"] == "pong [redacted] [redacted]"
        }));
        match server.join() {
            Ok(_) => {}
            Err(_) => panic!("loopback provider server panicked"),
        }
    }

    #[test]
    fn rig_custom_transport_redacts_status_errors_before_returning_them() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::thread;

        for status in [401, 500] {
            let listener = match TcpListener::bind(("127.0.0.1", 0)) {
                Ok(listener) => listener,
                Err(error) => panic!("loopback listener failed: {error}"),
            };
            let address = match listener.local_addr() {
                Ok(address) => address,
                Err(error) => panic!("loopback address unavailable: {error}"),
            };
            let server = thread::spawn(move || {
                let (mut socket, _) = match listener.accept() {
                    Ok(accepted) => accepted,
                    Err(error) => panic!("loopback accept failed: {error}"),
                };
                let mut request = Vec::new();
                let mut buffer = [0_u8; 1024];
                while !request.windows(4).any(|window| window == b"\r\n\r\n") {
                    let count = match socket.read(&mut buffer) {
                        Ok(count) => count,
                        Err(error) => panic!("loopback request read failed: {error}"),
                    };
                    assert_ne!(count, 0);
                    request.extend_from_slice(&buffer[..count]);
                }
                let body = r#"{"error":{"message":"direct-header scoped-header"}}"#;
                let reason = if status == 401 {
                    "Unauthorized"
                } else {
                    "Internal Server Error"
                };
                let response = format!(
                    "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                if let Err(error) = socket.write_all(response.as_bytes()) {
                    panic!("loopback response write failed: {error}");
                }
            });
            let provider = match RigChatProvider::custom_with_error_redactor(
                &format!("http://{address}/v1"),
                HeaderMap::new(),
                Arc::new(|message| {
                    message
                        .replace("direct-header", "[redacted]")
                        .replace("scoped-header", "[redacted]")
                }),
                Arc::new(|| Box::new(TestStreamRedactor)),
            ) {
                Ok(provider) => provider,
                Err(error) => panic!("custom provider configuration failed: {error}"),
            };
            let request = json!({
                "model": "selected-custom-model",
                "messages": [{"role": "user", "content": "Say pong."}],
                "stream": true
            });
            let result = ChatProvider::stream(
                &provider,
                &request,
                &Arc::new(std::sync::atomic::AtomicBool::new(false)),
            );
            let error = match result {
                Err(error) => error.to_string(),
                Ok(ChatReply::Stream(chunks)) => match chunks.collect::<Result<Vec<_>, _>>() {
                    Err(error) => error.to_string(),
                    Ok(_) => panic!("upstream status unexpectedly streamed a reply"),
                },
                Ok(ChatReply::Status { status, .. }) => {
                    panic!("unexpected status reply: {status}")
                }
            };
            assert!(!error.contains("direct-header"), "{error}");
            assert!(!error.contains("scoped-header"), "{error}");
            assert!(error.contains("[redacted]"), "{error}");
            match server.join() {
                Ok(()) => {}
                Err(_) => panic!("loopback provider server panicked"),
            }
        }
    }

    #[test]
    fn rig_messages_reject_tool_calls_with_missing_identity_or_invalid_arguments() {
        for message in [
            json!({
                "role":"assistant",
                "tool_calls":[{"function":{"name":"tool","arguments":"{}"}}]
            }),
            json!({
                "role":"assistant",
                "tool_calls":[{"id":"","function":{"name":"tool","arguments":"{}"}}]
            }),
            json!({
                "role":"assistant",
                "tool_calls":[{"id":"call_1","function":{"arguments":"{}"}}]
            }),
            json!({
                "role":"assistant",
                "tool_calls":[{"id":"call_1","function":{"name":"","arguments":"{}"}}]
            }),
            json!({
                "role":"assistant",
                "tool_calls":[{"id":"call_1","function":{"name":"tool"}}]
            }),
            json!({
                "role":"assistant",
                "tool_calls":[{"id":"call_1","function":{"name":"tool","arguments":"{"}}]
            }),
        ] {
            assert!(rig_messages(&[message]).is_err());
        }
    }

    #[test]
    fn custom_tool_identity_and_arguments_are_preserved_without_secret_overlap() {
        let redact = Arc::new(|value: &str| value.replace("xy", "[redacted]"));
        let redactor: Option<ErrorRedactor> = Some(redact);
        let mut delta = json!({
            "tool_calls": [{
                "index": 0,
                "id": "call_123",
                "type": "function",
                "function": {"name":"apply_patch", "arguments":"{\"path\":\"src/lib.rs\"}"}
            }]
        });
        let before = delta.to_string();
        assert!(sanitize_value(&redactor, &mut delta).is_ok());
        assert_eq!(delta.to_string(), before);
    }

    #[test]
    fn custom_tool_identity_or_arguments_with_secret_overlap_fail_closed() {
        let redactor: Option<ErrorRedactor> =
            Some(Arc::new(|value: &str| value.replace("xy", "[redacted]")));
        for delta in [
            json!({"tool_calls":[{"id":"call_xy","function":{"name":"apply_patch","arguments":"{}"}}]}),
            json!({"tool_calls":[{"id":"call_123","function":{"name":"xylophone","arguments":"{}"}}]}),
            json!({"tool_calls":[{"id":"call_123","function":{"name":"apply_patch","arguments":"{\"value\":\"xy\"}"}}]}),
        ] {
            let mut delta = delta;
            let error = match sanitize_value(&redactor, &mut delta) {
                Ok(()) => panic!("secret-bearing tool call was accepted"),
                Err(error) => error.to_string(),
            };
            assert_eq!(
                error,
                "custom provider tool call contained a configured secret"
            );
        }
    }

    struct ShortSecretStreamRedactor {
        pending: String,
        cancelled: Arc<std::sync::atomic::AtomicBool>,
    }

    impl StreamingTextRedactor for ShortSecretStreamRedactor {
        fn push(&mut self, text: &str, flush: bool) -> Result<String, String> {
            self.pending.push_str(text);
            if flush {
                if self.pending.contains("xy") {
                    return Err("short configured secret overlap".to_owned());
                }
                return Ok(std::mem::take(&mut self.pending));
            }
            let cut = self.pending.len().saturating_sub(2);
            let output = self.pending[..cut].to_owned();
            self.pending = self.pending[cut..].to_owned();
            if output.contains("xy") {
                Err("short configured secret overlap".to_owned())
            } else {
                Ok(output)
            }
        }

        fn cancel(&mut self) {
            self.pending.clear();
            self.cancelled
                .store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }

    #[test]
    fn short_secret_at_completed_tool_boundary_fails_stream_and_terminates_iteration() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::thread;

        let listener = match TcpListener::bind(("127.0.0.1", 0)) {
            Ok(listener) => listener,
            Err(error) => panic!("loopback listener failed: {error}"),
        };
        let address = match listener.local_addr() {
            Ok(address) => address,
            Err(error) => panic!("loopback address unavailable: {error}"),
        };
        let server = thread::spawn(move || {
            let (mut socket, _) = match listener.accept() {
                Ok(accepted) => accepted,
                Err(error) => panic!("loopback accept failed: {error}"),
            };
            let mut request = Vec::new();
            let mut buffer = [0_u8; 2048];
            while !request.windows(4).any(|window| window == b"\r\n\r\n") {
                let count = match socket.read(&mut buffer) {
                    Ok(count) => count,
                    Err(error) => panic!("loopback request read failed: {error}"),
                };
                assert_ne!(count, 0);
                request.extend_from_slice(&buffer[..count]);
            }
            let body = concat!(
                "data: {\"id\":\"chatcmpl-test\",\"object\":\"chat.completion.chunk\",\"model\":\"selected\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"safe xy\"},\"finish_reason\":null}]}\n\n",
                "data: {\"id\":\"chatcmpl-test\",\"object\":\"chat.completion.chunk\",\"model\":\"selected\",\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call-safe\",\"type\":\"function\",\"function\":{\"name\":\"apply_patch\",\"arguments\":\"{}\"}}]},\"finish_reason\":null}]}\n\n",
                "data: {\"id\":\"chatcmpl-test\",\"object\":\"chat.completion.chunk\",\"model\":\"selected\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n",
                "data: [DONE]\n\n"
            );
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            if let Err(error) = socket.write_all(response.as_bytes()) {
                panic!("loopback response write failed: {error}");
            }
        });
        let cancelled = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let redactor_cancelled = Arc::clone(&cancelled);
        let provider = match RigChatProvider::custom_with_error_redactor(
            &format!("http://{address}/v1"),
            HeaderMap::new(),
            Arc::new(str::to_owned),
            Arc::new(move || {
                Box::new(ShortSecretStreamRedactor {
                    pending: String::new(),
                    cancelled: Arc::clone(&redactor_cancelled),
                })
            }),
        ) {
            Ok(provider) => provider,
            Err(error) => panic!("custom provider configuration failed: {error}"),
        };
        let request = json!({
            "model":"selected",
            "messages":[{"role":"user","content":"run the tool"}],
            "tools":[{"type":"function","function":{"name":"apply_patch","parameters":{"type":"object","properties":{}}}}],
            "stream":true
        });
        let mut chunks = match ChatProvider::stream(
            &provider,
            &request,
            &Arc::new(std::sync::atomic::AtomicBool::new(false)),
        ) {
            Ok(ChatReply::Stream(chunks)) => chunks,
            Ok(ChatReply::Status { status, .. }) => panic!("unexpected status reply: {status}"),
            Err(error) => panic!("custom provider stream failed: {error}"),
        };
        let safe = match chunks.next() {
            Some(Ok(chunk)) => chunk,
            Some(Err(error)) => panic!("safe prefix failed unexpectedly: {error}"),
            None => panic!("safe prefix was missing"),
        };
        assert_eq!(safe["choices"][0]["delta"]["content"], "safe ");
        let error = match chunks.next() {
            Some(Err(error)) => error.to_string(),
            Some(Ok(chunk)) => panic!("completed tool call escaped: {chunk}"),
            None => panic!("short secret did not fail before the tool call"),
        };
        assert_eq!(error, "short configured secret overlap");
        assert!(cancelled.load(std::sync::atomic::Ordering::SeqCst));
        assert!(chunks.next().is_none());
        match server.join() {
            Ok(()) => {}
            Err(_) => panic!("loopback provider server panicked"),
        }
    }

    fn write_fixture(root: &std::path::Path) -> std::io::Result<PathBuf> {
        let worktree = root.join("worktree");
        std::fs::create_dir_all(worktree.join("src"))?;
        std::fs::write(
            worktree.join("Cargo.toml"),
            "[package]\nname = \"tiny\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        )?;
        std::fs::write(
            worktree.join("Cargo.lock"),
            "version = 4\n\n[[package]]\nname = \"tiny\"\nversion = \"0.1.0\"\n",
        )?;
        std::fs::write(
            worktree.join("src/lib.rs"),
            "#[test]\nfn ok() {\n    assert_eq!(1 + 1, 2);\n}\n",
        )?;
        Ok(worktree)
    }

    fn private_temp() -> std::io::Result<PathBuf> {
        let base = std::env::temp_dir().join(format!("rig-smoke-{}", std::process::id()));
        std::fs::create_dir_all(&base)?;
        let mut perms = std::fs::metadata(&base)?.permissions();
        std::os::unix::fs::PermissionsExt::set_mode(&mut perms, 0o700);
        std::fs::set_permissions(&base, perms)?;
        Ok(base)
    }

    #[tokio::test]
    #[ignore]
    async fn smoke_rig_tool_call() {
        let temp = match private_temp() {
            Ok(path) => path,
            Err(error) => panic!("private temp failed: {error}"),
        };
        let fixture = match write_fixture(&temp) {
            Ok(path) => path,
            Err(error) => panic!("fixture failed: {error}"),
        };
        let (worktree, package) = match std::env::var("SCARLETT_RIG_WORKTREE") {
            Ok(value) if !value.is_empty() => (
                PathBuf::from(value),
                env_or("SCARLETT_RIG_PACKAGE", "factory-sandbox"),
            ),
            _ => (fixture, "tiny".to_owned()),
        };
        let filter = match std::env::var("SCARLETT_RIG_FILTER") {
            Ok(value) if !value.is_empty() => Some(value),
            _ => None,
        };
        let receipt = match smoke(worktree, temp.clone(), package, filter).await {
            Ok(receipt) => receipt,
            Err(error) => panic!("rig smoke failed: {error}"),
        };
        let encoded = match serde_json::to_string_pretty(&receipt) {
            Ok(text) => text,
            Err(error) => panic!("receipt encoding failed: {error}"),
        };
        println!("{encoded}");
        if let Ok(path) = std::env::var("SCARLETT_RIG_RECEIPT")
            && !path.is_empty()
        {
            match std::fs::write(&path, format!("{encoded}\n")) {
                Ok(()) => {}
                Err(error) => panic!("receipt write failed for {path}: {error}"),
            }
        }
        assert_eq!(receipt.outcome["status"], json!("succeeded"), "{encoded}");
        let stdout = receipt.outcome["stdout"].as_str().unwrap_or("");
        assert!(stdout.contains("test result"), "{encoded}");
        if let Err(error) = std::fs::remove_dir_all(&temp) {
            panic!("temp cleanup failed: {error}");
        }
    }

    #[test]
    fn rig_request_maps_engine_messages_and_tools() {
        let body = json!({
            "model": "loopback-replay",
            "messages": [
                {"role": "system", "content": "You are Scarlett."},
                {"role": "user", "content": "Run the tool."},
                {"role": "assistant", "content": null, "tool_calls": [
                    {"id": "call_1", "type": "function",
                     "function": {"name": "run_cargo_test", "arguments": "{\"package\":\"tiny\"}"}}
                ]},
                {"role": "tool", "tool_call_id": "call_1", "content": "{\"status\":\"succeeded\"}"}
            ],
            "tools": [{
                "type": "function",
                "function": {
                    "name": "run_cargo_test",
                    "description": "run tests",
                    "parameters": {"type": "object", "properties": {"package": {"type": "string"}}}
                }
            }],
            "tool_choice": "auto",
            "stream": true
        });
        let (request, _) = match rig_request(&body) {
            Ok(request) => request,
            Err(error) => panic!("request mapping failed: {error}"),
        };
        assert_eq!(request.chat_history.len(), 4);
        assert!(
            matches!(request.chat_history[0].as_ref(), Message::System { content } if content == "You are Scarlett.")
        );
        assert!(matches!(
            request.chat_history[1].as_ref(),
            Message::User { .. }
        ));
        let Message::Assistant(assistant) = request.chat_history[2].as_ref() else {
            panic!("assistant message missing");
        };
        let calls = assistant.tool_calls().collect::<Vec<_>>();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].function.name.as_str(), "run_cargo_test");
        assert_eq!(calls[0].function.raw_arguments(), "{\"package\":\"tiny\"}");
        let Message::User { content } = request.chat_history[3].as_ref() else {
            panic!("tool result message missing");
        };
        assert!(matches!(
            content[0],
            rig_core::completion::message::UserContent::ToolResult(_)
        ));
        assert_eq!(request.tools.len(), 1);
        assert_eq!(request.tools[0].name.as_str(), "run_cargo_test");
        assert_eq!(request.tools[0].description, "run tests");
        assert_eq!(request.model.as_deref(), Some("loopback-replay"));
    }

    #[test]
    fn rig_stream_events_become_chat_chunks() {
        let part = rig_core::streaming::Part::new(0);
        let name = ToolName::new("run_cargo_test").unwrap_or_else(|_| unreachable!());
        for json in ["{\"package\":", "\"tiny\"}", "{\"package\":\"tiny\"}"] {
            assert!(
                stream_delta(StreamEvent::Arguments {
                    part,
                    json: json.to_owned()
                })
                .is_none()
            );
        }
        let call = ToolCall {
            id: CallId::from_wire("call_9"),
            function: ToolFunction::new(name, json!({"package": "tiny"})),
            native: None,
        };
        let chunk = stream_delta(StreamEvent::End {
            part,
            content: AssistantContent::ToolCall(call),
        })
        .map(chunk)
        .unwrap_or_else(|| panic!("no tool chunk"));
        assert_eq!(
            chunk["choices"][0]["delta"]["tool_calls"][0]["id"],
            json!("call_9")
        );
        assert_eq!(
            chunk["choices"][0]["delta"]["tool_calls"][0]["function"]["name"],
            json!("run_cargo_test")
        );
        assert_eq!(
            chunk["choices"][0]["delta"]["tool_calls"][0]["function"]["arguments"],
            json!("{\"package\":\"tiny\"}")
        );
    }
}
