use std::fmt;
use std::sync::OnceLock;
use std::time::Duration;

use http::header;
use rig_reqwest::reqwest;
use serde_json::{Map, Value, json};

use crate::turn::FactoryError;
use crate::turn::models_dev;
use crate::turn::provider_endpoint::{
    is_safe_provider_base, post_responses, structured_user_agent,
};
use crate::turn::responses_wire::output_text;
use crate::turn::rig_boundary::anthropic_max_output_tokens;
use crate::turn::rig_http::RawReply;
use crate::turn::rig_http::once::MAX_ONCE_BODY_BYTES;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StructuredError {
    InvalidModelId(String),
    RetiredProvider { provider: String, model: String },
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
            Self::ProviderStatus(status) => write!(f, "Model provider returned HTTP {status}"),
            Self::InvalidResponse => f.write_str("Invalid response from model provider"),
        }
    }
}

impl std::error::Error for StructuredError {}

/// Matches the buffered-reply limits in `rig_http`: a structured completion
/// waits for headers after the whole generation, then reads the body.
const STRUCTURED_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const STRUCTURED_REQUEST_TIMEOUT: Duration = Duration::from_secs(720);
static STRUCTURED_CLIENT: OnceLock<reqwest::Client> = OnceLock::new();

fn build_structured_client(request_timeout: Duration) -> Result<reqwest::Client, reqwest::Error> {
    reqwest::Client::builder()
        .connect_timeout(STRUCTURED_CONNECT_TIMEOUT)
        .timeout(request_timeout)
        // A redirect would carry the API key header to another host.
        .redirect(reqwest::redirect::Policy::none())
        .build()
}

fn structured_client() -> Result<&'static reqwest::Client, StructuredError> {
    if let Some(client) = STRUCTURED_CLIENT.get() {
        return Ok(client);
    }
    let client = build_structured_client(STRUCTURED_REQUEST_TIMEOUT)
        .map_err(|_| StructuredError::ProviderFailed)?;
    Ok(STRUCTURED_CLIENT.get_or_init(|| client))
}

pub async fn structured_output_text(
    model: &str,
    system: &str,
    user: &str,
    schema: &Value,
) -> Result<Option<String>, StructuredError> {
    let (provider, model_id) = split_model_id(model)?;
    if provider == "scarlett" {
        return Err(StructuredError::RetiredProvider {
            provider: provider.to_owned(),
            model: model.to_owned(),
        });
    }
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
    let base_url = safe_provider_base(&base_url)?;
    let url = format!("{}/chat/completions", base_url.trim_end_matches('/'));
    let response = send_json(
        structured_client()?
            .post(url)
            .header(header::USER_AGENT, structured_user_agent(provider))
            .bearer_auth(api_key)
            .header(header::CONTENT_TYPE, "application/json")
            .body(serde_json::to_vec(body).unwrap_or_default()),
    )
    .await?;
    chat_content(&response)
}

/// Some chat-completions providers can return HTTP 200 carrying an error
/// envelope. Reject it as a malformed provider response so callers classify it
/// as a gateway failure instead of a schema problem or silent fallback. A truly
/// content-less 200 stays `Ok(None)` so goal_judge's inline fallback is unchanged.
fn chat_content(response: &Value) -> Result<Option<String>, StructuredError> {
    if response.get("error").is_some_and(|error| !error.is_null()) {
        return Err(StructuredError::InvalidResponse);
    }
    Ok(response["choices"][0]["message"]["content"]
        .as_str()
        .map(str::to_owned))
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
    let base_url = safe_provider_base(&base_url)?;
    let url = format!(
        "{}/{model_path}:generateContent",
        base_url.trim_end_matches('/')
    );
    let response = send_json(
        structured_client()?
            .post(url)
            .header(header::USER_AGENT, structured_user_agent("google"))
            .header("x-goog-api-key", api_key)
            .header(header::CONTENT_TYPE, "application/json")
            .body(serde_json::to_vec(&body).unwrap_or_default()),
    )
    .await?;
    gemini_text(&response)
}

fn gemini_text(response: &Value) -> Result<Option<String>, StructuredError> {
    if response["promptFeedback"]["blockReason"]
        .as_str()
        .is_some_and(|reason| !reason.is_empty() && reason != "BLOCK_REASON_UNSPECIFIED")
    {
        return Err(StructuredError::InvalidResponse);
    }
    let candidate = response["candidates"]
        .as_array()
        .and_then(|candidates| candidates.first())
        .ok_or(StructuredError::InvalidResponse)?;
    if candidate["finishReason"].as_str().is_some_and(|reason| {
        matches!(
            reason,
            "SAFETY" | "RECITATION" | "BLOCKLIST" | "PROHIBITED_CONTENT" | "SPII" | "IMAGE_SAFETY"
        )
    }) {
        return Err(StructuredError::InvalidResponse);
    }
    let parts = candidate["content"]["parts"]
        .as_array()
        .ok_or(StructuredError::InvalidResponse)?;
    let text: Vec<&str> = parts
        .iter()
        .filter(|part| part.get("thought").and_then(Value::as_bool) != Some(true))
        .filter_map(|part| part.get("text").and_then(Value::as_str))
        .collect();
    Ok((!text.is_empty()).then(|| text.concat()))
}

