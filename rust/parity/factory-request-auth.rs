//! Request auth for Factory routes: the port of `LocalFactoryAuth` (`local-auth.js`).
//!
//! A request is authenticated only when `factory_request_gate::local_request` accepts its host
//! and origin. The accepted request is the single local user in the local organization. The
//! organization is always set by `LocalFactoryAuth`, so `OrgRequired` is kept for the routes'
//! `organization_required` branch and is unreachable under the local provider.

use axum::extract::Request;

use super::factory_request_gate;

/// `LOCAL_FACTORY_USER.id` and `LOCAL_FACTORY_USER.organizationId` (`local-auth.js:3-7`).
const LOCAL_USER_ID: &str = "local";
const LOCAL_ORG_ID: Option<&str> = Some("local");

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RequestAuth {
    pub user_id: String,
    pub org_id: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RequestAuthError {
    AuthRequired,
    OrgRequired,
}

/// Resolve the viewer for a request. `AuthRequired` is the 401 `auth_required` branch;
/// `OrgRequired` is the 403 `organization_required` branch (`routes.js:11-22`).
pub(crate) fn resolve_request_auth(request: &Request) -> Result<RequestAuth, RequestAuthError> {
    if !factory_request_gate::local_request(request) {
        return Err(RequestAuthError::AuthRequired);
    }
    let org_id = LOCAL_ORG_ID
        .filter(|org_id| !org_id.is_empty())
        .ok_or(RequestAuthError::OrgRequired)?;
    Ok(RequestAuth {
        user_id: LOCAL_USER_ID.to_owned(),
        org_id: org_id.to_owned(),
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
        builder.body(Body::empty()).expect("request")
    }

    #[test]
    fn loopback_request_resolves_to_local_user_and_org() {
        let auth = resolve_request_auth(&request("/web/auth/current-user", "localhost:4111", None));
        assert_eq!(
            auth,
            Ok(RequestAuth {
                user_id: "local".to_owned(),
                org_id: "local".to_owned(),
            })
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
