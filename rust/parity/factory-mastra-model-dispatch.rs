//! Native model dispatch shared by the agent and dataset handlers. A `provider/model` id maps to
//! the HTTP call mastra's model router makes for it: `openai` uses the Responses API, `anthropic`
//! and `google` their native APIs, `mastra/` ids the Mastra gateway, and other `models.dev`
//! providers an OpenAI-compatible chat completions endpoint.

use std::collections::BTreeMap;

use axum::http::StatusCode;
use factory_turn::FactoryError;
use factory_turn::provider::WireRequest;
use factory_turn::rig_http::{RawReply, RigHttp};
use rig_core::completion::CompletionRequest;
use rig_core::completion::message::Message as RigMessage;
use rig_core::operation::Completion;
use rig_core::providers::anthropic::AnthropicConfig;
use rig_core::providers::openai::{OpenAIConfig, wire::Chat};
use rig_core::wire::{Body, Encoded, Mode, Wire};
use serde_json::{Map, Value, json};

use super::factory_mastra_api_agent_generate::{output_text, post_responses};
use super::factory_mastra_api_agents::models_dev_provider;

type DispatchError = (StatusCode, String);

fn provider_failed() -> DispatchError {
    (
        StatusCode::BAD_GATEWAY,
        "Model provider request failed".to_owned(),
    )
}

/// Splits `provider/model` like mastra's model router.
pub(super) fn split_model_id(model: &str) -> Result<(&str, &str), DispatchError> {
    model
        .split_once('/')
        .filter(|(provider, id)| !provider.is_empty() && !id.is_empty())
        .ok_or_else(|| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                format!(
                    "Attempted to parse provider/model from {model} but this ID doesn't appear to contain a provider"
                ),
            )
        })
}

/// Sends one json_schema-constrained request and returns the text the model produced, if any.
pub(super) async fn structured_output_text(
    model: &str,
    system: &str,
    user: &str,
    schema: &Value,
) -> Result<Option<String>, DispatchError> {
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
        let response = provider_json(post_responses(body).await.ok_or_else(provider_failed)?)?;
        return Ok(output_text(&response).map(str::to_owned));
    }
    if provider == "mastra" {
        let api_key = std::env::var("MASTRA_GATEWAY_API_KEY")
            .ok()
            .filter(|key| !key.is_empty())
            .ok_or_else(|| missing_provider_config(provider, model))?;
        return mastra_gateway_text(model_id, system, user, schema, &api_key).await;
    }
    let api_key = models_dev_api_key(provider, model)?;
    if provider == "anthropic" {
        return anthropic_messages(model_id, system, user, schema, &api_key).await;
    }
    if provider == "google" {
        return gemini_generate_content(model_id, system, user, schema, &api_key).await;
    }
    let base_url = models_dev_base_url(provider).ok_or_else(provider_failed)?;
    let (body, user_agent) = if provider == "deepseek" {
        (
            deepseek_chat_body(model_id, system, user, schema),
            DEEPSEEK_USER_AGENT,
        )
    } else {
        (
            json_schema_chat_body(model_id, system, user, schema),
            OPENAI_COMPATIBLE_USER_AGENT,
        )
    };
    post_chat_completions(&base_url, &api_key, &body, user_agent).await
}

/// User agents the original `ai-sdk` packages send per route (fixture log `user-agent`; the
/// generic openai-compatible value is pinned by `@mastra/core` and has no fixture case yet).
const DEEPSEEK_USER_AGENT: &str =
    "mastra/1.87.0-alpha.12 ai-sdk-deepseek/3.0.77 ai-sdk-provider-utils/5.0.81 node.js/24";
const OPENAI_COMPATIBLE_USER_AGENT: &str = "mastra/1.87.0-alpha.12 ai-sdk/openai-compatible/2.0.88 ai-sdk/provider-utils/4.0.23 runtime/node.js/24";
const MASTRA_GATEWAY_USER_AGENT: &str =
    "mastra/1.87.0-alpha.12 ai-sdk/provider-utils/4.0.23 runtime/node.js/24";

