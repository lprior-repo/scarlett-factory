use std::fmt;

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::{Map, Value, json};

use super::request_id::RequestId;

#[derive(Clone, Debug, PartialEq)]
pub struct HttpError {
    pub status: StatusCode,
    pub detail: String,
    pub code: Option<String>,
    pub meta: Option<Map<String, Value>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ErrorIssue {
    pub path: Vec<String>,
    pub code: String,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ApiError {
    Http(HttpError),
    Validation(Vec<ErrorIssue>),
}

impl fmt::Display for ApiError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Http(error) => formatter.write_str(&error.detail),
            Self::Validation(_) => formatter.write_str("Invalid request body"),
        }
    }
}

impl std::error::Error for ApiError {}

impl ApiError {
    pub fn new(status: StatusCode, detail: impl Into<String>) -> Self {
        Self::Http(HttpError {
            status,
            detail: detail.into(),
            code: None,
            meta: None,
        })
    }

    pub fn with_code(
        status: StatusCode,
        detail: impl Into<String>,
        code: impl Into<String>,
    ) -> Self {
        Self::Http(HttpError {
            status,
            detail: detail.into(),
            code: Some(code.into()),
            meta: None,
        })
    }

    pub fn with_code_and_meta(
        status: StatusCode,
        detail: impl Into<String>,
        code: impl Into<String>,
        meta: Map<String, Value>,
    ) -> Self {
        Self::Http(HttpError {
            status,
            detail: detail.into(),
            code: Some(code.into()),
            meta: Some(meta),
        })
    }

    pub fn bad_request(detail: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, detail)
    }

    pub fn unauthorized() -> Self {
        Self::new(StatusCode::UNAUTHORIZED, "Authentication required.")
    }

    pub fn unauthorized_with_code(code: impl Into<String>) -> Self {
        Self::with_code(
            StatusCode::UNAUTHORIZED,
            "Authentication required.",
            code,
        )
    }

    pub fn forbidden() -> Self {
        Self::new(StatusCode::FORBIDDEN, "Access denied.")
    }

    pub fn not_found(detail: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, detail)
    }

    pub fn validation(issues: Vec<ErrorIssue>) -> Self {
        Self::Validation(issues)
    }

    pub fn status(&self) -> StatusCode {
        match self {
            Self::Http(error) => error.status,
            Self::Validation(_) => StatusCode::BAD_REQUEST,
        }
    }

    pub fn encode_fabro(&self, request_id: Option<RequestId>) -> Response {
        let status = self.status();
        let rendered = request_id.map(|id| id.render());
        let mut entry = Map::new();
        entry.insert("status".into(), json!(status.as_u16().to_string()));
        entry.insert(
            "title".into(),
            json!(status.canonical_reason().unwrap_or("Unknown")),
        );
        entry.insert("detail".into(), json!(self.fabro_detail()));
        if let Self::Http(error) = self {
            if let Some(code) = &error.code {
                entry.insert("code".into(), json!(code));
            }
            if let Some(meta) = &error.meta {
                entry.insert("meta".into(), Value::Object(meta.clone()));
            }
        }
        if let Some(request_id) = &rendered {
            entry.insert("request_id".into(), json!(request_id));
        }
        let mut body = Map::new();
        body.insert("errors".into(), Value::Array(vec![Value::Object(entry)]));
        if let Some(request_id) = rendered {
            body.insert("request_id".into(), json!(request_id));
        }
        let mut response = (status, Json(Value::Object(body))).into_response();
        if let Some(request_id) = request_id {
            if let Ok(value) = axum::http::HeaderValue::from_str(&request_id.render()) {
                response
                    .headers_mut()
                    .insert(super::request_id::HEADER, value);
            }
        }
        response
    }

    pub fn encode_mastra(&self) -> Response {
        let status = self.status();
        let body = match self {
            Self::Validation(issues) => json!({
                "error": "Invalid request body",
                "issues": issues.iter().map(|issue| json!({
                    "field": if issue.path.is_empty() { "root".to_owned() } else { issue.path.join(".") },
                    "message": issue.message
                })).collect::<Vec<_>>()
            }),
            Self::Http(error) => {
                let mut body = Map::new();
                body.insert("error".into(), json!(error.detail));
                if let Some(code) = &error.code {
                    body.insert("code".into(), json!(code));
                }
                if let Some(meta) = &error.meta {
                    body.insert("meta".into(), Value::Object(meta.clone()));
                }
                Value::Object(body)
            }
        };
        (status, Json(body)).into_response()
    }

    fn fabro_detail(&self) -> &str {
        match self {
            Self::Http(error) => &error.detail,
            Self::Validation(_) => "Invalid request body",
        }
    }
}

#[cfg(test)]
mod tests {
    use axum::body::{Body, to_bytes};
    use serde_json::json;
    use uuid::Uuid;

    use super::*;

    async fn body(response: Response) -> Value {
        let bytes = to_bytes(response.into_body(), 4096).await
            .unwrap_or_else(|error| panic!("error body: {error}"));
        serde_json::from_slice(&bytes).unwrap_or_else(|error| panic!("error json: {error}"))
    }

    #[tokio::test]
    async fn fabro_error_body_is_literal_and_carries_request_id() {
        let id = RequestId::from_uuid(Uuid::nil());
        let response = ApiError::with_code(
            StatusCode::UNAUTHORIZED,
            "Authentication required.",
            "access_token_expired",
        )
        .encode_fabro(Some(id));
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(response.headers().get("x-request-id").and_then(|v| v.to_str().ok()), Some("00000000-0000-0000-0000-000000000000"));
        assert_eq!(body(response).await, json!({
            "errors": [{
                "status": "401",
                "title": "Unauthorized",
                "detail": "Authentication required.",
                "code": "access_token_expired",
                "request_id": "00000000-0000-0000-0000-000000000000"
            }],
            "request_id": "00000000-0000-0000-0000-000000000000"
        }));
    }

    #[tokio::test]
    async fn mastra_error_and_validation_bodies_are_literal() {
        let missing = ApiError::not_found("Run not found").encode_mastra();
        assert_eq!(body(missing).await, json!({"error": "Run not found"}));
        let invalid = ApiError::validation(vec![ErrorIssue {
            path: vec!["runId".into()],
            code: "invalid_type".into(),
            message: "Required".into(),
        }])
        .encode_mastra();
        assert_eq!(body(invalid).await, json!({
            "error": "Invalid request body",
            "issues": [{"field": "runId", "message": "Required"}]
        }));
    }

    #[test]
    fn response_type_is_send() {
        fn assert_send<T: Send>(_: T) {}
        assert_send(Body::empty());
    }
}
