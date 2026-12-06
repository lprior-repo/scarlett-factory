//! Native parity for vector routes when Factory has not registered a Mastra vector store.
//!
//! `MastraFactory.prepare()` keeps `config.vector` in agent config (factory.js:452-465,
//! 1294-1297) and returns only `prepared.mastraArgs`, studio, workers, and workflows
//! (factory.js:1821-1828); it never sets Mastra's `vectors`. Thus the shipped server's
//! getVector/list/describe handlers return the observed missing-store behavior
//! (server vector-Bz-glead.js:25-29,76-94). `/api/vectors` consequently serializes an empty
//! registry (same source:105-117). Error handling comes from server handlers/error.js:104-174.

use axum::{
    body::to_bytes,
    extract::{Path, Request, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode},
    response::Response,
};
use serde_json::{Value, json};

use super::{Original, factory_catalog_routes, local_auth_host, native_json, original};

pub(super) async fn indexes(
    State(original_state): State<Original>,
    Path(vector_name): Path<String>,
    request: Request,
) -> Response {
    if !local_auth_host(&request) {
        return original::proxy(State(original_state), request).await;
    }
    if !factory_catalog_routes::local_origin(request.headers()) {
        return cors_json(
            StatusCode::UNAUTHORIZED,
            json!({"error":"unauthorized"}),
            request.headers(),
        );
    }
    vector_missing(&vector_name, request.headers())
}

pub(super) async fn describe(
    State(original_state): State<Original>,
    Path((vector_name, _index_name)): Path<(String, String)>,
    request: Request,
) -> Response {
    if !local_auth_host(&request) {
        return original::proxy(State(original_state), request).await;
    }
    if !factory_catalog_routes::local_origin(request.headers()) {
        return cors_json(
            StatusCode::UNAUTHORIZED,
            json!({"error":"unauthorized"}),
            request.headers(),
        );
    }
    vector_missing(&vector_name, request.headers())
}

pub(super) async fn vectors(State(original_state): State<Original>, request: Request) -> Response {
    if !local_auth_host(&request) {
        return original::proxy(State(original_state), request).await;
    }
    if !factory_catalog_routes::local_origin(request.headers()) {
        return cors_json(
            StatusCode::UNAUTHORIZED,
            json!({"error":"unauthorized"}),
            request.headers(),
        );
    }
    cors_json(StatusCode::OK, json!({"vectors":[]}), request.headers())
}

fn vector_missing(name: &str, headers: &HeaderMap) -> Response {
    cors_json(
        StatusCode::NOT_FOUND,
        json!({"error":format!("Vector with name {name} not found")}),
        headers,
    )
}

fn cors_json(status: StatusCode, body: Value, headers: &HeaderMap) -> Response {
    let mut response = native_json(status, body, headers);
    response.headers_mut().insert(
        "access-control-expose-headers",
        HeaderValue::from_static("Content-Length,X-Requested-With,WWW-Authenticate"),
    );
    response
        .headers_mut()
        .insert("vary", HeaderValue::from_static("Origin"));
    response
}

pub(super) async fn no_vector_post(
    State(original_state): State<Original>,
    Path(vector_name): Path<String>,
    request: Request,
) -> Response {
    if !local_auth_host(&request) {
        return original::proxy(State(original_state), request).await;
    }
    if !factory_catalog_routes::local_origin(request.headers()) {
        return cors_json(
            StatusCode::UNAUTHORIZED,
            json!({"error":"unauthorized"}),
            request.headers(),
        );
    }
    if *request.method() != Method::POST {
        return vector_missing(&vector_name, request.headers());
    }
    let (parts, body) = request.into_parts();
    match to_bytes(body, 4_718_592).await {
        Ok(bytes) if serde_json::from_slice::<Value>(&bytes).is_ok() => {
            vector_missing(&vector_name, &parts.headers)
        }
        _ => invalid_json_body(&parts.headers),
    }
}

fn invalid_json_body(headers: &HeaderMap) -> Response {
    cors_json(
        StatusCode::BAD_REQUEST,
        json!({"error":"Invalid request body","issues":[{"field":"body","message":"Expected property name or '}' in JSON at position 1 (line 1 column 2)"}]}),
        headers,
    )
}