/// POSTs a chat completions body and returns the first choice's message content, if any.
async fn post_chat_completions(
    base_url: &str,
    api_key: &str,
    body: &Value,
    user_agent: &str,
) -> Result<Option<String>, DispatchError> {
    let bearer = format!("Bearer {api_key}");
    let response = post_json(
        base_url,
        "/chat/completions".to_owned(),
        &[
            ("authorization", bearer.as_str()),
            ("content-type", "application/json"),
            ("user-agent", user_agent),
        ],
        body.clone(),
    )
    .await?;
    Ok(response["choices"][0]["message"]["content"]
        .as_str()
        .map(str::to_owned))
}

/// Default Mastra model gateway base url, used when `MASTRA_GATEWAY_URL` is unset.
const MASTRA_GATEWAY_DEFAULT_URL: &str = "https://gateway-api.mastra.ai";

/// Mastra's gateway: `mastra/<model>` posts to `<gateway>/v1/chat/completions` with the model id
/// after the prefix, authenticated by `MASTRA_GATEWAY_API_KEY`. A trailing `/v1` on the configured
/// gateway url is not doubled.
async fn mastra_gateway_text(
    model_id: &str,
    system: &str,
    user: &str,
    schema: &Value,
    api_key: &str,
) -> Result<Option<String>, DispatchError> {
    let gateway = std::env::var("MASTRA_GATEWAY_URL")
        .ok()
        .filter(|url| !url.is_empty())
        .unwrap_or_else(|| MASTRA_GATEWAY_DEFAULT_URL.to_owned());
    let gateway = gateway.trim_end_matches('/');
    let base_url = format!("{}/v1", gateway.strip_suffix("/v1").unwrap_or(gateway));
    let body = openrouter_chat_body(model_id, system, user, schema)?;
    post_chat_completions(&base_url, api_key, &body, MASTRA_GATEWAY_USER_AGENT).await
}

/// The OpenRouter-style body the Mastra gateway receives: the system prompt as a text part.
/// Encoded by rig-core's OpenAI chat wire, which writes the system prompt as a text part and the
/// user prompt as a string. The schema is passed through as built here; `output_schema` would have
/// rig rewrite it (it adds `additionalProperties: false`).
fn openrouter_chat_body(
    model_id: &str,
    system: &str,
    user: &str,
    schema: &Value,
) -> Result<Value, DispatchError> {
    // Only the encoded body is used, so the wire's credential is never sent.
    let wire = Chat::new(OpenAIConfig::new(""), model_id);
    let request = CompletionRequest::new(user)
        .preamble(system)
        .additional_params(
            json!({"response_format": {"type":"json_schema","json_schema":{
                "schema":openai_strict_schema(schema),
                "strict":true,
                "name":"response"
            }}}),
        );
    rig_body(&wire, request)
}

/// Encodes `request` on `wire` and returns the JSON body rig-core would send.
fn rig_body(
    wire: &impl Wire<Op = Completion, Payload = Encoded>,
    request: CompletionRequest,
) -> Result<Value, DispatchError> {
    let encoded = wire
        .encode(request, Mode::Unary)
        .map_err(|_| provider_failed())?;
    let (_parts, body) = encoded.request.into_parts();
    let Body::Bytes(bytes) = body else {
        return Err(provider_failed());
    };
    serde_json::from_slice(&bytes).map_err(|_| provider_failed())
}

/// Default `@ai-sdk/google` base url, used when `GOOGLE_BASE_URL` is unset.
const GOOGLE_DEFAULT_BASE_URL: &str = "https://generativelanguage.googleapis.com/v1beta";

/// `@ai-sdk/google` user agent (fixture log `user-agent` on `:generateContent`).
const GEMINI_USER_AGENT: &str =
    "mastra/1.87.0-alpha.12 ai-sdk/google/3.0.140 ai-sdk/provider-utils/4.0.67 runtime/node.js/24";

