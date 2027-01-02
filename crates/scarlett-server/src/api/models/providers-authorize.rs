use axum::{http::HeaderMap, http::StatusCode, response::Response};
use serde_json::Value;

use super::{ProviderRegistryConfig, RequestAuth, composio, configured_tool_provider, error};
use sqlx::PgPool;

pub(super) async fn dispatch(
    pool: &PgPool,
    auth: &RequestAuth,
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
    if !registered(&provider, toolkit) {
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
    if provider_id == "composio" {
        let Some(client) = &config.composio else {
            return composio::unconfigured(headers);
        };
        let Some(project) = auth.project_id else {
            return error(StatusCode::FORBIDDEN, "Project required", headers);
        };
        let link = composio::Authorization {
            org: &auth.org_id,
            project,
            owner: if scope == "shared" {
                "shared"
            } else {
                &auth.user_id
            },
            scope: if scope == "shared" {
                "shared"
            } else {
                "per-author"
            },
            toolkit,
            existing: body["connectionId"].as_str().filter(|id| !id.is_empty()),
            label: body["label"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty()),
            fields: body["config"].as_object().filter(|map| !map.is_empty()),
            shared: provider
                .get("sharedConnections")
                .filter(|v| scope == "shared" && v.is_object()),
        };
        return composio::respond(client.authorize(pool, link).await, headers);
    }
    error(
        StatusCode::NOT_IMPLEMENTED,
        &format!("Tool provider {provider_id} has no native authorization adapter configured"),
        headers,
    )
}

pub(super) fn registered(provider: &Value, toolkit: &str) -> bool {
    provider["toolkits"]["data"]
        .as_array()
        .is_some_and(|entries| {
            entries.iter().any(|entry| {
                entry
                    .get("slug")
                    .or_else(|| entry.get("id"))
                    .and_then(Value::as_str)
                    == Some(toolkit)
            })
        })
}
