//! Shared response helpers for generate and stream results.
use super::native_json;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use serde_json::{Value, json};

pub(super) fn invalid_request(headers: &HeaderMap, field: &str, message: &str) -> Response {
    native_json(
        StatusCode::BAD_REQUEST,
        json!({"error":"Invalid request body","issues":[{"field":field,"message":message}]}),
        headers,
    )
}

pub(super) fn provider_headers(headers: &HeaderMap) -> Value {
    let mut pairs = headers
        .iter()
        .filter_map(|(key, value)| {
            value
                .to_str()
                .ok()
                .map(|value| (key.as_str().to_owned(), value.to_owned()))
        })
        .collect::<Vec<_>>();
    pairs.sort_by(|left, right| left.0.cmp(&right.0));
    let mut values = serde_json::Map::new();
    for (key, value) in pairs {
        values.insert(key, Value::String(value));
    }
    Value::Object(values)
}
