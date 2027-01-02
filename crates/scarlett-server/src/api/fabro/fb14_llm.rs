#![forbid(unsafe_code)]

//! HTTP [`LlmPort`] for registry providers that speak OpenAI-compatible chat
//! completions. Other wire families fail explicitly rather than sending a body
//! the provider cannot parse.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use rig_reqwest::reqwest::{self, StatusCode, header};
use serde_json::Value;

use super::super::{ProjectReads, factory_model_credential_reads};
use super::fb14_catalog::stored_provider_for_catalog;
use super::fb14_wire::{self, CHAT_COMPLETIONS, SseDecoder};
use super::models::{
    Caller, Catalog, Completion, CompletionEventStream, CompletionRequest, CompletionStreamFuture,
    LlmError, LlmFailure, LlmPort, ProbeOutcome, ProbeReport, ProbeRequest, ProviderEntry,
    TokenCounts,
};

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

    fn chat_provider(&self, id: &str) -> Result<ProviderEntry, LlmFailure> {
        let provider = self.provider(id)?;
        if provider.adapter != CHAT_COMPLETIONS {
            return Err(fb14_wire::unsupported_adapter(
                &provider.id,
                &provider.adapter,
            ));
        }
        Ok(provider)
    }

    /// Personal key first, then the organization key, matching the server's
    /// existing credential precedence. Projects with `modelScope: "user"` never
    /// fall back to the organization key.
    async fn api_key(&self, caller: &Caller, provider: &str) -> Result<String, LlmFailure> {
        let stored = stored_provider_for_catalog(provider);
        let personal_only = super::fb14_credentials::project_model_scope(&self.storage, caller)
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
            let key = factory_model_credential_reads::provider_key(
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

    async fn send(
        &self,
        provider: &ProviderEntry,
        api_key: &str,
        path: &str,
        body: &Value,
        timeout: Duration,
        accept: &str,
    ) -> Result<reqwest::Response, LlmFailure> {
        let base = safe_base(&provider.base_url)?;
        let url = format!("{base}{path}");
        let auth = provider_auth_header(provider, api_key)?;
        self.storage
            .provider_check_client
            .post(url)
            .header(auth.0, auth.1)
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::ACCEPT, accept)
            .timeout(timeout)
            .json(body)
            .send()
            .await
            .map_err(|error| LlmFailure {
                kind: if error.is_timeout() {
                    "timeout"
                } else {
                    "network"
                }
                .to_owned(),
                message: format!("provider request failed: {error}"),
            })
    }

    async fn json_reply(
        &self,
        provider: &ProviderEntry,
        api_key: &str,
        path: &str,
        body: &Value,
        timeout: Duration,
    ) -> Result<Value, LlmFailure> {
        let response = self
            .send(provider, api_key, path, body, timeout, "application/json")
            .await?;
        let status = response.status();
        let bytes = response.bytes().await.map_err(|error| LlmFailure {
            kind: "provider".to_owned(),
            message: format!("provider reply could not be read: {error}"),
        })?;
        decode_reply(provider, status, &bytes)
    }
}

fn decode_reply(
    provider: &ProviderEntry,
    status: StatusCode,
    bytes: &[u8],
) -> Result<Value, LlmFailure> {
    if !status.is_success() {
        let reply = serde_json::from_slice(bytes).unwrap_or(Value::Null);
        return Err(http_failure(provider, status, &reply));
    }
    serde_json::from_slice(bytes).map_err(|error| LlmFailure {
        kind: "provider".to_owned(),
        message: format!("provider reply was not JSON: {error}"),
    })
}

/// Header name/value pair for the provider's registry `apiKeyHeader`. The
/// registry uses `Authorization` (Bearer) by default; `x-api-key` style headers
/// carry the raw key.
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
        message: format!(
            "provider '{provider}' has an invalid apiKeyHeader",
            provider = provider.id
        ),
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

