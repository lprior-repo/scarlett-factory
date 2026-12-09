use axum::{
    http::{HeaderMap, StatusCode},
    response::Response,
};
use serde_json::{Value, json};

use super::{ProjectReads, Registry, controller_not_found, native_json, session_not_started};
use crate::units::{
    factory_session_reads::{guarded_session_resource_with_live, reaches_resource},
    hono_decode_component,
};

const INTEGRATIONS: &[&str] = &["github", "gitlab"];

pub(super) async fn set_resource(
    storage: &ProjectReads,
    registry: &Registry,
    controller_id: &str,
    session_id: &str,
    body: Option<&Value>,
    headers: &HeaderMap,
) -> Response {
    let controller_id = hono_decode_component(controller_id);
    if controller_id != "code" {
        return native_json(
            StatusCode::NOT_FOUND,
            controller_not_found(&controller_id),
            headers,
        );
    }
    let session_id = hono_decode_component(session_id);
    let Some(new_resource) = body
        .and_then(Value::as_object)
        .and_then(|body| body.get("newResourceId"))
        .and_then(Value::as_str)
    else {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid request body","issues":[{"field":"newResourceId","message":"Invalid input: expected string, received undefined"}]}),
            headers,
        );
    };
    let live_resource = registry.resource_for(&session_id).await;
    match guarded_session_resource_with_live(
        &storage.pool,
        &session_id,
        INTEGRATIONS,
        live_resource.as_deref(),
    )
    .await
    {
        Ok(Some(_)) => {}
        Ok(None) => {
            return native_json(
                StatusCode::NOT_FOUND,
                session_not_started(&session_id),
                headers,
            );
        }
        Err(error) => {
            tracing::error!(%error, "controller resource authorization failed");
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Internal Server Error"}),
                headers,
            );
        }
    };
    let resource_exists = match reaches_resource(&storage.pool, new_resource, INTEGRATIONS).await {
        Ok(allowed) => allowed,
        Err(error) => {
            tracing::error!(%error, "controller resource authorization failed");
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Internal Server Error"}),
                headers,
            );
        }
    };
    if !resource_exists {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error":"Resource not found"}),
            headers,
        );
    }
    if registry
        .set_resource(&session_id, new_resource.to_owned())
        .await
    {
        return native_json(StatusCode::OK, json!({"ok":true}), headers);
    }
    native_json(
        StatusCode::NOT_FOUND,
        session_not_started(&session_id),
        headers,
    )
}
