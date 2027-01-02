use std::fmt;

use rig_core::completion::{CompletionRequest, CompletionResponse};
use rig_core::message::{Message, UserContent};
use rig_core::operation::Completion;
use rig_core::providers::anthropic::AnthropicConfig;
use rig_core::providers::anthropic::completion::CacheTtl;
use rig_core::providers::gemini::completion::GenerateContent;
use rig_core::providers::gemini::{BASE_URL as GEMINI_BASE_URL, GeminiConfig};
use rig_core::providers::openai::extension::PROMPT_CACHE_KEY;
use rig_core::providers::openai::responses_api::wire::Responses;
use rig_core::providers::openai::{OpenAIConfig, wire::DEEPSEEK};
use rig_core::schemars::Schema;
use rig_core::schemars::transform::{Transform, transform_subschemas};
use rig_core::wire::{Encoded, Mode, Wire, WireFrame, decode_reply};
use rig_reqwest::reqwest::Url;
use serde_json::{Value, json};

use crate::turn::models_dev;
use crate::turn::provider::WireRequest;
use crate::turn::provider_endpoint::{SCARLETT_USER_AGENT, WireEndpoint, is_safe_provider_base};
use crate::turn::rig_boundary::anthropic_max_output_tokens;
use crate::turn::rig_http::{RawReply, RigHttp};
use crate::turn::turn_wire::{
    STATIC_SYSTEM_CACHE_MIN_BYTES, WireKind, encode_request, static_system_cache_key,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StructuredError {
    InvalidModelId(String),
    RetiredProvider { provider: String, model: String },
    MissingConfig { provider: String, model: String },
    MissingApiKey { env: String, model: String },
    ProviderFailed,
    FundingRefused,
    ProviderStatus(u16),
    InvalidResponse,
}

impl StructuredError {
    pub fn is_gateway(&self) -> bool {
        matches!(
            self,
            Self::ProviderFailed | Self::ProviderStatus(_) | Self::InvalidResponse
        )
    }
}

impl fmt::Display for StructuredError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidModelId(model) => write!(
                f,
                "Attempted to parse provider/model from {model} but this ID doesn't appear to contain a provider"
            ),
            Self::RetiredProvider { provider, model } => {
                write!(f, "Provider {provider} is retired for model id {model}")
            }
            Self::MissingConfig { provider, model } => write!(
                f,
                "Could not find config for provider {provider} with model id {model}"
            ),
            Self::MissingApiKey { env, model } => write!(
                f,
                "Could not find API key process.env.{env} for model id {model}"
            ),
            Self::ProviderFailed => f.write_str("Model provider request failed"),
            Self::FundingRefused => f.write_str("Planner funding was refused"),
            Self::ProviderStatus(status) => write!(f, "Model provider returned HTTP {status}"),
            Self::InvalidResponse => f.write_str("Invalid response from model provider"),
        }
    }
}

impl std::error::Error for StructuredError {}

type StructuredResult<T> = Result<T, StructuredError>;

pub async fn structured_output_text(
    model: &str,
    system: &str,
    user: &str,
    schema: Value,
) -> Result<Option<String>, StructuredError> {
    structured_output(model, system, user, schema, None).await
}

pub(crate) async fn funded_structured_output(
    model: &str,
    system: &str,
    user: &str,
    schema: Value,
    funding: super::funded_http::CallFunding,
) -> StructuredResult<Option<String>> {
    structured_output(model, system, user, schema, Some(funding)).await
}

async fn structured_output(
    model: &str, system: &str, user: &str, schema: Value,
    funding: Option<super::funded_http::CallFunding>,
) -> StructuredResult<Option<String>> {
    let (provider, model_id) = split_model_id(model)?;
    if provider == "scarlett" {
        return Err(StructuredError::RetiredProvider {
            provider: provider.to_owned(),
            model: model.to_owned(),
        });
    }
    let (base, key) = endpoint(provider, model)?;
    let base = base.trim_end_matches('/');
    if !is_safe_provider_base(base) {
        return Err(StructuredError::ProviderFailed);
    }
    let origin = Url::parse(base)
        .map_err(|_| StructuredError::ProviderFailed)?
        .origin()
        .ascii_serialization();
    let http = RigHttp::with_pool_scope_no_redirects(origin, "structured", &key, provider)
        .map_err(|_| StructuredError::ProviderFailed)?;
    let http = match funding {
        Some(funding) => http.with_funding(funding),
        None => http,
    };
    let schema = Schema::try_from(schema).map_err(|_| StructuredError::InvalidResponse)?;
    let request = CompletionRequest::new(UserContent::text(user)).messages([Message::system(system)]);
    let kind = ProviderTarget {
        provider,
        base,
        key: &key,
        model: model_id,
    };
    dispatch(&http, kind, request, schema, system).await
}

