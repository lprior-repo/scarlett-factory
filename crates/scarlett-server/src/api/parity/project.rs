use axum::http::{HeaderMap, HeaderName};
use sqlx::PgPool;
use uuid::Uuid;

use super::error::ApiError;
use super::principal::ApiPrincipal;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectScope {
    org_id: String,
    project_id: Uuid,
}

impl ProjectScope {
    pub const HEADER: HeaderName = HeaderName::from_static("x-scarlett-project");
    const WEBSOCKET_PROJECT_PREFIX: &'static str = "scarlett.project.";

    pub async fn from_websocket_headers(
        pool: &PgPool,
        principal: &ApiPrincipal,
        headers: &HeaderMap,
    ) -> Result<Self, ApiError> {
        let requested = websocket_project(headers)?;
        Self::resolve(pool, principal, requested.as_deref()).await
    }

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

    pub async fn from_headers(
        pool: &PgPool,
        principal: &ApiPrincipal,
        headers: &HeaderMap,
    ) -> Result<Self, ApiError> {
        let mut values = headers.get_all(Self::HEADER).iter();
        let Some(value) = values.next() else {
            return Self::resolve(pool, principal, None).await;
        };
        if values.next().is_some() {
            return Err(project_required());
        }
        let value = std::str::from_utf8(value.as_bytes()).map_err(|_| project_not_found())?;
        Self::resolve(pool, principal, Some(value.trim())).await
    }

    pub async fn resolve(
        pool: &PgPool,
        principal: &ApiPrincipal,
        requested: Option<&str>,
    ) -> Result<Self, ApiError> {
        let project_id = requested
            .map(parse_project)
            .transpose()?
            .ok_or_else(project_required)?;
        if !principal.allows_project(project_id) {
            return Err(project_not_found());
        }
        let exists = sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT 1 FROM factory_projects WHERE org_id = $1 AND id = $2)",
        )
        .bind(principal.org_id())
        .bind(project_id)
        .fetch_one(pool)
        .await
        .map_err(|_| {
            ApiError::new(
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                "Project lookup failed",
            )
        })?;
        if !exists {
            return Err(project_not_found());
        }
        Ok(Self::new(principal.org_id(), project_id))
    }
}

fn websocket_project(headers: &HeaderMap) -> Result<Option<String>, ApiError> {
    let mut header = None;
    for value in headers.get_all(ProjectScope::HEADER) {
        if header.is_some() {
            return Err(project_required());
        }
        let value = std::str::from_utf8(value.as_bytes()).map_err(|_| project_not_found())?;
        header = Some(value.trim().to_owned());
    }
    let mut protocol = None;
    for value in headers.get_all(axum::http::header::SEC_WEBSOCKET_PROTOCOL) {
        for entry in value.as_bytes().split(|byte| *byte == b',') {
            let Some(project) = entry
                .trim_ascii()
                .strip_prefix(ProjectScope::WEBSOCKET_PROJECT_PREFIX.as_bytes())
            else {
                continue;
            };
            if protocol.is_some() {
                return Err(project_required());
            }
            let project = std::str::from_utf8(project).map_err(|_| project_not_found())?;
            protocol = Some(project.trim().to_owned());
        }
    }
    match (header, protocol) {
        (Some(header), Some(protocol)) if header != protocol => Err(project_required()),
        (Some(project), _) | (None, Some(project)) => Ok(Some(project)),
        (None, None) => Ok(None),
    }
}

fn project_required() -> ApiError {
    ApiError::with_code(
        axum::http::StatusCode::BAD_REQUEST,
        "Select a project with X-Scarlett-Project.",
        "project_required",
    )
}

fn parse_project(value: &str) -> Result<Uuid, ApiError> {
    Uuid::parse_str(value).map_err(|_| project_not_found())
}

fn project_not_found() -> ApiError {
    ApiError::with_code(
        axum::http::StatusCode::NOT_FOUND,
        "Project not found.",
        "project_not_found",
    )
}

#[cfg(test)]
mod tests {
    use super::super::principal::PrincipalKind;
    use super::*;

    fn principal(projects: Vec<Uuid>) -> ApiPrincipal {
        ApiPrincipal::new("org", "user", projects, None, PrincipalKind::Local)
    }

