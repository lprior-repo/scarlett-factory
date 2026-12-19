use std::fmt;

use http::header;
use rig_reqwest::reqwest;
use serde_json::{Map, Value, json};

use crate::turn::FactoryError;
use crate::turn::models_dev;
use crate::turn::provider_endpoint::{post_responses, structured_user_agent};
use crate::turn::responses_wire::output_text;
use crate::turn::rig_boundary::anthropic_max_output_tokens;
use crate::turn::rig_http::RawReply;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StructuredError {
    InvalidModelId(String),
    MissingConfig { provider: String, model: String },
    MissingApiKey { env: String, model: String },
    ProviderFailed,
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
            Self::MissingConfig { provider, model } => write!(
                f,
                "Could not find config for provider {provider} with model id {model}"
            ),
            Self::MissingApiKey { env, model } => write!(
                f,
                "Could not find API key process.env.{env} for model id {model}"
            ),
            Self::ProviderFailed => f.write_str("Model provider request failed"),
            Self::ProviderStatus(status) => write!(f, "Model provider returned HTTP {status}"),
            Self::InvalidResponse => f.write_str("Invalid response from model provider"),
        }
    }
}

impl std::error::Error for StructuredError {}

pub async fn structured_output_text(
    model: &str,
    system: &str,
    user: &str,
    schema: &Value,
) -> Result<Option<String>, StructuredError> {
    let (provider, model_id) = split_model_id(model)?;
    if provider == "openai" {
        let body = json!({
            "model": model_id,
            "input": [
                {"role":"system","content":system},
                {"role":"user","content":[{"type":"input_text","text":user}]}
            ],
            "text": {"format": {
                "type":"json_schema",
                "strict":true,
                "name":"response",
                "schema":openai_strict_schema(schema)
            }}
        });
        let response = rig_json(post_responses(body).await)?;
        return Ok(output_text(&response).map(str::to_owned));
    }
    if provider == "mastra" {
        let api_key = std::env::var("MASTRA_GATEWAY_API_KEY")
            .ok()
            .filter(|key| !key.is_empty())
            .ok_or_else(|| missing_config(provider, model))?;
        return mastra_gateway_text(model_id, system, user, schema, &api_key).await;
    }
    let api_key = models_dev_api_key(provider, model)?;
    if provider == "anthropic" {
        return anthropic_messages(model_id, system, user, schema, &api_key).await;
    }
    if provider == "google" {
        return gemini_generate_content(model_id, system, user, schema, &api_key).await;
    }
    let base_url = models_dev::base_url(provider).ok_or(StructuredError::ProviderFailed)?;
    let body = if provider == "deepseek" {
        deepseek_chat_body(model_id, system, user, schema)
    } else {
        json_schema_chat_body(model_id, system, user, schema)
    };
    post_chat_completions(provider, &base_url, &api_key, &body).await
}

fn split_model_id(model: &str) -> Result<(&str, &str), StructuredError> {
    model
        .split_once('/')
        .filter(|(provider, id)| !provider.is_empty() && !id.is_empty())
        .ok_or_else(|| StructuredError::InvalidModelId(model.to_owned()))
}

async fn post_chat_completions(
    provider: &str,
    base_url: &str,
    api_key: &str,
    body: &Value,
) -> Result<Option<String>, StructuredError> {
    let url = format!("{}/chat/completions", base_url.trim_end_matches('/'));
    let response = send_json(
        reqwest::Client::new()
            .post(url)
            .header(header::USER_AGENT, structured_user_agent(provider))
            .bearer_auth(api_key)
            .header(header::CONTENT_TYPE, "application/json")
            .body(serde_json::to_vec(body).unwrap_or_default()),
    )
    .await?;
    chat_content(&response)
}

/// Gateways (OpenRouter via Mastra, DeepSeek upstreams) can return HTTP 200
/// carrying an error envelope. Reject it as a malformed provider response so
/// callers classify it as a gateway failure instead of a schema problem or a
/// silent fallback. A truly content-less 200 stays `Ok(None)` so goal_judge's
/// inline fallback is unchanged.
fn chat_content(response: &Value) -> Result<Option<String>, StructuredError> {
    if response.get("error").is_some_and(|error| !error.is_null()) {
        return Err(StructuredError::InvalidResponse);
    }
    Ok(response["choices"][0]["message"]["content"]
        .as_str()
        .map(str::to_owned))
}

async fn mastra_gateway_text(
    model_id: &str,
    system: &str,
    user: &str,
    schema: &Value,
    api_key: &str,
) -> Result<Option<String>, StructuredError> {
    let base_url = crate::turn::provider_endpoint::mastra_gateway_base()
        .map_err(|_| StructuredError::ProviderFailed)?;
    let body = openrouter_chat_body(model_id, system, user, schema);
    post_chat_completions("mastra", &base_url, api_key, &body).await
}

fn openrouter_chat_body(model_id: &str, system: &str, user: &str, schema: &Value) -> Value {
    json!({
        "model": model_id,
        "messages": [
            {"role":"system","content":[{"type":"text","text":system}]},
            {"role":"user","content":user}
        ],
        "response_format": {"type":"json_schema","json_schema":{
            "schema":openai_strict_schema(schema),
            "strict":true,
            "name":"response"
        }}
    })
}

