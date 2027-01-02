use std::collections::BTreeMap;
use std::fmt;

use rig_core::completion::CompletionRequest;
use rig_core::completion::message::{Message as RigMessage, UserContent};
use rig_core::providers::openai::OpenAIConfig;
use rig_core::providers::openai::responses_api::wire::Responses;
use rig_core::wire::Mode;
use serde_json::{Map, Value, json};

use crate::turn::FactoryError;
use crate::turn::models_dev;
use crate::turn::provider::WireRequest;
use crate::turn::provider_endpoint::{
    is_safe_provider_base, post_responses, structured_user_agent,
};
use crate::turn::responses_wire::output_text;
use crate::turn::rig_boundary::anthropic_max_output_tokens;
use crate::turn::rig_http::{RawReply, RigHttp};
use crate::turn::turn_wire::{
    ANTHROPIC_VERSION, anthropic_wire, attach_anthropic_system_cache, encode_request,
    static_system_cache_key,
};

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

fn structured_http(
    base_url: &str,
    provider: &str,
    api_key: &str,
) -> Result<RigHttp, StructuredError> {
    RigHttp::with_pool_scope_no_redirects(
        base_url.trim_end_matches('/'),
        "structured",
        api_key,
        provider,
    )
    .map_err(|_| StructuredError::ProviderFailed)
}

async fn send_rig_json(http: &RigHttp, wire: &WireRequest) -> Result<Value, StructuredError> {
    rig_json(Some(http.send_raw(wire).await))
}

fn structured_headers(provider: &str, extra: &[(&str, &str)]) -> BTreeMap<String, String> {
    let mut headers = BTreeMap::from([
        ("user-agent".to_owned(), structured_user_agent(provider)),
        ("content-type".to_owned(), "application/json".to_owned()),
    ]);
    for (name, value) in extra {
        headers.insert((*name).to_owned(), (*value).to_owned());
    }
    headers
}

fn openai_responses_body(
    model_id: &str,
    system: &str,
    user: &str,
    schema: &Value,
) -> Result<Value, StructuredError> {
    let wire = Responses::new(
        OpenAIConfig::new("").with_system_instructions_as_messages(),
        model_id,
    );
    let request = CompletionRequest::new(UserContent::text(user))
        .messages([RigMessage::System {
            content: system.to_owned(),
        }])
        .output_schema(to_output_schema(adapt_schema(
            schema,
            Dialect::OpenAiStrict,
        )));
    let encoded = encode_request(&wire, request, Mode::Unary, |body| {
        // Strip rig-core's per-item wrapper and collapse the system text to a
        // plain string, matching the shape the hand-rolled body sent.
        if let Some(items) = body.get_mut("input").and_then(Value::as_array_mut) {
            for item in items {
                let Some(object) = item.as_object_mut() else {
                    continue;
                };
                object.remove("type");
                object.remove("id");
                object.remove("status");
                if object.get("role").and_then(Value::as_str) == Some("system")
                    && let Some(text) = object
                        .get("content")
                        .and_then(Value::as_array)
                        .and_then(|parts| parts.first())
                        .and_then(|part| part.get("text"))
                        .and_then(Value::as_str)
                {
                    object.insert("content".to_owned(), Value::String(text.to_owned()));
                }
            }
        }
        if let Some(key) = static_system_cache_key("scarlett-structured", [system]) {
            set_json_field(body, "prompt_cache_key", json!(key));
        }
    })
    .map_err(|_| StructuredError::InvalidResponse)?;
    Ok(encoded.body)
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
        let body = openai_responses_body(model_id, system, user, schema)?;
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
        json_schema_chat_body(model_id, system, user, schema)?
    };
    post_chat_completions(provider, &base_url, &api_key, body).await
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
    body: Value,
) -> Result<Option<String>, StructuredError> {
    let base_url = safe_provider_base(base_url)?;
    let http = structured_http(base_url, provider, api_key)?;
    let auth = format!("Bearer {api_key}");
    let wire = WireRequest {
        path: "/chat/completions".to_owned(),
        headers: structured_headers(provider, &[("authorization", auth.as_str())]),
        body,
    };
    let response = send_rig_json(&http, &wire).await?;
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
    Ok(response
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|choices| choices.first())
        .and_then(|choice| choice.get("message"))
        .and_then(|message| message.get("content"))
        .and_then(Value::as_str)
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
    let base_url = match models_dev::base_url("google") {
        Some(base_url) => base_url,
        None => GOOGLE_DEFAULT_BASE_URL.to_owned(),
    };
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
    let http = structured_http(safe_provider_base(&base_url)?, "google", api_key)?;
    let wire = WireRequest {
        path: format!("/{model_path}:generateContent"),
        headers: structured_headers("google", &[("x-goog-api-key", api_key)]),
        body,
    };
    let response = send_rig_json(&http, &wire).await?;
    gemini_text(&response)
}

