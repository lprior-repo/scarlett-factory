//! The local Factory project environment PATCH route.

use axum::body::to_bytes;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use serde_json::json;

use crate::original::{self, Original};

use super::factory_environment::{self, Write};
use super::{ProjectReads, factory_environment_patch_input, factory_projects, native_json};

pub(super) async fn handle(
    original: Original,
    storage: ProjectReads,
    id: &str,
    request: Request,
) -> Response {
    const LOCAL: &str = "local";
    const BODY_LIMIT: usize = 4_718_592;
    let response =
        |status, message, headers| native_json(status, json!({"error": message}), headers);
    let not_found = |headers| response(StatusCode::NOT_FOUND, "Project not found", headers);
    if !factory_projects::is_uuid(id) {
        return not_found(request.headers());
    }
    match factory_environment::exists(&storage.pool, LOCAL, id).await {
        Ok(true) => {}
        Ok(false) => return not_found(request.headers()),
        // The original handler returns an ordinary server failure on a storage
        // lookup exception; it does not delegate that request to another runtime.
        Err(error) => return internal(&error, request.headers()),
    }

    let (parts, body) = request.into_parts();
    let Ok(bytes) = to_bytes(body, BODY_LIMIT).await else {
        return response(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Request body too large",
            &parts.headers,
        );
    };
    let text = String::from_utf8_lossy(&bytes);
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    let Some(patch) = serde_json::from_str(text)
        .ok()
        .and_then(factory_environment_patch_input::parse)
    else {
        return response(
            StatusCode::BAD_REQUEST,
            "invalid_environment",
            &parts.headers,
        );
    };
    if patch.build_triggers {
        return response(StatusCode::BAD_REQUEST, "no_builds", &parts.headers);
    }
    match factory_environment::update(&storage.pool, LOCAL, id, storage.integrations, patch).await {
        Ok(Write::Native(body)) => native_json(StatusCode::OK, body, &parts.headers),
        Ok(Write::ProjectNotFound) => not_found(&parts.headers),
        Ok(Write::RepositoryNotFound) => response(
            StatusCode::NOT_FOUND,
            "Project repository not found",
            &parts.headers,
        ),
        Ok(Write::IncompleteReorder) => response(
            StatusCode::BAD_REQUEST,
            "invalid_environment",
            &parts.headers,
        ),
        Ok(Write::InvalidSettings(count)) => native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"invalid_environment", "issues":vec![json!({
                "message":"must NOT have additional properties", "path":[]
            }); count]}),
            &parts.headers,
        ),
        // Invalid stored settings cannot be merged into the Factory schema;
        // the shipped handler reports invalid_environment (environment/handlers.js:181-184).
        Ok(Write::UseOriginal) => response(
            StatusCode::BAD_REQUEST,
            "invalid_environment",
            &parts.headers,
        ),
        Err(error) => internal(&error, &parts.headers),
    }
}

fn internal(error: &sqlx::Error, headers: &HeaderMap) -> Response {
    eprintln!("Native project environment update failed: {error}");
    let message = error
        .as_database_error()
        .map_or("Internal server error", |error| error.message());
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error":"internal_error", "message":message}),
        headers,
    )
}
