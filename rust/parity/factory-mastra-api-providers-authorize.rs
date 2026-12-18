use axum::{http::HeaderMap, http::StatusCode, response::Response};
use serde_json::Value;

use super::{ProviderRegistryConfig, configured_tool_provider, error};

pub(super) async fn dispatch(
    provider_id: &str,
    body: &Value,
    config: &ProviderRegistryConfig,
    headers: &HeaderMap,
) -> Response {
    let provider = match configured_tool_provider(config, provider_id, headers).await {
        Ok(provider) => provider,
        Err(response) => return response,
    };
    let Some(toolkit) = body.get("toolkit").and_then(Value::as_str) else {
        return error(StatusCode::BAD_REQUEST, "Invalid request body", headers);
    };
    let toolkit_is_registered = provider
        .get("toolkits")
        .and_then(|toolkits| toolkits.get("data"))
        .and_then(Value::as_array)
        .is_some_and(|toolkits| {
            toolkits.iter().any(|entry| {
                entry
                    .get("slug")
                    .or_else(|| entry.get("id"))
                    .and_then(Value::as_str)
                    == Some(toolkit)
            })
        });
    if !toolkit_is_registered {
        return error(
            StatusCode::BAD_REQUEST,
            &format!("Tool provider {provider_id} does not support toolkit {toolkit}"),
            headers,
        );
    }
    let scope = body
        .get("scope")
        .and_then(Value::as_str)
        .or_else(|| provider.get("defaultScope").and_then(Value::as_str))
        .unwrap_or("per-author");
    if scope == "caller-supplied" {
        return error(
            StatusCode::BAD_REQUEST,
            "Cannot authorize caller-supplied connection: request context has no resourceId",
            headers,
        );
    }
    error(
        StatusCode::NOT_IMPLEMENTED,
        &format!("Tool provider {provider_id} has no native authorization adapter configured"),
        headers,
    )
}
