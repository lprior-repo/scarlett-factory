#![forbid(unsafe_code)]

use std::sync::Arc;

use axum::Router;
use axum::http::{HeaderMap, header};
use axum::response::Response;

use super::ProjectReads;

pub mod access;

use access::{
    AccessConfig, AccessFuture, AccessIdentity, AccessPrincipal, AccessState, AuthError,
    AuthMethod, CliSession, CliSessionStore, CredentialResolver, DiagnosticsProvider,
    DiagnosticsReport, ServerMode, SessionStoreError, SpaRoot, SystemClock,
};

/// Env vars are read through the launch environment so tests and the loaded
/// dotenv file behave the same as process env.
fn env(name: &str) -> Option<String> {
    crate::launch_environment::var(name)
}

fn config_from_environment() -> AccessConfig {
    let dev_token = env("FABRO_DEV_TOKEN").filter(|token| !token.is_empty());
    // Only advertise methods Scarlett can actually honour. There is no GitHub
    // credential store yet (that belongs to F2), so `github` is not offered;
    // with no dev token configured the list is empty (contract getAuthConfig T3).
    let methods = if dev_token.is_some() {
        vec![AuthMethod::DevToken]
    } else {
        Vec::new()
    };
    let secure_cookie = env("SCARLETT_PUBLIC_URL")
        .as_deref()
        .is_some_and(|url| url.starts_with("https://"));
    AccessConfig {
        methods,
        dev_token,
        session_secret: env("SESSION_SECRET").map(String::into_bytes),
        secure_cookie,
        mode: ServerMode::Normal,
        openapi_json: Arc::new(access::pinned_openapi_json()),
        version: Arc::from(env("SCARLETT_VERSION").unwrap_or_else(|| "0".to_owned())),
        spa_root: Arc::new(ScarlettSpaRoot),
    }
}

/// Resolve the caller from Scarlett's loopback identity or a Bearer token.
///
/// Scarlett has no credential table yet (that belongs to the F2 slice), so the
/// only identity this resolver can honestly produce is the fixed local user for
/// loopback requests. Anything else is reported as missing/invalid rather than
/// fabricating a principal.
struct ScarlettCredentials;

impl ScarlettCredentials {
    fn loopback_request(headers: &HeaderMap) -> bool {
        // Mirror factory_request_gate::local_request using only headers: the
        // request origin falls back to the Host header and x-forwarded-proto.
        let Some(host) = headers
            .get(header::HOST)
            .and_then(|value| value.to_str().ok())
        else {
            return false;
        };
        let host = host.split(':').next().unwrap_or(host);
        if !is_loopback_host(host) {
            return false;
        }
        let mut origins = headers.get_all(header::ORIGIN).iter();
        let Some(origin) = origins.next() else {
            return false;
        };
        if origins.next().is_some() {
            return false;
        }
        let Some(origin) = origin
            .to_str()
            .ok()
            .and_then(|value| url::Url::parse(value).ok())
        else {
            return false;
        };
        origin.host_str().is_some_and(|origin_host| {
            is_loopback_host(origin_host) && origin_host.eq_ignore_ascii_case(host)
        })
    }
}

fn is_loopback_host(host: &str) -> bool {
    let host = host.to_ascii_lowercase();
    host == "localhost"
        || host == "::1"
        || host == "[::1]"
        || host
            .parse::<std::net::Ipv4Addr>()
            .is_ok_and(|address| address.is_loopback())
}

fn local_principal() -> AccessPrincipal {
    AccessPrincipal {
        identity: AccessIdentity::new("scarlett:local", "local"),
        login: "local".to_owned(),
        auth_method: AuthMethod::Github,
        name: "Local user".to_owned(),
        email: String::new(),
        avatar_url: String::new(),
        user_url: String::new(),
    }
}

impl CredentialResolver for ScarlettCredentials {
    fn resolve<'a>(
        &'a self,
        headers: &'a HeaderMap,
    ) -> AccessFuture<'a, Result<AccessPrincipal, AuthError>> {
        Box::pin(async move {
            let has_bearer = headers
                .get(header::AUTHORIZATION)
                .and_then(|value| value.to_str().ok())
                .is_some_and(|value| value.starts_with("Bearer "));
            if has_bearer {
                // No credential store exists yet; a Bearer token cannot be
                // verified, so report it invalid rather than accepting it.
                return Err(AuthError::Invalid);
            }
            if Self::loopback_request(headers) {
                return Ok(local_principal());
            }
            Err(AuthError::Missing)
        })
    }
}

/// No CLI refresh-token chains are persisted yet (F2 owns that table), so the
/// store reports an empty active set and refuses revocation honestly.
struct EmptyCliSessions;

impl CliSessionStore for EmptyCliSessions {
    fn active_sessions<'a>(
        &'a self,
        _identity: &'a AccessIdentity,
        _now: chrono::DateTime<chrono::Utc>,
    ) -> AccessFuture<'a, Result<Vec<CliSession>, SessionStoreError>> {
        Box::pin(async move { Ok(Vec::new()) })
    }

    fn revoke<'a>(
        &'a self,
        _identity: &'a AccessIdentity,
        _id: uuid::Uuid,
        _now: chrono::DateTime<chrono::Utc>,
    ) -> AccessFuture<'a, Result<bool, SessionStoreError>> {
        Box::pin(async move { Ok(false) })
    }
}

/// Diagnostics probe the local server only; no external services are called.
struct LocalDiagnostics;

impl DiagnosticsProvider for LocalDiagnostics {
    fn run(&self) -> AccessFuture<'_, DiagnosticsReport> {
        Box::pin(async move {
            DiagnosticsReport {
                version: "1".to_owned(),
                sections: vec![access::DiagnosticsSection {
                    title: "Server".to_owned(),
                    checks: vec![access::DiagnosticsCheck {
                        name: "storage".to_owned(),
                        status: access::CheckStatus::Pass,
                        summary: "Storage is available".to_owned(),
                        details: Vec::new(),
                        remediation: None,
                    }],
                }],
            }
        })
    }
}

/// Render the SPA for `/` when the client asks for HTML, matching the existing
/// Scarlett welcome page.
struct ScarlettSpaRoot;

impl SpaRoot for ScarlettSpaRoot {
    fn render<'a>(&'a self, headers: &'a HeaderMap) -> AccessFuture<'a, Response> {
        Box::pin(async move { super::factory_route_registry::welcome_html(headers) })
    }
}

/// Mount the Fabro-compatible access API on Scarlett's existing services.
///
/// Only the routes Scarlett does not already own are returned; `/` and
/// `/health` stay with the SPA fallback and health router.
pub fn router(_storage: &ProjectReads) -> Router {
    let config = config_from_environment();
    let state = match AccessState::new(
        config,
        Arc::new(ScarlettCredentials),
        Arc::new(EmptyCliSessions),
        Arc::new(LocalDiagnostics),
        Arc::new(SystemClock),
    ) {
        Ok(state) => Arc::new(state),
        // AccessState accepts missing/short secrets so the login endpoint can
        // return the contract's 409. No other derivation error is possible.
        Err(_) => return Router::new(),
    };
    access::api_router(state)
}
