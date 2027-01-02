use axum::Extension;
use axum::Router;
use axum::extract::rejection::PathRejection;
use axum::extract::{Path, State};
use axum::http::Method;
use axum::middleware::{Next, from_fn_with_state};
use axum::routing::any;
use serde_json::json;

use super::*;

#[path = "spec-trace.rs"]
mod spec_trace;

pub(super) fn router(original: Original) -> Router<Original> {
    Router::new()
        .route("/web/factory/projects/{id}/spec-trace", axum::routing::get(spec_trace::read).post(spec_trace::record))
        .route(
            "/web/factory/projects/{id}/boards",
            any(boards_or_original).post(board_create::handle),
        )
        .route(
            "/web/factory/projects/{id}/boards/{board_key}",
            any(boards_or_original).patch(board_replace::handle),
        )
        .route(
            "/web/factory/projects/{id}/boards/{board_key}/reset",
            any(route_registry_api::fallback).post(board_replace::handle),
        )
        .route(
            "/web/factory/projects/{id}/boards/{board_key}/phases",
            any(board_phases_or_original),
        )
        .route_layer(from_fn_with_state(original, match_board_path))
}

async fn match_board_path(
    State(original): State<Original>,
    request: Request,
    next: Next,
) -> Response {
    if !request
        .uri()
        .path()
        .as_bytes()
        .windows(2)
        .any(|pair| pair == b"//")
    {
        return next.run(request).await;
    }
    let plain_miss = local_mutation_request(&request)
        && match *request.method() {
            Method::GET => explicitly_accepts_json(request.headers()),
            Method::POST | Method::PATCH | Method::DELETE => true,
            _ => false,
        };
    if !plain_miss {
        return route_registry_api::fallback(State(original), request).await;
    }
    let mut response = (
        StatusCode::NOT_FOUND,
        [(header::CONTENT_TYPE, "text/plain; charset=UTF-8")],
        "404 Not Found",
    )
        .into_response();
    add_cors(request.headers(), response.headers_mut());
    response
}

pub(super) fn mutation_error(
    operation: &str,
    error: impl std::fmt::Display,
    body: serde_json::Value,
    headers: &HeaderMap,
) -> Response {
    tracing::error!("Native board {operation} failed: {error}");
    native_json(StatusCode::INTERNAL_SERVER_ERROR, body, headers)
}

pub(super) fn mutation_internal_error(
    operation: &str,
    message: &str,
    headers: &HeaderMap,
) -> Response {
    mutation_error(
        operation,
        message,
        json!({"error":"internal_error","message":message}),
        headers,
    )
}
pub(super) fn mutation_board_response<E>(
    result: Result<board_reads::BoardRead, E>,
    success_status: StatusCode,
    headers: &HeaderMap,
    project_not_found: impl FnOnce(&HeaderMap) -> Response,
    failure: impl FnOnce(E, &HeaderMap) -> Response,
) -> Response {
    match result {
        Ok(board_reads::BoardRead::Native(body)) => {
            native_json(success_status, body, headers)
        }
        Ok(board_reads::BoardRead::BoardNotFound(body)) => {
            native_json(StatusCode::NOT_FOUND, body, headers)
        }
        Ok(board_reads::BoardRead::ProjectNotFound) => project_not_found(headers),
        Err(error) => failure(error, headers),
    }
}

pub(super) fn explicitly_accepts_json(headers: &HeaderMap) -> bool {
    let mut values = headers
        .get_all(header::ACCEPT)
        .iter()
        .map(|value| value.to_str());
    let Some(Ok(first)) = values.next() else {
        return false;
    };
    let Some(second) = values.next() else {
        return accepts_json_media_range(first);
    };
    let mut combined = first.to_owned();
    for value in std::iter::once(second).chain(values) {
        let Ok(value) = value else { return false };
        combined.push(',');
        combined.push_str(value);
    }
    accepts_json_media_range(&combined)
}

fn accepts_json_media_range(value: &str) -> bool {
    split_unquoted(value, ',').any(|range| {
        let mut parts = split_unquoted(range, ';');
        parts.next().is_some_and(|media| {
            media
                .trim_matches(factory_js_text::is_whitespace)
                .eq_ignore_ascii_case("application/json")
        }) && parts
            .find_map(|param| {
                let param = param.trim_matches(factory_js_text::is_whitespace);
                param
                    .get(..2)
                    .filter(|prefix| prefix.eq_ignore_ascii_case("q="))
                    .map(|_| &param[2..])
            })
            .is_none_or(positive_or_unparseable_quality)
    })
}

