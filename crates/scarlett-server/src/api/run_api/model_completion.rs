#![forbid(unsafe_code)]

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::{Stream, StreamExt};
use rig_core::driver::DynModel;
use rig_core::http_client::middleware::HttpMiddleware;
use rig_core::http_client::{DynHttpClient, Exchange, HeaderMap, HeaderValue};
use rig_core::operation;
use rig_core::providers::{anthropic, gemini, openai};
use rig_core::wasm_compat::WasmBoxedFuture;
use rig_reqwest::ReqwestClient;
use rig_reqwest::reqwest::{self, header};
use serde_json::Value;

use super::super::{ProjectReads, model_credential_reads};
use super::model_catalog::stored_provider_for_catalog;
use super::model_charge::Charge;
use super::model_wire::{
    self, ANTHROPIC_MESSAGES, CHAT_COMPLETIONS, GOOGLE_GENERATE_CONTENT, OPENAI_RESPONSES,
};
use super::models::{
    Caller, Catalog, Completion, CompletionEventStream, CompletionRequest, CompletionStreamFuture,
    LlmError, LlmFailure, LlmPort, ProbeOutcome, ProbeReport, ProbeRequest, ProviderEntry,
    TokenCounts,
};

const COMPLETION_TIMEOUT: Duration = Duration::from_secs(120);
const STREAM_TIMEOUT: Duration = Duration::from_secs(300);

#[derive(Clone)]
pub struct HttpLlm {
    storage: Arc<ProjectReads>,
    catalog: Arc<Catalog>,
}

impl HttpLlm {
    pub fn new(storage: Arc<ProjectReads>, catalog: Arc<Catalog>) -> Self {
        Self { storage, catalog }
    }

    fn provider(&self, id: &str) -> Result<ProviderEntry, LlmFailure> {
        self.catalog
            .provider(id)
            .cloned()
            .ok_or_else(|| LlmFailure {
                kind: "model_selection".to_owned(),
                message: format!("unknown model provider '{id}'"),
            })
    }

    async fn api_key(&self, caller: &Caller, provider: &str) -> Result<String, LlmFailure> {
        let stored = stored_provider_for_catalog(provider);
        let personal_only = super::model_credentials::project_model_scope(&self.storage, caller)
            .await
            .map_err(|message| LlmFailure {
                kind: "credentials".to_owned(),
                message,
            })?;
        let owners: &[Option<&str>] = if personal_only {
            &[Some(caller.user_id.as_str())]
        } else {
            &[Some(caller.user_id.as_str()), None]
        };
        for owner in owners {
            let key = model_credential_reads::provider_key(
                &self.storage,
                &caller.org_id,
                *owner,
                stored,
            )
            .await
            .map_err(|error| LlmFailure {
                kind: "credentials".to_owned(),
                message: format!("failed to read provider credentials: {error}"),
            })?;
            if let Some(key) = key {
                return Ok(key);
            }
        }
        Err(LlmFailure {
            kind: "credentials".to_owned(),
            message: format!("no API key is configured for model provider '{provider}'"),
        })
    }

    fn model(
        &self,
        provider: &ProviderEntry,
        api_key: String,
        model: &str,
    ) -> Result<DynModel<operation::Completion>, LlmFailure> {
        let base = safe_base(&provider.base_url)?;
        let (name, value) = provider_auth_header(provider, &api_key)?;
        let auth = ProviderAuth { name, value };
        let transport = DynHttpClient::new(ReqwestClient::from(
            self.storage.provider_check_client.clone(),
        ))
        .with_middleware(auth);
        match provider.adapter.as_str() {
            OPENAI_RESPONSES => Ok(openai::OpenAIConfig::new(api_key)
                .with_base_url(base)
                .connect(transport)
                .responses(model)
                .erase()),
            CHAT_COMPLETIONS => Ok(openai::OpenAIConfig::new(api_key)
                .with_base_url(base)
                .connect(transport)
                .chat(model)
                .erase()),
            ANTHROPIC_MESSAGES => Ok(anthropic::AnthropicConfig::new(api_key)
                .with_base_url(base)
                .connect(transport)
                .completion(model)
                .erase()),
            GOOGLE_GENERATE_CONTENT => Ok(gemini::GeminiConfig::new(api_key)
                .with_base_url(base)
                .connect(transport)
                .completion(model)
                .erase()),
            _ => Ok(openai::OpenAIConfig::new(api_key)
                .with_base_url(base)
                .connect(transport)
                .chat(model)
                .erase()),
        }
    }

