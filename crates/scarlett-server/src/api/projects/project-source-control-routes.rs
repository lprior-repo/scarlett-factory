use axum::Extension;
use axum::Router;
use axum::extract::{Path, Request};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::any;
use serde_json::json;

use crate::original::Original;

use super::{ProjectReads, route_registry_api, local_mutation_request, native_json};

#[path = "project-source-control-input.rs"]
mod input;
#[path = "project-source-control.rs"]
mod source_control;

pub(in crate::units) fn router() -> Router<Original> {
    Router::new()
        .route(
            "/web/factory/projects/{id}/source-control-connections/{connection_id}",
            any(route_registry_api::fallback).delete(delete_connection),
        )
        .route(
            "/web/factory/projects/{id}/source-control-connections/{connection_id}/repositories",
            any(route_registry_api::fallback).post(link_repository),
        )
        .route(
            "/web/factory/projects/{id}/repositories/{project_repository_id}",
            any(route_registry_api::fallback)
                .patch(patch_repository)
                .delete(delete_repository),
        )
}

fn reject(storage: &ProjectReads, request: &Request) -> Option<Response> {
    if !local_mutation_request(request) {
        return Some(native_json(
            StatusCode::UNAUTHORIZED,
            json!({ "error": "unauthorized" }),
            request.headers(),
        ));
    }
    if !storage.native_features {
        return Some(native_json(
            StatusCode::NOT_IMPLEMENTED,
            json!({ "error": "native_route_unavailable" }),
            request.headers(),
        ));
    }
    None
}

async fn delete_connection(
    Extension(storage): Extension<ProjectReads>,
    Path((project_id, connection_id)): Path<(String, String)>,
    request: Request,
) -> Response {
    if let Some(response) = reject(&storage, &request) {
        return response;
    }
    source_control::delete_connection(&storage, &project_id, &connection_id, request.headers())
        .await
}

async fn link_repository(
    Extension(storage): Extension<ProjectReads>,
    Path((project_id, connection_id)): Path<(String, String)>,
    request: Request,
) -> Response {
    if let Some(response) = reject(&storage, &request) {
        return response;
    }
    source_control::link_repository(&storage, &project_id, &connection_id, request).await
}

async fn patch_repository(
    Extension(storage): Extension<ProjectReads>,
    Path((project_id, link_id)): Path<(String, String)>,
    request: Request,
) -> Response {
    if let Some(response) = reject(&storage, &request) {
        return response;
    }
    source_control::patch_repository(&storage, &project_id, &link_id, request).await
}

async fn delete_repository(
    Extension(storage): Extension<ProjectReads>,
    Path((project_id, link_id)): Path<(String, String)>,
    request: Request,
) -> Response {
    if let Some(response) = reject(&storage, &request) {
        return response;
    }
    source_control::delete_repository(&storage, &project_id, &link_id, request.headers()).await
}
