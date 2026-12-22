use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use serde_json::json;

use super::factory_session_model_policy::{self, Address, Policy};
use super::{ProjectReads, QueryPairs, native_json};

pub(super) async fn session_policy(
    storage: &ProjectReads,
    registry: &super::factory_scarlett_api_agent_controller::Registry,
    local: bool,
    headers: &HeaderMap,
    pairs: &QueryPairs<'_>,
) -> Result<(Policy<'static>, Option<serde_json::Value>), Response> {
    let first = |name| {
        pairs
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_ref())
    };
    let resource = first("resourceId").unwrap_or_default();
    let thread = first("threadId").unwrap_or_default();
    let session = first("sessionId").unwrap_or(resource);
    if resource.is_empty() || thread.is_empty() || session.is_empty() {
        return Err(native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"invalid_session_context"}),
            headers,
        ));
    }
    if !local {
        return Err(native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error":"unauthorized"}),
            headers,
        ));
    }
    let address = Address {
        resource,
        thread,
        session,
    };
    let policy = resolve(storage, address, headers).await?;
    let metadata = registry
        .model_metadata(&storage.pool, address)
        .await
        .map_err(|error| {
            tracing::warn!(%error, "session model metadata lookup failed");
            native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"model_catalog_unavailable"}),
                headers,
            )
        })?;
    Ok((policy, metadata))
}

pub(super) async fn resolve(
    storage: &ProjectReads,
    address: Address<'_>,
    headers: &HeaderMap,
) -> Result<Policy<'static>, Response> {
    match factory_session_model_policy::resolve(
        &storage.pool,
        "local",
        address,
        storage.integrations,
    )
    .await
    {
        Ok(Some(policy)) => Ok(policy),
        Ok(None) => Err(native_json(
            StatusCode::FORBIDDEN,
            json!({"error":"session_model_policy_unavailable"}),
            headers,
        )),
        Err(error) => {
            tracing::warn!(%error, "session model policy lookup failed");
            Err(native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"model_catalog_unavailable"}),
                headers,
            ))
        }
    }
}

pub(super) fn unavailable(headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::NOT_IMPLEMENTED,
        json!({"error": "native_route_unavailable"}),
        headers,
    )
}
