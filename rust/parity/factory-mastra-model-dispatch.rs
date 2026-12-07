//! Native model dispatch shared by the agent and dataset handlers. A `provider/model` id maps to
//! the HTTP call mastra's model router makes for it: `openai` uses the Responses API, and other
//! `models.dev` providers use an OpenAI-compatible chat completions endpoint.

use axum::http::{StatusCode, header};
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
                "name":"structured_output",
                "schema":schema
            }}
        });
        let response = provider_json(post_responses(&body).await).await?;
        return Ok(output_text(&response).map(str::to_owned));
    }
    let api_key = models_dev_api_key(provider, model)?;
    if provider == "anthropic" {
        return anthropic_messages(model_id, system, user, schema, &api_key).await;
    }
    if provider == "gemini" {
        return Err(provider_failed());
    }
    let base_url = models_dev_base_url(provider).ok_or_else(provider_failed)?;
    let body = if provider == "deepseek" {
        deepseek_chat_body(model_id, system, user, schema)
    } else {
        json_schema_chat_body(model_id, system, user, schema)
    };
    let url = format!("{}/chat/completions", base_url.trim_end_matches('/'));
    let sent = reqwest::Client::new()
        .post(url)
        .bearer_auth(api_key)
        .header(header::CONTENT_TYPE, "application/json")
        .body(serde_json::to_vec(&body).unwrap_or_default())
        .send()
        .await;
    let response = provider_json(Some(sent)).await?;
    Ok(response["choices"][0]["message"]["content"]
        .as_str()
        .map(str::to_owned))
}

/// Reads a provider response as JSON; a missing base url, transport error, or non-2xx status
/// maps to the same 502 responses the original gives.
async fn provider_json(
    sent: Option<reqwest::Result<reqwest::Response>>,
) -> Result<Value, DispatchError> {
    let response = match sent {
        Some(Ok(response)) if response.status().is_success() => response,
        Some(Ok(response)) => {
            return Err((
                StatusCode::BAD_GATEWAY,
                format!(
                    "Model provider returned HTTP {}",
                    response.status().as_u16()
                ),
            ));
        }
        None | Some(Err(_)) => return Err(provider_failed()),
    };
    let raw = response.bytes().await.map_err(|_| provider_failed())?;
    serde_json::from_slice(&raw).map_err(|_| {
        (
            StatusCode::BAD_GATEWAY,
            "Invalid response from model provider".to_owned(),
        )
    })
}

/// Mastra's `ModelsDevGateway.getApiKey`: the first non-empty env var in `apiKeyEnvVar` wins.
fn models_dev_api_key(provider: &str, model: &str) -> Result<String, DispatchError> {
    let config = models_dev_provider(provider).ok_or_else(|| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Could not find config for provider {provider} with model id {model}"),
        )
    })?;
    let names: Vec<&str> = match config.get("apiKeyEnvVar") {
        Some(Value::Array(names)) => names.iter().filter_map(Value::as_str).collect(),
        Some(Value::String(name)) => vec![name.as_str()],
        _ => Vec::new(),
    };
    names
        .iter()
        .find_map(|name| std::env::var(name).ok().filter(|key| !key.is_empty()))
        .ok_or_else(|| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                format!(
                    "Could not find API key process.env.{} for model id {model}",
                    names.join(" or ")
                ),
            )
        })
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
fn json_schema_chat_body(model_id: &str, system: &str, user: &str, schema: &Value) -> Value {
    json!({
        "model": model_id,
        "messages": [
            {"role":"system","content":system},
            {"role":"user","content":user}
        ],
        "response_format": {"type":"json_schema","json_schema":{
            "name":"structured_output",
            "schema":schema,
            "strict":true
        }}
    })
}

/// Default `@ai-sdk/anthropic` base url, used when the registry has none.
const ANTHROPIC_DEFAULT_BASE_URL: &str = "https://api.anthropic.com/v1";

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
    let sent = reqwest::Client::new()
        .post(url)
        .header("x-api-key", api_key)
        .header("anthropic-version", "2023-06-01")
        .header(header::CONTENT_TYPE, "application/json")
        .body(serde_json::to_vec(&body).unwrap_or_default())
        .send()
        .await;
    let response = provider_json(Some(sent)).await?;
    Ok(anthropic_text(&response))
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
fn anthropic_max_output_tokens(model_id: &str) -> Option<u64> {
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

/// Mirrors `@mastra/schema-compat`'s Anthropic layer: array length bounds are not sent as
/// keywords; they become a `constraints:` note on the array's description.
fn anthropic_schema(schema: &Value) -> Value {
    match schema {
        Value::Object(map) => {
            let mut out: Map<String, Value> = map
                .iter()
                .map(|(key, value)| (key.clone(), anthropic_schema(value)))
                .collect();
            if map.get("type").and_then(Value::as_str) == Some("array") {
                out.remove("minItems");
                out.remove("maxItems");
                if let Some(note) = array_length_note(map) {
                    let description = match map.get("description").and_then(Value::as_str) {
                        Some(existing) if !existing.is_empty() => format!("{existing}\n{note}"),
                        _ => note,
                    };
                    out.insert("description".to_owned(), json!(description));
                }
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(items.iter().map(anthropic_schema).collect()),
        other => other.clone(),
    }
}

/// `constraints: exact length N` or the minimum/maximum parts; a zero minimum is no constraint.
fn array_length_note(map: &Map<String, Value>) -> Option<String> {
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
    (!parts.is_empty()).then(|| format!("constraints: {}", parts.join(", ")))
}
