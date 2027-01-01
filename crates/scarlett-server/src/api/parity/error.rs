use axum::Json;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde_json::{Map, Value, json};

use super::request_id::RequestId;

const FABRO_BODY_TOO_LARGE: &str = "Failed to buffer the request body: length limit exceeded";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Family {
    Fabro,
    Mastra,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Rejection {
    Missing,
    Invalid,
    Expired,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Denial {
    Forbidden,
    Permission(String),
    CrossOrigin,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Context {
    Query,
    Body,
    Path,
}

impl Context {
    const fn label(self) -> &'static str {
        match self {
            Context::Query => "query parameters",
            Context::Body => "request body",
            Context::Path => "path parameters",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Issue {
    pub(crate) field: String,
    pub(crate) message: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ModelNotAllowed {
    pub(crate) code: String,
    pub(crate) message: String,
    pub(crate) allowed: Vec<String>,
    pub(crate) attempted: Option<String>,
    pub(crate) offending_label: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum ApiError {
    Unauthorized(Rejection),
    Forbidden(Denial),
    NotFound(String),
    BadRequest(String),
    ProjectRequired,
    Validation {
        context: Context,
        issues: Vec<Issue>,
    },
    Conflict(String),
    Coded {
        status: StatusCode,
        detail: String,
        code: &'static str,
        meta: Option<Map<String, Value>>,
    },
    PayloadTooLarge(Option<&'static str>),
    ModelNotAllowed(Box<ModelNotAllowed>),
    BadGateway(String),
    Unavailable(String),
    Internal(String),
}

struct Entry {
    status: StatusCode,
    detail: String,
    code: Option<&'static str>,
    meta: Option<Map<String, Value>>,
}

impl Entry {
    fn plain(status: StatusCode, detail: impl Into<String>) -> Self {
        Self {
            status,
            detail: detail.into(),
            code: None,
            meta: None,
        }
    }
}

impl ApiError {
    pub(crate) fn not_found(message: impl Into<String>) -> Self {
        ApiError::NotFound(message.into())
    }

    pub(crate) fn bad_request(message: impl Into<String>) -> Self {
        ApiError::BadRequest(message.into())
    }

    pub(crate) fn internal(message: impl Into<String>) -> Self {
        ApiError::Internal(message.into())
    }

    pub(crate) fn invalid_body(message: impl Into<String>) -> Self {
        ApiError::Validation {
            context: Context::Body,
            issues: vec![Issue {
                field: "body".to_owned(),
                message: message.into(),
            }],
        }
    }

    pub(crate) fn status(&self) -> StatusCode {
        match self {
            ApiError::Unauthorized(_) => StatusCode::UNAUTHORIZED,
            ApiError::Forbidden(_) => StatusCode::FORBIDDEN,
            ApiError::NotFound(_) => StatusCode::NOT_FOUND,
            ApiError::BadRequest(_) | ApiError::ProjectRequired | ApiError::Validation { .. } => {
                StatusCode::BAD_REQUEST
            }
            ApiError::Conflict(_) => StatusCode::CONFLICT,
            ApiError::Coded { status, .. } => *status,
            ApiError::PayloadTooLarge(_) => StatusCode::PAYLOAD_TOO_LARGE,
            ApiError::ModelNotAllowed(_) => StatusCode::UNPROCESSABLE_ENTITY,
            ApiError::BadGateway(_) => StatusCode::BAD_GATEWAY,
            ApiError::Unavailable(_) => StatusCode::SERVICE_UNAVAILABLE,
            ApiError::Internal(_) => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }

    pub(crate) fn respond(&self, family: Family, request_id: Option<&RequestId>) -> Response {
        match family {
            Family::Fabro => self.fabro(request_id),
            Family::Mastra => self.mastra(),
        }
    }

    pub(crate) fn fabro(&self, request_id: Option<&RequestId>) -> Response {
        if let ApiError::PayloadTooLarge(None) = self {
            let mut response = (StatusCode::PAYLOAD_TOO_LARGE, FABRO_BODY_TOO_LARGE).into_response();
            response.headers_mut().insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("text/plain; charset=utf-8"),
            );
            return response;
        }
        (self.status(), Json(self.fabro_body(request_id))).into_response()
    }

    pub(crate) fn fabro_body(&self, request_id: Option<&RequestId>) -> Value {
        let mut body = Map::new();
        body.insert(
            "errors".to_owned(),
            Value::Array(vec![self.fabro_entry(request_id)]),
        );
        if let Some(id) = request_id {
            body.insert("request_id".to_owned(), json!(id.as_str()));
        }
        Value::Object(body)
    }

    pub(crate) fn fabro_entry(&self, request_id: Option<&RequestId>) -> Value {
        let entry = self.fabro_parts();
        let mut object = Map::new();
        object.insert("status".to_owned(), json!(entry.status.as_u16().to_string()));
        object.insert(
            "title".to_owned(),
            json!(entry.status.canonical_reason().unwrap_or("Unknown")),
        );
        object.insert("detail".to_owned(), json!(entry.detail));
        if let Some(code) = entry.code {
            object.insert("code".to_owned(), json!(code));
        }
        if let Some(meta) = entry.meta {
            object.insert("meta".to_owned(), Value::Object(meta));
        }
        if let Some(id) = request_id {
            object.insert("request_id".to_owned(), json!(id.as_str()));
        }
        Value::Object(object)
    }

    fn fabro_parts(&self) -> Entry {
        let status = self.status();
        match self {
            ApiError::Unauthorized(rejection) => Entry {
                status,
                detail: "Authentication required.".to_owned(),
                code: match rejection {
                    Rejection::Missing => None,
                    Rejection::Invalid => Some("access_token_invalid"),
                    Rejection::Expired => Some("access_token_expired"),
                },
                meta: None,
            },
            ApiError::Forbidden(_) => Entry::plain(status, "Access denied."),
            ApiError::NotFound(message)
            | ApiError::BadRequest(message)
            | ApiError::Conflict(message)
            | ApiError::BadGateway(message)
            | ApiError::Unavailable(message)
            | ApiError::Internal(message) => Entry::plain(status, message.clone()),
            ApiError::ProjectRequired => Entry {
                status,
                detail: project_required_message().to_owned(),
                code: Some("project_required"),
                meta: None,
            },
            ApiError::Validation { context, issues } => Entry::plain(
                status,
                format!("Invalid {}: {}", context.label(), join_issues(issues)),
            ),
            ApiError::Coded {
                detail, code, meta, ..
            } => Entry {
                status,
                detail: detail.clone(),
                code: Some(code),
                meta: meta.clone(),
            },
            ApiError::PayloadTooLarge(code) => Entry {
                status,
                detail: "Request body too large.".to_owned(),
                code: *code,
                meta: None,
            },
            ApiError::ModelNotAllowed(denied) => Entry::plain(status, denied.message.clone()),
        }
    }

    pub(crate) fn mastra(&self) -> Response {
        (self.status(), Json(self.mastra_body())).into_response()
    }

    pub(crate) fn mastra_body(&self) -> Value {
        match self {
            ApiError::Unauthorized(Rejection::Missing) => json!({"error": "Authentication required"}),
            ApiError::Unauthorized(_) => json!({"error": "Invalid or expired token"}),
            ApiError::Forbidden(Denial::Permission(permission)) => json!({
                "error": "Forbidden",
                "message": format!("Missing required permission: {permission}"),
            }),
            ApiError::Forbidden(_) => json!({"error": "Forbidden"}),
            ApiError::NotFound(message)
            | ApiError::BadRequest(message)
            | ApiError::Conflict(message)
            | ApiError::BadGateway(message)
            | ApiError::Unavailable(message) => json!({"error": message}),
            ApiError::Internal(_) => json!({"error": "Internal Server Error"}),
            ApiError::ProjectRequired => json!({"error": project_required_message()}),
            ApiError::Validation { context, issues } => json!({
                "error": format!("Invalid {}", context.label()),
                "issues": issues
                    .iter()
                    .map(|issue| json!({"field": issue.field, "message": issue.message}))
                    .collect::<Vec<_>>(),
            }),
            ApiError::Coded { detail, code, .. } => json!({"error": detail, "code": code}),
            ApiError::PayloadTooLarge(_) => json!({"error": "Request body too large"}),
            ApiError::ModelNotAllowed(denied) => json!({
                "error": {
                    "code": denied.code,
                    "message": denied.message,
                    "allowed": denied.allowed,
                    "attempted": denied.attempted,
                    "offendingLabel": denied.offending_label,
                },
            }),
        }
    }
}

const fn project_required_message() -> &'static str {
    "Project is required: send the X-Scarlett-Project header."
}

fn join_issues(issues: &[Issue]) -> String {
    issues
        .iter()
        .map(|issue| format!("{}: {}", issue.field, issue.message))
        .collect::<Vec<_>>()
        .join("; ")
}

#[cfg(test)]
#[path = "error_tests.rs"]
mod tests;