    async fn configured_model(
        &self,
        provider_id: &str,
        caller: &Caller,
        model: &str,
        api_key: Option<String>,
    ) -> Result<(ProviderEntry, DynModel<operation::Completion>), LlmFailure> {
        let provider = self.provider(provider_id)?;
        let api_key = match api_key {
            Some(key) => key,
            None => self.api_key(caller, &provider.id).await?,
        };
        let native = self.model(&provider, api_key, model)?;
        Ok((provider, native))
    }
}

#[derive(Clone)]
struct ProviderAuth {
    name: header::HeaderName,
    value: String,
}

impl HttpMiddleware for ProviderAuth {
    fn before_request_headers<'a>(
        &'a self,
        _exchange: Exchange<'a>,
        headers: &'a mut HeaderMap,
    ) -> WasmBoxedFuture<'a, Result<(), rig_core::http_client::Error>> {
        Box::pin(async move {
            for name in [
                header::AUTHORIZATION.as_str(),
                "x-api-key",
                "x-goog-api-key",
            ] {
                headers.remove(name);
            }
            let value = HeaderValue::from_str(&self.value)
                .map_err(|error| rig_core::http_client::Error::permanent(error))?;
            headers.insert(self.name.clone(), value);
            Ok(())
        })
    }
}

fn provider_auth_header(
    provider: &ProviderEntry,
    api_key: &str,
) -> Result<(header::HeaderName, String), LlmFailure> {
    let name = provider
        .api_key_header
        .as_deref()
        .unwrap_or("Authorization");
    let value = if name.eq_ignore_ascii_case("authorization") {
        if api_key.starts_with("Bearer ") || api_key.starts_with("Basic ") {
            api_key.to_owned()
        } else {
            format!("Bearer {api_key}")
        }
    } else {
        api_key.to_owned()
    };
    let name = header::HeaderName::from_bytes(name.as_bytes()).map_err(|_| LlmFailure {
        kind: "provider_config".to_owned(),
        message: format!("provider '{}' has an invalid apiKeyHeader", provider.id),
    })?;
    Ok((name, value))
}

fn safe_base(base: &str) -> Result<String, LlmFailure> {
    let parsed = reqwest::Url::parse(base).map_err(|_| LlmFailure {
        kind: "provider_config".to_owned(),
        message: format!("provider base URL '{base}' is invalid"),
    })?;
    let safe = parsed.username().is_empty()
        && parsed.password().is_none()
        && parsed.query().is_none()
        && parsed.fragment().is_none()
        && (parsed.scheme() == "https"
            || (parsed.scheme() == "http"
                && matches!(parsed.host_str(), Some("127.0.0.1" | "[::1]" | "localhost"))));
    if safe {
        Ok(base.trim_end_matches('/').to_owned())
    } else {
        Err(LlmFailure {
            kind: "provider_config".to_owned(),
            message: format!("provider base URL '{base}' is not allowed"),
        })
    }
}

fn timeout_failure(provider: &str) -> LlmFailure {
    LlmFailure {
        kind: "timeout".to_owned(),
        message: format!("model provider '{provider}' timed out"),
    }
}

