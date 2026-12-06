//! Native HTTP shell for Scarlett's local Factory sandbox environment routes.

use axum::{
    Extension,
    body::{HttpBody, to_bytes},
    extract::{Path, Request, State, rejection::PathRejection},
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};

use crate::original::{self, Original};

use super::{
    ProjectReads, add_cors, factory_sandbox_env_input as input, factory_sandbox_env_read as read,
    factory_sandbox_env_store as store, local_mutation_request, native_json,
};

const LOCAL: &str = "local";
const BODY_LIMIT: usize = 4_718_592;

pub(super) async fn collection(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    let Ok(Path(id)) = path else {
        return project_not_found(request.headers());
    };
    if request.method() != Method::GET || !local_mutation_request(&request) {
        return original::proxy(State(original), request).await;
    }
    match read::get(&storage.pool, LOCAL, &id, storage.sandbox_env_key.is_some()).await {
        Ok(read::Read::NotFound) => project_not_found(request.headers()),
        Ok(read::Read::Native(body)) => reply(StatusCode::OK, body, request.headers()),
        // Route resolution errors are returned before no-store response wrapping
        // (sandbox-envs.js:19-49); never retry a failed storage read via proxy.
        Err(_) => storage_failed(request.headers()),
    }
}

pub(super) async fn named(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<(String, String)>, PathRejection>,
    request: Request,
) -> Response {
    let Ok(Path((project, name))) = path else {
        return original::proxy(State(original), request).await;
    };
    if !storage.cold_sandbox_env_writes
        || !matches!(
            *request.method(),
            Method::PUT | Method::PATCH | Method::DELETE
        )
        || !local_mutation_request(&request)
    {
        return original::proxy(State(original), request).await;
    }
    let (parts, body) = request.into_parts();
    let headers = &parts.headers;
    match read::project_exists(&storage.pool, LOCAL, &project).await {
        Ok(true) => (),
        Ok(false) => return project_not_found(headers),
        Err(_) => return storage_failed(headers),
    }
    if let Some(reason) = input::name_error(&name) {
        return reply(
            StatusCode::BAD_REQUEST,
            json!({ "error": "invalid_name", "message": format!("{name}: {reason}") }),
            headers,
        );
    }
    let scope = store::Scope {
        org: LOCAL,
        actor: LOCAL,
        project: &project,
        name: &name,
    };
    if parts.method == Method::DELETE {
        return mutate(&storage, scope, store::Command::Delete, headers).await;
    }
    let Some(key) = &storage.sandbox_env_key else {
        return reply(
            StatusCode::CONFLICT,
            json!({
                "error": "encryption_not_configured",
                "message": "Configure a credential encryption key before saving sandbox environment variables."
            }),
            headers,
        );
    };
    if !headers
        .get(header::CONTENT_TYPE)
        .is_some_and(|h| input::json_content_type(h.as_bytes()))
    {
        return reply(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            json!({ "error": "unsupported_media_type" }),
            headers,
        );
    }
    let too_large = || {
        reply(
            StatusCode::PAYLOAD_TOO_LARGE,
            json!({"error": "Request body too large"}),
            headers,
        )
    };
    if body
        .size_hint()
        .upper()
        .is_some_and(|n| n > BODY_LIMIT as u64)
    {
        return too_large();
    }
    let Ok(bytes) = to_bytes(body, BODY_LIMIT).await else {
        return too_large();
    };
    let text = String::from_utf8_lossy(&bytes);
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    let Ok(body) = serde_json::from_str::<Value>(text) else {
        return reply(
            StatusCode::BAD_REQUEST,
            json!({ "error": "invalid_body" }),
            headers,
        );
    };
    let (secret, applies) = match input::parse(&body, parts.method == Method::PUT) {
        Ok(payload) => payload,
        Err(message) => {
            return reply(
                StatusCode::BAD_REQUEST,
                json!({ "error": "invalid_sandbox_env", "message": message }),
                headers,
            );
        }
    };
    if let Some(secret) = secret {
        let Ok(encrypted) = key.encrypt(secret) else {
            return storage_failed(headers);
        };
        mutate(
            &storage,
            scope,
            store::Command::Set {
                encrypted: &encrypted,
                applies,
            },
            headers,
        )
        .await
    } else {
        mutate(&storage, scope, store::Command::Update(applies), headers).await
    }
}

async fn mutate(
    storage: &ProjectReads,
    scope: store::Scope<'_>,
    command: store::Command<'_>,
    headers: &HeaderMap,
) -> Response {
    use store::Outcome;
    match store::apply(&storage.pool, scope, command, headers).await {
        Ok(Outcome::Saved(env)) => reply(
            StatusCode::OK,
            json!({ "env": read::env_dto(env) }),
            headers,
        ),
        Ok(Outcome::Deleted) => {
            let mut response = StatusCode::NO_CONTENT.into_response();
            add_cors(headers, response.headers_mut());
            no_store(response)
        }
        Ok(Outcome::MissingVariable) => reply(
            StatusCode::NOT_FOUND,
            json!({ "error": "Variable not found", "message": "Variable not found." }),
            headers,
        ),
        Ok(Outcome::MissingProject) => project_not_found(headers),
        Err(_) => storage_failed(headers),
    }
}

fn project_not_found(headers: &HeaderMap) -> Response {
    reply(
        StatusCode::NOT_FOUND,
        json!({ "error": "Project not found" }),
        headers,
    )
}

fn storage_failed(headers: &HeaderMap) -> Response {
    eprintln!("Native sandbox environment storage or encryption failed");
    // Never hand a request to the original after a write may have committed.
    reply(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({ "error": "Internal server error" }),
        headers,
    )
}

fn reply(status: StatusCode, body: Value, headers: &HeaderMap) -> Response {
    no_store(native_json(status, body, headers))
}

fn no_store(mut response: Response) -> Response {
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}