fn safe_provider_base(base: &str) -> Result<&str, StructuredError> {
    is_safe_provider_base(base)
        .then_some(base)
        .ok_or(StructuredError::ProviderFailed)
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
    let mut response = request
        .send()
        .await
        .map_err(|_| StructuredError::ProviderFailed)?;
    let status = response.status();
    if !status.is_success() {
        return Err(StructuredError::ProviderStatus(status.as_u16()));
    }
    let mut raw = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| StructuredError::ProviderFailed)?
    {
        if raw.len() + chunk.len() > MAX_ONCE_BODY_BYTES {
            return Err(StructuredError::ProviderFailed);
        }
        raw.extend_from_slice(&chunk);
    }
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
    let base_url = safe_provider_base(&base_url)?;
    let url = format!("{}/messages", base_url.trim_end_matches('/'));
    let response = send_json(
        structured_client()?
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
                out.entry("additionalProperties").or_insert(json!(false));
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
    fn openai_strict_schema_closes_every_object() {
        let schema = json!({"type":"object","properties":{
            "items":{"type":"array","items":{"type":"object","properties":{"name":{"type":"string"}}}},
            "open":{"type":"object","properties":{},"additionalProperties":{"type":"string"}}
        }});
        let strict = openai_strict_schema(&schema);
        assert_eq!(strict["additionalProperties"], false);
        assert_eq!(
            strict["properties"]["items"]["items"]["additionalProperties"],
            false
        );
        assert_eq!(
            strict["properties"]["open"]["additionalProperties"],
            json!({"type":"string"})
        );
        assert!(
            anthropic_schema(&schema)
                .get("additionalProperties")
                .is_none()
        );
    }

    #[tokio::test]
    async fn retired_scarlett_selection_is_rejected_before_request() {
        let error = structured_output_text("scarlett/model", "system", "user", &json!({}))
            .await
            .expect_err("retired providers must not be contacted");
        let expected = StructuredError::RetiredProvider {
            provider: "scarlett".to_owned(),
            model: "scarlett/model".to_owned(),
        };
        assert_eq!(error, expected);
        assert_eq!(
            unknown_provider_error("scarlett", "scarlett/model"),
            Some(expected)
        );
    }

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

    #[tokio::test]
    async fn redirects_are_not_followed_and_oversized_bodies_are_refused() -> Result<(), String> {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .map_err(|error| error.to_string())?;
        let address = listener.local_addr().map_err(|error| error.to_string())?;
        let size = MAX_ONCE_BODY_BYTES + 2;
        // Valid JSON, so only the size can make it fail.
        let oversized = format!("\"{}\"", "x".repeat(MAX_ONCE_BODY_BYTES));
        let replies = [
            format!(
                "HTTP/1.1 302 Found\r\nLocation: http://{address}/leak\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            ),
            format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {size}\r\nConnection: close\r\n\r\n{oversized}"
            ),
        ];
        let server = tokio::spawn(async move {
            for reply in replies {
                let Ok((mut stream, _)) = listener.accept().await else {
                    return;
                };
                let mut request = [0u8; 1024];
                let _ = stream.read(&mut request).await;
                let _ = stream.write_all(reply.as_bytes()).await;
            }
        });
        let client =
            build_structured_client(Duration::from_secs(5)).map_err(|error| error.to_string())?;
        let url = format!("http://{address}/");
        assert_eq!(
            send_json(client.post(&url)).await,
            Err(StructuredError::ProviderStatus(302))
        );
        assert_eq!(
            send_json(client.post(&url)).await,
            Err(StructuredError::ProviderFailed)
        );
        server.abort();
        Ok(())
    }

    #[tokio::test]
    async fn silent_provider_is_abandoned_at_the_request_timeout() -> Result<(), String> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .map_err(|error| error.to_string())?;
        let address = listener.local_addr().map_err(|error| error.to_string())?;
        // Accept connections and never answer them.
        let silent = tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((stream, _)) = listener.accept().await {
                held.push(stream);
            }
        });
        let client = build_structured_client(Duration::from_millis(200))
            .map_err(|error| error.to_string())?;
        let request = client.post(format!("http://{address}/chat/completions"));
        let outcome = tokio::time::timeout(Duration::from_secs(10), send_json(request))
            .await
            .map_err(|_| "the silent provider was not abandoned".to_owned())?;
        silent.abort();
        assert_eq!(outcome, Err(StructuredError::ProviderFailed));
        Ok(())
    }
}