impl LlmPort for HttpLlm {
    fn probe(
        &self,
        request: ProbeRequest,
    ) -> Pin<Box<dyn Future<Output = ProbeReport> + Send + '_>> {
        Box::pin(async move {
            let started = Instant::now();
            let route = Some(format!("{}/{}", request.provider, request.model));
            let (outcome, usage) = match self.probe_inner(&request).await {
                Ok(usage) => (ProbeOutcome::Passed, usage),
                Err(error) => (
                    ProbeOutcome::Failed(llm_error(&request.provider, error)),
                    TokenCounts::default(),
                ),
            };
            ProbeReport {
                route,
                outcome,
                latency_ms: started.elapsed().as_millis() as u64,
                usage,
            }
        })
    }

    fn complete(
        &self,
        request: CompletionRequest,
    ) -> Pin<Box<dyn Future<Output = Result<Completion, LlmFailure>> + Send + '_>> {
        Box::pin(async move {
            let provider_id = request.provider.clone();
            let model = request.model.clone();
            let structured = request.structured_schema.is_some();
            let native_request = model_wire::rig_request(&request)?;
            let (provider, native) = self
                .configured_model(&provider_id, &request.caller, &model, None)
                .await?;
            let mut charge = Charge::admit(&self.storage, &request).await?;
            let reply = tokio::time::timeout(COMPLETION_TIMEOUT, native.call(native_request))
                .await
                .map_err(|_| timeout_failure(&provider.id))?
                .map_err(|error| {
                    charge.reject(error.report().http_status);
                    model_wire::provider_failure(&provider.id, &error)
                })?;
            charge.record(&reply.usage);
            model_wire::completion(&provider.id, &model, &reply, structured)
        })
    }

    fn stream(&self, request: CompletionRequest) -> CompletionStreamFuture<'_> {
        Box::pin(async move {
            let provider_id = request.provider.clone();
            let model = request.model.clone();
            let native_request = model_wire::rig_request(&request)?;
            let (provider, native) = self
                .configured_model(&provider_id, &request.caller, &model, None)
                .await?;
            let mut charge = Charge::admit(&self.storage, &request).await?;
            let streamed = native.stream(native_request).map_err(|error| {
                charge.reject(error.report().http_status);
                model_wire::provider_failure(&provider.id, &error)
            })?;
            let provider_id = provider.id.clone();
            let relay = streamed.into_relay();
            let events = timed_stream(relay, STREAM_TIMEOUT, provider_id.clone()).map(
                move |item| match item {
                    Ok(Ok(relayed)) => {
                        if let rig_core::streaming::Relayed::Usage(usage) = &relayed {
                            charge.record(usage);
                        }
                        Ok(relayed)
                    }
                    Ok(Err(error)) => {
                        charge.reject(error.http_status);
                        Err(model_wire::stream_failure(&provider_id, &error))
                    }
                    Err(failure) => Err(failure),
                },
            );
            Ok(project_stream(events, provider.id, model))
        })
    }
}

fn timed_stream(
    stream: rig_core::wasm_compat::WasmBoxedStream<
        'static,
        Result<rig_core::streaming::Relayed, rig_core::ErrorReport>,
    >,
    timeout: Duration,
    provider: String,
) -> impl Stream<Item = Result<Result<rig_core::streaming::Relayed, rig_core::ErrorReport>, LlmFailure>>
+ Send {
    futures_util::stream::unfold((stream, false), move |(mut stream, done)| {
        let provider = provider.clone();
        async move {
            if done {
                return None;
            }
            match tokio::time::timeout(timeout, stream.next()).await {
                Ok(Some(item)) => Some((Ok(item), (stream, false))),
                Ok(None) => None,
                Err(_) => Some((Err(timeout_failure(&provider)), (stream, true))),
            }
        }
    })
}

fn project_stream<S>(stream: S, provider: String, model: String) -> CompletionEventStream
where
    S: Stream<Item = Result<rig_core::streaming::Relayed, LlmFailure>> + Send + 'static,
{
    let projection = model_wire::StreamProjection::new(provider, model);
    let pending = std::collections::VecDeque::new();
    Box::pin(futures_util::stream::unfold(
        (Box::pin(stream), projection, pending, false),
        |(mut stream, mut projection, mut pending, mut done)| async move {
            loop {
                if let Some(event) = pending.pop_front() {
                    return Some((event, (stream, projection, pending, done)));
                }
                if done {
                    return None;
                }
                match stream.next().await {
                    Some(Ok(relayed)) => pending.extend(projection.push(relayed)),
                    Some(Err(error)) => {
                        pending.push_back(Err(error));
                        done = true;
                    }
                    None => {
                        pending.extend(projection.finish());
                        done = true;
                    }
                }
            }
        },
    ))
}

