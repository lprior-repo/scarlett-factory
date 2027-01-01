use axum::http::{HeaderMap, StatusCode};
use serde_json::json;

use super::super::factory_request_auth::RequestAuth;
use super::{ProjectReads, native_json};

#[cfg(target_os = "linux")]
#[path = "factory-scarlett-api-workspace-native-fs.rs"]
mod native;
#[cfg(target_os = "linux")]
pub(super) use super::registrations::discovery;
#[cfg(target_os = "linux")]
pub(super) use native::detail;
#[cfg(target_os = "linux")]
pub(super) use native::failure;
#[cfg(target_os = "linux")]
pub(super) use native::handle;

#[cfg(not(target_os = "linux"))]
pub(super) async fn handle(
    _: &ProjectReads,
    _: &RequestAuth,
    _: &str,
    _: &str,
    request: axum::extract::Request,
) -> axum::response::Response {
    native_json(
        StatusCode::NOT_FOUND,
        json!({"error":"Not found"}),
        request.headers(),
    )
}

#[cfg(not(target_os = "linux"))]
pub(super) async fn discovery(
    _: &ProjectReads,
    _: &RequestAuth,
    headers: &HeaderMap,
) -> axum::response::Response {
    native_json(StatusCode::OK, json!({"workspaces": []}), headers)
}

#[cfg(not(target_os = "linux"))]
pub(super) async fn detail(
    _: &ProjectReads,
    _: &RequestAuth,
    _: &str,
    headers: &HeaderMap,
) -> axum::response::Response {
    not_configured(headers)
}

fn not_configured(headers: &HeaderMap) -> axum::response::Response {
    native_json(
        StatusCode::OK,
        json!({"isWorkspaceConfigured": false}),
        headers,
    )
}
