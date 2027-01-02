use async_trait::async_trait;
use axum::extract::Request;
use axum::http::request::Parts;
use uuid::Uuid;

use super::codec::RunId;
use super::error::ApiError;

const PROJECT_HEADER: &str = "x-scarlett-project";

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub struct Scope {
    org: String,
    project: Uuid,
}

impl Scope {
    pub fn new(org: impl Into<String>, project: Uuid) -> Self {
        Self {
            org: org.into(),
            project,
        }
    }

    pub fn org(&self) -> &str {
        &self.org
    }

    pub fn project(&self) -> Uuid {
        self.project
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Capability {
    User,
    RunTools,
    RunTarget(RunId),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CallerKind {
    User,
    Worker { run: RunId, run_tools: bool },
}

impl CallerKind {
    pub fn allows(self, capability: Capability) -> bool {
        match (self, capability) {
            (Self::User, _) => true,
            (Self::Worker { .. }, Capability::User) => false,
            (Self::Worker { run_tools, .. }, Capability::RunTools) => run_tools,
            (Self::Worker { run, run_tools }, Capability::RunTarget(target)) => {
                run_tools || run == target
            }
        }
    }
}

#[async_trait]
pub trait Caller: Send + Sync {
    fn kind(&self) -> CallerKind;
    async fn scope(&self, project: &str) -> Result<Scope, ApiError>;
}

#[async_trait]
pub trait Access: Send + Sync {
    async fn authenticate(&self, request: &Request) -> Result<Box<dyn Caller>, ApiError>;
}

pub async fn admit(
    caller: &dyn Caller,
    parts: &Parts,
    capability: Capability,
) -> Result<Scope, ApiError> {
    if !caller.kind().allows(capability) {
        return Err(ApiError::forbidden());
    }
    let mut named = parts.headers.get_all(PROJECT_HEADER).iter();
    let (Some(project), None) = (named.next(), named.next()) else {
        return Err(ApiError::project_required());
    };
    let project = String::from_utf8_lossy(project.as_bytes());
    let project = project.trim();
    if project.is_empty() {
        return Err(ApiError::project_required());
    }
    caller.scope(project).await
}
