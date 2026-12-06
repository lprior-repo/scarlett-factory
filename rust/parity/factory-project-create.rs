//! Local `POST /web/factory/projects`, matching the shipped project route and storage defaults.

use axum::Extension;
use axum::body::to_bytes;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use serde_json::{Value, json};

use crate::original::{self, Original};

use super::factory_intake_registry::seed_new_project;
use super::factory_project_patch::NewProject;
use super::{ProjectReads, factory_projects, native_json};

const LOCAL: &str = "local";
const BODY_LIMIT: usize = 4_718_592;

pub(super) async fn handle(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    request: Request,
) -> Response {
    // The shipped route validates this body and returns `invalid_project`
    // for unsupported inputs (routes/projects.js:335-358).
    // LocalFactoryAuth and method misses are resolved by the shared request
    // gate; comparison mode and disabled native features still use the shipped route.
    if !storage.native_features || !matches!(original, Original::Disabled) {
        return original::proxy(State(original), request).await;
    }
    let (parts, body) = request.into_parts();
    let headers = &parts.headers;
    let Ok(bytes) = to_bytes(body, BODY_LIMIT).await else {
        return native_json(
            StatusCode::PAYLOAD_TOO_LARGE,
            json!({"error":"Request body too large"}),
            headers,
        );
    };
    let text = String::from_utf8_lossy(&bytes);
    let input = serde_json::from_str::<Value>(text.strip_prefix('\u{feff}').unwrap_or(&text));
    let Some(input) = input.as_ref().ok().and_then(NewProject::parse) else {
        return invalid_project(headers);
    };
    match factory_projects::create(&storage.pool, LOCAL, LOCAL, input).await {
        Ok((project_id, body)) => {
            if let Err(error) = seed_new_project(&storage.pool, LOCAL, &project_id).await {
                eprintln!("[factory] could not store the boards of a new project: {error}");
            }
            native_json(StatusCode::CREATED, body, headers)
        }
        Err(error) => internal(error, headers),
    }
}

fn invalid_project(headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::BAD_REQUEST,
        json!({"error":"invalid_project"}),
        headers,
    )
}

fn internal(error: impl std::fmt::Display, headers: &HeaderMap) -> Response {
    eprintln!("Native project create failed: {error}");
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error":"Internal server error"}),
        headers,
    )
}
