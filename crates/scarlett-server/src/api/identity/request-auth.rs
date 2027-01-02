use axum::extract::Request;

use super::request_gate;

pub(super) const LOCAL_USER_ID: &str = "local";
pub(super) const LOCAL_ORG_ID: Option<&str> = Some("local");

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RequestAuth {
    pub user_id: String,
    pub org_id: String,
    pub project_id: Option<uuid::Uuid>,
}

impl RequestAuth {
    #[cfg(target_os = "linux")]
    pub(crate) fn workspace_scope(
        &self,
    ) -> Option<scarlett_runtime::session_runtime::workspace_scope::WorkspaceScope> {
        Some(
            scarlett_runtime::session_runtime::workspace_scope::WorkspaceScope::new(
                self.org_id.clone(),
                self.project_id?,
                self.user_id.clone(),
            ),
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RequestAuthError {
    AuthRequired,
    OrgRequired,
}

pub(crate) fn resolve_request_auth(request: &Request) -> Result<RequestAuth, RequestAuthError> {
    if let Some(principal) = request
        .extensions()
        .get::<super::contract::principal::ApiPrincipal>()
    {
        return Ok(RequestAuth {
            user_id: principal.user_id().to_owned(),
            org_id: principal.org_id().to_owned(),
            project_id: request_project(request),
        });
    }
    if super::auth::sign_in_configured(request.extensions())
        || !crate::connection_metadata::local_operator(request)
        || !(request_gate::local_request(request)
            || request_gate::browser_read(request))
    {
        return Err(RequestAuthError::AuthRequired);
    }
    local_identity(request)
}

pub(crate) fn resolve_native_flow_read_auth(
    request: &Request,
) -> Result<RequestAuth, RequestAuthError> {
    if let Some(principal) = request
        .extensions()
        .get::<super::contract::principal::ApiPrincipal>()
    {
        return Ok(RequestAuth {
            user_id: principal.user_id().to_owned(),
            org_id: principal.org_id().to_owned(),
            project_id: request_project(request),
        });
    }
    if !crate::connection_metadata::local_operator(request)
        || super::auth::sign_in_configured(request.extensions())
        || !request_gate::native_flow_read(request)
    {
        return Err(RequestAuthError::AuthRequired);
    }
    local_identity(request)
}

pub(super) async fn card_mutation_auth(
    pool: &sqlx::PgPool,
    request: Request,
) -> Result<(RequestAuth, Option<String>, axum::http::request::Parts, axum::body::Body), super::contract::ApiError> {
    let auth = resolve_request_auth(&request).map_err(|_| super::contract::ApiError::unauthorized())?;
    let (parts, body) = request.into_parts();
    let project = match parts.extensions.get::<super::contract::ApiPrincipal>() {
        Some(principal) => Some(super::contract::ProjectScope::from_headers(pool, principal, &parts.headers)
            .await?.project_id().to_string()),
        None => None,
    };
    Ok((auth, project, parts, body))
}

fn local_identity(request: &Request) -> Result<RequestAuth, RequestAuthError> {
    let org_id = LOCAL_ORG_ID
        .filter(|org_id| !org_id.is_empty())
        .ok_or(RequestAuthError::OrgRequired)?;
    Ok(RequestAuth {
        user_id: LOCAL_USER_ID.to_owned(),
        org_id: org_id.to_owned(),
        project_id: request_project(request),
    })
}

fn request_project(request: &Request) -> Option<uuid::Uuid> {
    super::contract::agent_api::stored_scope::StoredScope::of(request.extensions())
        .map(super::contract::agent_api::stored_scope::StoredScope::project_id)
        .or_else(|| {
            request
                .extensions()
                .get::<super::contract::ProjectScope>()
                .map(super::contract::ProjectScope::project_id)
        })
}

#[cfg(test)]
mod tests {
    use axum::body::Body;
    use axum::http::Request as HttpRequest;

    use super::*;

    fn request(uri: &str, host: &str, origin: Option<&str>) -> Request {
        let mut builder = HttpRequest::builder().uri(uri).header("host", host);
        if let Some(origin) = origin {
            builder = builder.header("origin", origin);
        }
        let mut request = builder.body(Body::empty()).expect("request");
        request
            .extensions_mut()
            .insert(crate::connection_metadata::ConnectionMetadata::new(
                "127.0.0.1:12345".parse().expect("peer"),
                "127.0.0.1:4111".parse().expect("local"),
            ));
        request
    }

    #[test]
    fn loopback_request_resolves_to_local_user_and_org() {
        let auth = resolve_request_auth(&request(
            "/web/auth/current-user",
            "localhost:4111",
            Some("http://localhost:4111"),
        ));
        assert_eq!(
            auth,
            Ok(RequestAuth {
                user_id: "local".to_owned(),
                org_id: "local".to_owned(),
                project_id: None,
            })
        );
    }

    #[test]
    fn missing_origin_is_auth_required() {
        assert_eq!(
            resolve_request_auth(&request("/web/auth/current-user", "localhost:4111", None)),
            Err(RequestAuthError::AuthRequired)
        );
    }
    #[test]
    fn non_loopback_host_is_auth_required() {
        let auth = resolve_request_auth(&request("/web/auth/current-user", "example.com", None));
        assert_eq!(auth, Err(RequestAuthError::AuthRequired));
    }

    #[test]
    fn foreign_origin_is_auth_required() {
        let auth = resolve_request_auth(&request(
            "/web/auth/current-user",
            "localhost:4111",
            Some("https://example.com"),
        ));
        assert_eq!(auth, Err(RequestAuthError::AuthRequired));
    }
}
