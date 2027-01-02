use axum::{
    http::{HeaderMap, StatusCode},
    response::Response,
};
use serde_json::{Value, json};

use super::super::native_json;
use super::kind::Kind;
use super::validate::Issue;

#[derive(Debug)]
pub(super) enum Problem {
    Unauthorized,
    Forbidden(Response),
    ProjectRequired,
    ProjectNotFound,
    TooLarge,
    Malformed(String),
    Body(Vec<Issue>),
    Query(Vec<Issue>),
    Underivable(Kind),
    Duplicate(Kind, String),
    MissingResource(Kind, String),
    MissingParent(Kind, String),
    MissingVersion(String),
    ForeignVersion(Kind, String, String),
    ActiveVersion,
    PageOverflow,
    Database(sqlx::Error),
}

impl From<sqlx::Error> for Problem {
    fn from(error: sqlx::Error) -> Self {
        Self::Database(error)
    }
}

fn invalid(label: &str, issues: &[Issue]) -> (StatusCode, Value) {
    let issues = issues
        .iter()
        .map(|issue| json!({"field": issue.field(), "message": issue.message}))
        .collect::<Vec<_>>();
    (
        StatusCode::BAD_REQUEST,
        json!({"error": format!("Invalid {label}"), "issues": issues}),
    )
}

fn plain(status: StatusCode, message: impl Into<String>) -> (StatusCode, Value) {
    (status, json!({"error": message.into()}))
}

impl Problem {
    pub(super) fn respond(self, headers: &HeaderMap) -> Response {
        let (status, body) = match self {
            Self::Unauthorized => plain(StatusCode::UNAUTHORIZED, "unauthorized"),
            Self::Forbidden(response) => return response,
            Self::ProjectRequired => (
                StatusCode::BAD_REQUEST,
                json!({
                    "error": "Select a project with X-Scarlett-Project.",
                    "code": "project_required"
                }),
            ),
            Self::ProjectNotFound => (
                StatusCode::NOT_FOUND,
                json!({"error": "Project not found.", "code": "project_not_found"}),
            ),
            Self::TooLarge => plain(StatusCode::PAYLOAD_TOO_LARGE, "Request body too large"),
            Self::Malformed(message) => (
                StatusCode::BAD_REQUEST,
                json!({
                    "error": "Invalid request body",
                    "issues": [{"field": "body", "message": message}]
                }),
            ),
            Self::Body(issues) => invalid("request body", &issues),
            Self::Query(issues) => invalid("query parameters", &issues),
            Self::Underivable(kind) => plain(
                StatusCode::BAD_REQUEST,
                format!(
                    "Could not derive {} ID from name. Please provide an explicit id.",
                    kind.noun()
                ),
            ),
            Self::Duplicate(kind, id) => plain(
                StatusCode::CONFLICT,
                format!("{} with id {id} already exists", kind.title()),
            ),
            Self::MissingResource(kind, id) => plain(
                StatusCode::NOT_FOUND,
                format!("Stored {} with id {id} not found", kind.noun()),
            ),
            Self::MissingParent(kind, id) => plain(
                StatusCode::NOT_FOUND,
                format!("{} with id {id} not found", kind.version_title()),
            ),
            Self::MissingVersion(id) => plain(
                StatusCode::NOT_FOUND,
                format!("Version with id {id} not found"),
            ),
            Self::ForeignVersion(kind, version, id) => plain(
                StatusCode::NOT_FOUND,
                format!(
                    "Version with id {version} not found for {} {id}",
                    kind.version_noun()
                ),
            ),
            Self::ActiveVersion => plain(
                StatusCode::BAD_REQUEST,
                "Cannot delete the active version. Activate a different version first.",
            ),
            Self::PageOverflow => plain(StatusCode::INTERNAL_SERVER_ERROR, "page value too large"),
            Self::Database(error) => {
                tracing::error!(%error, "Stored resource database operation failed");
                plain(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error")
            }
        };
        native_json(status, body, headers)
    }
}
