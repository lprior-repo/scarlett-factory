use axum::http::{StatusCode, header};
use rig_reqwest::reqwest;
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
        let response = raw_provider_json(post_responses(body).await)?;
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
    let body = if provider == "deepseek" {
        deepseek_chat_body(model_id, system, user, schema)
    } else {
        json_schema_chat_body(model_id, system, user, schema)
    };
    post_chat_completions(&base_url, &api_key, &body).await
}

async fn post_chat_completions(
    base_url: &str,
    api_key: &str,
    body: &Value,
) -> Result<Option<String>, DispatchError> {
    let url = format!("{}/chat/completions", base_url.trim_end_matches('/'));
    let sent = reqwest::Client::new()
        .post(url)
        .bearer_auth(api_key)
        .header(header::CONTENT_TYPE, "application/json")
        .body(serde_json::to_vec(body).unwrap_or_default())
        .send()
        .await;
    let response = provider_json(Some(sent)).await?;
    Ok(response["choices"][0]["message"]["content"]
        .as_str()
        .map(str::to_owned))
}

const MASTRA_GATEWAY_DEFAULT_URL: &str = "https://gateway-api.mastra.ai";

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
    let body = openrouter_chat_body(model_id, system, user, schema);
    post_chat_completions(&base_url, api_key, &body).await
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
) -> Result<Option<String>, DispatchError> {
    let base_url =
        models_dev_base_url("google").unwrap_or_else(|| GOOGLE_DEFAULT_BASE_URL.to_owned());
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
    let sent = reqwest::Client::new()
        .post(url)
        .header("x-goog-api-key", api_key)
        .header(header::CONTENT_TYPE, "application/json")
        .body(serde_json::to_vec(&body).unwrap_or_default())
        .send()
        .await;
    let response = provider_json(Some(sent)).await?;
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

fn missing_provider_config(provider: &str, model: &str) -> DispatchError {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        format!("Could not find config for provider {provider} with model id {model}"),
    )
}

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

fn raw_provider_json(
    sent: Option<Result<factory_turn::rig_http::RawReply, factory_turn::FactoryError>>,
) -> Result<Value, DispatchError> {
    let response = match sent {
        Some(Ok(response)) if (200..300).contains(&response.status) => response,
        Some(Ok(response)) => {
            return Err((
                StatusCode::BAD_GATEWAY,
                format!("Model provider returned HTTP {}", response.status),
            ));
        }
        None | Some(Err(_)) => return Err(provider_failed()),
    };
    serde_json::from_slice(&response.body).map_err(|_| {
        (
            StatusCode::BAD_GATEWAY,
            "Invalid response from model provider".to_owned(),
        )
    })
}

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

fn models_dev_api_key(provider: &str, model: &str) -> Result<String, DispatchError> {
    let config =
        models_dev_provider(provider).ok_or_else(|| missing_provider_config(provider, model))?;
    let names = api_key_env_names(config);
    names
        .iter()
        .find_map(|name| std::env::var(name).ok().filter(|key| !key.is_empty()))
        .ok_or_else(|| missing_api_key(&names, model))
}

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

pub(super) fn unknown_provider_error(provider: &str, model: &str) -> Option<(StatusCode, String)> {
    models_dev_provider(provider).is_none().then(|| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Could not find config for provider {provider} with model id {model}"),
        )
    })
}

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

fn anthropic_text(response: &Value) -> Option<String> {
    let blocks = response.get("content")?.as_array()?;
    let text: Vec<&str> = blocks
        .iter()
        .filter(|block| block.get("type").and_then(Value::as_str) == Some("text"))
        .filter_map(|block| block.get("text").and_then(Value::as_str))
        .collect();
    (!text.is_empty()).then(|| text.concat())
}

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