fn split_unquoted(text: &str, delimiter: char) -> impl Iterator<Item = &str> {
    let (mut quoted, mut escaped) = (false, false);
    text.split(move |ch| {
        if std::mem::take(&mut escaped) {
            return false;
        }
        match ch {
            '\\' if quoted => escaped = true,
            '"' => quoted = !quoted,
            _ => {}
        }
        !quoted && ch == delimiter
    })
}

fn positive_or_unparseable_quality(value: &str) -> bool {
    let value = value.trim_start_matches(factory_js_text::is_whitespace);
    let unsigned = value.strip_prefix(['+', '-']).unwrap_or(value);
    let digits = |ch: char| ch.is_ascii_digit();
    let after_integer = unsigned.trim_start_matches(digits);
    let after_mantissa = after_integer
        .strip_prefix('.')
        .map_or(after_integer, |fraction| {
            fraction.trim_start_matches(digits)
        });
    let rest = after_mantissa
        .strip_prefix(['e', 'E'])
        .map_or(after_mantissa, |exponent| {
            let exponent = exponent.strip_prefix(['+', '-']).unwrap_or(exponent);
            let tail = exponent.trim_start_matches(digits);
            if exponent == tail {
                after_mantissa
            } else {
                tail
            }
        });
    value[..value.len() - rest.len()]
        .parse::<f64>()
        .map_or(true, |q| q > 0.0)
}

async fn boards_or_original(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<BoardPath>, PathRejection>,
    request: Request,
) -> Response {
    if request.method() == Method::DELETE {
        if !local_mutation_request(&request) {
            return native_json(
                StatusCode::UNAUTHORIZED,
                json!({"error": "unauthorized"}),
                request.headers(),
            );
        }
        let Ok(Path(BoardPath {
            id,
            board_key: Some(key),
        })) = path
        else {
            return route_registry_api::fallback(State(original), request).await;
        };
        return board_delete::handle(&storage.pool, &id, &key, original, request).await;
    }
    if request.method() != Method::GET {
        return route_registry_api::fallback(State(original), request).await;
    }
    if !plain_loopback_request(&request) {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error": "unauthorized"}),
            request.headers(),
        );
    }
    let Ok(Path(BoardPath { id, board_key })) = path else {
        return route_registry_api::fallback(State(original), request).await;
    };
    use board_reads::BoardRead;
    match board_reads::get(&storage.pool, "local", &id, board_key.as_deref()).await {
        Ok(BoardRead::Native(body)) => native_json(StatusCode::OK, body, request.headers()),
        Ok(BoardRead::ProjectNotFound) => native_json(
            StatusCode::NOT_FOUND,
            json!({"error": "Project not found"}),
            request.headers(),
        ),
        Ok(BoardRead::BoardNotFound(body)) => {
            native_json(StatusCode::NOT_FOUND, body, request.headers())
        }
        Err(error) => {
            tracing::error!("Native board read failed: {error}");
            native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error": "internal_error", "message": error.to_string()}),
                request.headers(),
            )
        }
    }
}

async fn board_phases_or_original(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<BoardPath>, PathRejection>,
    request: Request,
) -> Response {
    use board_phases::BoardPhasesRead as Read;

    if request.method() != Method::GET {
        return route_registry_api::fallback(State(original), request).await;
    }
    if !plain_loopback_request(&request) {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error": "unauthorized"}),
            request.headers(),
        );
    }
    let Ok(Path(BoardPath {
        id,
        board_key: Some(key),
    })) = path
    else {
        return route_registry_api::fallback(State(original), request).await;
    };
    let Some(query) = query_pairs(&request) else {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error": "invalid_phases_query"}),
            request.headers(),
        );
    };
    let headers = request.headers();
    match board_phases::get(&storage.pool, "local", &id, &key, "local", &query, headers)
        .await
    {
        Ok(Read::Native(response)) => response,
        Ok(Read::ProjectNotFound) => native_json(
            StatusCode::NOT_FOUND,
            json!({"error":"Project not found"}),
            headers,
        ),
        Ok(Read::BoardNotFound) => native_json(
            StatusCode::NOT_FOUND,
            json!({"error":"board_not_found"}),
            headers,
        ),
        Ok(Read::InvalidQuery) => native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"invalid_phases_query"}),
            headers,
        ),
        Err(error) => {
            tracing::error!("Native board phases failed: {error}");
            native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error": "internal_error", "message": error.to_string()}),
                headers,
            )
        }
    }
}