fn gemini_text(response: &Value) -> Result<Option<String>, StructuredError> {
    if response
        .get("promptFeedback")
        .and_then(|feedback| feedback.get("blockReason"))
        .and_then(Value::as_str)
        .is_some_and(|reason| !reason.is_empty() && reason != "BLOCK_REASON_UNSPECIFIED")
    {
        return Err(StructuredError::InvalidResponse);
    }
    let candidate = response
        .get("candidates")
        .and_then(Value::as_array)
        .and_then(|candidates| candidates.first())
        .ok_or(StructuredError::InvalidResponse)?;
    if candidate
        .get("finishReason")
        .and_then(Value::as_str)
        .is_some_and(|reason| {
            matches!(
                reason,
                "SAFETY"
                    | "RECITATION"
                    | "BLOCKLIST"
                    | "PROHIBITED_CONTENT"
                    | "SPII"
                    | "IMAGE_SAFETY"
            )
        })
    {
        return Err(StructuredError::InvalidResponse);
    }
    let parts = candidate
        .get("content")
        .and_then(|content| content.get("parts"))
        .and_then(Value::as_array)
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
    const MAX_SCHEMA_DEPTH: usize = 128;
    gemini_schema_at(schema, 0, MAX_SCHEMA_DEPTH)
}

fn gemini_schema_at(schema: &Value, depth: usize, max_depth: usize) -> Value {
    if depth >= max_depth {
        return json!({"type": "object"});
    }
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
            .map(|(key, value)| (key.clone(), gemini_schema_at(value, depth + 1, max_depth)))
            .collect();
        out.insert("properties".to_owned(), Value::Object(converted));
    }
    if let Some(items) = map.get("items") {
        out.insert(
            "items".to_owned(),
            gemini_schema_at(items, depth + 1, max_depth),
        );
    }
    for key in ["anyOf", "oneOf", "allOf"] {
        if let Some(Value::Array(list)) = map.get(key) {
            let converted = list
                .iter()
                .map(|item| gemini_schema_at(item, depth + 1, max_depth))
                .collect();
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

fn json_schema_chat_body(
    model_id: &str,
    system: &str,
    user: &str,
    schema: &Value,
) -> Result<Value, StructuredError> {
    let wire = OpenAIConfig::new("").chat(model_id);
    let request = CompletionRequest::new(UserContent::text(user))
        .messages([RigMessage::System {
            content: system.to_owned(),
        }])
        .output_schema(to_output_schema(adapt_schema(
            schema,
            Dialect::OpenAiStrict,
        )));
    let encoded = encode_request(&wire, request, Mode::Unary, flatten_chat_text_content)
        .map_err(|_| StructuredError::InvalidResponse)?;
    Ok(encoded.body)
}

/// Collapses rig-core's text part arrays back to plain strings for `system`
/// and `user` messages, matching the hand-rolled chat body's shape.
fn flatten_chat_text_content(body: &mut Value) {
    let Some(messages) = body.get_mut("messages").and_then(Value::as_array_mut) else {
        return;
    };
    for message in messages.iter_mut() {
        let is_text_role = message
            .get("role")
            .and_then(Value::as_str)
            .is_some_and(|role| matches!(role, "system" | "user"));
        if !is_text_role || !message.get("content").is_some_and(Value::is_array) {
            continue;
        }
        let all_text = match message.get("content").and_then(Value::as_array) {
            Some(parts) => {
                !parts.is_empty()
                    && parts
                        .iter()
                        .all(|part| part.get("type").and_then(Value::as_str) == Some("text"))
            }
            None => continue,
        };
        if !all_text {
            continue;
        }
        let joined: String = match message.get("content").and_then(Value::as_array) {
            Some(parts) => parts
                .iter()
                .filter_map(|part| part.get("text").and_then(Value::as_str))
                .collect(),
            None => continue,
        };
        set_json_field(message, "content", json!(joined));
    }
}

const ANTHROPIC_DEFAULT_BASE_URL: &str = "https://api.anthropic.com/v1";

fn anthropic_messages_body(
    model_id: &str,
    max_tokens: u64,
    system: &str,
    user: &str,
    schema: &Value,
) -> Result<Value, StructuredError> {
    let wire = anthropic_wire("", false, model_id);
    let request = CompletionRequest::new(UserContent::text(user))
        .messages([RigMessage::System {
            content: system.to_owned(),
        }])
        .max_tokens(Some(max_tokens))
        .output_schema(to_output_schema(adapt_schema(schema, Dialect::Anthropic)));
    let encoded = encode_request(&wire, request, Mode::Unary, attach_anthropic_system_cache)
        .map_err(|_| StructuredError::InvalidResponse)?;
    Ok(encoded.body)
}

async fn anthropic_messages(
    model_id: &str,
    system: &str,
    user: &str,
    schema: &Value,
    api_key: &str,
) -> Result<Option<String>, StructuredError> {
    let max_tokens =
        anthropic_max_output_tokens(model_id).ok_or(StructuredError::ProviderFailed)?;
    let base_url = match models_dev::base_url("anthropic") {
        Some(base_url) => base_url,
        None => ANTHROPIC_DEFAULT_BASE_URL.to_owned(),
    };
    let body = anthropic_messages_body(model_id, max_tokens, system, user, schema)?;
    let http = structured_http(safe_provider_base(&base_url)?, "anthropic", api_key)?;
    let wire = WireRequest {
        path: "/messages".to_owned(),
        headers: structured_headers(
            "anthropic",
            &[
                ("x-api-key", api_key),
                ("anthropic-version", ANTHROPIC_VERSION),
            ],
        ),
        body,
    };
    let response = send_rig_json(&http, &wire).await?;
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

/// Converts an adapted JSON Schema into rig-core's `schemars::Schema` for
/// `CompletionRequest::output_schema`. rig-core re-exports schemars 1.2.3, so
/// no direct dependency is needed. A schema that is neither an object nor a
/// boolean falls back to a generic object shape, matching rig-core's own
/// degraded-schema behavior.
fn to_output_schema(schema: Value) -> rig_core::schemars::Schema {
    match rig_core::schemars::Schema::try_from(schema) {
        Ok(schema) => schema,
        Err(_) => fallback_output_schema(),
    }
}

fn fallback_output_schema() -> rig_core::schemars::Schema {
    match rig_core::schemars::Schema::try_from(json!({
        "type": "object",
        "properties": {"output": {"type": "string"}}
    })) {
        Ok(schema) => schema,
        Err(_) => rig_core::schemars::Schema::from(true),
    }
}

fn set_json_field(value: &mut Value, key: &str, new_value: Value) {
    if let Some(object) = value.as_object_mut() {
        *object.entry(key).or_insert(Value::Null) = new_value;
    }
}

fn adapt_schema(schema: &Value, dialect: Dialect) -> Value {
    const MAX_SCHEMA_DEPTH: usize = 128;
    adapt_schema_at(schema, dialect, 0, MAX_SCHEMA_DEPTH)
}

fn adapt_schema_at(schema: &Value, dialect: Dialect, depth: usize, max_depth: usize) -> Value {
    if depth >= max_depth {
        return json!({"type": "object"});
    }
    match schema {
        Value::Object(map) => {
            let mut out: Map<String, Value> = map
                .iter()
                .filter(|(key, _)| !matches!(key.as_str(), "minItems" | "maxItems"))
                .map(|(key, value)| {
                    (
                        key.clone(),
                        adapt_schema_at(value, dialect, depth + 1, max_depth),
                    )
                })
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
                .map(|item| adapt_schema_at(item, dialect, depth + 1, max_depth))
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
        let strict = adapt_schema(&schema, Dialect::OpenAiStrict);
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
            adapt_schema(&schema, Dialect::Anthropic)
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

    #[test]
    fn static_system_prompt_caching_applies_at_threshold_for_anthropic_and_openai()
    -> Result<(), StructuredError> {
        use crate::turn::turn_wire::STATIC_SYSTEM_CACHE_MIN_BYTES;

        let schema = json!({"type":"object","properties":{"ok":{"type":"boolean"}}});
        let short_system = "short system";
        let long_system = "rubric ".repeat(STATIC_SYSTEM_CACHE_MIN_BYTES / 7 + 1);

        let short_anthropic =
            anthropic_messages_body("claude-sonnet-4-6", 128_000, short_system, "u", &schema)?;
        assert!(short_anthropic["system"][0].get("cache_control").is_none());

        let long_anthropic =
            anthropic_messages_body("claude-sonnet-4-6", 128_000, &long_system, "u", &schema)?;
        assert_eq!(
            long_anthropic["system"][0]["cache_control"],
            json!({"type": "ephemeral"})
        );
        assert!(
            long_anthropic["messages"][0]["content"][0]
                .get("cache_control")
                .is_none()
        );

        let short_openai = openai_responses_body("gpt-5", short_system, "u", &schema)?;
        assert!(short_openai.get("prompt_cache_key").is_none());

        let long_openai = openai_responses_body("gpt-5", &long_system, "u", &schema)?;
        let key = long_openai["prompt_cache_key"]
            .as_str()
            .expect("long OpenAI system prompt must set prompt_cache_key");
        assert!(key.starts_with("scarlett-structured-"));
        assert!(key.len() <= 64);
        Ok(())
    }

    #[tokio::test]
    async fn redirects_are_not_followed_and_oversized_bodies_are_refused() -> Result<(), String> {
        use crate::turn::rig_http::once::MAX_ONCE_BODY_BYTES;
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
        let http = structured_http(&format!("http://{address}"), "test", "test-key")
            .map_err(|error| error.to_string())?;
        let wire = WireRequest {
            path: "/".to_owned(),
            headers: BTreeMap::new(),
            body: Value::Null,
        };
        assert_eq!(
            send_rig_json(&http, &wire).await,
            Err(StructuredError::ProviderStatus(302))
        );
        assert_eq!(
            send_rig_json(&http, &wire).await,
            Err(StructuredError::ProviderFailed)
        );
        server.abort();
        Ok(())
    }

    #[tokio::test]
    async fn silent_provider_is_abandoned_at_the_request_timeout() -> Result<(), String> {
        use std::time::Duration;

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
        let http = RigHttp::with_timeouts(
            format!("http://{address}"),
            Duration::from_secs(5),
            Duration::from_millis(200),
            Duration::from_millis(200),
        )
        .map_err(|error| error.to_string())?;
        let wire = WireRequest {
            path: "/chat/completions".to_owned(),
            headers: BTreeMap::new(),
            body: Value::Null,
        };
        let outcome = tokio::time::timeout(Duration::from_secs(10), send_rig_json(&http, &wire))
            .await
            .map_err(|_| "the silent provider was not abandoned".to_owned())?;
        silent.abort();
        assert_eq!(outcome, Err(StructuredError::ProviderFailed));
        Ok(())
    }
}
