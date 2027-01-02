#![cfg_attr(test, allow(clippy::panic))]

use std::sync::Arc;
use std::sync::atomic::Ordering;

use rig_core::completion::CompletionRequest;
use rig_core::operation::Completion;
use rig_core::providers::anthropic::AnthropicConfig;
use rig_core::providers::openai::{OpenAIConfig, wire::Auth};
use rig_core::streaming::Streamed;
use rig_reqwest::ReqwestClient;
use rig_reqwest::reqwest::{self, header::HeaderMap};
use serde_json::Value;

use crate::turn::FactoryError;
use crate::turn::controller_chat::{
    AsyncChatProvider, AsyncChatReply, CancelFlag, ChatChunkStream, ChatProvider, ChatReply, TurnFuture,
};
use crate::turn::provider_endpoint::WireEndpoint;
use crate::turn::turn_wire::WireKind;

mod chat_request;
mod chat_stream;
mod http_transport;
mod request_options;
mod sandbox_smoke;

use chat_request::rig_request;
pub use chat_stream::named_transport_failure;
use chat_stream::{RigAsyncChatStream, RigChatStream, provider_error};
use http_transport::{CapturedUsage, SessionHeaderClient};
use request_options::{
    anthropic_session_request, chat_session_request, configure_anthropic_wire,
    dedicated_responses_low_request, openai_session_request, prompt_cache_key,
};
pub use sandbox_smoke::{RigSmokeError, RunCargoTestArgs, RunCargoTestTool, SmokeReceipt, smoke};

type ErrorRedactor = Arc<dyn Fn(&str) -> String + Send + Sync>;
type StreamRedactorFactory = Arc<dyn Fn() -> Box<dyn StreamingTextRedactor> + Send + Sync>;

mod call_costs;
pub mod chat_usage;
pub(crate) use call_costs::CallReceipt;
use call_costs::CapturedReceipt;
pub use call_costs::RequestCosts;
mod completed_usage;
pub use completed_usage::{BillableTokens, CompletedUsage, PartialUsage};
use completed_usage::{CompletionObserver, InterruptedCompletionObserver};
pub mod funded_controller;
pub mod provider_usage;
pub use provider_usage::{FundableAsyncChatProvider, ProviderUsageOutcome, UsageHandle};

pub struct RigChatProvider {
    base_url: String,
    api_key: String,
    client: reqwest::Client,
    route: RigChatRoute,
    session_id: Option<String>,
    router_scope: Option<http::HeaderValue>,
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
            router_scope: None,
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
            router_scope: None,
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

    #[cfg(test)]
    fn custom(base_url: &str, headers: HeaderMap) -> Result<Self, FactoryError> {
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
            router_scope: None,
            completion_observer: None,
            interrupted_completion_observer: None,
        })
    }

    fn custom_scoped(
        base_url: &str,
        headers: HeaderMap,
        tenant: &str,
        policy: &str,
        pinned: &crate::outbound_http::PinnedEndpoint,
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
        let transport_policy = format!("rig-chat-custom-pinned-v1:{}", pinned.address_scope());
        let client = crate::turn::rig_http::pooled_transport_client(
            &base_url,
            tenant,
            credential.to_hex().as_str(),
            policy,
            &transport_policy,
            || {
                pinned.apply(reqwest::Client::builder())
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
            router_scope: None,
            completion_observer: None,
            interrupted_completion_observer: None,
        })
    }

    #[cfg(test)]
    fn custom_with_error_redactor(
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
        pinned: &crate::outbound_http::PinnedEndpoint,
        redactor: ErrorRedactor,
        stream_redactor: StreamRedactorFactory,
    ) -> Result<Self, FactoryError> {
        let mut provider = Self::custom_scoped(base_url, headers, tenant, policy, pinned)?;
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

    pub fn with_router_scope(mut self, scope: http::HeaderValue) -> Self {
        self.router_scope = Some(scope);
        self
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
                .with_router_scope(self.router_scope.clone())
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
    streamed: Streamed<Completion>,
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

#[cfg(test)]
mod caching_tests;
#[cfg(test)]
mod completion_tests;
#[cfg(test)]
mod limit_tests;
#[cfg(test)]
mod tests;
