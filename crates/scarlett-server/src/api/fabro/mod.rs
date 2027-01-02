#![forbid(unsafe_code)]

use std::sync::Arc;

use axum::Router;
use axum::extract::Request;
use axum::http::{HeaderMap, header};
use axum::response::Response;

use super::{ProjectReads, factory_request_gate};

pub mod access;

use access::{
    AccessConfig, AccessFuture, AccessIdentity, AccessPrincipal, AccessState, AuthError,
    AuthMethod, CredentialResolver, DiagnosticsProvider, DiagnosticsReport, PostgresCliSessions,
    ServerMode, SpaRoot, SystemClock,
};

fn env(name: &str) -> Option<String> {
    crate::launch_environment::var(name)
}

fn config_from_environment() -> Result<AccessConfig, access::OpenApiError> {
    let dev_token = env("FABRO_DEV_TOKEN").filter(|token| !token.is_empty());
    let methods = if dev_token.is_some() {
        vec![AuthMethod::DevToken]
    } else {
        Vec::new()
    };
    let secure_cookie = env("SCARLETT_PUBLIC_URL")
        .as_deref()
        .is_some_and(|url| url.starts_with("https://"));
    Ok(AccessConfig {
        methods,
        dev_token,
        session_secret: env("SESSION_SECRET").map(String::into_bytes),
        secure_cookie,
        mode: ServerMode::Normal,
        openapi_json: Arc::new(access::pinned_openapi_json()?),
        version: Arc::from(env("SCARLETT_VERSION").unwrap_or_else(|| "0".to_owned())),
        spa_root: Arc::new(ScarlettSpaRoot),
    })
}

struct ScarlettCredentials {
    sessions: Arc<PostgresCliSessions>,
    dev_token: Option<String>,
}

fn local_principal() -> AccessPrincipal {
    AccessPrincipal {
        identity: AccessIdentity::new("scarlett:local", "local"),
        login: "local".to_owned(),
        auth_method: AuthMethod::Local,
        name: "Local user".to_owned(),
        email: String::new(),
        avatar_url: String::new(),
        user_url: String::new(),
    }
}

fn dev_principal() -> AccessPrincipal {
    AccessPrincipal {
        identity: AccessIdentity::new("fabro:dev", "dev"),
        login: "dev".to_owned(),
        auth_method: AuthMethod::DevToken,
        name: "Development User".to_owned(),
        email: "dev@localhost".to_owned(),
        avatar_url: "/images/logo.svg".to_owned(),
        user_url: String::new(),
    }
}

fn bearer_token(request: &Request) -> Option<&str> {
    let value = request.headers().get(header::AUTHORIZATION)?.to_str().ok()?;
    let (scheme, token) = value.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("bearer") || token.is_empty() {
        return None;
    }
    Some(token)
}

fn cli_user_agent(request: &Request) -> &str {
    request
        .headers()
        .get(header::USER_AGENT)
        .and_then(|value| value.to_str().ok())
        .filter(|value| !value.is_empty())
        .unwrap_or("fabro-cli")
}

impl CredentialResolver for ScarlettCredentials {
    fn resolve<'a>(
        &'a self,
        request: &'a Request,
    ) -> AccessFuture<'a, Result<AccessPrincipal, AuthError>> {
        Box::pin(async move {
            if let Some(token) = bearer_token(request) {
                let Some(expected) = self.dev_token.as_deref() else {
                    return Err(AuthError::Invalid);
                };
                if !access::valid_dev_token_format(token)
                    || !access::dev_token_matches(token, expected)
                {
                    return Err(AuthError::Invalid);
                }
                let now = jiff::Timestamp::now();
                let expires_at = now
                    .checked_add(jiff::Span::new().seconds(
                        i64::try_from(access::SESSION_LIFETIME.as_secs()).unwrap_or(i64::MAX),
                    ))
                    .map_err(|_| AuthError::Store)?;
                return self
                    .sessions
                    .authenticate_cli(
                        token,
                        cli_user_agent(request),
                        now,
                        expires_at,
                        &dev_principal(),
                    )
                    .await;
            }
            if request.headers().contains_key(header::AUTHORIZATION) {
                return Err(AuthError::Invalid);
            }
            if factory_request_gate::local_request(request) {
                return Ok(local_principal());
            }
            Err(AuthError::Missing)
        })
    }
}

struct StorageDiagnostics {
    storage: ProjectReads,
}

impl DiagnosticsProvider for StorageDiagnostics {
    fn run(&self) -> AccessFuture<'_, DiagnosticsReport> {
        Box::pin(async move {
            let check = match sqlx::query_scalar::<_, i64>("SELECT 1")
                .fetch_one(&self.storage.pool)
                .await
            {
                Ok(_) => access::DiagnosticsCheck {
                    name: "storage".to_owned(),
                    status: access::CheckStatus::Pass,
                    summary: "Storage is available".to_owned(),
                    details: Vec::new(),
                    remediation: None,
                },
                Err(error) => access::DiagnosticsCheck {
                    name: "storage".to_owned(),
                    status: access::CheckStatus::Error,
                    summary: "Storage is unavailable".to_owned(),
                    details: vec![access::CheckDetail {
                        text: error.to_string(),
                        warn: false,
                    }],
                    remediation: Some("Check the configured database connection.".to_owned()),
                },
            };
            DiagnosticsReport {
                version: "1".to_owned(),
                sections: vec![access::DiagnosticsSection {
                    title: "Server".to_owned(),
                    checks: vec![check],
                }],
            }
        })
    }
}

struct ScarlettSpaRoot;

impl SpaRoot for ScarlettSpaRoot {
    fn render<'a>(&'a self, headers: &'a HeaderMap) -> AccessFuture<'a, Response> {
        Box::pin(async move { super::factory_route_registry::welcome_html(headers) })
    }
}

pub fn router(storage: &ProjectReads) -> Result<Router, access::AccessInitError> {
    let config = config_from_environment()?;
    let sessions = Arc::new(PostgresCliSessions::new(storage.pool.clone()));
    let state = AccessState::new(
        config.clone(),
        Arc::new(ScarlettCredentials {
            sessions: Arc::clone(&sessions),
            dev_token: config.dev_token.clone(),
        }),
        sessions,
        Arc::new(StorageDiagnostics {
            storage: storage.clone(),
        }),
        Arc::new(SystemClock),
    )?;
    Ok(access::router(Arc::new(state)))
}

pub(crate) mod artifacts;
pub(crate) mod fb02;
pub(crate) mod fb03;
pub(crate) mod fb04;
pub(crate) mod fb05;
pub(crate) mod fb06;
pub(crate) mod fb07;
pub(crate) mod fb08;
pub(crate) mod fb09;
pub(crate) mod fb10;
pub(crate) mod fb11;
pub(crate) mod fb12;
pub(crate) mod fb13;
pub(crate) mod fb14_catalog;
pub(crate) mod fb14_credentials;
pub(crate) mod fb14_llm;
pub(crate) mod fb14_mount;
pub(crate) mod fb14_wire;
pub(crate) mod fb15;
pub(crate) mod fb16;
pub(crate) mod fb17;
pub(crate) mod models;
pub(crate) mod terminal;
