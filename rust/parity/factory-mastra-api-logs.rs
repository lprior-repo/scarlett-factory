//! Native transport and log-list responses from the shipped Mastra server.
//!
//! The deployed configuration has no registered log transports. The installed
//! `@mastra/server/dist/logs-EbPb9KkB.js:15-72` validates `transportId`, then
//! returns an empty paginated result; transport discovery is empty as well.
//! Factory auth gates `/api` before route matching (`factory.js:1654-1660`; `auth.js:657-684`).
use axum::{
    extract::{Request, State},
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};

use super::{Original, native_json};

pub(super) async fn handle(State(_original): State<Original>, request: Request) -> Response {
    let path = request.uri().path();
    let headers = request.headers().clone();
    if path == "/api/logs/transports" {
        return native_json(StatusCode::OK, json!({"transports": []}), &headers);
    }
    if path != "/api/logs" && !log_run_path(path) {
        return not_found();
    }
    if query_value(request.uri().query(), "transportId").is_none() {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid query parameters","issues":[{"field":"transportId","message":"Invalid input: expected string, received undefined"}]}),
            &headers,
        );
    }
    native_json(StatusCode::OK, log_list(request.uri().query()), &headers)
}

fn log_run_path(path: &str) -> bool {
    path.strip_prefix("/api/logs/")
        .is_some_and(|suffix| !suffix.is_empty() && !suffix.contains('/'))
}

fn log_list(query: Option<&str>) -> Value {
    let page = query_value(query, "page")
        .and_then(|value| value.parse::<u64>().ok())
        .map_or(1, |value| value);
    let per_page = query_value(query, "perPage")
        .and_then(|value| value.parse::<u64>().ok())
        .map_or(100, |value| value);
    json!({"hasMore": false, "logs": [], "page": page, "perPage": per_page, "total": 0})
}

fn query_value<'a>(query: Option<&'a str>, key: &str) -> Option<&'a str> {
    query?
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .find_map(|(name, value)| (name == key).then_some(value))
}
fn not_found() -> Response {
    let mut response = (StatusCode::NOT_FOUND, "404 Not Found").into_response();
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=UTF-8"),
    );
    response
}
