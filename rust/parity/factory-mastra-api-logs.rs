//! Native transport and log-list responses from the shipped Mastra server.
//!
//! The deployed configuration has no registered log transports. The installed
//! `@mastra/server/dist/logs-EbPb9KkB.js:15-72` validates `transportId`, then
//! returns an empty paginated result; transport discovery is empty as well.
use axum::{
    extract::{Request, State},
    http::{Method, StatusCode, header},
    response::Response,
};
use serde_json::{Value, json};

use super::{Original, native_json, original};

pub(super) async fn handle(State(original): State<Original>, request: Request) -> Response {
    let path = request.uri().path();
    let headers = request.headers().clone();
    if request.method() != Method::GET {
        return original::proxy(State(original), request).await;
    }
    if headers.contains_key(header::ORIGIN) {
        return native_json(
            StatusCode::FORBIDDEN,
            json!({"error":"Forbidden"}),
            &headers,
        );
    }
    if path == "/api/logs/transports" {
        return native_json(StatusCode::OK, json!({"transports": []}), &headers);
    }
    if path != "/api/logs" && !log_run_path(path) {
        return original::proxy(State(original), request).await;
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