/// `@ai-sdk/google` generateContent: `x-goog-api-key` auth, the system prompt as
/// `systemInstruction`, and json output constrained by an OpenAPI-converted `responseSchema`.
async fn gemini_generate_content(
    model_id: &str,
    system: &str,
    user: &str,
    schema: &Value,
    api_key: &str,
) -> Result<Option<String>, DispatchError> {
    let base_url =
        models_dev_base_url("google").unwrap_or_else(|| GOOGLE_DEFAULT_BASE_URL.to_owned());
    let model_path = if model_id.contains('/') {
        model_id.to_owned()
    } else {
        format!("models/{model_id}")
    };
    // Built by hand: rig's Gemini wire adds `thought: false`, `safetySettings: null` and
    // `toolConfig: null`, and sends the system prompt as `systemInstruction.role: "model"`; the
    // original's `@ai-sdk/google` body has none of these, so rig's bytes would differ.
    let body = json!({
        "contents": [{"role":"user","parts":[{"text":user}]}],
        "systemInstruction": {"parts":[{"text":system}]},
        "generationConfig": {
            "responseMimeType": "application/json",
            "responseSchema": gemini_schema(schema)
        }
    });
    let response = post_json(
        &base_url,
        format!("/{model_path}:generateContent"),
        &[
            ("x-goog-api-key", api_key),
            ("content-type", "application/json"),
            ("user-agent", GEMINI_USER_AGENT),
        ],
        body,
    )
    .await?;
    Ok(gemini_text(&response))
}

/// Concatenates the non-thought text parts of the first generateContent candidate.
fn gemini_text(response: &Value) -> Option<String> {
    let parts = response["candidates"][0]["content"]["parts"].as_array()?;
    let text: Vec<&str> = parts
        .iter()
        .filter(|part| part.get("thought").and_then(Value::as_bool) != Some(true))
        .filter_map(|part| part.get("text").and_then(Value::as_str))
        .collect();
    (!text.is_empty()).then(|| text.concat())
}

/// `@ai-sdk/google`'s OpenAPI schema conversion: keeps the keywords Gemini accepts, converts
/// `properties`, `items` and combinators recursively, and drops the rest (`additionalProperties`,
/// `minItems`, `maxItems`).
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

/// The error mastra raises for a `provider/model` id whose provider has no usable config.
fn missing_provider_config(provider: &str, model: &str) -> DispatchError {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        format!("Could not find config for provider {provider} with model id {model}"),
    )
}

/// POSTs a JSON body to `path` under `base_url` through Rig's transport and parses the reply.
async fn post_json(
    base_url: &str,
    path: String,
    headers: &[(&str, &str)],
    body: Value,
) -> Result<Value, DispatchError> {
    let http = RigHttp::new(base_url.trim_end_matches('/')).map_err(|_| provider_failed())?;
    let request = WireRequest {
        path,
        headers: headers
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect::<BTreeMap<_, _>>(),
        body,
    };
    provider_json(http.send_raw(&request).await)
}

/// Reads a Rig-transport reply as JSON; a transport error or non-2xx status maps to the same 502
/// responses the original gives.
fn provider_json(sent: Result<RawReply, FactoryError>) -> Result<Value, DispatchError> {
    let response = match sent {
        Ok(response) if (200..300).contains(&response.status) => response,
        Ok(response) => {
            return Err((
                StatusCode::BAD_GATEWAY,
                format!("Model provider returned HTTP {}", response.status),
            ));
        }
        Err(_) => return Err(provider_failed()),
    };
    serde_json::from_slice(&response.body).map_err(|_| {
        (
            StatusCode::BAD_GATEWAY,
            "Invalid response from model provider".to_owned(),
        )
    })
}

/// The `apiKeyEnvVar` names of a models.dev provider config, in mastra's preference order.
fn api_key_env_names(config: &Value) -> Vec<&str> {
    match config.get("apiKeyEnvVar") {
        Some(Value::Array(names)) => names.iter().filter_map(Value::as_str).collect(),
        Some(Value::String(name)) => vec![name.as_str()],
        _ => Vec::new(),
    }
}

fn missing_api_key(names: &[&str], model: &str) -> DispatchError {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        format!(
            "Could not find API key process.env.{} for model id {model}",
            names.join(" or ")
        ),
    )
}

