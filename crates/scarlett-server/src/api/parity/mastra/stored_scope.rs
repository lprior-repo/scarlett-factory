use axum::{
    extract::Request,
    http::{Extensions, HeaderMap, StatusCode},
    middleware::Next,
    response::Response,
};
use serde_json::json;
use sqlx::{Postgres, QueryBuilder};
use std::sync::Arc;
use uuid::Uuid;

use crate::units::{factory_request_auth, native_json};

pub(crate) const PROJECT_HEADER: &str = "x-scarlett-project";
pub(crate) const PROJECT_REQUIRED: &str = "Select a project with X-Scarlett-Project.";
pub(crate) const PROJECT_NOT_FOUND: &str = "Project not found";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct StoredScope {
    org_id: Arc<str>,
    project_id: Uuid,
    project_key: Arc<str>,
    user_id: Arc<str>,
    permissions: Option<Arc<[String]>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StoredResource {
    Agents,
    Skills,
    Workspaces,
}

impl StoredResource {
    const fn name(self) -> &'static str {
        match self {
            Self::Agents => "stored-agents",
            Self::Skills => "stored-skills",
            Self::Workspaces => "stored-workspaces",
        }
    }

    const fn has_visibility(self) -> bool {
        !matches!(self, Self::Workspaces)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StoredAction {
    Read,
    Edit,
    Delete,
}

impl StoredAction {
    const fn name(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Edit => "edit",
            Self::Delete => "delete",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum AuthorFilter {
    Unrestricted,
    Exact(String),
    OwnedOrPublic(String),
    PublicOrOwnedBy(String),
    PublicOf(String),
}

impl StoredScope {
    pub(crate) fn new(
        org_id: impl Into<Arc<str>>,
        project_id: Uuid,
        user_id: impl Into<Arc<str>>,
    ) -> Self {
        Self {
            org_id: org_id.into(),
            project_id,
            project_key: project_id.to_string().into(),
            user_id: user_id.into(),
            permissions: None,
        }
    }

    #[cfg(test)]
    pub(crate) fn with_permissions(mut self, permissions: Vec<String>) -> Self {
        self.permissions = Some(permissions.into());
        self
    }

    pub(crate) fn org_id(&self) -> &str {
        &self.org_id
    }

    pub(crate) const fn project_id(&self) -> Uuid {
        self.project_id
    }

    pub(crate) fn project_key(&self) -> &str {
        &self.project_key
    }

    pub(crate) fn of(extensions: &Extensions) -> Option<&Self> {
        extensions.get()
    }

    pub(crate) fn from_verified(extensions: &Extensions) -> Option<Self> {
        let project = extensions.get::<crate::units::parity::ProjectScope>()?;
        let principal = extensions.get::<crate::units::parity::ApiPrincipal>()?;
        (project.org_id() == principal.org_id() && principal.allows_project(project.project_id()))
            .then(|| Self::new(project.org_id(), project.project_id(), principal.user_id()))
    }

    pub(crate) async fn resolve(mut request: Request, next: Next) -> Response {
        if Self::of(request.extensions()).is_some() {
            return next.run(request).await;
        }
        let headers = request.headers().clone();
        let Some(value) = request.headers().get(PROJECT_HEADER) else {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":PROJECT_REQUIRED}),
                &headers,
            );
        };
        let Ok(value) = value.to_str() else {
            return project_not_found(&headers);
        };
        let Ok(project_id) = Uuid::parse_str(value) else {
            return project_not_found(&headers);
        };
        let Ok(auth) = crate::units::factory_request_auth::resolve_request_auth(&request) else {
            return native_json(
                StatusCode::UNAUTHORIZED,
                json!({"error":"unauthorized"}),
                &headers,
            );
        };
        let pool = request
            .extensions()
            .get::<crate::units::ProjectReads>()
            .map(|storage| storage.pool.clone());
        let Some(pool) = pool else {
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Internal Server Error"}),
                &headers,
            );
        };
        let project = sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM factory_projects WHERE org_id = $1 AND id = $2::uuid)",
        )
        .bind(&auth.org_id)
        .bind(project_id)
        .fetch_one(&pool)
        .await;
        match project {
            Ok(true) => {
                request
                    .extensions_mut()
                    .insert(Self::new(auth.org_id, project_id, auth.user_id));
                next.run(request).await
            }
            Ok(false) => project_not_found(&headers),
            Err(error) => {
                tracing::error!(%error, "project scope lookup failed");
                native_json(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({"error":"Internal Server Error"}),
                    &headers,
                )
            }
        }
    }

    pub(crate) fn push(&self, sql: &mut QueryBuilder<'_, Postgres>, alias: &'static str) {
        sql.push(alias)
            .push(".org_id=")
            .push_bind(self.org_id.to_string())
            .push(" AND ")
            .push(alias)
            .push(".project_id=")
            .push_bind(self.project_key.to_string())
            .push("::uuid");
    }

    pub(crate) fn user_id(&self) -> &str {
        &self.user_id
    }

    pub(crate) async fn require(
        pool: &sqlx::PgPool,
        request: &Request,
        headers: &HeaderMap,
    ) -> Result<Self, Box<Response>> {
        let auth = factory_request_auth::resolve_request_auth(request).map_err(|error| {
            let (status, message) = match error {
                factory_request_auth::RequestAuthError::AuthRequired => {
                    (StatusCode::UNAUTHORIZED, "Authentication required")
                }
                factory_request_auth::RequestAuthError::OrgRequired => {
                    (StatusCode::FORBIDDEN, "Organization required")
                }
            };
            Box::new(native_json(status, json!({"error":message}), headers))
        })?;
        let values = request
            .headers()
            .get_all(PROJECT_HEADER)
            .iter()
            .collect::<Vec<_>>();
        let project_id = match values.as_slice() {
            [value] => value
                .to_str()
                .ok()
                .and_then(|value| Uuid::parse_str(value).ok()),
            _ => None,
        };
        let Some(project_id) = project_id else {
            return Err(Box::new(native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":PROJECT_REQUIRED}),
                headers,
            )));
        };
        let exists = sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM factory_projects WHERE org_id=$1 AND id=$2::uuid)",
        )
        .bind(&auth.org_id)
        .bind(project_id)
        .fetch_one(pool)
        .await
        .map_err(|error| {
            tracing::error!("Stored project scope lookup failed: {error}");
            Box::new(native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Internal Server Error"}),
                headers,
            ))
        })?;
        if !exists {
            return Err(Box::new(native_json(
                StatusCode::NOT_FOUND,
                json!({"error":PROJECT_NOT_FOUND}),
                headers,
            )));
        }
        Ok(Self::new(auth.org_id, project_id, auth.user_id))
    }

    pub(crate) fn permit(
        &self,
        resource: StoredResource,
        action: &str,
        headers: &HeaderMap,
    ) -> Result<(), Box<Response>> {
        let Some(permissions) = &self.permissions else {
            return Ok(());
        };
        let required = format!("{}:{action}", resource.name());
        if permissions
            .iter()
            .any(|granted| matches_permission(granted, &required))
        {
            return Ok(());
        }
        Err(Box::new(native_json(
            StatusCode::FORBIDDEN,
            json!({
                "error":"Forbidden",
                "message":format!("Missing required permission: {required}")
            }),
            headers,
        )))
    }

    pub(crate) fn is_admin(&self, resource: StoredResource) -> bool {
        self.permissions.as_ref().is_some_and(|permissions| {
            permissions.iter().any(|granted| {
                granted == "*"
                    || granted
                        .strip_prefix(resource.name())
                        .is_some_and(|rest| rest == ":*" || rest == ":admin")
            })
        })
    }

    pub(crate) fn allows(
        &self,
        resource: StoredResource,
        action: StoredAction,
        id: &str,
        owner: Option<&str>,
        public: bool,
    ) -> bool {
        owner.is_none_or(|owner| owner == self.user_id())
            || (action == StoredAction::Read && public)
            || self.is_admin(resource)
            || self.holds_grant(resource, action, id)
    }

    fn holds_grant(&self, resource: StoredResource, action: StoredAction, id: &str) -> bool {
        let required = format!("{}:{}:{id}", resource.name(), action.name());
        self.permissions.as_ref().is_some_and(|permissions| {
            permissions.iter().any(|granted| {
                granted.split(':').count() >= 3 && matches_permission(granted, &required)
            })
        })
    }

    pub(crate) fn author_filter(
        &self,
        resource: StoredResource,
        author: Option<&str>,
        public_only: bool,
    ) -> AuthorFilter {
        match author {
            None if public_only => AuthorFilter::PublicOrOwnedBy(self.user_id().to_owned()),
            Some(author) if self.is_admin(resource) || author == self.user_id() => {
                AuthorFilter::Exact(author.to_owned())
            }
            Some(author) => AuthorFilter::PublicOf(author.to_owned()),
            None if self.is_admin(resource) => AuthorFilter::Unrestricted,
            None => AuthorFilter::OwnedOrPublic(self.user_id().to_owned()),
        }
    }
}

