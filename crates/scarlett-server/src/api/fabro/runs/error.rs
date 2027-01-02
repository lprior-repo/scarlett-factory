use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::Serialize;
use serde_json::{Map, Value};

#[derive(Clone, Debug)]
pub struct ApiError {
    status: StatusCode,
    detail: String,
    code: Option<String>,
}

#[derive(Serialize)]
struct ErrorEntry {
    status: String,
    title: &'static str,
    detail: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    code: Option<String>,
}

#[derive(Serialize)]
struct ErrorBody {
    errors: [ErrorEntry; 1],
}

#[derive(Serialize)]
pub struct ErrorResponseEntry {
    status: String,
    title: &'static str,
    detail: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    code: Option<String>,
    meta: Map<String, Value>,
}

impl ApiError {
    pub fn new(status: StatusCode, detail: impl Into<String>) -> Self {
        Self {
            status,
            detail: detail.into(),
            code: None,
        }
    }

    pub fn with_code(mut self, code: impl Into<String>) -> Self {
        self.code = Some(code.into());
        self
    }

    pub fn bad_request(detail: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, detail)
    }

    pub fn not_found(detail: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, detail)
    }

    pub fn conflict(detail: impl Into<String>) -> Self {
        Self::new(StatusCode::CONFLICT, detail)
    }

    pub fn forbidden() -> Self {
        Self::new(StatusCode::FORBIDDEN, "Access denied.")
    }

    pub fn unauthorized() -> Self {
        Self::new(StatusCode::UNAUTHORIZED, "Authentication required.")
    }

    pub fn internal(detail: impl Into<String>) -> Self {
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, detail)
    }

    pub fn project_required() -> Self {
        Self::bad_request("Select a project with X-Scarlett-Project.").with_code("project_required")
    }

    pub fn status(&self) -> StatusCode {
        self.status
    }

    fn title(&self) -> &'static str {
        self.status.canonical_reason().unwrap_or("Unknown")
    }

    pub fn into_response_entry(self) -> ErrorResponseEntry {
        ErrorResponseEntry {
            status: self.status.as_u16().to_string(),
            title: self.title(),
            detail: self.detail,
            code: self.code,
            meta: Map::new(),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status = self.status;
        let entry = ErrorEntry {
            status: status.as_u16().to_string(),
            title: self.title(),
            detail: self.detail,
            code: self.code,
        };
        (status, Json(ErrorBody { errors: [entry] })).into_response()
    }
}

pub enum Failure {
    Api(ApiError),
    Rejected(Box<Response>),
}

impl Failure {
    pub fn rejected(rejection: impl IntoResponse) -> Self {
        Self::Rejected(Box::new(rejection.into_response()))
    }
}

impl From<ApiError> for Failure {
    fn from(error: ApiError) -> Self {
        Self::Api(error)
    }
}

impl IntoResponse for Failure {
    fn into_response(self) -> Response {
        match self {
            Self::Api(error) => error.into_response(),
            Self::Rejected(response) => *response,
        }
    }
}
