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
    AuthMethod, CliSession, CliSessionStore, CredentialResolver, DiagnosticsProvider,
    DiagnosticsReport, ServerMode, SessionStoreError, SpaRoot, SystemClock,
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

struct ScarlettCredentials;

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

impl CredentialResolver for ScarlettCredentials {
    fn resolve<'a>(
        &'a self,
        request: &'a Request,
    ) -> AccessFuture<'a, Result<AccessPrincipal, AuthError>> {
        Box::pin(async move {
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

struct MissingCliSessions;

impl CliSessionStore for MissingCliSessions {
    fn active_sessions<'a>(
        &'a self,
        _identity: &'a AccessIdentity,
        _now: jiff::Timestamp,
    ) -> AccessFuture<'a, Result<Vec<CliSession>, SessionStoreError>> {
        Box::pin(async move { Err(SessionStoreError::NotImplemented { slice: "F2" }) })
    }

    fn revoke<'a>(
        &'a self,
        _identity: &'a AccessIdentity,
        _id: uuid::Uuid,
        _now: jiff::Timestamp,
    ) -> AccessFuture<'a, Result<bool, SessionStoreError>> {
        Box::pin(async move { Err(SessionStoreError::NotImplemented { slice: "F2" }) })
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
    let state = AccessState::new(
        config,
        Arc::new(ScarlettCredentials),
        Arc::new(MissingCliSessions),
        Arc::new(StorageDiagnostics {
            storage: storage.clone(),
        }),
        Arc::new(SystemClock),
    )?;
    Ok(access::router(Arc::new(state)))
}

pub(crate) mod artifacts;
pub(crate) mod fb02;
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
#[path = "runs.rs"]
pub(crate) mod runs;
pub(crate) mod terminal;
pub(crate) mod vault;
#[cfg(test)]
#[path = "vault-tests.rs"]
mod vault_tests;