    #[tokio::test]
    async fn missing_project_is_required_even_with_a_default_or_single_project() {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://localhost/scarlett")
            .unwrap_or_else(|error| panic!("pool: {error}"));
        let project = Uuid::new_v4();
        let mut principal = principal(vec![project]);
        let missing = ProjectScope::resolve(&pool, &principal, None)
            .await
            .unwrap_err();
        assert_eq!(missing.status(), axum::http::StatusCode::BAD_REQUEST);
        principal = ApiPrincipal::new(
            "org",
            "user",
            vec![project],
            Some(project),
            PrincipalKind::Local,
        );
        let defaulted = ProjectScope::resolve(&pool, &principal, None)
            .await
            .unwrap_err();
        assert_eq!(defaulted.status(), axum::http::StatusCode::BAD_REQUEST);
    }

    #[test]
    fn websocket_extraction_ignores_unrelated_tokens_but_rejects_malformed_projects() {
        let mut headers = HeaderMap::new();
        headers.insert(
            axum::http::header::SEC_WEBSOCKET_PROTOCOL,
            "scarlett.v1,other".parse().unwrap(),
        );
        assert!(websocket_project(&headers).unwrap().is_none());
        let mut raw =
            axum::http::HeaderValue::from_bytes(b"scarlett.v1,scarlett.project.\xff").unwrap();
        assert_eq!(
            websocket_project(&HeaderMap::from_iter([(
                axum::http::header::SEC_WEBSOCKET_PROTOCOL,
                raw.clone()
            )]))
            .unwrap_err()
            .status(),
            axum::http::StatusCode::NOT_FOUND
        );
        raw = axum::http::HeaderValue::from_bytes(b"\xff").unwrap();
        assert!(
            websocket_project(&HeaderMap::from_iter([(
                axum::http::header::SEC_WEBSOCKET_PROTOCOL,
                raw
            )]))
            .unwrap()
            .is_none()
        );
    }

    #[test]
    fn websocket_extraction_rejects_duplicate_and_conflicting_sources() {
        let first = Uuid::new_v4();
        let second = Uuid::new_v4();
        let mut headers = HeaderMap::new();
        headers.append(ProjectScope::HEADER, first.to_string().parse().unwrap());
        headers.append(ProjectScope::HEADER, second.to_string().parse().unwrap());
        assert_eq!(
            websocket_project(&headers).unwrap_err().status(),
            axum::http::StatusCode::BAD_REQUEST
        );
        headers.clear();
        headers.insert(
            axum::http::header::SEC_WEBSOCKET_PROTOCOL,
            format!("scarlett.project.{first},other,scarlett.project.{second}")
                .parse()
                .unwrap(),
        );
        assert_eq!(
            websocket_project(&headers).unwrap_err().status(),
            axum::http::StatusCode::BAD_REQUEST
        );
        headers.insert(
            axum::http::header::SEC_WEBSOCKET_PROTOCOL,
            format!("scarlett.project.{first}").parse().unwrap(),
        );
        headers.insert(ProjectScope::HEADER, second.to_string().parse().unwrap());
        assert_eq!(
            websocket_project(&headers).unwrap_err().status(),
            axum::http::StatusCode::BAD_REQUEST
        );
    }

    #[tokio::test]
    async fn ordinary_http_resolution_ignores_the_websocket_subprotocol() {
        let pool = sqlx::PgPool::connect_lazy("postgres://localhost/scarlett").unwrap();
        let mut headers = HeaderMap::new();
        headers.insert(
            axum::http::header::SEC_WEBSOCKET_PROTOCOL,
            format!("scarlett.project.{}", Uuid::new_v4())
                .parse()
                .unwrap(),
        );
        let error = ProjectScope::resolve(&pool, &principal(vec![]), None)
            .await
            .unwrap_err();
        assert_eq!(error.status(), axum::http::StatusCode::BAD_REQUEST);
        assert_eq!(headers.get(ProjectScope::HEADER), None);
    }

    #[test]
    fn explicit_scope_has_stable_accessors() {
        let project = Uuid::new_v4();
        let scope = ProjectScope::new("org", project);
        assert_eq!(scope.org_id(), "org");
        assert_eq!(scope.project_id(), project);
        assert_eq!(ProjectScope::HEADER.as_str(), "x-scarlett-project");
    }
}