/// Mastra's `ModelsDevGateway.getApiKey`: the first non-empty env var in `apiKeyEnvVar` wins.
fn models_dev_api_key(provider: &str, model: &str) -> Result<String, DispatchError> {
    let config =
        models_dev_provider(provider).ok_or_else(|| missing_provider_config(provider, model))?;
    let names = api_key_env_names(config);
    names
        .iter()
        .find_map(|name| std::env::var(name).ok().filter(|key| !key.is_empty()))
        .ok_or_else(|| missing_api_key(&names, model))
}

/// The `getApiKey` failure for a models.dev provider whose key env vars are all unset. `None` when
/// the provider has no models.dev config or a key is present, so the caller must decide what
/// follows.
pub(super) fn missing_models_dev_api_key(
    provider: &str,
    model: &str,
) -> Option<(StatusCode, String)> {
    let names = api_key_env_names(models_dev_provider(provider)?);
    let any_set = names
        .iter()
        .any(|name| std::env::var(name).is_ok_and(|key| !key.is_empty()));
    (!any_set).then(|| missing_api_key(&names, model))
}

/// Mastra's `ModelsDevGateway.buildUrl`: `<PROVIDER>_BASE_URL` overrides the registry url.
fn models_dev_base_url(provider: &str) -> Option<String> {
    let env_name = format!(
        "{}_BASE_URL",
        provider.to_ascii_uppercase().replace('-', "_")
    );
    std::env::var(env_name)
        .ok()
        .filter(|url| !url.is_empty())
        .or_else(|| {
            models_dev_provider(provider)?
                .get("url")?
                .as_str()
                .map(str::to_owned)
        })
}

/// Mastra's `createDeepSeek` chat model has no json_schema support: it injects the schema into a
/// leading system message and asks for `json_object`.
/// Built by hand: the body has no json_schema, which rig's chat wire would not produce.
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

/// The json_schema chat completions body for openai-compatible models.
/// Built by hand: rig's chat wire writes the system prompt as a content-part array, while
/// `@ai-sdk/openai-compatible` sends it as a plain string, so rig's bytes would differ.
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

/// Default `@ai-sdk/anthropic` base url, used when the registry has none.
const ANTHROPIC_DEFAULT_BASE_URL: &str = "https://api.anthropic.com/v1";

/// `@ai-sdk/anthropic` user agent (fixture log `user-agent` on `/v1/messages`).
const ANTHROPIC_USER_AGENT: &str = "mastra/1.87.0-alpha.12 ai-sdk/anthropic/3.0.137 ai-sdk/provider-utils/4.0.67 runtime/node.js/24";

/// `@ai-sdk/anthropic` Messages API: `x-api-key` auth, the system prompt as a top-level field, and
/// json_schema output through `output_config.format`.
async fn anthropic_messages(
    model_id: &str,
    system: &str,
    user: &str,
    schema: &Value,
    api_key: &str,
) -> Result<Option<String>, DispatchError> {
    let max_tokens = anthropic_max_output_tokens(model_id).ok_or_else(provider_failed)?;
    let base_url =
        models_dev_base_url("anthropic").unwrap_or_else(|| ANTHROPIC_DEFAULT_BASE_URL.to_owned());
    let body = anthropic_body(model_id, system, user, schema, max_tokens)?;
    let response = post_json(
        &base_url,
        "/messages".to_owned(),
        &[
            ("x-api-key", api_key),
            ("anthropic-version", "2023-06-01"),
            ("content-type", "application/json"),
            ("user-agent", ANTHROPIC_USER_AGENT),
        ],
        body,
    )
    .await?;
    Ok(anthropic_text(&response))
}

