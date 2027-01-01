use super::protocol::RpcError;
use super::{Request, Response, StatusCode, json, native_json};
use crate::units::ProjectReads;
use scarlett_runtime::pg::mcp_server::ProjectRef;
use sqlx::PgPool;

const PROJECT_REQUIRED: &str = "Select a project with X-Scarlett-Project.";
const NO_DATABASE: &str = "Project data is unavailable";

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct McpProject {
    pub(crate) org_id: String,
    pub(crate) project_id: String,
}

impl McpProject {
    pub(super) fn of(request: &Request) -> Option<Self> {
        request.extensions().get::<Self>().cloned()
    }

    pub(super) fn key(&self) -> ProjectRef<'_> {
        ProjectRef {
            org_id: &self.org_id,
            project_id: &self.project_id,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) enum ScopeError {
    NoProject,
    NoDatabase,
}

impl ScopeError {
    pub(super) fn rest(self, request: &Request) -> Response {
        let (status, body) = match self {
            Self::NoProject => (
                StatusCode::BAD_REQUEST,
                json!({"error":PROJECT_REQUIRED,"code":"project_required"}),
            ),
            Self::NoDatabase => (
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":NO_DATABASE}),
            ),
        };
        native_json(status, body, request.headers())
    }

    pub(super) fn rpc(self) -> RpcError {
        match self {
            Self::NoProject => {
                RpcError::new(-32602, PROJECT_REQUIRED).data(json!({"code":"project_required"}))
            }
            Self::NoDatabase => RpcError::new(-32603, NO_DATABASE),
        }
    }
}

#[derive(Clone)]
pub(super) struct Scope {
    pub(super) pool: PgPool,
    pub(super) project: McpProject,
}

impl Scope {
    pub(super) fn of(request: &Request) -> Result<Self, ScopeError> {
        Ok(Self {
            project: McpProject::of(request).ok_or(ScopeError::NoProject)?,
            pool: request
                .extensions()
                .get::<ProjectReads>()
                .ok_or(ScopeError::NoDatabase)?
                .pool
                .clone(),
        })
    }
}
