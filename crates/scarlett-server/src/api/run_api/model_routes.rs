#![forbid(unsafe_code)]

//! Reachability mount for the reviewed FB14 models/completions slice.
//!
//! The request/response contract lives in [`super::models`]; this module only
//! supplies the real server dependencies: the embedded provider registry as the
//! catalog, project-scoped decrypted credentials, project authentication, and
//! an HTTP [`LlmPort`](super::models::LlmPort) for OpenAI-compatible chat
//! completions providers.
//!
//! Callers identify the project with the `x-scarlett-project` header. Requests
//! still pass through the server's normal local-request gate; the header scopes
//! which project's credentials and model scope apply.

use std::sync::Arc;

use axum::extract::{Request, State};
use axum::http::{StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::Router;
use serde_json::json;

use super::super::{Original, ProjectReads, projects, request_auth};
use super::model_catalog::registry_catalog;
use super::model_credentials::StorageCredentials;
use super::model_completion::HttpLlm;
use super::models::{self, Caller, ModelsService};

pub const PROJECT_HEADER: &str = "x-scarlett-project";

#[derive(Clone)]
struct MountState {
    storage: Arc<ProjectReads>,
}

/// Models/completions router wired to the real catalog, credential storage and
/// HTTP LLM port, with project authentication applied to every route.
pub fn router(storage: ProjectReads) -> Router<Original> {
    let storage = Arc::new(storage);
    let models = service(Arc::clone(&storage));
    models::router(models.clone())
        .merge(super::classifiers::router(storage.pool.clone(), models.clone()))
        .merge(super::model_gateways::router(models))
        .layer(axum::middleware::from_fn_with_state(
            MountState { storage },
            project_caller,
        ))
        .with_state::<Original>(())
}

pub(super) fn service(storage: Arc<ProjectReads>) -> ModelsService {
    let catalog = registry_catalog();
    ModelsService::new(
        Arc::clone(&catalog),
        Arc::new(StorageCredentials::new(Arc::clone(&storage), Arc::clone(&catalog))),
        Arc::new(HttpLlm::new(storage, catalog)),
    )
}

async fn project_caller(
    State(state): State<MountState>,
    mut request: Request,
    next: Next,
) -> Response {
    let auth = match request_auth::resolve_request_auth(&request) {
        Ok(auth) => auth,
        Err(_) => {
            return error_response(StatusCode::UNAUTHORIZED, "Authentication required.");
        }
    };
    let project_id = request
        .headers()
        .get(PROJECT_HEADER)
        .and_then(|value| match value.to_str() {
            Ok(value) => Some(value),
            Err(_) => None,
        })
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned);
    let Some(project_id) = project_id else {
        return error_response(
            StatusCode::BAD_REQUEST,
            "x-scarlett-project header is required",
        );
    };
    match projects::get(&state.storage.pool, &auth.org_id, &project_id).await {
        Ok(Some(_)) => {}
        Ok(None) => {
            return error_response(StatusCode::NOT_FOUND, "Unknown project.");
        }
        Err(error) => {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                &format!("Failed to load project: {error}"),
            );
        }
    }
    let Ok(project_uuid) = uuid::Uuid::parse_str(&project_id) else {
        return error_response(StatusCode::BAD_REQUEST, "Invalid project id.");
    };
    let scope = super::super::contract::ProjectScope::new(auth.org_id.clone(), project_uuid);
    request.extensions_mut().insert(scope.clone());
    request.extensions_mut().insert(Caller {
        org_id: auth.org_id,
        user_id: auth.user_id,
        project_id,
        scope,
    });
    next.run(request).await
}

fn error_response(status: StatusCode, detail: &str) -> Response {
    (
        status,
        [(header::CONTENT_TYPE, "application/json")],
        json!({"error": detail}).to_string(),
    )
        .into_response()
}