/// The Messages body rig-core encodes for `@ai-sdk/anthropic`: the system prompt as a text block,
/// the user prompt as a text block, and the schema under `output_config.format`.
fn anthropic_body(
    model_id: &str,
    system: &str,
    user: &str,
    schema: &Value,
    max_tokens: u64,
) -> Result<Value, DispatchError> {
    let wire = AnthropicConfig::new("").completion(model_id);
    let request = CompletionRequest::new(RigMessage::user(user))
        .max_tokens(max_tokens)
        .preamble(system)
        .additional_params(json!({"output_config": {"format": {
            "type":"json_schema",
            "schema": anthropic_schema(schema)
        }}}));
    rig_body(&wire, request)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anthropic_body_is_the_messages_shape_the_original_sends() {
        let schema = json!({"type":"object","properties":{"a":{"type":"string"}},"required":["a"]});
        let body = anthropic_body("claude-x", "SYS", "USER", &schema, 8192);
        assert_eq!(
            body.ok(),
            Some(json!({
                "model": "claude-x",
                "max_tokens": 8192,
                "system": [{"type":"text","text":"SYS"}],
                "messages": [{"role":"user","content":[{"type":"text","text":"USER"}]}],
                "output_config": {"format": {
                    "type":"json_schema",
                    "schema": anthropic_schema(&schema)
                }}
            }))
        );
    }

    #[test]
    fn openrouter_body_is_the_chat_shape_the_gateway_receives() {
        let schema = json!({"type":"object","properties":{"a":{"type":"string"}},"required":["a"]});
        let body = openrouter_chat_body("gpt-x", "SYS", "USER", &schema);
        assert_eq!(
            body.ok(),
            Some(json!({
                "model": "gpt-x",
                "messages": [
                    {"role":"system","content":[{"type":"text","text":"SYS"}]},
                    {"role":"user","content":"USER"}
                ],
                "response_format": {"type":"json_schema","json_schema":{
                    "schema": openai_strict_schema(&schema),
                    "strict": true,
                    "name": "response"
                }}
            }))
        );
    }
}

/// Concatenates the `text` content blocks of a Messages API response.
fn anthropic_text(response: &Value) -> Option<String> {
    let blocks = response.get("content")?.as_array()?;
    let text: Vec<&str> = blocks
        .iter()
        .filter(|block| block.get("type").and_then(Value::as_str) == Some("text"))
        .filter_map(|block| block.get("text").and_then(Value::as_str))
        .collect();
    (!text.is_empty()).then(|| text.concat())
}

/// `@mastra/core`'s Claude `maxOutputTokens` capability table, matched in the same order.
pub(super) fn anthropic_max_output_tokens(model_id: &str) -> Option<u64> {
    const LIMITS: &[(&[&str], u64)] = &[
        (
            &[
                "claude-sonnet-5-5",
                "claude-opus-5-5",
                "claude-haiku-5-5",
                "claude-opus-5",
                "claude-fable-5-1",
                "claude-fable-5",
                "claude-opus-4-8",
                "claude-opus-4-7",
                "claude-sonnet-5",
                "claude-sonnet-4-6",
                "claude-opus-4-6",
            ],
            128_000,
        ),
        (
            &["claude-sonnet-4-5", "claude-opus-4-5", "claude-haiku-4-5"],
            64_000,
        ),
        (&["claude-opus-4-1"], 32_000),
        (&["claude-sonnet-4-"], 64_000),
        (&["claude-opus-4-"], 32_000),
        (&["claude-3-haiku"], 4_096),
    ];
    LIMITS
        .iter()
        .find(|(needles, _)| needles.iter().any(|needle| model_id.contains(needle)))
        .map(|(_, limit)| *limit)
}

/// `@mastra/schema-compat`'s dialects: how array length bounds reach the provider.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Dialect {
    /// Anthropic: bounds become a leading `constraints:` note; `required` is kept.
    Anthropic,
    /// OpenAI strict: bounds become a plain note; every property is required.
    OpenAiStrict,
}

/// Mirrors `@mastra/schema-compat`'s Anthropic layer: array length bounds are not sent as
/// keywords; they become a `constraints:` note on the array's description.
fn anthropic_schema(schema: &Value) -> Value {
    adapt_schema(schema, Dialect::Anthropic)
}

/// OpenAI strict json_schema: bounds become a note and `required` lists every property.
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

/// The length note for an array schema: `exact length N`, or the minimum and maximum parts; a
/// zero minimum is no constraint.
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
