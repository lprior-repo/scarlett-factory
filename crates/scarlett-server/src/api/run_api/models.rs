#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use axum::body::Body;
use axum::extract::{DefaultBodyLimit, FromRequest, Path, Query, State};
use axum::http::{Request, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::{Stream, StreamExt};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

const MAX_PAGE_OFFSET: u32 = 1_000_000;
const BODY_LIMIT: usize = 4_718_592;
const CREDENTIAL_TEST_TIMEOUT: Duration = Duration::from_secs(30);
const PROVIDER_TEST_TIMEOUT: Duration = Duration::from_secs(15);
const MODEL_TEST_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RouteMethod {
    Get,
    Post,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Operation {
    pub method: RouteMethod,
    pub path: &'static str,
}

pub const OPERATIONS: [Operation; 6] = [
    Operation {
        method: RouteMethod::Get,
        path: "/api/v1/models",
    },
    Operation {
        method: RouteMethod::Post,
        path: "/api/v1/models/:id/test",
    },
    Operation {
        method: RouteMethod::Get,
        path: "/api/v1/providers",
    },
    Operation {
        method: RouteMethod::Post,
        path: "/api/v1/providers/:provider/credentials/test",
    },
    Operation {
        method: RouteMethod::Post,
        path: "/api/v1/providers/test",
    },
    Operation {
        method: RouteMethod::Post,
        path: "/api/v1/completions",
    },
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Caller {
    pub org_id: String,
    pub user_id: String,
    pub project_id: String,
    pub scope: crate::units::contract::ProjectScope,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ModelEntry {
    pub id: String,
    pub provider: String,
    pub family: Option<String>,
    pub display_name: String,
    pub context_window: Option<u64>,
    pub max_output: Option<u64>,
    pub training: Option<String>,
    pub knowledge_cutoff: Option<String>,
    pub tools: bool,
    pub vision: bool,
    pub reasoning: bool,
    pub prompt_cache: bool,
    pub sampling: bool,
    pub reasoning_effort: Vec<String>,
    pub input_cost_per_mtok: Option<f64>,
    pub output_cost_per_mtok: Option<f64>,
    pub cache_input_cost_per_mtok: Option<f64>,
    pub estimated_output_tps: Option<f64>,
    pub aliases: Vec<String>,
    pub small_default: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ProviderEntry {
    pub id: String,
    pub display_name: String,
    pub adapter: String,
    pub base_url: String,
    pub api_key_url: Option<String>,
    /// Registry `apiKeyHeader`; defaults to `Authorization` (Bearer) when absent.
    pub api_key_header: Option<String>,
    pub priority: i32,
    pub aliases: Vec<String>,
    pub default_model: Option<String>,
    pub expected_secret_name: Option<String>,
    pub probe_model: Option<String>,
    pub accepts_api_key: bool,
    pub listed: bool,
    pub enabled: bool,
    pub models: Vec<ModelEntry>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Catalog {
    pub providers: Vec<ProviderEntry>,
}

impl Catalog {
    pub(crate) fn admit_run_model(
        &self,
        model: Option<&str>,
        provider: Option<&str>,
    ) -> Result<(String, String), String> {
        let explicit = provider
            .map(|value| {
                self.provider(value)
                    .ok_or_else(|| format!("unknown model provider '{value}'"))
            })
            .transpose()?;
        if let (Some(provider), Some(selector)) = (explicit, model)
            && let Some(offering) = provider.models.iter().find(|model| model.id == selector)
        {
            return Ok((provider.id.clone(), offering.id.clone()));
        }
        let qualified = model
            .and_then(|value| value.split_once('/'))
            .and_then(|(prefix, name)| self.provider(prefix).map(|provider| (provider, name)));
        let (selected, name) = match qualified {
            Some((provider, _)) if explicit.is_some_and(|explicit| explicit.id != provider.id) => {
                return Err("model provider conflicts with model selector".to_owned());
            }
            Some((provider, name)) => (Some(provider), Some(name)),
            None => (explicit, model),
        };
        let admit = |entry: &ProviderEntry| {
            let selector = name.or(entry.default_model.as_deref())?;
            Self::offering(entry, selector).map(|model| (entry.id.clone(), model.id.clone()))
        };
        let found = match selected {
            Some(provider) => admit(provider),
            None => self.enabled().find_map(admit),
        };
        found.ok_or_else(|| format!("unknown model selector '{}'", model.unwrap_or("<default>")))
    }

    pub fn provider(&self, selector: &str) -> Option<&ProviderEntry> {
        self.providers.iter().find(|provider| {
            provider.enabled
                && (provider.id == selector
                    || provider.aliases.iter().any(|alias| alias == selector))
        })
    }

    fn enabled(&self) -> impl Iterator<Item = &ProviderEntry> {
        let mut providers = self
            .providers
            .iter()
            .filter(|provider| provider.enabled)
            .collect::<Vec<_>>();
        providers.sort_by(|left, right| {
            right
                .priority
                .cmp(&left.priority)
                .then_with(|| left.id.cmp(&right.id))
        });
        providers.into_iter()
    }

    fn listed(&self) -> impl Iterator<Item = &ProviderEntry> {
        self.enabled().filter(|provider| provider.listed)
    }

    fn model(&self, provider: &str, selector: &str) -> Option<&ModelEntry> {
        Self::offering(self.provider(provider)?, selector)
    }

    fn offering<'a>(provider: &'a ProviderEntry, selector: &str) -> Option<&'a ModelEntry> {
        provider.models.iter().find(|model| {
            model.id == selector || model.aliases.iter().any(|alias| alias == selector)
        })
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct Credential {
    pub provider: String,
    pub secret: String,
    pub issue: Option<String>,
}

impl fmt::Debug for Credential {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_struct("Credential").field("provider", &self.provider).finish_non_exhaustive()
    }
}

pub trait CredentialStore: Send + Sync {
    fn configured(
        &self,
        caller: &Caller,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<Credential>, String>> + Send + '_>>;
}

#[derive(Clone, PartialEq)]
pub struct ProbeRequest {
    pub caller: Caller,
    pub provider: String,
    pub model: String,
    pub api_key: Option<String>,
    pub deep: bool,
    pub reasoning_effort: Option<String>,
    pub timeout: Duration,
}

impl fmt::Debug for ProbeRequest {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_struct("ProbeRequest")
            .field("provider", &self.provider).field("model", &self.model)
            .field("deep", &self.deep).field("timeout", &self.timeout).finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct TokenCounts {
    pub input: u64,
    pub output: u64,
    pub reasoning: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub long_cache_write: u64,
}

impl Serialize for TokenCounts {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        let mut map = serializer.serialize_map(None)?;
        use serde::ser::SerializeMap;
        map.serialize_entry("input", &self.input)?;
        map.serialize_entry("output", &self.output)?;
        map.serialize_entry("reasoning", &self.reasoning)?;
        map.serialize_entry("cache_read", &self.cache_read)?;
        map.serialize_entry("cache_write", &self.cache_write)?;
        if self.long_cache_write != 0 {
            map.serialize_entry("long_cache_write", &self.long_cache_write)?;
        }
        map.end()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct LlmError {
    pub kind: String,
    pub message: String,
    pub provider: Option<String>,
    pub status: Option<u16>,
    pub provider_code: Option<String>,
    pub retry: Value,
    pub provider_retry_after_millis: Option<u64>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ProbeOutcome {
    Passed,
    Failed(LlmError),
    Incorrect { detail: String },
}

#[derive(Debug, Clone, PartialEq)]
pub struct ProbeReport {
    pub route: Option<String>,
    pub outcome: ProbeOutcome,
    pub latency_ms: u64,
    pub usage: TokenCounts,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CompletionRequest {
    pub caller: Caller,
    pub provider: String,
    pub model: String,
    pub document: Value,
    pub structured_schema: Option<Value>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Completion {
    pub response: Value,
    pub output: Option<Value>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LlmFailure {
    pub kind: String,
    pub message: String,
}

impl fmt::Display for LlmFailure {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

pub type CompletionEventStream = Pin<Box<dyn Stream<Item = Result<Value, LlmFailure>> + Send>>;
pub type CompletionStreamFuture<'a> =
    Pin<Box<dyn Future<Output = Result<CompletionEventStream, LlmFailure>> + Send + 'a>>;

pub trait LlmPort: Send + Sync {
    fn probe(
        &self,
        request: ProbeRequest,
    ) -> Pin<Box<dyn Future<Output = ProbeReport> + Send + '_>>;
    fn complete(
        &self,
        request: CompletionRequest,
    ) -> Pin<Box<dyn Future<Output = Result<Completion, LlmFailure>> + Send + '_>>;
    fn stream(&self, request: CompletionRequest) -> CompletionStreamFuture<'_>;
}

#[derive(Clone)]
pub struct ModelsService {
    catalog: Arc<Catalog>,
    credentials: Arc<dyn CredentialStore>,
    llm: Arc<dyn LlmPort>,
}

impl ModelsService {
    pub fn new(
        catalog: Arc<Catalog>,
        credentials: Arc<dyn CredentialStore>,
        llm: Arc<dyn LlmPort>,
    ) -> Self {
        Self {
            catalog,
            credentials,
            llm,
        }
    }

    pub async fn list_models(&self, caller: &Caller, params: ModelListParams) -> Value {
        let ready = match self.ready(caller).await {
            Ok(ready) => ready,
            Err(_) => BTreeSet::new(),
        };
        let provider = params.provider.as_deref().map(|selector| {
            self.catalog
                .provider(selector)
                .map_or_else(|| selector.to_owned(), |entry| entry.id.clone())
        });
        let query = params.query.as_deref().map(str::to_lowercase);
        let limit = match usize::try_from(params.limit.clamp(1, 100)) {
            Ok(limit) => limit,
            Err(_) => 1,
        };
        let offset = match usize::try_from(params.offset.min(MAX_PAGE_OFFSET)) {
            Ok(offset) => offset,
            Err(_) => 0,
        };
        let mut rows = self
            .catalog
            .listed()
            .flat_map(|provider| {
                provider
                    .models
                    .iter()
                    .map(|model| model_json(model, provider, ready.contains(&provider.id)))
            })
            .filter(|model| {
                provider.as_ref().is_none_or(|selected| {
                    model.get("provider").and_then(Value::as_str) == Some(selected)
                })
            })
            .filter(|model| model_matches(model, query.as_deref()))
            .skip(offset)
            .take(limit.saturating_add(1))
            .collect::<Vec<_>>();
        let has_more = rows.len() > limit;
        rows.truncate(limit);
        json!({"data": rows, "meta": {"has_more": has_more}})
    }

    pub async fn list_providers(&self, caller: &Caller) -> Value {
        let configured = match self.configured(caller).await {
            Ok(configured) => configured,
            Err(_) => BTreeSet::new(),
        };
        let data = self
            .catalog
            .listed()
            .map(|provider| provider_json(provider, configured.contains(&provider.id)))
            .collect::<Vec<_>>();
        json!({"data": data})
    }

    pub async fn test_model(
        &self,
        caller: &Caller,
        id: &str,
        params: ModelTestParams,
    ) -> Result<Value, ApiError> {
        let deep = match params.mode.as_deref() {
            None | Some("basic") => false,
            Some("deep") => true,
            Some(value) => {
                return Err(ApiError::bad_request(format!(
                    "invalid model test mode: {value}"
                )));
            }
        };
        let effort = parse_effort(params.reasoning_effort.as_deref())?;
        let credentials = self.credentials.configured(caller).await.map_err(|error| {
            ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("Failed to resolve LLM client: {error}"),
            )
        })?;
        let selector = params
            .provider
            .as_ref()
            .map_or_else(|| id.to_owned(), |provider| format!("{provider}/{id}"));
        let (provider, model, secrets) = match self.select_model_probe(&selector, &credentials) {
            Ok(selection) => selection,
            Err(report) => return Ok(probe_json(report)),
        };
        let probe = self.llm.probe(ProbeRequest {
            caller: caller.clone(),
            provider: provider.clone(),
            model: model.clone(),
            api_key: None,
            deep,
            reasoning_effort: effort,
            timeout: MODEL_TEST_TIMEOUT,
        });
        let report = match tokio::time::timeout(MODEL_TEST_TIMEOUT, probe).await {
            Ok(report) => report,
            Err(_) => timeout_probe(&provider, &model),
        };
        Ok(probe_json(redact_probe(report, &secrets)))
    }

    fn select_model_probe(
        &self,
        selector: &str,
        credentials: &[Credential],
    ) -> Result<(String, String, Vec<String>), ProbeReport> {
        let ready = credentials
            .iter()
            .filter(|credential| credential.issue.is_none())
            .map(|credential| credential.provider.as_str())
            .collect::<BTreeSet<_>>();
        let selection = self.select_probe(selector, &ready).or_else(|| {
            let all = self
                .catalog
                .enabled()
                .map(|provider| provider.id.as_str())
                .collect::<BTreeSet<_>>();
            self.select_probe(selector, &all)
        });
        let Some((provider, model)) = selection else {
            return Err(selection_failure(
                None,
                format!("unknown model selector '{selector}'"),
            ));
        };
        let credential = credentials
            .iter()
            .find(|credential| credential.provider == provider);
        if credential.is_none_or(|credential| credential.issue.is_some()) {
            return Err(selection_failure(
                Some(provider.clone()),
                format!("model provider '{provider}' is unavailable"),
            ));
        }
        let secrets = match credential {
            Some(credential) => vec![credential.secret.clone()],
            None => Vec::new(),
        };
        Ok((provider, model, secrets))
    }

    pub async fn test_provider_credentials(
        &self,
        caller: &Caller,
        provider: &str,
        api_key: String,
    ) -> Result<Value, ApiError> {
        if api_key.trim().is_empty() {
            return Err(ApiError::bad_request("api_key is required"));
        }
        let Some(entry) = self.catalog.provider(provider) else {
            return Err(ApiError::new(
                StatusCode::NOT_FOUND,
                format!("Provider not found: {provider}"),
            ));
        };
        if !entry.accepts_api_key {
            return Err(ApiError::bad_request(format!(
                "provider '{}' does not define an API-key credential path",
                entry.id
            )));
        }
        let Some(model) = entry.probe_model.clone() else {
            return Err(ApiError::bad_request(format!(
                "provider '{}' does not define a probe model",
                entry.id
            )));
        };
        let report = tokio::time::timeout(
            CREDENTIAL_TEST_TIMEOUT,
            self.llm.probe(ProbeRequest {
                caller: caller.clone(),
                provider: entry.id.clone(),
                model,
                api_key: Some(api_key.clone()),
                deep: false,
                reasoning_effort: None,
                timeout: CREDENTIAL_TEST_TIMEOUT,
            }),
        )
        .await;
        match report {
            Ok(report) if matches!(report.outcome, ProbeOutcome::Passed) => Ok(json!({"ok": true})),
            Ok(report) => {
                let message = match probe_message(&report.outcome) {
                    Some(message) => message,
                    None => "provider credential validation failed".to_owned(),
                };
                let mut secrets = report_secrets(&report);
                secrets.push(api_key);
                Err(ApiError::new(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    redact(&message, &secrets),
                ))
            }
            Err(_) => Err(ApiError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "provider credential validation failed",
            )),
        }
    }

    pub async fn test_providers(&self, caller: &Caller) -> Result<Value, ApiError> {
        let credentials = self.credentials.configured(caller).await.map_err(|_| {
            ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Failed to resolve LLM providers",
            )
        })?;
        let configured = credentials
            .iter()
            .map(|credential| credential.provider.as_str())
            .collect::<BTreeSet<_>>();
        let providers = self
            .catalog
            .listed()
            .filter(|provider| configured.contains(provider.id.as_str()))
            .collect::<Vec<_>>();
        let results = futures_util::future::join_all(providers.into_iter().map(|provider| {
            let credential = credentials
                .iter()
                .find(|credential| credential.provider == provider.id);
            self.probe_provider(caller, provider, credential)
        }))
        .await;
        let total = match u32::try_from(results.len()) {
            Ok(total) => total,
            Err(_) => u32::MAX,
        };
        let passed_count = results
            .iter()
            .filter(|result| result.get("status").and_then(Value::as_str) == Some("ok"))
            .count();
        let passed = match u32::try_from(passed_count) {
            Ok(passed) => passed,
            Err(_) => u32::MAX,
        };
        let failed = total.saturating_sub(passed);
        let status = if total > 0 && failed == 0 {
            "ok"
        } else {
            "error"
        };
        Ok(
            json!({"data": results, "summary": {"status": status, "total": total, "passed": passed, "failed": failed}}),
        )
    }

    async fn probe_provider(
        &self,
        caller: &Caller,
        provider: &ProviderEntry,
        credential: Option<&Credential>,
    ) -> Value {
        let secret = credential.map(|credential| credential.secret.clone());
        if let Some(issue) = credential.and_then(|credential| credential.issue.clone()) {
            let secrets = secret.into_iter().collect::<Vec<_>>();
            return provider_result(&provider.id, None, Some(redact(&issue, &secrets)));
        }
        let Some(model) = provider.probe_model.clone() else {
            return provider_result(
                &provider.id,
                None,
                Some("no probe model configured for provider".to_owned()),
            );
        };
        let request = ProbeRequest {
            caller: caller.clone(),
            provider: provider.id.clone(),
            model: model.clone(),
            api_key: None,
            deep: false,
            reasoning_effort: None,
            timeout: PROVIDER_TEST_TIMEOUT,
        };
        match tokio::time::timeout(PROVIDER_TEST_TIMEOUT, self.llm.probe(request)).await {
            Ok(report) if matches!(report.outcome, ProbeOutcome::Passed) => {
                provider_result(&provider.id, Some(model), None)
            }
            Ok(report) => {
                let message = match probe_message(&report.outcome) {
                    Some(message) => message,
                    None => "provider probe failed".to_owned(),
                };
                let mut secrets = report_secrets(&report);
                secrets.extend(secret);
                provider_result(&provider.id, Some(model), Some(redact(&message, &secrets)))
            }
            Err(_) => provider_result(
                &provider.id,
                Some(model),
                Some("provider probe timed out".to_owned()),
            ),
        }
    }

    pub async fn create_completion(
        &self,
        caller: &Caller,
        request: CreateCompletionRequest,
    ) -> Result<Response, ApiError> {
        let completion = self.prepare_completion(caller, &request).await?;
        if request.stream && request.schema.is_none() {
            let events = self.llm.stream(completion).await.map_err(llm_api_error)?;
            return Ok(sse_response(events));
        }
        let result = self.llm.complete(completion).await.map_err(llm_api_error)?;
        let mut body = result.response;
        if let Some(output) = result.output {
            let object = body.as_object_mut().ok_or_else(|| {
                ApiError::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "failed to serialize completion: response is not an object",
                )
            })?;
            object.insert("output".to_owned(), output);
        }
        Ok(Json(body).into_response())
    }

    pub(super) async fn prepare_completion(
        &self,
        caller: &Caller,
        request: &CreateCompletionRequest,
    ) -> Result<CompletionRequest, ApiError> {
        validate_completion(request)?;
        let ready = self.ready(caller).await.map_err(|error| {
            ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("Failed to resolve LLM providers: {error}"),
            )
        })?;
        let (provider, model) = self
            .select_completion(request.model.as_deref(), request.provider.as_deref(), &ready)
            .map_err(ApiError::bad_request)?;
        Ok(CompletionRequest {
            caller: caller.clone(),
            provider,
            model,
            document: serde_json::to_value(request)
                .map_err(|error| ApiError::bad_request(error.to_string()))?,
            structured_schema: request.schema.clone(),
        })
    }

    pub(super) async fn structured_output(
        &self,
        completion: CompletionRequest,
    ) -> Result<Option<Value>, LlmFailure> {
        Ok(self.llm.complete(completion).await?.output)
    }

    pub(super) async fn gateway_providers(&self, caller: &Caller) -> Result<BTreeSet<String>, ApiError> {
        self.ready(caller).await.map_err(|_| ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR, "Gateway credentials unavailable"
        ))
    }

    async fn configured(&self, caller: &Caller) -> Result<BTreeSet<String>, String> {
        Ok(self
            .credentials
            .configured(caller)
            .await?
            .into_iter()
            .map(|credential| credential.provider)
            .collect())
    }

    async fn ready(&self, caller: &Caller) -> Result<BTreeSet<String>, String> {
        Ok(self
            .credentials
            .configured(caller)
            .await?
            .into_iter()
            .filter(|credential| credential.issue.is_none())
            .map(|credential| credential.provider)
            .collect())
    }

    fn select_probe(&self, selector: &str, ready: &BTreeSet<&str>) -> Option<(String, String)> {
        if let Some((prefix, rest)) = selector.split_once('/') {
            let provider = self.catalog.provider(prefix)?;
            let model = self.catalog.model(&provider.id, rest)?;
            return Some((provider.id.clone(), model.id.clone()));
        }
        self.catalog.listed().find_map(|provider| {
            ready.contains(provider.id.as_str()).then(|| {
                self.catalog
                    .model(&provider.id, selector)
                    .map(|model| (provider.id.clone(), model.id.clone()))
            })?
        })
    }

    fn select_completion(
        &self,
        selector: Option<&str>,
        explicit: Option<&str>,
        ready: &BTreeSet<String>,
    ) -> Result<(String, String), String> {
        if let Some(provider) = explicit {
            return self.select_explicit_completion(provider, selector, ready);
        }
        let Some(selector) = selector else {
            return self.default_completion(ready);
        };
        if let Some((prefix, rest)) = selector.split_once('/')
            && let Some(provider) = self.catalog.provider(prefix)
        {
            if !ready.contains(&provider.id) {
                return Err(format!("model provider '{}' is unavailable", provider.id));
            }
            return Ok((
                provider.id.clone(),
                self.catalog
                    .model(&provider.id, rest)
                    .map_or_else(|| rest.to_owned(), |model| model.id.clone()),
            ));
        }
        let matches = self
            .catalog
            .listed()
            .filter_map(|provider| {
                self.catalog
                    .model(&provider.id, selector)
                    .map(|model| (provider, model))
            })
            .collect::<Vec<_>>();
        if matches.is_empty() {
            if let Some(provider) = self.catalog.provider(selector) {
                return Err(format!(
                    "'{selector}' names the provider '{}', not a model; set provider = \"{}\" and omit the model to use its default",
                    provider.id, provider.id
                ));
            }
            return Err(format!("unknown model selector '{selector}'"));
        }
        let providers = matches
            .iter()
            .map(|(provider, _)| provider.id.clone())
            .collect::<Vec<_>>();
        matches
            .into_iter()
            .find(|(provider, _)| ready.contains(&provider.id))
            .map(|(provider, model)| (provider.id.clone(), model.id.clone()))
            .ok_or_else(|| {
                format!("model selector '{selector}' is known but has no offering on an eligible provider; available providers: {providers:?}")
            })
    }

    fn select_explicit_completion(
        &self,
        provider: &str,
        selector: Option<&str>,
        ready: &BTreeSet<String>,
    ) -> Result<(String, String), String> {
        let entry = self
            .catalog
            .provider(provider)
            .ok_or_else(|| format!("unknown model provider '{provider}'"))?;
        if !ready.contains(&entry.id) {
            return Err(format!("model provider '{}' is unavailable", entry.id));
        }
        let model = match selector {
            Some(model) => self
                .catalog
                .model(&entry.id, model)
                .map_or_else(|| model.to_owned(), |entry| entry.id.clone()),
            None => match &entry.default_model {
                Some(model) => model.clone(),
                None => {
                    return Err(format!(
                        "no default model is available on an eligible provider; providers with defaults: {:?}",
                        self.providers_with_defaults()
                    ));
                }
            },
        };
        Ok((entry.id.clone(), model))
    }

    fn default_completion(&self, ready: &BTreeSet<String>) -> Result<(String, String), String> {
        self.catalog
            .listed()
            .filter(|provider| ready.contains(&provider.id))
            .find_map(|provider| {
                provider
                    .default_model
                    .clone()
                    .map(|model| (provider.id.clone(), model))
            })
            .ok_or_else(|| {
                format!(
                    "no default model is available on an eligible provider; providers with defaults: {:?}",
                    self.providers_with_defaults()
                )
            })
    }

    fn providers_with_defaults(&self) -> Vec<String> {
        self.catalog
            .enabled()
            .filter(|provider| provider.default_model.is_some())
            .map(|provider| provider.id.clone())
            .collect()
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct ModelListParams {
    #[serde(rename = "page[limit]", default = "default_page_limit")]
    pub limit: u32,
    #[serde(rename = "page[offset]", default)]
    pub offset: u32,
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub query: Option<String>,
}

fn default_page_limit() -> u32 {
    20
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct ModelTestParams {
    #[serde(default)]
    pub mode: Option<String>,
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub reasoning_effort: Option<String>,
}

#[derive(Clone, Deserialize)]
pub struct ProviderCredentialTestRequest {
    pub api_key: String,
}

impl fmt::Debug for ProviderCredentialTestRequest {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_struct("ProviderCredentialTestRequest").finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateCompletionRequest {
    pub messages: Vec<CompletionMessage>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub system: Option<String>,
    #[serde(default = "default_stream")]
    pub stream: bool,
    #[serde(default)]
    pub tools: Vec<CompletionToolDefinition>,
    #[serde(default)]
    pub tool_choice: Option<CompletionToolChoice>,
    #[serde(default)]
    pub response_format: Option<CompletionResponseFormat>,
    #[serde(default)]
    pub schema: Option<Value>,
    #[serde(default)]
    pub max_output_tokens: Option<i64>,
    #[serde(default)]
    pub temperature: Option<f64>,
    #[serde(default)]
    pub top_p: Option<f64>,
    #[serde(default)]
    pub stop_sequences: Vec<String>,
    #[serde(default)]
    pub reasoning_effort: Option<ReasoningEffort>,
    #[serde(default)]
    pub speed: Option<CompletionSpeed>,
    #[serde(default)]
    pub metadata: BTreeMap<String, String>,
    #[serde(default)]
    pub provider_options: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompletionMessage {
    pub role: CompletionRole,
    pub content: Vec<CompletionContentPart>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CompletionRole {
    System,
    Developer,
    User,
    Assistant,
    Tool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum CompletionContentPart {
    Text {
        text: String,
    },
    Image {
        source: Value,
    },
    Audio {
        source: Value,
    },
    Document {
        source: Value,
    },
    Reasoning {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        signature: Option<String>,
        #[serde(default)]
        redacted: bool,
    },
    ToolCall {
        id: String,
        name: String,
        input: Value,
    },
    ToolResult {
        tool_call_id: String,
        content: Vec<CompletionContentPart>,
        #[serde(default)]
        is_error: bool,
    },
    Json {
        value: Value,
    },
    Opaque {
        kind: String,
        data: Value,
    },
    #[serde(untagged)]
    Unknown(UnknownContentPart),
}

#[derive(Debug, Clone, Serialize)]
#[serde(transparent)]
pub struct UnknownContentPart(pub Map<String, Value>);

impl<'de> Deserialize<'de> for UnknownContentPart {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let object = Map::<String, Value>::deserialize(deserializer)?;
        if object.get("type").and_then(Value::as_str).is_none() {
            return Err(serde::de::Error::custom(
                "content part requires a string type field",
            ));
        }
        Ok(Self(object))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompletionToolDefinition {
    pub name: String,
    pub description: String,
    pub kind: CompletionToolDefinitionKind,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum CompletionToolDefinitionKind {
    Function { input_schema: Value },
    Custom { format: String },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum CompletionToolChoice {
    Auto,
    None,
    Required,
    Tool { name: String },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum CompletionResponseFormat {
    Text,
    JsonObject,
    JsonSchema { name: String, schema: Value },
}

fn default_stream() -> bool {
    true
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ReasoningEffort {
    Minimal,
    Low,
    Medium,
    High,
    Xhigh,
    Max,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CompletionSpeed {
    Fast,
    Balanced,
    Economical,
}

#[derive(Debug, Clone)]
pub struct ApiError {
    status: StatusCode,
    detail: String,
}

impl ApiError {
    pub fn new(status: StatusCode, detail: impl Into<String>) -> Self {
        Self {
            status,
            detail: detail.into(),
        }
    }

    pub fn bad_request(detail: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, detail)
    }
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&redact(&self.detail, &[]))
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        error_response(self.status, &self.detail)
    }
}

fn error_response(status: StatusCode, detail: &str) -> Response {
    let detail = redact(detail, &[]);
    let title = match status.canonical_reason() {
        Some(reason) => reason,
        None => "Unknown",
    };
    let body = json!({"errors": [{"status": status.as_u16().to_string(), "title": title, "detail": detail}]});
    (status, Json(body)).into_response()
}

fn llm_api_error(error: LlmFailure) -> ApiError {
    if matches!(error.kind.as_str(), "invalid_request" | "model_selection") {
        ApiError::bad_request(error.message)
    } else {
        ApiError::new(StatusCode::BAD_GATEWAY, format!("LLM error: {error}"))
    }
}

pub fn router(service: ModelsService) -> Router {
    Router::new()
        .route("/api/v1/models", get(list_models))
        .route("/api/v1/models/{id}/test", post(test_model))
        .route("/api/v1/providers", get(list_providers))
        .route(
            "/api/v1/providers/{provider}/credentials/test",
            post(test_provider_credentials),
        )
        .route("/api/v1/providers/test", post(test_providers))
        .route("/api/v1/completions", post(create_completion))
        .layer(DefaultBodyLimit::max(BODY_LIMIT))
        .with_state(service)
}

fn caller(request: &Request<Body>) -> Result<Caller, Response> {
    request
        .extensions()
        .get::<Caller>()
        .cloned()
        .ok_or_else(|| error_response(StatusCode::UNAUTHORIZED, "Authentication required."))
}

macro_rules! authenticated {
    ($request:expr) => {
        match caller(&$request) {
            Ok(caller) => caller,
            Err(response) => return response,
        }
    };
}

async fn list_models(State(service): State<ModelsService>, request: Request<Body>) -> Response {
    let caller = authenticated!(request);
    let params = match Query::<ModelListParams>::try_from_uri(request.uri()) {
        Ok(Query(params)) => params,
        Err(rejection) => return rejection.into_response(),
    };
    Json(service.list_models(&caller, params).await).into_response()
}

async fn list_providers(State(service): State<ModelsService>, request: Request<Body>) -> Response {
    let caller = authenticated!(request);
    Json(service.list_providers(&caller).await).into_response()
}

async fn test_model(
    State(service): State<ModelsService>,
    Path(id): Path<String>,
    request: Request<Body>,
) -> Response {
    let caller = authenticated!(request);
    let params = match Query::<ModelTestParams>::try_from_uri(request.uri()) {
        Ok(Query(params)) => params,
        Err(rejection) => return rejection.into_response(),
    };
    match service.test_model(&caller, &id, params).await {
        Ok(body) => Json(body).into_response(),
        Err(error) => error.into_response(),
    }
}

async fn test_provider_credentials(
    State(service): State<ModelsService>,
    Path(provider): Path<String>,
    request: Request<Body>,
) -> Response {
    let caller = authenticated!(request);
    let body = match parse_json::<ProviderCredentialTestRequest>(request).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    match service
        .test_provider_credentials(&caller, &provider, body.api_key)
        .await
    {
        Ok(body) => Json(body).into_response(),
        Err(error) => error.into_response(),
    }
}

async fn test_providers(State(service): State<ModelsService>, request: Request<Body>) -> Response {
    let caller = authenticated!(request);
    match service.test_providers(&caller).await {
        Ok(body) => Json(body).into_response(),
        Err(error) => error.into_response(),
    }
}

async fn create_completion(
    State(service): State<ModelsService>,
    request: Request<Body>,
) -> Response {
    let caller = authenticated!(request);
    let body = match parse_json::<CreateCompletionRequest>(request).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    match service.create_completion(&caller, body).await {
        Ok(response) => response,
        Err(error) => error.into_response(),
    }
}

async fn parse_json<T: for<'de> Deserialize<'de>>(request: Request<Body>) -> Result<T, Response> {
    let (parts, body) = request.into_parts();
    let request = Request::from_parts(parts, body);
    match Json::<T>::from_request(request, &()).await {
        Ok(Json(body)) => Ok(body),
        Err(rejection) => Err(rejection.into_response()),
    }
}

fn model_matches(model: &Value, query: Option<&str>) -> bool {
    let Some(query) = query else { return true };
    ["id", "display_name"]
        .iter()
        .filter_map(|key| model.get(*key).and_then(Value::as_str))
        .any(|value| value.to_lowercase().contains(query))
        || model
            .get("aliases")
            .and_then(Value::as_array)
            .is_some_and(|aliases| {
                aliases
                    .iter()
                    .filter_map(Value::as_str)
                    .any(|alias| alias.to_lowercase().contains(query))
            })
}

fn model_json(model: &ModelEntry, provider: &ProviderEntry, configured: bool) -> Value {
    let family = match &model.family {
        Some(family) => family.clone(),
        None => model.id.clone(),
    };
    let context_window = match model.context_window.map(saturating_i64) {
        Some(context_window) => context_window,
        None => 0,
    };
    json!({
        "id": model.id,
        "provider": provider.id,
        "family": family,
        "display_name": model.display_name,
        "limits": {"context_window": context_window, "max_output": model.max_output.filter(|value| *value > 0).map(saturating_i64)},
        "training": model.training,
        "knowledge_cutoff": model.knowledge_cutoff,
        "features": {"tools": model.tools, "vision": model.vision, "reasoning": model.reasoning, "prompt_cache": model.prompt_cache, "sampling": model.sampling},
        "controls": {"reasoning_effort": model.reasoning_effort},
        "costs": {"input_cost_per_mtok": model.input_cost_per_mtok, "output_cost_per_mtok": model.output_cost_per_mtok, "cache_input_cost_per_mtok": model.cache_input_cost_per_mtok},
        "estimated_output_tps": model.estimated_output_tps,
        "aliases": model.aliases,
        "default": provider.default_model.as_deref() == Some(model.id.as_str()),
        "small_default": model.small_default,
        "configured": configured,
    })
}

fn provider_json(provider: &ProviderEntry, configured: bool) -> Value {
    let mut object = Map::new();
    object.insert("id".to_owned(), json!(provider.id));
    object.insert("display_name".to_owned(), json!(provider.display_name));
    object.insert("adapter".to_owned(), json!(provider.adapter));
    object.insert("base_url".to_owned(), json!(provider.base_url));
    object.insert("priority".to_owned(), json!(provider.priority));
    object.insert("model_count".to_owned(), json!(provider.models.len()));
    object.insert("configured".to_owned(), json!(configured));
    insert_optional(
        &mut object,
        "api_key_url",
        provider.api_key_url.clone().map(Value::String),
    );
    if !provider.aliases.is_empty() {
        object.insert("aliases".to_owned(), json!(provider.aliases));
    }
    insert_optional(
        &mut object,
        "default_model",
        provider.default_model.clone().map(Value::String),
    );
    insert_optional(
        &mut object,
        "expected_secret_name",
        provider.expected_secret_name.clone().map(Value::String),
    );
    Value::Object(object)
}

fn insert_optional(object: &mut Map<String, Value>, key: &str, value: Option<Value>) {
    if let Some(value) = value {
        object.insert(key.to_owned(), value);
    }
}

fn saturating_i64(value: u64) -> i64 {
    match i64::try_from(value) {
        Ok(value) => value,
        Err(_) => i64::MAX,
    }
}

fn parse_effort(value: Option<&str>) -> Result<Option<String>, ApiError> {
    value
        .map(|value| {
            if matches!(
                value,
                "minimal" | "low" | "medium" | "high" | "xhigh" | "max"
            ) {
                Ok(value.to_owned())
            } else {
                Err(ApiError::bad_request(format!(
                    "invalid reasoning effort: {value}"
                )))
            }
        })
        .transpose()
}

fn validate_completion(request: &CreateCompletionRequest) -> Result<(), ApiError> {
    if request
        .max_output_tokens
        .is_some_and(|value| u32::try_from(value).is_err())
    {
        return Err(ApiError::bad_request("max_output_tokens is out of range"));
    }
    if let Some((provider, _)) = request
        .provider_options
        .iter()
        .find(|(_, value)| !value.is_object())
    {
        return Err(ApiError::bad_request(format!(
            "provider_options.{provider} must be a JSON object"
        )));
    }
    Ok(())
}

fn selection_failure(provider: Option<String>, message: String) -> ProbeReport {
    ProbeReport {
        route: None,
        outcome: ProbeOutcome::Failed(LlmError {
            kind: "model_selection".to_owned(),
            message,
            provider,
            status: None,
            provider_code: None,
            retry: json!("none"),
            provider_retry_after_millis: None,
        }),
        latency_ms: 0,
        usage: TokenCounts::default(),
    }
}

fn timeout_probe(provider: &str, model: &str) -> ProbeReport {
    ProbeReport {
        route: Some(format!("{provider}/{model}")),
        outcome: ProbeOutcome::Failed(LlmError {
            kind: "timeout".to_owned(),
            message: "model probe timed out".to_owned(),
            provider: Some(provider.to_owned()),
            status: None,
            provider_code: None,
            retry: json!("none"),
            provider_retry_after_millis: None,
        }),
        latency_ms: match u64::try_from(MODEL_TEST_TIMEOUT.as_millis()) {
            Ok(millis) => millis,
            Err(_) => u64::MAX,
        },
        usage: TokenCounts::default(),
    }
}

fn probe_json(report: ProbeReport) -> Value {
    let report = redact_probe(report, &[]);
    let outcome = match report.outcome {
        ProbeOutcome::Passed => json!({"status": "passed"}),
        ProbeOutcome::Incorrect { detail } => json!({"status": "incorrect", "detail": detail}),
        ProbeOutcome::Failed(error) => {
            let mut object = Map::new();
            object.insert("kind".to_owned(), json!(error.kind));
            object.insert("message".to_owned(), json!(error.message));
            object.insert("retry".to_owned(), error.retry);
            insert_optional(&mut object, "provider", error.provider.map(Value::String));
            insert_optional(
                &mut object,
                "status",
                error.status.map(|status| json!(status)),
            );
            insert_optional(
                &mut object,
                "provider_code",
                error.provider_code.map(Value::String),
            );
            insert_optional(
                &mut object,
                "provider_retry_after_millis",
                error.provider_retry_after_millis.map(|value| json!(value)),
            );
            json!({"status": "failed", "error": Value::Object(object)})
        }
    };
    json!({"version": 1, "route": report.route, "outcome": outcome, "latency_ms": report.latency_ms, "usage": report.usage})
}

fn redact_probe(mut report: ProbeReport, secrets: &[String]) -> ProbeReport {
    let mut all_secrets = report_secrets(&report);
    all_secrets.extend_from_slice(secrets);
    match &mut report.outcome {
        ProbeOutcome::Failed(error) => {
            error.message = redact(&error.message, &all_secrets);
            error.provider_code = error
                .provider_code
                .take()
                .map(|code| redact(&code, &all_secrets));
        }
        ProbeOutcome::Incorrect { detail } => *detail = redact(detail, &all_secrets),
        ProbeOutcome::Passed => {}
    }
    report
}

fn probe_message(outcome: &ProbeOutcome) -> Option<String> {
    match outcome {
        ProbeOutcome::Failed(error) => Some(error.message.clone()),
        ProbeOutcome::Incorrect { detail } => Some(detail.clone()),
        ProbeOutcome::Passed => None,
    }
}

fn report_secrets(report: &ProbeReport) -> Vec<String> {
    match &report.outcome {
        ProbeOutcome::Failed(error) => error.provider_code.iter().cloned().collect(),
        _ => Vec::new(),
    }
}

fn provider_result(provider: &str, model: Option<String>, error: Option<String>) -> Value {
    json!({"provider": provider, "model_id": model, "status": if error.is_some() { "error" } else { "ok" }, "error_message": error})
}

fn redact(input: &str, additional_secrets: &[String]) -> String {
    let mut output = input.to_owned();
    for secret in additional_secrets
        .iter()
        .filter(|secret| !secret.is_empty())
    {
        output = output.replace(secret, "REDACTED");
    }
    redact_known_credentials(&redact_high_entropy(&output))
}

fn redact_known_credentials(input: &str) -> String {
    static PATTERNS: LazyLock<Vec<Regex>> = LazyLock::new(|| {
        [
            r"gh[pousr]_[A-Za-z0-9]{36,255}",
            r"github_pat_[A-Za-z0-9_]{22,255}",
            r"glpat-[A-Za-z0-9_-]{20}",
            r"sk-(?:proj-)?[A-Za-z0-9_-]{20,}",
            r"sk-ant-[A-Za-z0-9_-]{20,}",
            r"xox[baprs]-[A-Za-z0-9-]{10,}",
            r"AKIA[0-9A-Z]{16}",
            r"AIza[0-9A-Za-z_-]{35}",
            r"-----BEGIN (?:RSA |EC |OPENSSH )?PRIVATE KEY-----",
        ]
        .into_iter()
        .filter_map(|pattern| match Regex::new(pattern) {
            Ok(regex) => Some(regex),
            Err(_) => None,
        })
        .collect()
    });
    PATTERNS.iter().fold(input.to_owned(), |output, pattern| {
        pattern.replace_all(&output, "REDACTED").into_owned()
    })
}

fn redact_high_entropy(input: &str) -> String {
    let mut output = String::with_capacity(input.len());
    let mut token = String::new();
    let flush = |token: &mut String, output: &mut String| {
        if token.len() >= 10 && entropy(token) > 4.5 {
            output.push_str("REDACTED");
        } else {
            output.push_str(token);
        }
        token.clear();
    };
    for character in input.chars() {
        if character.is_ascii_alphanumeric() || matches!(character, '+' | '_' | '=' | '-') {
            token.push(character);
        } else {
            flush(&mut token, &mut output);
            output.push(character);
        }
    }
    flush(&mut token, &mut output);
    output
}

fn entropy(input: &str) -> f64 {
    let mut counts = HashMap::<char, usize>::new();
    for character in input.chars() {
        *counts.entry(character).or_default() += 1;
    }
    let length = match u32::try_from(input.chars().count()) {
        Ok(length) => f64::from(length),
        Err(_) => return 0.0,
    };
    counts
        .values()
        .map(|count| {
            let count = match u32::try_from(*count) {
                Ok(count) => f64::from(count),
                Err(_) => return 0.0,
            };
            let probability = count / length;
            -probability * probability.log2()
        })
        .sum()
}

fn sse_response(events: CompletionEventStream) -> Response {
    let frames = events.map(|event| {
        let data = match event {
            Ok(value) => value,
            Err(error) => json!({"type": "error", "error": {"kind": error.kind, "message": redact(&error.message, &[]), "retry": "none"}}),
        };
        Ok::<Event, std::convert::Infallible>(Event::default().event("stream_event").data(data.to_string()))
    });
    Sse::new(frames)
        .keep_alive(
            KeepAlive::new().interval(Duration::from_secs(15)).event(
                Event::default()
                    .event("ping")
                    .data(json!({"type": "ping"}).to_string()),
            ),
        )
        .into_response()
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use axum::body::to_bytes;
    use axum::http::{Method, header};
    use futures_util::stream;
    use tower::ServiceExt;

    use super::*;

    mod classifier_model_tests;

    const KEY: &str = "**redacted**";

    #[test]
    fn model_auth_debug_omits_credentials() {
        let key = "credential-fixture-value";
        let request = ProbeRequest {
            caller: caller("fixture"), provider: "fixture-provider".to_owned(), model: "fixture-model".to_owned(),
            api_key: Some(key.to_owned()), deep: false, reasoning_effort: None, timeout: PROVIDER_TEST_TIMEOUT,
        };
        let check: ProviderCredentialTestRequest = serde_json::from_value(json!({"api_key": key})).expect("provider check");
        let credential = Credential { provider: "fixture-provider".to_owned(), secret: key.to_owned(), issue: None };
        assert!(!format!("{request:?} {request:#?} {check:?} {check:#?} {credential:?} {credential:#?}").contains(key));
    }

    #[tokio::test(start_paused = true)]
    async fn idle_completion_sends_ping_before_delayed_output() {
        let events = stream::once(async {
            tokio::time::sleep(Duration::from_secs(20)).await;
            Ok(json!({"text":"late output"}))
        });
        let mut body = sse_response(Box::pin(events)).into_body().into_data_stream();
        let ping = body.next().await.unwrap().unwrap();
        assert_eq!(ping.as_ref(), b"event: ping\ndata: {\"type\":\"ping\"}\n\n");
        let output = body.next().await.unwrap().unwrap();
        assert_eq!(output.as_ref(), b"event: stream_event\ndata: {\"text\":\"late output\"}\n\n");
    }

    #[derive(Default)]
    struct FakeCredentials {
        rows: Mutex<HashMap<(String, String, String), Vec<Credential>>>,
    }

    impl FakeCredentials {
        fn insert(&self, caller: &Caller, credential: Credential) {
            self.rows
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .entry((
                    caller.org_id.clone(),
                    caller.user_id.clone(),
                    caller.project_id.clone(),
                ))
                .or_default()
                .push(credential);
        }
    }

    impl CredentialStore for FakeCredentials {
        fn configured(
            &self,
            caller: &Caller,
        ) -> Pin<Box<dyn Future<Output = Result<Vec<Credential>, String>> + Send + '_>> {
            let key = (
                caller.org_id.clone(),
                caller.user_id.clone(),
                caller.project_id.clone(),
            );
            let rows = self
                .rows
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .get(&key)
                .cloned()
                .unwrap_or_default();
            Box::pin(async move { Ok(rows) })
        }
    }

    #[derive(Default)]
    struct FakeLlm {
        probes: Mutex<Vec<ProbeRequest>>,
        completions: Mutex<Vec<CompletionRequest>>,
        probe_result: Mutex<Option<ProbeReport>>,
        probe_results: Mutex<HashMap<String, ProbeReport>>,
        completion_result: Mutex<Option<Result<Completion, LlmFailure>>>,
        events: Mutex<Vec<Result<Value, LlmFailure>>>,
    }

    impl LlmPort for FakeLlm {
        fn probe(
            &self,
            request: ProbeRequest,
        ) -> Pin<Box<dyn Future<Output = ProbeReport> + Send + '_>> {
            self.probes
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .push(request.clone());
            let result = self
                .probe_results
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .get(&request.provider)
                .cloned()
                .or_else(|| {
                    self.probe_result
                        .lock()
                        .unwrap_or_else(|error| error.into_inner())
                        .clone()
                })
                .unwrap_or_else(|| ProbeReport {
                    route: Some(format!("{}/{}", request.provider, request.model)),
                    outcome: ProbeOutcome::Passed,
                    latency_ms: 1,
                    usage: TokenCounts::default(),
                });
            Box::pin(async move { result })
        }

        fn complete(
            &self,
            request: CompletionRequest,
        ) -> Pin<Box<dyn Future<Output = Result<Completion, LlmFailure>> + Send + '_>> {
            self.completions
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .push(request);
            let result = self.completion_result.lock().unwrap_or_else(|error| error.into_inner()).clone().unwrap_or_else(|| Ok(Completion {
                response: json!({"id": "completion-1", "model": {"provider": "acme", "model": "acme-large"}, "content": [{"type": "text", "text": "Hi"}], "finish_reason": "stop", "usage": {"input": 50, "output": 10, "reasoning": 20, "cache_read": 50, "cache_write": 100}}), output: None,
            }));
            Box::pin(async move { result })
        }

        fn stream(&self, request: CompletionRequest) -> CompletionStreamFuture<'_> {
            self.completions
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .push(request);
            let events = self
                .events
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .clone();
            let events = if events.is_empty() {
                vec![
                    Ok(json!({"type": "started", "id": "completion-1"})),
                    Ok(json!({"type": "text_delta", "text": "Hi"})),
                    Ok(json!({"type": "ended"})),
                ]
            } else {
                events
            };
            Box::pin(async move { Ok(Box::pin(stream::iter(events)) as CompletionEventStream) })
        }
    }

    fn caller(org: &str) -> Caller {
        Caller {
            scope: crate::units::contract::ProjectScope::new(org, uuid::Uuid::nil()),
            org_id: org.to_owned(),
            user_id: format!("user-{org}"),
            project_id: format!("project-{org}"),
        }
    }

    fn model(id: &str) -> ModelEntry {
        ModelEntry {
            id: id.to_owned(),
            provider: "acme".to_owned(),
            family: None,
            display_name: id.to_owned(),
            context_window: Some(200_000),
            max_output: Some(8_192),
            training: None,
            knowledge_cutoff: None,
            tools: true,
            vision: false,
            reasoning: false,
            prompt_cache: false,
            sampling: true,
            reasoning_effort: vec![],
            input_cost_per_mtok: None,
            output_cost_per_mtok: None,
            cache_input_cost_per_mtok: None,
            estimated_output_tps: None,
            aliases: vec!["opus".to_owned()],
            small_default: false,
        }
    }

    fn provider(id: &str, models: Vec<ModelEntry>) -> ProviderEntry {
        ProviderEntry {
            id: id.to_owned(),
            display_name: id.to_owned(),
            adapter: "http".to_owned(),
            base_url: "https://provider.invalid/v1".to_owned(),
            api_key_url: None,
            api_key_header: None,
            priority: 10,
            aliases: vec![format!("{id}-alias")],
            default_model: models.first().map(|model| model.id.clone()),
            expected_secret_name: None,
            probe_model: models.first().map(|model| model.id.clone()),
            accepts_api_key: true,
            listed: true,
            enabled: true,
            models,
        }
    }

    fn fixture(providers: Vec<ProviderEntry>) -> (Router, Arc<FakeCredentials>, Arc<FakeLlm>) {
        let credentials = Arc::new(FakeCredentials::default());
        let llm = Arc::new(FakeLlm::default());
        let service = ModelsService::new(
            Arc::new(Catalog { providers }),
            credentials.clone(),
            llm.clone(),
        );
        (router(service), credentials, llm)
    }

    fn request(method: Method, uri: &str, org: &str, body: Option<Value>) -> Request<Body> {
        let mut builder = Request::builder()
            .extension(crate::connection_metadata::loopback())
            .method(method)
            .uri(uri)
            .header(header::HOST, "localhost");
        if body.is_some() {
            builder = builder.header(header::CONTENT_TYPE, "application/json");
        }
        let mut request = builder
            .body(Body::from(
                body.map_or_else(String::new, |body| body.to_string()),
            ))
            .unwrap_or_else(|error| panic!("{error}"));
        request.extensions_mut().insert(caller(org));
        request
    }

    async fn send(app: &Router, request: Request<Body>) -> (StatusCode, String, String) {
        let response = app
            .clone()
            .oneshot(request)
            .await
            .unwrap_or_else(|error| panic!("{error}"));
        let status = response.status();
        let content_type = response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or("")
            .to_owned();
        let bytes = to_bytes(response.into_body(), 4_194_304)
            .await
            .unwrap_or_else(|error| panic!("{error}"));
        (
            status,
            content_type,
            String::from_utf8_lossy(&bytes).into_owned(),
        )
    }

    fn message() -> Value {
        json!({"role": "user", "content": [{"type": "text", "text": "hi"}]})
    }

    fn completion_body() -> Value {
        json!({"provider": "acme", "model": "acme-large", "stream": false, "messages": [message()]})
    }

    #[tokio::test]
    async fn models_filters_paginates_and_isolates_credentials() {
        let mut first = model("acme-large");
        first.aliases = vec!["opus".to_owned()];
        let (app, credentials, _) = fixture(vec![provider(
            "acme",
            vec![first, model("acme-small"), model("acme-mini")],
        )]);
        credentials.insert(
            &caller("A"),
            Credential {
                provider: "acme".to_owned(),
                secret: KEY.to_owned(),
                issue: None,
            },
        );
        let (status, _, body) = send(
            &app,
            request(
                Method::GET,
                "/api/v1/models?provider=missing-provider",
                "B",
                None,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            serde_json::from_str::<Value>(&body).unwrap_or(Value::Null),
            json!({"data": [], "meta": {"has_more": false}})
        );
        let (_, _, body) = send(
            &app,
            request(Method::GET, "/api/v1/models?provider=acme-alias", "B", None),
        )
        .await;
        let page: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
        assert_eq!(page["data"].as_array().map(Vec::len), Some(3));
        assert!(page["data"].as_array().is_some_and(|rows| rows.iter().all(
            |row| row["configured"] == false && row["default"] == (row["id"] == "acme-large")
        )));
        let (_, _, body) = send(
            &app,
            request(Method::GET, "/api/v1/models?provider=acme", "A", None),
        )
        .await;
        assert!(body.contains("\"configured\":true"));
        let (_, _, body) = send(
            &app,
            request(
                Method::GET,
                "/api/v1/models?page[limit]=2&page[offset]=0",
                "B",
                None,
            ),
        )
        .await;
        let page: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
        assert_eq!(page["data"].as_array().map(Vec::len), Some(2));
        assert_eq!(page["meta"]["has_more"], true);
        let (_, _, body) = send(
            &app,
            request(
                Method::GET,
                "/api/v1/models?page[limit]=2&page[offset]=2",
                "B",
                None,
            ),
        )
        .await;
        let page: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
        assert_eq!(page["data"].as_array().map(Vec::len), Some(1));
        assert_eq!(page["meta"]["has_more"], false);
        let (_, _, body) = send(
            &app,
            request(Method::GET, "/api/v1/models?query=OPUS", "B", None),
        )
        .await;
        assert_eq!(
            serde_json::from_str::<Value>(&body).unwrap_or(Value::Null)["data"]
                .as_array()
                .map(Vec::len),
            Some(3)
        );
        let (status, content_type, _) = send(
            &app,
            request(Method::GET, "/api/v1/models?page[limit]=abc", "B", None),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(!content_type.contains("application/json"));
    }

    #[tokio::test]
    async fn model_test_validates_and_returns_redacted_findings() {
        let (app, credentials, llm) = fixture(vec![provider("acme", vec![model("acme-large")])]);
        credentials.insert(
            &caller("A"),
            Credential {
                provider: "acme".to_owned(),
                secret: KEY.to_owned(),
                issue: None,
            },
        );
        let (status, _, body) = send(
            &app,
            request(
                Method::POST,
                "/api/v1/models/nonexistent-model-xyz/test",
                "A",
                None,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let report: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
        assert_eq!(report["route"], Value::Null);
        assert_eq!(report["outcome"]["status"], "failed");
        assert_eq!(report["outcome"]["error"]["kind"], "model_selection");
        let (status, _, body) = send(
            &app,
            request(
                Method::POST,
                "/api/v1/models/acme-large/test?mode=bogus&reasoning_effort=bogus",
                "A",
                None,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(body.contains("invalid model test mode: bogus"));
        let (status, _, body) = send(
            &app,
            request(
                Method::POST,
                "/api/v1/models/acme-large/test?reasoning_effort=bogus",
                "A",
                None,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(body.contains("invalid reasoning effort: bogus"));
        *llm.probe_result
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = Some(ProbeReport {
            route: Some("acme/acme-large".to_owned()),
            outcome: ProbeOutcome::Failed(LlmError {
                kind: "authentication".to_owned(),
                message: format!("provider rejected {KEY} private_detail"),
                provider: Some("acme".to_owned()),
                status: Some(401),
                provider_code: Some(KEY.to_owned()),
                retry: json!("none"),
                provider_retry_after_millis: None,
            }),
            latency_ms: 4,
            usage: TokenCounts::default(),
        });
        let (status, _, body) = send(
            &app,
            request(
                Method::POST,
                "/api/v1/models/acme-large/test?provider=acme&reasoning_effort=low",
                "A",
                None,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(!body.contains(KEY));
        assert!(!body.contains("raw_data"));
        assert!(!body.contains("source_message"));
        assert!(body.contains("REDACTED"));
        assert_eq!(
            llm.probes
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .last()
                .and_then(|request| request.reasoning_effort.as_deref()),
            Some("low")
        );
        *llm.probe_result
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = Some(ProbeReport {
            route: Some("acme/acme-large".to_owned()),
            outcome: ProbeOutcome::Incorrect {
                detail: format!("bad tool reply {KEY}"),
            },
            latency_ms: 4,
            usage: TokenCounts {
                input: 2,
                output: 3,
                reasoning: 0,
                cache_read: 0,
                cache_write: 0,
                long_cache_write: 0,
            },
        });
        let (status, _, body) = send(
            &app,
            request(
                Method::POST,
                "/api/v1/models/acme-large/test?mode=deep",
                "A",
                None,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let report: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
        assert_eq!(report["outcome"]["status"], "incorrect");
        assert!(report["usage"]["input"].as_u64().unwrap_or(0) > 0);
        assert!(!body.contains(KEY));
    }

    #[tokio::test]
    async fn providers_lists_without_secrets_and_isolates_credentials() {
        let (app, credentials, _) = fixture(vec![provider("acme", vec![model("acme-large")])]);
        let (_, _, body) = send(&app, request(Method::GET, "/api/v1/providers", "B", None)).await;
        let list: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
        assert_eq!(list["data"][0]["configured"], false);
        assert_eq!(list["data"][0]["model_count"], 1);
        credentials.insert(
            &caller("A"),
            Credential {
                provider: "acme".to_owned(),
                secret: KEY.to_owned(),
                issue: None,
            },
        );
        let (_, _, body) = send(&app, request(Method::GET, "/api/v1/providers", "A", None)).await;
        assert!(body.contains("\"configured\":true"));
        assert!(!body.contains(KEY));
        assert!(!body.contains("\"auth\""));
        assert!(!body.contains("extra_headers"));
        let (_, _, body) = send(&app, request(Method::GET, "/api/v1/providers", "B", None)).await;
        assert!(body.contains("\"configured\":false"));
    }

    #[tokio::test]
    async fn credential_test_validates_without_persisting() {
        let (app, credentials, llm) = fixture(vec![provider("acme", vec![model("acme-large")])]);
        let (status, _, body) = send(
            &app,
            request(
                Method::POST,
                "/api/v1/providers/acme/credentials/test",
                "A",
                Some(json!({"api_key": KEY})),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            serde_json::from_str::<Value>(&body).unwrap_or(Value::Null),
            json!({"ok": true})
        );
        assert_eq!(
            llm.probes
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .len(),
            1
        );
        assert!(
            credentials
                .rows
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .is_empty()
        );
        let (status, _, body) = send(
            &app,
            request(
                Method::POST,
                "/api/v1/providers/acme/credentials/test",
                "A",
                Some(json!({"api_key": "   "})),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(body.contains("api_key is required"));
        let (status, _, body) = send(
            &app,
            request(
                Method::POST,
                "/api/v1/providers/nope/credentials/test",
                "A",
                Some(json!({"api_key": KEY})),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert!(body.contains("Provider not found: nope"));
        *llm.probe_result
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = Some(ProbeReport {
            route: Some("acme/acme-large".to_owned()),
            outcome: ProbeOutcome::Failed(LlmError {
                kind: "authentication".to_owned(),
                message: format!("rejected {KEY}"),
                provider: Some("acme".to_owned()),
                status: Some(401),
                provider_code: None,
                retry: json!("none"),
                provider_retry_after_millis: None,
            }),
            latency_ms: 1,
            usage: TokenCounts::default(),
        });
        let (status, _, body) = send(
            &app,
            request(
                Method::POST,
                "/api/v1/providers/acme/credentials/test",
                "A",
                Some(json!({"api_key": KEY})),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert!(body.contains("REDACTED"));
        assert!(!body.contains(KEY));
        let (status, _, _) = send(
            &app,
            request(
                Method::POST,
                "/api/v1/providers/acme/credentials/test",
                "A",
                Some(json!({})),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    }

    #[tokio::test]
    async fn provider_suite_reports_failures_and_project_isolation() {
        let (app, credentials, llm) = fixture(vec![
            provider("alpha", vec![model("alpha-probe")]),
            provider("zeta", vec![model("zeta-probe")]),
        ]);
        let (_, _, body) = send(
            &app,
            request(Method::POST, "/api/v1/providers/test", "B", None),
        )
        .await;
        assert_eq!(
            serde_json::from_str::<Value>(&body).unwrap_or(Value::Null),
            json!({"data": [], "summary": {"status": "error", "total": 0, "passed": 0, "failed": 0}})
        );
        credentials.insert(
            &caller("A"),
            Credential {
                provider: "alpha".to_owned(),
                secret: KEY.to_owned(),
                issue: None,
            },
        );
        credentials.insert(
            &caller("A"),
            Credential {
                provider: "zeta".to_owned(),
                secret: KEY.to_owned(),
                issue: None,
            },
        );
        *llm.probe_result
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = Some(ProbeReport {
            route: None,
            outcome: ProbeOutcome::Failed(LlmError {
                kind: "authentication".to_owned(),
                message: format!("rejected {KEY}"),
                provider: None,
                status: Some(401),
                provider_code: None,
                retry: json!("none"),
                provider_retry_after_millis: None,
            }),
            latency_ms: 1,
            usage: TokenCounts::default(),
        });
        let (status, _, body) = send(
            &app,
            request(Method::POST, "/api/v1/providers/test", "A", None),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let report: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
        assert_eq!(
            report["summary"],
            json!({"status": "error", "total": 2, "passed": 0, "failed": 2})
        );
        assert!(!body.contains(KEY));
        let (_, _, body) = send(
            &app,
            request(Method::POST, "/api/v1/providers/test", "B", None),
        )
        .await;
        assert!(body.contains("\"total\":0"));
        let anonymous = Request::builder()
            .extension(crate::connection_metadata::loopback())
            .method(Method::POST)
            .uri("/api/v1/providers/test")
            .body(Body::empty())
            .unwrap_or_else(|error| panic!("{error}"));
        let (status, _, _) = send(&app, anonymous).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn completions_validate_select_and_return_usage() {
        let (app, credentials, llm) = fixture(vec![provider("acme", vec![model("acme-large")])]);
        credentials.insert(
            &caller("A"),
            Credential {
                provider: "acme".to_owned(),
                secret: KEY.to_owned(),
                issue: None,
            },
        );
        let (status, content_type, _) = send(
            &app,
            request(Method::POST, "/api/v1/completions", "A", Some(json!({}))),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert!(!content_type.contains("application/json"));
        let mut unknown = completion_body();
        unknown["provider"] = json!("missing-provider");
        let (status, _, body) = send(
            &app,
            request(Method::POST, "/api/v1/completions", "A", Some(unknown)),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(body.contains("unknown model provider 'missing-provider'"));
        let (status, _, body) = send(
            &app,
            request(
                Method::POST,
                "/api/v1/completions",
                "A",
                Some(completion_body()),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let response: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
        assert_eq!(
            response["usage"],
            json!({"input": 50, "output": 10, "reasoning": 20, "cache_read": 50, "cache_write": 100})
        );
        let mut bare = completion_body();
        bare["model"] = json!("acme");
        bare["provider"] = Value::Null;
        let (status, _, body) = send(
            &app,
            request(Method::POST, "/api/v1/completions", "A", Some(bare)),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let error: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
        assert_eq!(
            error["errors"][0]["detail"],
            "'acme' names the provider 'acme', not a model; set provider = \"acme\" and omit the model to use its default"
        );
        let mut range = completion_body();
        range["max_output_tokens"] = json!(-1);
        let (status, _, body) = send(
            &app,
            request(Method::POST, "/api/v1/completions", "A", Some(range)),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(body.contains("max_output_tokens is out of range"));
        let mut options = completion_body();
        options["provider_options"] = json!({"acme": "x"});
        let (status, _, body) = send(
            &app,
            request(Method::POST, "/api/v1/completions", "A", Some(options)),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(body.contains("provider_options.acme must be a JSON object"));
        let mut typo = completion_body();
        typo["model"] = json!("typo-xyz");
        let (status, _, _) = send(
            &app,
            request(Method::POST, "/api/v1/completions", "A", Some(typo.clone())),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            llm.completions
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .last()
                .map(|request| request.model.as_str()),
            Some("typo-xyz")
        );
        typo["provider"] = Value::Null;
        let (status, _, body) = send(
            &app,
            request(Method::POST, "/api/v1/completions", "A", Some(typo)),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(body.contains("unknown model selector 'typo-xyz'"));
        let (status, _, body) = send(
            &app,
            request(
                Method::POST,
                "/api/v1/completions",
                "B",
                Some(completion_body()),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(body.contains("model provider 'acme' is unavailable"));
        *llm.completion_result
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = Some(Err(LlmFailure {
            kind: "provider".to_owned(),
            message: "expected test failure".to_owned(),
        }));
        let (status, _, body) = send(
            &app,
            request(
                Method::POST,
                "/api/v1/completions",
                "A",
                Some(completion_body()),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_GATEWAY);
        assert!(body.contains("LLM error: expected test failure"));
    }

    #[tokio::test]
    async fn completions_default_to_sse_and_shape_stream_errors() {
        let (app, credentials, llm) = fixture(vec![provider("acme", vec![model("acme-large")])]);
        credentials.insert(
            &caller("A"),
            Credential {
                provider: "acme".to_owned(),
                secret: KEY.to_owned(),
                issue: None,
            },
        );
        let mut body = completion_body();
        body.as_object_mut()
            .unwrap_or_else(|| unreachable!())
            .remove("stream");
        let (status, content_type, body) = send(
            &app,
            request(Method::POST, "/api/v1/completions", "A", Some(body)),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(content_type.contains("text/event-stream"));
        assert!(body.contains("event: stream_event"));
        assert!(body.contains("\"type\":\"started\""));
        assert!(body.contains("\"text\":\"Hi\""));
        *llm.events.lock().unwrap_or_else(|error| error.into_inner()) = vec![Err(LlmFailure {
            kind: "provider".to_owned(),
            message: "stream failed".to_owned(),
        })];
        let (_, _, body) = send(
            &app,
            request(
                Method::POST,
                "/api/v1/completions",
                "A",
                Some(completion_body()),
            ),
        )
        .await;
        assert!(!body.contains("text/event-stream"));
        let mut streaming = completion_body();
        streaming["stream"] = json!(true);
        let (_, _, body) = send(
            &app,
            request(Method::POST, "/api/v1/completions", "A", Some(streaming)),
        )
        .await;
        assert!(body.contains("\"type\":\"error\""));
        assert!(body.contains("stream failed"));
    }

    #[tokio::test]
    async fn model_probe_requires_ready_project_credentials() {
        let (app, _, llm) = fixture(vec![provider("acme", vec![model("acme-large")])]);
        let (status, _, body) = send(
            &app,
            request(Method::POST, "/api/v1/models/acme-large/test", "A", None),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let report: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
        assert_eq!(report["route"], Value::Null);
        assert_eq!(report["outcome"]["error"]["kind"], "model_selection");
        assert!(
            llm.probes
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .is_empty()
        );
    }

    #[tokio::test]
    async fn completion_rejects_invalid_transport_and_enums_before_calling() {
        let (app, credentials, llm) = fixture(vec![provider("acme", vec![model("acme-large")])]);
        credentials.insert(
            &caller("A"),
            Credential {
                provider: "acme".to_owned(),
                secret: KEY.to_owned(),
                issue: None,
            },
        );
        let mut invalid_effort = completion_body();
        invalid_effort["reasoning_effort"] = json!("bogus");
        let (status, content_type, _) = send(
            &app,
            request(
                Method::POST,
                "/api/v1/completions",
                "A",
                Some(invalid_effort),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert!(!content_type.contains("application/json"));
        let mut invalid_speed = completion_body();
        invalid_speed["speed"] = json!("bogus");
        let (status, _, _) = send(
            &app,
            request(
                Method::POST,
                "/api/v1/completions",
                "A",
                Some(invalid_speed),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        let malformed = Request::builder()
            .extension(crate::connection_metadata::loopback())
            .method(Method::POST)
            .uri("/api/v1/completions")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from("{"))
            .unwrap_or_else(|error| panic!("{error}"));
        let mut malformed = malformed;
        malformed.extensions_mut().insert(caller("A"));
        let (status, _, _) = send(&app, malformed).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let missing_type = Request::builder()
            .extension(crate::connection_metadata::loopback())
            .method(Method::POST)
            .uri("/api/v1/completions")
            .body(Body::from(completion_body().to_string()))
            .unwrap_or_else(|error| panic!("{error}"));
        let mut missing_type = missing_type;
        missing_type.extensions_mut().insert(caller("A"));
        let (status, _, _) = send(&app, missing_type).await;
        assert_eq!(status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
        assert!(
            llm.completions
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .is_empty()
        );
    }

    #[tokio::test]
    async fn structured_completion_forces_json_and_returns_output() {
        let (app, credentials, llm) = fixture(vec![provider("acme", vec![model("acme-large")])]);
        credentials.insert(
            &caller("A"),
            Credential {
                provider: "acme".to_owned(),
                secret: KEY.to_owned(),
                issue: None,
            },
        );
        *llm.completion_result
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = Some(Ok(Completion {
            response: json!({"model": {"provider": "acme", "model": "acme-large"}, "content": [], "finish_reason": "stop", "usage": {}}),
            output: Some(json!({"answer": 42})),
        }));
        let mut body = completion_body();
        body["stream"] = json!(true);
        body["schema"] = json!({"type": "object"});
        let (status, content_type, response) = send(
            &app,
            request(Method::POST, "/api/v1/completions", "A", Some(body)),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(content_type.contains("application/json"));
        let response: Value = serde_json::from_str(&response).unwrap_or(Value::Null);
        assert_eq!(response["output"], json!({"answer": 42}));
        let requests = llm
            .completions
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        assert_eq!(requests.len(), 1);
        assert_eq!(
            requests
                .first()
                .and_then(|request| request.structured_schema.as_ref()),
            Some(&json!({"type": "object"}))
        );
    }

    #[tokio::test]
    async fn duplicate_probe_selects_ready_offering_in_priority_order() {
        let mut low = provider("low", vec![model("shared")]);
        low.priority = 10;
        let mut high = provider("high", vec![model("shared")]);
        high.priority = 20;
        let (app, credentials, llm) = fixture(vec![low, high]);
        credentials.insert(
            &caller("A"),
            Credential {
                provider: "high".to_owned(),
                secret: KEY.to_owned(),
                issue: None,
            },
        );
        let (_, _, body) = send(
            &app,
            request(Method::POST, "/api/v1/models/shared/test", "A", None),
        )
        .await;
        let report: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
        assert_eq!(report["route"], "high/shared");
        assert_eq!(report["outcome"]["status"], "passed");
        assert_eq!(
            llm.probes
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .first()
                .map(|request| request.provider.as_str()),
            Some("high")
        );
        credentials.insert(
            &caller("A"),
            Credential {
                provider: "low".to_owned(),
                secret: KEY.to_owned(),
                issue: None,
            },
        );
        let (_, _, body) = send(
            &app,
            request(Method::POST, "/api/v1/models/shared/test", "A", None),
        )
        .await;
        let report: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
        assert_eq!(report["route"], "high/shared");
    }

    #[tokio::test]
    async fn known_low_entropy_credentials_are_redacted_at_response_boundaries() {
        let token = format!("ghp_{}", "a".repeat(36));
        assert!(entropy(&token) < 4.5);
        let (app, credentials, llm) = fixture(vec![provider("acme", vec![model("acme-large")])]);
        credentials.insert(
            &caller("A"),
            Credential {
                provider: "acme".to_owned(),
                secret: "**redacted**".to_owned(),
                issue: None,
            },
        );
        *llm.probe_result
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = Some(ProbeReport {
            route: Some("acme/acme-large".to_owned()),
            outcome: ProbeOutcome::Failed(LlmError {
                kind: "authentication".to_owned(),
                message: format!("rejected {token}"),
                provider: Some("acme".to_owned()),
                status: Some(401),
                provider_code: Some(token.clone()),
                retry: json!("none"),
                provider_retry_after_millis: None,
            }),
            latency_ms: 1,
            usage: TokenCounts::default(),
        });
        let (_, _, body) = send(
            &app,
            request(Method::POST, "/api/v1/models/acme-large/test", "A", None),
        )
        .await;
        assert!(!body.contains(&token));
        assert!(body.contains("REDACTED"));
        *llm.completion_result
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = Some(Err(LlmFailure {
            kind: "provider".to_owned(),
            message: format!("completion rejected {token}"),
        }));
        let (_, _, body) = send(
            &app,
            request(
                Method::POST,
                "/api/v1/completions",
                "A",
                Some(completion_body()),
            ),
        )
        .await;
        assert!(!body.contains(&token));
        assert!(body.contains("REDACTED"));
        *llm.events.lock().unwrap_or_else(|error| error.into_inner()) = vec![Err(LlmFailure {
            kind: "provider".to_owned(),
            message: format!("stream rejected {token}"),
        })];
        let mut streaming = completion_body();
        streaming["stream"] = json!(true);
        let (_, _, body) = send(
            &app,
            request(Method::POST, "/api/v1/completions", "A", Some(streaming)),
        )
        .await;
        assert!(!body.contains(&token));
        assert!(body.contains("REDACTED"));
    }

    #[tokio::test]
    async fn malformed_messages_and_tools_are_rejected_before_llm_calls() {
        let (app, credentials, llm) = fixture(vec![provider("acme", vec![model("acme-large")])]);
        credentials.insert(
            &caller("A"),
            Credential {
                provider: "acme".to_owned(),
                secret: KEY.to_owned(),
                issue: None,
            },
        );
        for body in [
            json!({"messages": [{}]}),
            json!({"messages": [{"role": "user", "content": [{}]}]}),
            json!({"messages": [message()], "tools": [{}]}),
            json!({"messages": [message()], "tools": [{"name": "lookup", "description": "Lookup", "kind": {}}]}),
        ] {
            let mut body = body;
            body["provider"] = json!("acme");
            body["model"] = json!("acme-large");
            let (status, _, _) = send(
                &app,
                request(Method::POST, "/api/v1/completions", "A", Some(body)),
            )
            .await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        }
        assert!(
            llm.completions
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .is_empty()
        );
        let mut valid = completion_body();
        valid["messages"] = json!([{"role": "user", "content": [{"type": "mystery", "x": 1}]}]);
        let (status, _, _) = send(
            &app,
            request(Method::POST, "/api/v1/completions", "A", Some(valid)),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            llm.completions
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .first()
                .map(|request| request.document["messages"].clone()),
            Some(json!([{"role": "user", "content": [{"type": "mystery", "x": 1}]}]))
        );
    }

    #[tokio::test]
    async fn priority_ties_use_provider_id_order() {
        let (app, credentials, llm) = fixture(vec![
            provider("zeta", vec![model("zeta-model")]),
            provider("alpha", vec![model("alpha-model")]),
        ]);
        for provider in ["zeta", "alpha"] {
            credentials.insert(
                &caller("A"),
                Credential {
                    provider: provider.to_owned(),
                    secret: KEY.to_owned(),
                    issue: None,
                },
            );
        }
        let (_, _, body) = send(&app, request(Method::GET, "/api/v1/providers", "A", None)).await;
        let list: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
        assert_eq!(list["data"][0]["id"], "alpha");
        assert_eq!(list["data"][1]["id"], "zeta");
        let mut completion = completion_body();
        completion["provider"] = Value::Null;
        completion["model"] = Value::Null;
        let (status, _, _) = send(
            &app,
            request(Method::POST, "/api/v1/completions", "A", Some(completion)),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            llm.completions
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .first()
                .map(|request| request.provider.as_str()),
            Some("alpha")
        );
    }

    #[tokio::test]
    async fn priority_controls_listing_probe_suite_and_default_completion() {
        let mut low = provider("low", vec![model("low-model")]);
        low.priority = 10;
        let mut high = provider("high", vec![model("high-model")]);
        high.priority = 30;
        let mut middle = provider("middle", vec![model("middle-model")]);
        middle.priority = 20;
        let (app, credentials, llm) = fixture(vec![low, middle, high]);
        for provider in ["low", "middle", "high"] {
            credentials.insert(
                &caller("A"),
                Credential {
                    provider: provider.to_owned(),
                    secret: KEY.to_owned(),
                    issue: None,
                },
            );
        }
        let (_, _, body) = send(&app, request(Method::GET, "/api/v1/providers", "A", None)).await;
        let list: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
        assert_eq!(
            list["data"].as_array().map(|rows| rows
                .iter()
                .map(|row| row["id"].as_str().unwrap_or(""))
                .collect::<Vec<_>>()),
            Some(vec!["high", "middle", "low"])
        );
        let (_, _, body) = send(&app, request(Method::GET, "/api/v1/models", "A", None)).await;
        let list: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
        assert_eq!(
            list["data"].as_array().map(|rows| rows
                .iter()
                .map(|row| row["provider"].as_str().unwrap_or(""))
                .collect::<Vec<_>>()),
            Some(vec!["high", "middle", "low"])
        );
        let mut completion = completion_body();
        completion["provider"] = Value::Null;
        completion["model"] = Value::Null;
        let (status, _, _) = send(
            &app,
            request(Method::POST, "/api/v1/completions", "A", Some(completion)),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            llm.completions
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .first()
                .map(|request| request.provider.as_str()),
            Some("high")
        );
        let (_, _, body) = send(
            &app,
            request(Method::POST, "/api/v1/providers/test", "A", None),
        )
        .await;
        let report: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
        assert_eq!(
            report["data"].as_array().map(|rows| rows
                .iter()
                .map(|row| row["provider"].as_str().unwrap_or(""))
                .collect::<Vec<_>>()),
            Some(vec!["high", "middle", "low"])
        );
    }

    #[tokio::test]
    async fn selection_errors_include_actual_provider_diagnostics() {
        let mut alpha = provider("alpha", vec![model("shared")]);
        alpha.default_model = None;
        let mut beta = provider("beta", vec![model("beta-model")]);
        beta.default_model = Some("beta-model".to_owned());
        let (app, _, _) = fixture(vec![alpha, beta]);
        let mut request_body = completion_body();
        request_body["provider"] = Value::Null;
        request_body["model"] = Value::Null;
        let (_, _, body) = send(
            &app,
            request(Method::POST, "/api/v1/completions", "A", Some(request_body)),
        )
        .await;
        let error: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
        assert!(
            error["errors"][0]["detail"]
                .as_str()
                .is_some_and(|detail| detail.contains("providers with defaults: [\"beta\"]"))
        );
        let mut request_body = completion_body();
        request_body["provider"] = Value::Null;
        request_body["model"] = json!("shared");
        let (_, _, body) = send(
            &app,
            request(Method::POST, "/api/v1/completions", "A", Some(request_body)),
        )
        .await;
        let error: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
        assert!(
            error["errors"][0]["detail"]
                .as_str()
                .is_some_and(|detail| detail.contains("available providers: [\"alpha\"]"))
        );
    }

    #[tokio::test]
    async fn pagination_clamps_zero_and_large_limits_and_offsets() {
        let (app, _, _) = fixture(vec![provider(
            "acme",
            vec![model("one"), model("two"), model("three")],
        )]);
        for (uri, expected_len, has_more) in [
            ("/api/v1/models?page[limit]=0", 1, true),
            ("/api/v1/models?page[limit]=500", 3, false),
            (
                "/api/v1/models?page[limit]=2&page[offset]=4294967295",
                0,
                false,
            ),
        ] {
            let (status, _, body) = send(&app, request(Method::GET, uri, "A", None)).await;
            assert_eq!(status, StatusCode::OK);
            let page: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
            assert_eq!(page["data"].as_array().map(Vec::len), Some(expected_len));
            assert_eq!(page["meta"]["has_more"], json!(has_more));
        }
    }

    #[tokio::test]
    async fn provider_suite_preserves_mixed_per_provider_results() {
        let (app, credentials, llm) = fixture(vec![
            provider("alpha", vec![model("alpha-probe")]),
            provider("zeta", vec![model("zeta-probe")]),
        ]);
        for provider in ["alpha", "zeta"] {
            credentials.insert(
                &caller("A"),
                Credential {
                    provider: provider.to_owned(),
                    secret: KEY.to_owned(),
                    issue: None,
                },
            );
        }
        llm.probe_results
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .insert(
                "alpha".to_owned(),
                ProbeReport {
                    route: Some("alpha/alpha-probe".to_owned()),
                    outcome: ProbeOutcome::Passed,
                    latency_ms: 1,
                    usage: TokenCounts::default(),
                },
            );
        llm.probe_results
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .insert(
                "zeta".to_owned(),
                ProbeReport {
                    route: Some("zeta/zeta-probe".to_owned()),
                    outcome: ProbeOutcome::Failed(LlmError {
                        kind: "provider".to_owned(),
                        message: "zeta failed".to_owned(),
                        provider: Some("zeta".to_owned()),
                        status: Some(500),
                        provider_code: None,
                        retry: json!("none"),
                        provider_retry_after_millis: None,
                    }),
                    latency_ms: 1,
                    usage: TokenCounts::default(),
                },
            );
        let (_, _, body) = send(
            &app,
            request(Method::POST, "/api/v1/providers/test", "A", None),
        )
        .await;
        let report: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
        assert_eq!(report["data"][0]["provider"], "alpha");
        assert_eq!(report["data"][0]["status"], "ok");
        assert_eq!(report["data"][1]["provider"], "zeta");
        assert_eq!(report["data"][1]["status"], "error");
        assert_eq!(report["data"][1]["error_message"], "zeta failed");
        assert_eq!(
            report["summary"],
            json!({"status": "error", "total": 2, "passed": 1, "failed": 1})
        );
    }

    #[test]
    fn operation_metadata_covers_all_six_routes() {
        assert_eq!(OPERATIONS.len(), 6);
        assert!(
            OPERATIONS
                .iter()
                .any(|operation| operation.path == "/api/v1/completions"
                    && operation.method == RouteMethod::Post)
        );
    }
}