fn endpoint(provider: &str, model: &str) -> StructuredResult<(String, String)> {
    if provider == "openai" {
        let kind = WireKind::OpenAi;
        let key = kind.api_key();
        let base = kind
            .configured_base()
            .map_err(|_| StructuredError::ProviderFailed)?;
        return if key.is_empty() {
            Err(StructuredError::ProviderFailed)
        } else {
            Ok((base, key))
        };
    }
    let key = models_dev_api_key(provider, model)?;
    let base = models_dev::base_url(provider).or_else(|| match provider {
        "google" => Some(GEMINI_BASE_URL.to_owned()),
        "anthropic" => Some(WireKind::Anthropic.default_base().to_owned()),
        _ => None,
    });
    Ok((base.ok_or(StructuredError::ProviderFailed)?, key))
}

struct ProviderTarget<'a> {
    provider: &'a str,
    base: &'a str,
    key: &'a str,
    model: &'a str,
}

async fn dispatch(
    http: &RigHttp,
    target: ProviderTarget<'_>,
    mut request: CompletionRequest,
    mut schema: Schema,
    system: &str,
) -> StructuredResult<Option<String>> {
    let ProviderTarget {
        provider,
        base,
        key,
        model,
    } = target;
    match provider {
        "google" => {
            let base = match base.strip_suffix("/v1beta") {
                Some(root) => root,
                None => base,
            };
            let wire = GenerateContent::new(GeminiConfig::new(key).with_base_url(base), model);
            complete(http, &wire, request.output_schema(schema), false).await
        }
        "anthropic" => {
            let max_tokens =
                anthropic_max_output_tokens(model).ok_or(StructuredError::ProviderFailed)?;
            let mut wire = AnthropicConfig::new(key).with_base_url(base).completion(model);
            if system.len() >= STATIC_SYSTEM_CACHE_MIN_BYTES {
                wire = wire.with_static_prefix_cache_ttl(CacheTtl::FiveMinutes);
            }
            ArrayBounds { depth: 0 }.transform(&mut schema);
            request = request.output_schema(schema).max_tokens(Some(max_tokens));
            complete(http, &wire, request, false).await
        }
        "openai" => {
            let wire = Responses::new(
                OpenAIConfig::new(key)
                    .with_base_url(base)
                    .with_system_instructions_as_messages(),
                model,
            );
            if let Some(key) = static_system_cache_key("scarlett-structured", [system]) {
                request = request.opt(PROMPT_CACHE_KEY, key);
            }
            ArrayBounds { depth: 0 }.transform(&mut schema);
            complete(http, &wire, request.output_schema(schema), false).await
        }
        _ => {
            let config = if provider == "deepseek" {
                request = request
                    .preamble(format!(
                        "Return JSON that conforms to the following schema: {}",
                        schema.as_value()
                    ))
                    .additional_params(json!({"response_format": {"type": "json_object"}}));
                OpenAIConfig::with_key(&DEEPSEEK, key)
            } else {
                ArrayBounds { depth: 0 }.transform(&mut schema);
                request = request.output_schema(schema);
                OpenAIConfig::new(key)
            };
            complete(http, &config.with_base_url(base).chat(model), request, true).await
        }
    }
}

async fn complete(
    http: &RigHttp,
    provider: &impl Wire<Op = Completion, Payload = Encoded, Frame = WireFrame>,
    request: CompletionRequest,
    reject_chat_error: bool,
) -> StructuredResult<Option<String>> {
    let mut wire = encode_request(provider, request.clone(), Mode::Unary, |body| {
        if reject_chat_error {
            flatten_system_messages(body);
        }
    })
        .map_err(|_| StructuredError::InvalidResponse)?;
    wire.headers
        .insert("user-agent".to_owned(), SCARLETT_USER_AGENT.to_owned());
    let receipt = send_receipt(http, &wire).await?;
    let reply = decode_reply(
        provider,
        &request,
        Mode::Unary,
        [WireFrame::Bytes(receipt.body.into())],
    )
    .map_err(|_| StructuredError::InvalidResponse)?;
    if reject_chat_error && reply.raw.get("error").is_some_and(|error| !error.is_null()) {
        return Err(StructuredError::InvalidResponse);
    }
    visible_text(reply)
}