fn project_not_found(headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::NOT_FOUND,
        json!({"error":"Project not found"}),
        headers,
    )
}

impl AuthorFilter {
    pub(crate) fn push(&self, sql: &mut QueryBuilder<'_, Postgres>, resource: StoredResource) {
        let public = match resource {
            StoredResource::Agents => "(a.visibility='public' AND a.status='published')",
            StoredResource::Skills => "a.visibility='public'",
            StoredResource::Workspaces => "FALSE",
        };
        match self {
            Self::Unrestricted => {}
            Self::Exact(author) => {
                sql.push(" AND a.\"authorId\"=").push_bind(author.clone());
            }
            Self::OwnedOrPublic(caller) => {
                sql.push(" AND (a.\"authorId\" IS NULL OR a.\"authorId\"=")
                    .push_bind(caller.clone())
                    .push(" OR ")
                    .push(public)
                    .push(")");
            }
            Self::PublicOrOwnedBy(caller) => {
                sql.push(" AND (a.\"authorId\" IS NULL OR ").push(public);
                if resource.has_visibility() {
                    sql.push(" OR (a.visibility='public' AND a.\"authorId\"=")
                        .push_bind(caller.clone())
                        .push(")");
                }
                sql.push(")");
            }
            Self::PublicOf(author) => {
                sql.push(" AND a.\"authorId\"=")
                    .push_bind(author.clone())
                    .push(" AND ")
                    .push(public);
            }
        }
    }
}

