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

use crate::units::native_json;

pub(crate) const PROJECT_REQUIRED: &str = "Select a project with X-Scarlett-Project.";

const PROJECT_HEADER: &str = "x-scarlett-project";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct StoredScope {
    org_id: Arc<str>,
    project_id: Uuid,
    project_key: Arc<str>,
    user_id: Arc<str>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StoredResource {
    Agents,
    Skills,
    Workspaces,
    McpClients,
    PromptBlocks,
    Scorers,
}

impl StoredResource {
    const fn has_visibility(self) -> bool {
        matches!(self, Self::Agents | Self::Skills)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StoredAction {
    Read,
    Edit,
    Delete,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum AuthorFilter {
    Exact(String),
    OwnedOrPublic(String),
    PublicOrOwnedBy(String),
    PublicOf(String),
}

impl StoredScope {
    #[cfg_attr(not(test), allow(dead_code))]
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
        }
    }

    pub(crate) fn org_id(&self) -> &str {
        &self.org_id
    }

    pub(crate) fn user_id(&self) -> &str {
        &self.user_id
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

    pub(crate) fn resolve_for<'a>(
        request: &Request,
        pool: &'a sqlx::PgPool,
    ) -> impl Future<Output = Result<Self, Response>> + Send + use<'a> {
        let known = Self::of(request.extensions()).cloned();
        let headers = request.headers().clone();
        let auth = crate::units::request_auth::resolve_request_auth(request);
        async move {
        if let Some(scope) = known {
            return Ok(scope);
        }
        let Some(value) = headers.get(PROJECT_HEADER) else {
            return Err(native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":PROJECT_REQUIRED}),
                &headers,
            ));
        };
        let Some(project_id) = value
            .to_str()
            .ok()
            .and_then(|value| Uuid::parse_str(value).ok())
        else {
            return Err(project_not_found(&headers));
        };
        let Ok(auth) = auth else {
            return Err(native_json(
                StatusCode::UNAUTHORIZED,
                json!({"error":"unauthorized"}),
                &headers,
            ));
        };
        let project = sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM projects WHERE org_id = $1 AND id = $2::uuid)",
        )
        .bind(&auth.org_id)
        .bind(project_id)
        .fetch_one(pool)
        .await;
        match project {
            Ok(true) => Ok(Self::new(auth.org_id, project_id, auth.user_id)),
            Ok(false) => Err(project_not_found(&headers)),
            Err(error) => {
                tracing::error!(%error, "project scope lookup failed");
                Err(native_json(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({"error":"Internal Server Error"}),
                    &headers,
                ))
            }
        }
        }
    }

    pub(crate) fn from_verified(extensions: &Extensions) -> Option<Self> {
        let project = extensions.get::<crate::units::contract::ProjectScope>()?;
        let principal = extensions.get::<crate::units::contract::ApiPrincipal>()?;
        (project.org_id() == principal.org_id() && principal.allows_project(project.project_id()))
            .then(|| Self::new(project.org_id(), project.project_id(), principal.user_id()))
    }

    pub(crate) async fn resolve(mut request: Request, next: Next) -> Response {
        if Self::of(request.extensions()).is_some() {
            return next.run(request).await;
        }
        let headers = request.headers().clone();
        if !headers.contains_key(PROJECT_HEADER) {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":PROJECT_REQUIRED}),
                &headers,
            );
        }

        let pool = request
            .extensions()
            .get::<crate::units::ProjectReads>()
            .map(|storage| storage.pool.clone());
        let Some(pool) = pool else {
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Internal Server Error"}),
                request.headers(),
            );
        };

        match super::super::authorize_request(&pool, &request).await {
            Ok((principal, scope)) => {
                request.extensions_mut().insert(Self::new(
                    scope.org_id(),
                    scope.project_id(),
                    principal.user_id(),
                ));
                request.extensions_mut().insert(scope);
                request.extensions_mut().insert(principal);
                next.run(request).await
            }
            Err(error) => error.encode_agent_api(),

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

    pub(crate) fn require(
        extensions: &Extensions,
        headers: &HeaderMap,
    ) -> Result<Self, Box<Response>> {
        Self::of(extensions).cloned().ok_or_else(|| {
            Box::new(native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":PROJECT_REQUIRED}),
                headers,
            ))
        })
    }

    pub(crate) fn allows(&self, action: StoredAction, owner: Option<&str>, public: bool) -> bool {
        owner.is_none_or(|owner| owner == self.user_id())
            || (action == StoredAction::Read && public)
    }

    pub(crate) fn author_filter(&self, author: Option<&str>, public_only: bool) -> AuthorFilter {
        match author {
            None if public_only => AuthorFilter::PublicOrOwnedBy(self.user_id().to_owned()),
            Some(author) if author == self.user_id() => AuthorFilter::Exact(author.to_owned()),
            Some(author) => AuthorFilter::PublicOf(author.to_owned()),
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
            StoredResource::Workspaces
            | StoredResource::McpClients
            | StoredResource::PromptBlocks
            | StoredResource::Scorers => "FALSE",
        };
        match self {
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
            crate::units::request_auth::LOCAL_USER_ID,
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
            "scarlett_workflow_definitions",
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

    #[test]
    fn project_membership_does_not_open_another_owners_private_record() {
        let bob = StoredScope::new("org", Uuid::nil(), "bob");
        for action in [StoredAction::Read, StoredAction::Edit, StoredAction::Delete] {
            assert!(!bob.allows(action, Some("alice"), false), "{action:?}");
        }
    }

    #[test]
    fn owners_and_public_readers_keep_their_access() {
        let bob = StoredScope::new("org", Uuid::nil(), "bob");
        assert!(bob.allows(StoredAction::Delete, Some("bob"), false));
        assert!(bob.allows(StoredAction::Read, Some("alice"), true));
        assert!(!bob.allows(StoredAction::Edit, Some("alice"), true));
        assert!(!bob.allows(StoredAction::Delete, Some("alice"), true));
    }
}
