use std::future::Future;
use super::protocol::RpcError;
use super::{Request, Response, StatusCode, json, native_json};
use crate::units::ProjectReads;
use scarlett_runtime::pg::mcp_server::ProjectRef;
use sqlx::PgPool;

use super::super::contract::principal::ApiPrincipal;
use super::super::{projects, request_auth};

pub(super) const PROJECT_HEADER: &str = "x-scarlett-project";
const PROJECT_REQUIRED: &str = "Select a project with X-Scarlett-Project.";
const PROJECT_NOT_FOUND: &str = "Project not found";
const NO_DATABASE: &str = "Project data is unavailable";
const UNAUTHORIZED: &str = "unauthorized";

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct McpProject {
    pub(in crate::units) org_id: String,
    pub(in crate::units) project_id: String,
}

impl McpProject {
    pub(super) fn key(&self) -> ProjectRef<'_> {
        ProjectRef {
            org_id: &self.org_id,
            project_id: &self.project_id,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::units) enum ScopeError {
    AuthRequired,
    NoProject,
    UnknownProject,
    NoDatabase,
}

impl ScopeError {
    pub(in crate::units) fn rest(self, request: &Request) -> Response {
        self.rest_headers(request.headers())
    }

    pub(in crate::units) fn rest_headers(self, headers: &axum::http::HeaderMap) -> Response {
        let (status, body) = match self {
            Self::AuthRequired => (StatusCode::UNAUTHORIZED, json!({"error":UNAUTHORIZED})),
            Self::NoProject => (
                StatusCode::BAD_REQUEST,
                json!({"error":PROJECT_REQUIRED,"code":"project_required"}),
            ),
            Self::UnknownProject => (
                StatusCode::NOT_FOUND,
                json!({"error":PROJECT_NOT_FOUND,"code":"project_not_found"}),
            ),
            Self::NoDatabase => (
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":NO_DATABASE}),
            ),
        };
        native_json(status, body, headers)
    }

    pub(super) fn rpc(self) -> RpcError {
        match self {
            Self::AuthRequired => RpcError::new(-32001, UNAUTHORIZED),
            Self::NoProject => {
                RpcError::new(-32602, PROJECT_REQUIRED).data(json!({"code":"project_required"}))
            }
            Self::UnknownProject => {
                RpcError::new(-32602, PROJECT_NOT_FOUND).data(json!({"code":"project_not_found"}))
            }
            Self::NoDatabase => RpcError::new(-32603, NO_DATABASE),
        }
    }
}

#[derive(Clone)]
pub(in crate::units) struct Scope {
    pub(super) pool: PgPool,
    pub(super) project: McpProject,
    pub(super) principal: Option<ApiPrincipal>,
}

impl Scope {
    pub(super) fn identity(&self) -> String {
        self.principal
            .as_ref()
            .map(ApiPrincipal::identity_key)
            .unwrap_or_else(|| "local".to_owned())
    }

    pub(super) fn requested(request: &Request) -> Result<Self, ScopeError> {
        let auth = request_auth::resolve_request_auth(request)
            .map_err(|_| ScopeError::AuthRequired)?;
        let principal = request.extensions().get::<ApiPrincipal>().cloned();
        let mut values = request.headers().get_all(PROJECT_HEADER).iter();
        let header = values.next();
        if values.next().is_some() {
            return Err(ScopeError::NoProject);
        }
        let project_id = match header {
            Some(value) => {
                let project_id = value.to_str().map_err(|_| ScopeError::NoProject)?;
                let project_id = project_id.trim();
                if project_id.is_empty() || project_id.len() > 128 || project_id.contains('\0') {
                    return Err(ScopeError::NoProject);
                }
                Some(uuid::Uuid::parse_str(project_id)
                    .map_err(|_| ScopeError::UnknownProject)?
                    .to_string())
            }
            None => principal
                .as_ref()
                .and_then(|principal| {
                    principal
                        .default_project_id()
                        .or_else(|| principal.operator_project_id())
                })
                .map(|id| id.to_string()),
        };
        let Some(project_id) = project_id else {
            return Err(ScopeError::NoProject);
        };
        Ok(Self {
            project: McpProject {
                org_id: auth.org_id,
                project_id,
            },
            pool: request
                .extensions()
                .get::<ProjectReads>()
                .ok_or(ScopeError::NoDatabase)?
                .pool
                .clone(),
            principal,
        })
    }

    /// Confirms the named project exists in the caller's own organization.
    /// Unknown and foreign projects are indistinguishable to the caller.
    pub(super) async fn verify(self) -> Result<Self, ScopeError> {
        if !projects::is_uuid(&self.project.project_id) {
            return Err(ScopeError::UnknownProject);
        }
        if let Some(principal) = &self.principal
            && uuid::Uuid::parse_str(&self.project.project_id)
                .is_ok_and(|id| !principal.allows_project(id))
        {
            return Err(ScopeError::UnknownProject);
        }
        let member = sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT 1 FROM projects WHERE org_id = $1 AND id = $2::uuid)",
        )
        .bind(&self.project.org_id)
        .bind(&self.project.project_id)
        .fetch_one(&self.pool)
        .await
        .map_err(|_| ScopeError::NoDatabase)?;
        if !member {
            return Err(ScopeError::UnknownProject);
        }
        Ok(self)
    }

    pub(in crate::units) fn of(
        request: &Request,
    ) -> Result<impl Future<Output = Result<Self, ScopeError>> + Send, ScopeError> {
        let scope = Self::requested(request)?;
        Ok(async move { scope.verify().await })
    }

    /// Tools may be invoked without a project, but a project that was named
    /// must still be real before it is forwarded to the wrapped routes.
    pub(super) fn optional(
        request: &Request,
    ) -> impl Future<Output = Result<Option<Self>, ScopeError>> + Send + use<> {
        let requested = Self::requested(request);
        async move {
            match requested {
                Ok(scope) => scope.verify().await.map(Some),
                Err(ScopeError::NoProject) => Ok(None),
                Err(error) => Err(error),
            }
        }
    }
}
