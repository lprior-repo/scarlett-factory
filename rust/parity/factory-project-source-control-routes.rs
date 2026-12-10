use axum::Extension;
use axum::Router;
use axum::extract::{Path, Request, State};
use axum::response::Response;
use axum::routing::any;

use crate::original::{self, Original};

use super::{ProjectReads, local_mutation_request};

#[path = "factory-project-source-control-input.rs"]
mod input;
#[path = "factory-project-source-control.rs"]
mod source_control;

pub(in crate::units) fn router() -> Router<Original> {
    Router::new()
        .route(
            "/web/factory/projects/{id}/source-control-connections/{connection_id}",
            any(original::proxy).delete(delete_connection),
        )
        .route(
            "/web/factory/projects/{id}/source-control-connections/{connection_id}/repositories",
            any(original::proxy).post(link_repository),
        )
        .route(
            "/web/factory/projects/{id}/repositories/{project_repository_id}",
            any(original::proxy)
                .patch(patch_repository)
                .delete(delete_repository),
        )
}

fn native(storage: &ProjectReads, original: &Original, request: &Request) -> bool {
    storage.native_features
        && matches!(original, Original::Disabled)
        && local_mutation_request(request)
}

pub(in crate::units) async fn create_connection(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    Path(project_id): Path<String>,
    request: Request,
) -> Response {
    if !native(&storage, &original, &request) {
        return original::proxy(State(original), request).await;
    }
    source_control::create_connection(&storage, &project_id, request).await
}

async fn delete_connection(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    Path((project_id, connection_id)): Path<(String, String)>,
    request: Request,
) -> Response {
    if !native(&storage, &original, &request) {
        return original::proxy(State(original), request).await;
    }
    source_control::delete_connection(&storage, &project_id, &connection_id, request.headers())
        .await
}

async fn link_repository(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    Path((project_id, connection_id)): Path<(String, String)>,
    request: Request,
) -> Response {
    if !native(&storage, &original, &request) {
        return original::proxy(State(original), request).await;
    }
    match source_control::link_repository(&storage, &project_id, &connection_id, request).await {
        source_control::Outcome::Native(response) => response,
        source_control::Outcome::Delegate(request) => {
            original::proxy(State(original), request).await
        }
    }
}

async fn patch_repository(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    Path((project_id, link_id)): Path<(String, String)>,
    request: Request,
) -> Response {
    if !native(&storage, &original, &request) {
        return original::proxy(State(original), request).await;
    }
    source_control::patch_repository(&storage, &project_id, &link_id, request).await
}

async fn delete_repository(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    Path((project_id, link_id)): Path<(String, String)>,
    request: Request,
) -> Response {
    if !native(&storage, &original, &request) {
        return original::proxy(State(original), request).await;
    }
    source_control::delete_repository(&storage, &project_id, &link_id, request.headers()).await
}