fn http_failure(provider: &ProviderEntry, status: StatusCode, body: &Value) -> LlmFailure {
    let message = body
        .get("error")
        .and_then(|error| {
            error
                .get("message")
                .and_then(Value::as_str)
                .or_else(|| error.as_str())
        })
        .or_else(|| body.get("message").and_then(Value::as_str))
        .unwrap_or_else(|| {
            status
                .canonical_reason()
                .unwrap_or("provider request failed")
        })
        .to_owned();
    LlmFailure {
        kind: if status.is_client_error() {
            "provider_rejected"
        } else {
            "provider"
        }
        .to_owned(),
        message: format!(
            "model provider '{}' returned {}: {message}",
            provider.id,
            status.as_u16()
        ),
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
            let provider = self.chat_provider(&request.provider)?;
            let api_key = self.api_key(&request.caller, &provider.id).await?;
            let (path, body) = fb14_wire::chat_request(&request, false)?;
            let reply = self
                .json_reply(&provider, &api_key, &path, &body, Duration::from_secs(120))
                .await?;
            fb14_wire::chat_completion(
                &provider.id,
                &request.model,
                &reply,
                request.structured_schema.is_some(),
            )
        })
    }

    fn stream(&self, request: CompletionRequest) -> CompletionStreamFuture<'_> {
        Box::pin(async move {
            let provider = self.chat_provider(&request.provider)?;
            let api_key = self.api_key(&request.caller, &provider.id).await?;
            let (path, body) = fb14_wire::chat_request(&request, true)?;
            let response = self
                .send(
                    &provider,
                    &api_key,
                    &path,
                    &body,
                    Duration::from_secs(300),
                    "text/event-stream",
                )
                .await?;
            let status = response.status();
            if !status.is_success() {
                let reply: Value = response.json().await.unwrap_or(Value::Null);
                return Err(http_failure(&provider, status, &reply));
            }
            let provider_id = provider.id.clone();
            let model = request.model.clone();
            let chunks = response.bytes_stream();
            let events = futures_util::stream::unfold(
                (
                    chunks,
                    SseDecoder::default(),
                    std::collections::VecDeque::new(),
                    false,
                    provider_id,
                    model,
                ),
                |(mut chunks, mut decoder, mut pending, mut done, provider, model)| async move {
                    loop {
                        if let Some(event) = pending.pop_front() {
                            return Some((
                                event,
                                (chunks, decoder, pending, done, provider, model),
                            ));
                        }
                        if done {
                            return None;
                        }
                        match chunks.next().await {
                            Some(Ok(bytes)) => {
                                pending.extend(decoder.push(&provider, &model, &bytes));
                            }
                            Some(Err(error)) => {
                                pending.push_back(Err(LlmFailure {
                                    kind: "network".to_owned(),
                                    message: format!("provider stream failed: {error}"),
                                }));
                            }
                            None => {
                                pending.extend(decoder.finish(&provider, &model));
                                done = true;
                            }
                        }
                    }
                },
            );
            Ok(Box::pin(events) as CompletionEventStream)
        })
    }
}

impl HttpLlm {
    async fn probe_inner(&self, request: &ProbeRequest) -> Result<TokenCounts, LlmFailure> {
        let provider = self.chat_provider(&request.provider)?;
        let api_key = match &request.api_key {
            Some(key) => key.clone(),
            None => self.api_key(&request.caller, &provider.id).await?,
        };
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
        let (path, body) = fb14_wire::chat_request(&completion, false)?;
        let reply = self
            .json_reply(&provider, &api_key, &path, &body, request.timeout)
            .await?;
        let completion = fb14_wire::chat_completion(&provider.id, &request.model, &reply, false)?;
        let usage = completion
            .response
            .get("usage")
            .cloned()
            .unwrap_or(Value::Null);
        Ok(TokenCounts {
            input: usage.get("input").and_then(Value::as_u64).unwrap_or(0),
            output: usage.get("output").and_then(Value::as_u64).unwrap_or(0),
            reasoning: usage.get("reasoning").and_then(Value::as_u64).unwrap_or(0),
            cache_read: usage.get("cache_read").and_then(Value::as_u64).unwrap_or(0),
            cache_write: usage
                .get("cache_write")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            long_cache_write: usage
                .get("long_cache_write")
                .and_then(Value::as_u64)
                .unwrap_or(0),
        })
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
    fn non_json_error_reply_preserves_its_http_status() {
        let error = decode_reply(
            &provider("https://example.com"),
            StatusCode::BAD_GATEWAY,
            b"<html>upstream unavailable</html>",
        )
        .expect_err("502 must fail");
        assert_eq!(error.kind, "provider");
        assert!(error.message.contains("returned 502"));
        assert!(error.message.contains("Bad Gateway"));
        assert!(!error.message.contains("not JSON"));
    }

    #[test]
    fn json_error_reply_keeps_the_provider_message() {
        let error = decode_reply(
            &provider("https://example.com"),
            StatusCode::TOO_MANY_REQUESTS,
            br#"{"error":{"message":"slow down"}}"#,
        )
        .expect_err("429 must fail");
        assert_eq!(error.kind, "provider_rejected");
        assert!(error.message.contains("returned 429"));
        assert!(error.message.contains("slow down"));
    }

    #[test]
    fn custom_api_key_headers_carry_the_raw_key() {
        let mut entry = provider("https://example.com");
        entry.api_key_header = Some("x-api-key".to_owned());
        let (name, value) = provider_auth_header(&entry, "sk-3").expect("header");
        assert_eq!(name.as_str(), "x-api-key");
        assert_eq!(value, "sk-3");
    }
}