fn flatten_system_messages(body: &mut Value) {
    let Some(messages) = body.get_mut("messages").and_then(Value::as_array_mut) else {
        return;
    };
    for message in messages {
        if message["role"] == "system"
            && let Some(text) = message["content"].as_array().and_then(|parts| match parts.as_slice() {
                [part] => part.get("text").and_then(Value::as_str),
                _ => None,
            })
        {
            message["content"] = Value::String(text.to_owned());
        }
    }
}

fn visible_text(reply: CompletionResponse) -> StructuredResult<Option<String>> {
    if reply.stop().is_failure() {
        return Err(StructuredError::InvalidResponse);
    }
    let text = reply.text();
    Ok((!text.is_empty()).then_some(text))
}

async fn send_receipt(http: &RigHttp, wire: &WireRequest) -> StructuredResult<RawReply> {
    let receipt = http
        .send_raw_with_admission(wire)
        .await
        .map_err(|_| StructuredError::FundingRefused)?
        .map_err(|_| StructuredError::ProviderFailed)?;
    if !(200..300).contains(&receipt.status) {
        return Err(StructuredError::ProviderStatus(receipt.status));
    }
    Ok(receipt)
}

struct ArrayBounds {
    depth: usize,
}

impl Transform for ArrayBounds {
    fn transform(&mut self, schema: &mut Schema) {
        if self.depth == 128 {
            *schema = Schema::from(true);
            return;
        }
        if let Some(fields) = schema.as_object_mut() {
            let min = fields
                .remove("minItems")
                .and_then(|n| n.as_u64())
                .filter(|n| *n > 0);
            let max = fields.remove("maxItems").and_then(|n| n.as_u64());
            let guidance = match (min, max) {
                (Some(min), Some(max)) if min == max => format!("Array length: exactly {min}."),
                (Some(min), Some(max)) => format!("Array length: at least {min}, at most {max}."),
                (Some(min), None) => format!("Array length: at least {min}."),
                (None, Some(max)) => format!("Array length: at most {max}."),
                (None, None) => String::new(),
            };
            if !guidance.is_empty() {
                let description = fields.entry("description").or_insert(Value::Null);
                *description = Value::String(match description.as_str() {
                    Some(previous) if !previous.is_empty() => format!("{previous}\n{guidance}"),
                    _ => guidance,
                });
            }
        }
        transform_subschemas(&mut Self { depth: self.depth + 1 }, schema);
    }
}

fn missing_config(provider: &str, model: &str) -> StructuredError {
    StructuredError::MissingConfig {
        provider: provider.to_owned(),
        model: model.to_owned(),
    }
}

fn split_model_id(model: &str) -> Result<(&str, &str), StructuredError> {
    model
        .split_once('/')
        .filter(|(provider, id)| !provider.is_empty() && !id.is_empty())
        .ok_or_else(|| StructuredError::InvalidModelId(model.to_owned()))
}

fn api_key_env_names(config: &Value) -> Vec<&str> {
    match config.get("apiKeyEnvVar") {
        Some(Value::Array(names)) => names.iter().filter_map(Value::as_str).collect(),
        Some(Value::String(name)) => vec![name.as_str()],
        _ => Vec::new(),
    }
}

fn missing_api_key(names: &[&str], model: &str) -> StructuredError {
    StructuredError::MissingApiKey {
        env: names.join(" or "),
        model: model.to_owned(),
    }
}

fn models_dev_api_key(provider: &str, model: &str) -> Result<String, StructuredError> {
    let config = models_dev::provider(provider).ok_or_else(|| missing_config(provider, model))?;
    let names = api_key_env_names(config);
    names
        .iter()
        .find_map(|name| match std::env::var(name) {
            Ok(key) if !key.is_empty() => Some(key),
            Ok(_) | Err(_) => None,
        })
        .ok_or_else(|| missing_api_key(&names, model))
}

pub fn missing_models_dev_api_key(provider: &str, model: &str) -> Option<StructuredError> {
    let names = api_key_env_names(models_dev::provider(provider)?);
    let any_set = names
        .iter()
        .any(|name| std::env::var(name).is_ok_and(|key| !key.is_empty()));
    (!any_set).then(|| missing_api_key(&names, model))
}

pub fn unknown_provider_error(provider: &str, model: &str) -> Option<StructuredError> {
    if provider == "scarlett" {
        return Some(StructuredError::RetiredProvider {
            provider: provider.to_owned(),
            model: model.to_owned(),
        });
    }
    models_dev::provider(provider)
        .is_none()
        .then(|| missing_config(provider, model))
}

#[cfg(test)]
#[path = "complete_structured_tests.rs"]
mod tests;
