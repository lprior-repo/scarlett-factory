#![forbid(unsafe_code)]

mod http;
mod runtime;
mod service;
mod store;
mod types;

pub use http::routes;
pub use runtime::{TurnCommandSender, TurnRuntimes, acknowledge_capture, capture_sink};
pub use service::{
    ControllerRequest, ModelDirectory, SessionService, StaticModels, TurnEngine, TurnEventSink,
    TurnFailure, TurnOutcome, TurnRequest, TurnRunFuture,
};
pub use store::{
    ControllerReplay, LeaseClaim, LeaseFencing, LiveEvent, MemorySessionStore,
    PendingControllerEvent, PgSessionStore, SessionStore, StaticRuns, StoreError,
};
pub use types::{
    ProjectedSession, RunSessionMetadata, Scope, SessionDetail, SessionEvent, SessionStatus,
    SessionTurn, Ulid, project_session, project_sessions,
};

use std::fmt;
use std::sync::Arc;

use axum::http::StatusCode;
use crate::request_view::RequestView;
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AccessKind {
    User,
    RunManagement,
}

#[async_trait::async_trait]
pub trait AccessControl: Send + Sync {
    async fn authorize(
        &self,
        request: RequestView<'_>,
        kind: AccessKind,
    ) -> Result<Scope, ApiError>;
}

#[async_trait::async_trait]
pub trait RunDirectory: Send + Sync {
    async fn contains(&self, scope: &Scope, run_id: &Ulid) -> Result<bool, StoreError>;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApiError {
    pub status: StatusCode,
    pub detail: String,
    pub code: Option<String>,
}

impl ApiError {
    pub fn new(status: StatusCode, detail: impl Into<String>) -> Self {
        Self {
            status,
            detail: detail.into(),
            code: None,
        }
    }

    pub fn with_code(
        status: StatusCode,
        detail: impl Into<String>,
        code: impl Into<String>,
    ) -> Self {
        Self {
            status,
            detail: detail.into(),
            code: Some(code.into()),
        }
    }

    pub fn bad_request(detail: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, detail)
    }

    pub fn not_found(detail: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, detail)
    }

    pub fn store(error: StoreError) -> Self {
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, error.to_string())
    }
}

impl fmt::Display for ApiError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.detail)
    }
}

impl std::error::Error for ApiError {}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let mut entry = serde_json::Map::new();
        entry.insert("status".to_owned(), json!(self.status.as_u16().to_string()));
        entry.insert(
            "title".to_owned(),
            json!(self.status.canonical_reason().unwrap_or("Unknown")),
        );
        entry.insert("detail".to_owned(), json!(self.detail));
        if let Some(code) = self.code {
            entry.insert("code".to_owned(), json!(code));
        }
        (
            self.status,
            axum::Json(json!({ "errors": [Value::Object(entry)] })),
        )
            .into_response()
    }
}

pub type SharedAccess = Arc<dyn AccessControl>;
pub type SharedRuns = Arc<dyn RunDirectory>;