const GOOGLE_DEFAULT_BASE_URL: &str = "https://generativelanguage.googleapis.com/v1beta";

async fn gemini_generate_content(
    model_id: &str,
    system: &str,
    user: &str,
    schema: &Value,
    api_key: &str,
) -> Result<Option<String>, StructuredError> {
    let base_url =
        models_dev::base_url("google").unwrap_or_else(|| GOOGLE_DEFAULT_BASE_URL.to_owned());
    let model_path = if model_id.contains('/') {
        model_id.to_owned()
    } else {
        format!("models/{model_id}")
    };
    let body = json!({
        "contents": [{"role":"user","parts":[{"text":user}]}],
        "systemInstruction": {"parts":[{"text":system}]},
        "generationConfig": {
            "responseMimeType": "application/json",
            "responseSchema": gemini_schema(schema)
        }
    });
    let url = format!(
        "{}/{model_path}:generateContent",
        base_url.trim_end_matches('/')
    );
    let response = send_json(
        reqwest::Client::new()
            .post(url)
            .header(header::USER_AGENT, structured_user_agent("google"))
            .header("x-goog-api-key", api_key)
            .header(header::CONTENT_TYPE, "application/json")
            .body(serde_json::to_vec(&body).unwrap_or_default()),
    )
    .await?;
    Ok(gemini_text(&response))
}

fn gemini_text(response: &Value) -> Option<String> {
    let parts = response["candidates"][0]["content"]["parts"].as_array()?;
    let text: Vec<&str> = parts
        .iter()
        .filter(|part| part.get("thought").and_then(Value::as_bool) != Some(true))
        .filter_map(|part| part.get("text").and_then(Value::as_str))
        .collect();
    (!text.is_empty()).then(|| text.concat())
}

fn gemini_schema(schema: &Value) -> Value {
    const KEPT: &[&str] = &[
        "description",
        "required",
        "format",
        "type",
        "enum",
        "const",
        "nullable",
    ];
    let Some(map) = schema.as_object() else {
        return schema.clone();
    };
    let mut out: Map<String, Value> = map
        .iter()
        .filter(|(key, _)| KEPT.contains(&key.as_str()))
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    if let Some(Value::Object(properties)) = map.get("properties") {
        let converted: Map<String, Value> = properties
            .iter()
            .map(|(key, value)| (key.clone(), gemini_schema(value)))
            .collect();
        out.insert("properties".to_owned(), Value::Object(converted));
    }
    if let Some(items) = map.get("items") {
        out.insert("items".to_owned(), gemini_schema(items));
    }
    for key in ["anyOf", "oneOf", "allOf"] {
        if let Some(Value::Array(list)) = map.get(key) {
            let converted = list.iter().map(gemini_schema).collect();
            out.insert(key.to_owned(), Value::Array(converted));
        }
    }
    Value::Object(out)
}

fn missing_config(provider: &str, model: &str) -> StructuredError {
    StructuredError::MissingConfig {
        provider: provider.to_owned(),
        model: model.to_owned(),
    }
}

async fn send_json(request: reqwest::RequestBuilder) -> Result<Value, StructuredError> {
    let response = request
        .send()
        .await
        .map_err(|_| StructuredError::ProviderFailed)?;
    let status = response.status();
    if !status.is_success() {
        return Err(StructuredError::ProviderStatus(status.as_u16()));
    }
    let raw = response
        .bytes()
        .await
        .map_err(|_| StructuredError::ProviderFailed)?;
    parse_body(&raw)
}

fn rig_json(sent: Option<Result<RawReply, FactoryError>>) -> Result<Value, StructuredError> {
    match sent {
        Some(Ok(reply)) if (200..300).contains(&reply.status) => parse_body(&reply.body),
        Some(Ok(reply)) => Err(StructuredError::ProviderStatus(reply.status)),
        None | Some(Err(_)) => Err(StructuredError::ProviderFailed),
    }
}

fn parse_body(raw: &[u8]) -> Result<Value, StructuredError> {
    serde_json::from_slice(raw).map_err(|_| StructuredError::InvalidResponse)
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
        .find_map(|name| std::env::var(name).ok().filter(|key| !key.is_empty()))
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
    models_dev::provider(provider)
        .is_none()
        .then(|| missing_config(provider, model))
}

fn deepseek_chat_body(model_id: &str, system: &str, user: &str, schema: &Value) -> Value {
    json!({
        "model": model_id,
        "messages": [
            {"role":"system","content":format!("Return JSON that conforms to the following schema: {schema}")},
            {"role":"system","content":system},
            {"role":"user","content":user}
        ],
        "response_format": {"type":"json_object"}
    })
}

fn json_schema_chat_body(model_id: &str, system: &str, user: &str, schema: &Value) -> Value {
    json!({
        "model": model_id,
        "messages": [
            {"role":"system","content":system},
            {"role":"user","content":user}
        ],
        "response_format": {"type":"json_schema","json_schema":{
            "schema":openai_strict_schema(schema),
            "strict":true,
            "name":"response"
        }}
    })
}