impl HttpLlm {
    async fn probe_inner(&self, request: &ProbeRequest) -> Result<TokenCounts, LlmFailure> {
        let document = serde_json::json!({
            "messages": [{"role": "user", "content": [{"type": "text", "text": "Reply with OK"}]}],
            "max_output_tokens": if request.deep { 64 } else { 8 },
            "reasoning_effort": request.reasoning_effort,
        });
        let completion = CompletionRequest {
            caller: request.caller.clone(),
            provider: request.provider.clone(),
            model: request.model.clone(),
            document,
            structured_schema: None,
        };
        let native_request = model_wire::rig_request(&completion)?;
        let (provider, native) = self
            .configured_model(
                &request.provider,
                &request.caller,
                &request.model,
                request.api_key.clone(),
            )
            .await?;
        let mut charge = Charge::admit(&self.storage, &completion).await?;
        let reply = tokio::time::timeout(request.timeout, native.call(native_request))
            .await
            .map_err(|_| timeout_failure(&provider.id))?
            .map_err(|error| {
                charge.reject(error.report().http_status);
                model_wire::provider_failure(&provider.id, &error)
            })?;
        charge.record(&reply.usage);
        Ok(model_wire::token_counts(&reply.usage))
    }
}

fn llm_error(provider: &str, failure: LlmFailure) -> LlmError {
    LlmError {
        kind: failure.kind,
        message: failure.message,
        provider: Some(provider.to_owned()),
        status: None,
        provider_code: None,
        retry: serde_json::json!("none"),
        provider_retry_after_millis: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn provider(base_url: &str) -> ProviderEntry {
        ProviderEntry {
            id: "acme".to_owned(),
            display_name: "Acme".to_owned(),
            adapter: CHAT_COMPLETIONS.to_owned(),
            base_url: base_url.to_owned(),
            api_key_url: None,
            api_key_header: None,
            priority: 0,
            aliases: Vec::new(),
            default_model: None,
            expected_secret_name: None,
            probe_model: None,
            accepts_api_key: true,
            listed: true,
            enabled: true,
            models: Vec::new(),
        }
    }

    #[test]
    fn loopback_http_and_https_bases_are_allowed() {
        assert!(safe_base("https://api.openai.com/v1").is_ok());
        assert!(safe_base("http://127.0.0.1:8080/v1").is_ok());
        assert!(safe_base("http://localhost:8080/v1").is_ok());
    }

    #[test]
    fn remote_http_and_credentialed_urls_are_rejected() {
        assert!(safe_base("http://api.example.com/v1").is_err());
        assert!(safe_base("https://user:pass@example.com/v1").is_err());
        assert!(safe_base("https://example.com/v1?key=secret").is_err());
        assert!(safe_base("not a url").is_err());
    }

    #[test]
    fn authorization_header_defaults_to_bearer() {
        let (name, value) =
            provider_auth_header(&provider("https://example.com"), "sk-1").expect("header");
        assert_eq!(name, header::AUTHORIZATION);
        assert_eq!(value, "Bearer sk-1");
        let (_, value) =
            provider_auth_header(&provider("https://example.com"), "Bearer sk-2").expect("header");
        assert_eq!(value, "Bearer sk-2");
    }

    #[test]
    fn custom_api_key_headers_carry_the_raw_key() {
        let mut entry = provider("https://example.com");
        entry.api_key_header = Some("x-api-key".to_owned());
        let (name, value) = provider_auth_header(&entry, "sk-3").expect("header");
        assert_eq!(name.as_str(), "x-api-key");
        assert_eq!(value, "sk-3");
    }

    #[test]
    fn non_json_provider_error_preserves_status_and_body() {
        let error = rig_core::ProviderError::from_http_response(
            reqwest::StatusCode::BAD_GATEWAY,
            "<html>upstream unavailable</html>",
        );
        let failure = model_wire::provider_failure("acme", &error);
        assert_eq!(failure.kind, "provider");
        assert!(failure.message.contains("returned 502"));
        assert!(failure.message.contains("upstream unavailable"));
    }

    #[test]
    fn json_provider_error_keeps_the_provider_message() {
        let error = rig_core::ProviderError::from_http_response(
            reqwest::StatusCode::TOO_MANY_REQUESTS,
            r#"{"error":{"message":"slow down"}}"#,
        );
        let failure = model_wire::provider_failure("acme", &error);
        assert_eq!(failure.kind, "provider_rejected");
        assert!(failure.message.contains("returned 429"));
        assert!(failure.message.contains("slow down"));
    }
}
