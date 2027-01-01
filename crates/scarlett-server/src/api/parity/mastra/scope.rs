use std::collections::BTreeSet;

use axum::{extract::Request, http::StatusCode};
use uuid::Uuid;

use super::PortError;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Principal {
    org_id: String,
    user_id: String,
    projects: Vec<Uuid>,
    permissions: BTreeSet<String>,
}

impl Principal {
    pub fn new(
        org_id: impl Into<String>,
        user_id: impl Into<String>,
        projects: Vec<Uuid>,
        permissions: BTreeSet<String>,
    ) -> Self {
        Self {
            org_id: org_id.into(),
            user_id: user_id.into(),
            projects,
            permissions,
        }
    }

    pub fn org_id(&self) -> &str {
        &self.org_id
    }

    pub fn user_id(&self) -> &str {
        &self.user_id
    }

    pub fn can(&self, permission: &str) -> bool {
        self.permissions.contains(permission) || self.permissions.contains("*")
    }

    pub fn allows_project(&self, project_id: Uuid) -> bool {
        self.projects.contains(&project_id)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectScope {
    org_id: String,
    project_id: Uuid,
}

impl ProjectScope {
    pub fn new(org_id: impl Into<String>, project_id: Uuid) -> Self {
        Self {
            org_id: org_id.into(),
            project_id,
        }
    }

    pub fn org_id(&self) -> &str {
        &self.org_id
    }

    pub fn project_id(&self) -> Uuid {
        self.project_id
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrustedScope {
    pub principal: Principal,
    pub project: ProjectScope,
}

impl TrustedScope {
    pub fn org_id(&self) -> &str {
        self.project.org_id()
    }

    pub fn project_id(&self) -> Uuid {
        self.project.project_id()
    }
}

pub fn trusted_scope(request: &Request) -> Result<TrustedScope, PortError> {
    let principal = request
        .extensions()
        .get::<Principal>()
        .cloned()
        .ok_or_else(|| {
            PortError::new(
                StatusCode::UNAUTHORIZED,
                "Authentication required. Retry with an authenticated request.",
            )
        })?;
    let project = request
        .extensions()
        .get::<ProjectScope>()
        .cloned()
        .ok_or_else(|| {
            PortError::new(
                StatusCode::BAD_REQUEST,
                "Project scope required. Retry with a selected project.",
            )
        })?;
    if principal.org_id() != project.org_id() || !principal.allows_project(project.project_id()) {
        return Err(PortError::not_found("Not found"));
    }
    Ok(TrustedScope { principal, project })
}