const ANTHROPIC_DEFAULT_BASE_URL: &str = "https://api.anthropic.com/v1";

async fn anthropic_messages(
    model_id: &str,
    system: &str,
    user: &str,
    schema: &Value,
    api_key: &str,
) -> Result<Option<String>, StructuredError> {
    let max_tokens =
        anthropic_max_output_tokens(model_id).ok_or(StructuredError::ProviderFailed)?;
    let base_url =
        models_dev::base_url("anthropic").unwrap_or_else(|| ANTHROPIC_DEFAULT_BASE_URL.to_owned());
    let body = json!({
        "model": model_id,
        "max_tokens": max_tokens,
        "system": [{"type":"text","text":system}],
        "messages": [{"role":"user","content":[{"type":"text","text":user}]}],
        "output_config": {"format": {
            "type":"json_schema",
            "schema": anthropic_schema(schema)
        }}
    });
    let url = format!("{}/messages", base_url.trim_end_matches('/'));
    let response = send_json(
        reqwest::Client::new()
            .post(url)
            .header(header::USER_AGENT, structured_user_agent("anthropic"))
            .header("x-api-key", api_key)
            .header("anthropic-version", "2023-06-01")
            .header(header::CONTENT_TYPE, "application/json")
            .body(serde_json::to_vec(&body).unwrap_or_default()),
    )
    .await?;
    Ok(anthropic_text(&response))
}

fn anthropic_text(response: &Value) -> Option<String> {
    let blocks = response.get("content")?.as_array()?;
    let text: Vec<&str> = blocks
        .iter()
        .filter(|block| block.get("type").and_then(Value::as_str) == Some("text"))
        .filter_map(|block| block.get("text").and_then(Value::as_str))
        .collect();
    (!text.is_empty()).then(|| text.concat())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Dialect {
    Anthropic,
    OpenAiStrict,
}

fn anthropic_schema(schema: &Value) -> Value {
    adapt_schema(schema, Dialect::Anthropic)
}

fn openai_strict_schema(schema: &Value) -> Value {
    adapt_schema(schema, Dialect::OpenAiStrict)
}

fn adapt_schema(schema: &Value, dialect: Dialect) -> Value {
    match schema {
        Value::Object(map) => {
            let mut out: Map<String, Value> = map
                .iter()
                .filter(|(key, _)| !matches!(key.as_str(), "minItems" | "maxItems"))
                .map(|(key, value)| (key.clone(), adapt_schema(value, dialect)))
                .collect();
            if let Some(note) = array_length_note(map, dialect) {
                let description = match map.get("description").and_then(Value::as_str) {
                    Some(existing) if !existing.is_empty() => format!("{existing}\n{note}"),
                    _ => note,
                };
                out.insert("description".to_owned(), json!(description));
            }
            if dialect == Dialect::OpenAiStrict
                && let Some(Value::Object(properties)) = map.get("properties")
            {
                out.insert(
                    "required".to_owned(),
                    json!(properties.keys().collect::<Vec<_>>()),
                );
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| adapt_schema(item, dialect))
                .collect(),
        ),
        other => other.clone(),
    }
}

fn array_length_note(map: &Map<String, Value>, dialect: Dialect) -> Option<String> {
    if map.get("type").and_then(Value::as_str) != Some("array") {
        return None;
    }
    let min = map
        .get("minItems")
        .and_then(Value::as_u64)
        .filter(|min| *min > 0);
    let max = map.get("maxItems").and_then(Value::as_u64);
    let parts: Vec<String> = match (min, max) {
        (Some(min), Some(max)) if min == max => vec![format!("exact length {min}")],
        (min, max) => min
            .map(|min| format!("minimum length {min}"))
            .into_iter()
            .chain(max.map(|max| format!("maximum length {max}")))
            .collect(),
    };
    (!parts.is_empty()).then(|| match dialect {
        Dialect::Anthropic => format!("constraints: {}", parts.join(", ")),
        Dialect::OpenAiStrict => parts.join(", "),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chat_content_rejects_200_error_envelope() {
        let body = json!({"error": {"message": "upstream timeout", "code": 504}});
        assert_eq!(chat_content(&body), Err(StructuredError::InvalidResponse));
    }

    #[test]
    fn chat_content_null_error_is_not_a_failure() {
        let body = json!({
            "choices": [{"message": {"content": "{\"items\":[]}"}}],
            "error": null
        });
        assert_eq!(chat_content(&body), Ok(Some("{\"items\":[]}".to_owned())));
    }

    #[test]
    fn chat_content_missing_text_stays_none_for_caller_fallback() {
        let body = json!({"choices": [{"message": {"content": null}}]});
        assert_eq!(chat_content(&body), Ok(None));
    }

    #[test]
    fn chat_content_extracts_string() {
        let body = json!({"choices": [{"message": {"content": "{\"items\":[]}"}}]});
        assert_eq!(chat_content(&body), Ok(Some("{\"items\":[]}".to_owned())));
    }
}
