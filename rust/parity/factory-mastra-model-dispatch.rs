//! Native model dispatch shared by the agent and dataset handlers. A `provider/model` id maps to
//! the HTTP call mastra's model router makes for it: `openai` uses the Responses API, and other
//! `models.dev` providers use an OpenAI-compatible chat completions endpoint.

use axum::http::{StatusCode, header};
use serde_json::{Value, json};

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
    if provider == "anthropic" || provider == "gemini" {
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
