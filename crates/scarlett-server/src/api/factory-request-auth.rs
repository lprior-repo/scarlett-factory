use axum::extract::Request;

use super::factory_request_gate;

pub(super) const LOCAL_USER_ID: &str = "local";
pub(super) const LOCAL_ORG_ID: Option<&str> = Some("local");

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

pub(crate) fn resolve_request_auth(request: &Request) -> Result<RequestAuth, RequestAuthError> {
    if let Some(principal) = request
        .extensions()
        .get::<super::parity::principal::ApiPrincipal>()
    {
        return Ok(RequestAuth {
            user_id: principal.user_id().to_owned(),
            org_id: principal.org_id().to_owned(),
        });
    }
    if !crate::connection_metadata::local_operator(request)
        || !(factory_request_gate::local_request(request)
            || factory_request_gate::browser_read(request))
    {
        return Err(RequestAuthError::AuthRequired);
    }
    local_identity()
}

pub(crate) fn resolve_native_flow_read_auth(
    request: &Request,
) -> Result<RequestAuth, RequestAuthError> {
    if let Some(principal) = request
        .extensions()
        .get::<super::parity::principal::ApiPrincipal>()
    {
        return Ok(RequestAuth {
            user_id: principal.user_id().to_owned(),
            org_id: principal.org_id().to_owned(),
        });
    }
    if !crate::connection_metadata::local_operator(request)
        || !factory_request_gate::native_flow_read(request)
    {
        return Err(RequestAuthError::AuthRequired);
    }
    local_identity()
}

fn local_identity() -> Result<RequestAuth, RequestAuthError> {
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
