use axum::body::to_bytes;
use axum::extract::Request;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use serde_json::{Value, json};

use super::{ProjectReads, factory_source_control_settings_write as settings_write, native_json};

const LOCAL_ORG: &str = "local";
const BODY_LIMIT: usize = 4_718_592;

pub(super) async fn handle(
    storage: ProjectReads,
    repository_id: &str,
    request: Request,
) -> Response {
    if let Some(message) = super::factory_projects::pg_uuid_syntax_error(repository_id) {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"invalid_request","message":message}),
            request.headers(),
        );
    }
    let repository_id = match settings_write::lookup(&storage.pool, LOCAL_ORG, repository_id).await
    {
        Ok(settings_write::Lookup::Found(id)) => id,
        Ok(settings_write::Lookup::Conflict) => {
            return error(
                StatusCode::CONFLICT,
                "ambiguous_project_repository",
                request.headers(),
            );
        }
        Ok(settings_write::Lookup::NotFound) => return not_found(request.headers()),
        Err(error) => return internal(&error, request.headers()),
    };
    let (parts, body) = request.into_parts();
    let Ok(bytes) = to_bytes(body, BODY_LIMIT).await else {
        return error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Request body too large",
            &parts.headers,
        );
    };
    let Ok(value) = serde_json::from_slice::<Value>(&bytes) else {
        return error(StatusCode::BAD_REQUEST, "Invalid JSON body", &parts.headers);
    };
    let patch = match settings_write::parse_patch(value) {
        Ok(patch) => patch,
        Err(message) => return error(StatusCode::BAD_REQUEST, &message, &parts.headers),
    };
    match settings_write::update(&storage.pool, LOCAL_ORG, &repository_id, patch).await {
        Ok(settings_write::Write::Saved(body)) => native_json(StatusCode::OK, body, &parts.headers),
        Ok(settings_write::Write::NotFound) => not_found(&parts.headers),
        Err(error) => internal(&error, &parts.headers),
    }
}

fn not_found(headers: &HeaderMap) -> Response {
    error(
        StatusCode::NOT_FOUND,
        "project_repository_not_found",
        headers,
    )
}

fn error(status: StatusCode, message: &str, headers: &HeaderMap) -> Response {
    native_json(status, json!({"error": message}), headers)
}

fn internal(error: &sqlx::Error, headers: &HeaderMap) -> Response {
    tracing::error!("Native source-control settings write failed: {error}");
    let message = error
        .as_database_error()
        .map_or_else(|| error.to_string(), |cause| cause.message().to_owned());
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error":"internal_error", "message": message}),
        headers,
    )
}
