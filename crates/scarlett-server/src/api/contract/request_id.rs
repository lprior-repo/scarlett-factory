use std::fmt;

use axum::body::{Body, HttpBody as _, to_bytes};
use axum::extract::Request;
use axum::http::{HeaderValue, header};
use axum::middleware::Next;
use axum::response::Response;
use serde_json::Value;
use uuid::Uuid;

pub const HEADER: axum::http::HeaderName = axum::http::HeaderName::from_static("x-request-id");
const BODY_REWRITE_LIMIT: usize = 1 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RequestId(Uuid);

impl RequestId {
    pub fn new() -> Self {
        Self(Uuid::new_v4())
    }

    pub fn from_uuid(uuid: Uuid) -> Self {
        Self(uuid)
    }

    pub fn uuid(self) -> Uuid {
        self.0
    }

    pub fn render(self) -> String {
        self.0.to_string()
    }
}

impl Default for RequestId {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Display for RequestId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(formatter)
    }
}

pub async fn layer(mut request: Request, next: Next) -> Response {
    let request_id = RequestId::new();
    request.extensions_mut().insert(request_id);
    let mut response = next.run(request).await;
    if let Ok(value) = HeaderValue::from_str(&request_id.render()) {
        response.headers_mut().insert(HEADER, value);
    }
    if response.status().as_u16() >= 400 && is_json(&response) {
        inject_request_id(response, request_id).await
    } else {
        response
    }
}

fn is_json(response: &Response) -> bool {
    response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .is_some_and(|value| value.trim().eq_ignore_ascii_case("application/json"))
}

async fn inject_request_id(response: Response, request_id: RequestId) -> Response {
    if response
        .body()
        .size_hint()
        .upper()
        .is_none_or(|size| size > BODY_REWRITE_LIMIT as u64)
    {
        return response;
    }
    let (mut parts, body) = response.into_parts();
    let bytes = match to_bytes(body, BODY_REWRITE_LIMIT).await {
        Ok(bytes) => bytes,
        Err(_) => {
            parts.headers.remove(header::CONTENT_LENGTH);
            return Response::from_parts(parts, Body::empty());
        }
    };
    let Ok(mut value) = serde_json::from_slice::<Value>(&bytes) else {
        return Response::from_parts(parts, Body::from(bytes));
    };
    let Value::Object(object) = &mut value else {
        return Response::from_parts(parts, Body::from(bytes));
    };
    let rendered = request_id.render();
    if let Some(errors) = object.get_mut("errors").and_then(Value::as_array_mut) {
        for error in errors.iter_mut().filter_map(Value::as_object_mut) {
            error.insert("request_id".into(), Value::String(rendered.clone()));
        }
    }
    object.insert("request_id".into(), Value::String(rendered));
    let encoded = serde_json::to_vec(&value).unwrap_or_else(|_| bytes.to_vec());
    if let Ok(length) = HeaderValue::from_str(&encoded.len().to_string()) {
        parts.headers.insert(header::CONTENT_LENGTH, length);
    }
    Response::from_parts(parts, Body::from(encoded))
}

#[cfg(test)]
mod tests {
    use axum::Json;
    use axum::body::to_bytes;
    use axum::http::StatusCode;
    use axum::routing::get;
    use axum::{Router, middleware};
    use serde_json::json;
    use tower::ServiceExt as _;

    use super::*;

    #[tokio::test]
    async fn middleware_adds_header_and_run_api_body_ids() {
        let app = Router::new()
            .route(
                "/",
                get(|| async {
                    (
                        StatusCode::BAD_REQUEST,
                        Json(json!({"errors": [{"status": "400"}]})),
                    )
                }),
            )
            .layer(middleware::from_fn(layer));
        let response = app
            .oneshot(
                Request::builder()
                    .extension(crate::connection_metadata::loopback())
                    .uri("/")
                    .body(Body::empty())
                    .unwrap_or_else(|error| panic!("request: {error}")),
            )
            .await
            .unwrap_or_else(|error| panic!("response: {error}"));
        let id = response
            .headers()
            .get(HEADER)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        let bytes = to_bytes(response.into_body(), BODY_REWRITE_LIMIT)
            .await
            .unwrap_or_else(|error| panic!("body: {error}"));
        let value: Value =
            serde_json::from_slice(&bytes).unwrap_or_else(|error| panic!("json: {error}"));
        let id = id.unwrap_or_else(|| panic!("missing request id"));
        assert_eq!(value["request_id"], json!(id));
        assert_eq!(value["errors"][0]["request_id"], json!(id));
    }

    #[test]
    fn request_id_round_trips_uuid() {
        let id = RequestId::from_uuid(Uuid::nil());
        assert_eq!(id.render(), "00000000-0000-0000-0000-000000000000");
        assert_eq!(id.uuid(), Uuid::nil());
    }
}