fn matches_permission(granted: &str, required: &str) -> bool {
    if granted == "*" {
        return true;
    }
    let mut granted_parts = granted.split(':');
    let mut required_parts = required.split(':');
    let (Some(granted_resource), Some(granted_action)) =
        (granted_parts.next(), granted_parts.next())
    else {
        return granted == required;
    };
    let (Some(required_resource), Some(required_action)) =
        (required_parts.next(), required_parts.next())
    else {
        return granted == required;
    };
    let resource = granted_resource == "*"
        || granted_resource == required_resource
        || (granted_resource == "stored" && required_resource.starts_with("stored-"));
    resource
        && (granted_action == "*" || granted_action == required_action)
        && granted_parts
            .next()
            .is_none_or(|id| Some(id) == required_parts.next())
}

#[cfg(test)]
pub(crate) mod test_support {
    use super::StoredScope;
    use sqlx::PgPool;
    use uuid::Uuid;

    pub(crate) const ORG: &str = "stored-test-org";
    pub(crate) const PROJECT: Uuid = Uuid::from_u128(0x0340_0000_0000_4000_8000_0000_0000_0001);

    pub(crate) fn scope() -> StoredScope {
        StoredScope::new(
            ORG,
            PROJECT,
            crate::units::factory_request_auth::LOCAL_USER_ID,
        )
    }

    pub(crate) async fn scope_raw_inserts(pool: &PgPool) -> Result<(), sqlx::Error> {
        for table in [
            "scarlett_agents",
            "scarlett_agent_versions",
            "scarlett_skills",
            "scarlett_skill_versions",
            "scarlett_workspaces",
            "scarlett_workspace_versions",
            "scarlett_favorites",
        ] {
            sqlx::query(&format!(
                "ALTER TABLE IF EXISTS public.{table} ALTER COLUMN org_id SET DEFAULT '{ORG}', \
                 ALTER COLUMN project_id SET DEFAULT '{PROJECT}'"
            ))
            .execute(pool)
            .await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scope(permissions: &[&str]) -> StoredScope {
        StoredScope::new("org", Uuid::nil(), "bob")
            .with_permissions(permissions.iter().map(|p| (*p).to_owned()).collect())
    }

    fn bob_may(permissions: &[&str], action: StoredAction, id: &str) -> bool {
        scope(permissions).allows(StoredResource::Agents, action, id, Some("alice"), false)
    }

    #[test]
    fn broad_role_grants_never_open_another_owners_private_record() {
        for grant in [
            "stored-agents:read",
            "stored-agents:edit",
            "stored-skills:admin",
            "*:read",
        ] {
            assert!(!bob_may(&[grant], StoredAction::Read, "x"), "{grant}");
            assert!(!bob_may(&[grant], StoredAction::Edit, "x"), "{grant}");
        }
    }

    #[test]
    fn a_grant_naming_one_record_opens_only_that_record_and_action() {
        let grant = ["stored-agents:edit:x"];
        assert!(bob_may(&grant, StoredAction::Edit, "x"));
        assert!(!bob_may(&grant, StoredAction::Edit, "y"));
        assert!(!bob_may(&grant, StoredAction::Delete, "x"));
        assert!(bob_may(&["stored-agents:admin"], StoredAction::Delete, "x"));
    }

    #[test]
    fn public_records_are_readable_but_not_writable() {
        let bob = StoredScope::new("org", Uuid::nil(), "bob");
        let may = |action| bob.allows(StoredResource::Agents, action, "x", Some("alice"), true);
        assert!(may(StoredAction::Read));
        assert!(!may(StoredAction::Edit) && !may(StoredAction::Delete));
    }
}
