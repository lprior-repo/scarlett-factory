#![forbid(unsafe_code)]

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderValue, Request};
use axum::middleware::Next;
use axum::response::Response;
use uuid::Uuid;

pub mod model;
pub mod pair;
pub mod sessions;

#[cfg(test)]
mod tests;
#[cfg(test)]
#[path = "sessions-production-tests.rs"]
mod sessions_production_tests;

pub use sessions::{AccessControl, AccessKind, ApiError, Scope, SessionService};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RouteMethod {
    Get,
    Post,
    Delete,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Operation {
    pub method: RouteMethod,
    pub path: &'static str,
    pub name: &'static str,
}

pub const OPERATIONS: [Operation; 13] = [
    Operation {
        method: RouteMethod::Get,
        path: "/api/v1/runs/{id}/sessions",
        name: "listRunSessions",
    },
    Operation {
        method: RouteMethod::Post,
        path: "/api/v1/runs/{id}/sessions",
        name: "createRunSession",
    },
    Operation {
        method: RouteMethod::Get,
        path: "/api/v1/sessions/{id}",
        name: "getSession",
    },
    Operation {
        method: RouteMethod::Get,
        path: "/api/v1/sessions/{id}/events",
        name: "listSessionEvents",
    },
    Operation {
        method: RouteMethod::Get,
        path: "/api/v1/sessions/{id}/attach",
        name: "attachSessionEvents",
    },
    Operation {
        method: RouteMethod::Post,
        path: "/api/v1/sessions/{id}/turns",
        name: "submitSessionTurn",
    },
    Operation {
        method: RouteMethod::Post,
        path: "/api/v1/sessions/{id}/turns/{turnId}/interrupt",
        name: "interruptSessionTurn",
    },
    Operation {
        method: RouteMethod::Get,
        path: "/api/v1/runs/{id}/pair",
        name: "getRunPairStatus",
    },
    Operation {
        method: RouteMethod::Post,
        path: "/api/v1/runs/{id}/pair",
        name: "startRunPair",
    },
    Operation {
        method: RouteMethod::Get,
        path: "/api/v1/runs/{id}/pair/{pair_id}",
        name: "getRunPair",
    },
    Operation {
        method: RouteMethod::Delete,
        path: "/api/v1/runs/{id}/pair/{pair_id}",
        name: "endRunPair",
    },
    Operation {
        method: RouteMethod::Post,
        path: "/api/v1/runs/{id}/pair/{pair_id}/messages",
        name: "sendRunPairMessage",
    },
    Operation {
        method: RouteMethod::Get,
        path: "/api/v1/runs/{id}/pair/{pair_id}/transcript",
        name: "getRunPairTranscript",
    },
];

#[derive(Clone)]
pub struct AppState {
    pub service: SessionService,
    pub access: Arc<dyn AccessControl>,
    pub pair_pool: Option<sqlx::PgPool>,
}

pub fn router(service: SessionService, access: Arc<dyn AccessControl>) -> Router {
    router_with_pair_pool(service, access, None)
}

fn router_with_pair_pool(service: SessionService, access: Arc<dyn AccessControl>, pair_pool: Option<sqlx::PgPool>) -> Router {
    Router::new()
        .merge(sessions::routes())
        .merge(pair::routes())
        .with_state(AppState { service, access, pair_pool })
        .layer(axum::middleware::from_fn(request_id_layer))
}

pub const REQUEST_ID_HEADER: &str = "x-request-id";

async fn request_id_layer(mut request: Request<Body>, next: Next) -> Response {
    let id = Uuid::new_v4().to_string();
    request.extensions_mut().insert(id.clone());
    let mut response = next.run(request).await;
    if let Ok(value) = HeaderValue::from_str(&id) {
        response.headers_mut().insert(REQUEST_ID_HEADER, value);
    }
    response
}

use axum::extract::Request as AccessRequest;
use axum::http::{HeaderMap, header};

use super::{ProjectReads, request_gate};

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
    let dev_token = env("SCARLETT_DEV_TOKEN").filter(|token| !token.is_empty());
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
    dev_token: Option<String>,
    pool: sqlx::PgPool,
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
        identity: AccessIdentity::new("run_api:dev", "dev"),
        login: "dev".to_owned(),
        auth_method: AuthMethod::DevToken,
        name: "Development User".to_owned(),
        email: "dev@localhost".to_owned(),
        avatar_url: "/images/logo.svg".to_owned(),
        user_url: String::new(),
    }
}

fn bearer_token<B>(request: &Request<B>) -> Option<&str> {
    let value = request.headers().get(header::AUTHORIZATION)?.to_str().ok()?;
    let (scheme, token) = value.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("bearer") || token.is_empty() {
        return None;
    }
    Some(token)
}

impl ScarlettCredentials {
    fn principal(principal: &super::contract::principal::ApiPrincipal) -> AccessPrincipal {
        let method = match principal.kind() {
            super::contract::principal::PrincipalKind::Local => AuthMethod::Local,
            _ => AuthMethod::Github,
        };
        AccessPrincipal {
            identity: AccessIdentity::new("scarlett:api", principal.user_id()),
            login: principal.user_id().to_owned(),
            auth_method: method,
            name: principal.user_id().to_owned(),
            email: String::new(),
            avatar_url: String::new(),
            user_url: String::new(),
        }
    }
}

impl CredentialResolver for ScarlettCredentials {
    fn resolve<'a>(
        &'a self,
        request: &'a AccessRequest,
    ) -> AccessFuture<'a, Result<AccessPrincipal, AuthError>> {
        let token = bearer_token(request).map(str::to_owned);
        let unauthorized = request.headers().contains_key(header::AUTHORIZATION);
        let local = request_gate::local_request(request);
        let explicit = super::contract::principal::has_explicit_credential(request);
        let operator = crate::connection_metadata::local_operator(request);
        let input = super::contract::principal::ResolveInput::extract(request);
        let dev_token = self.dev_token.clone();
        let pool = self.pool.clone();
        Box::pin(async move {
            if let Some(token) = token {
                let Some(expected) = dev_token.as_deref() else {
                    return Err(AuthError::Invalid);
                };
                if !access::valid_dev_token_format(&token)
                    || !access::dev_token_matches(&token, expected)
                {
                    return Err(AuthError::Invalid);
                }
                return Ok(dev_principal());
            }
            if unauthorized {
                return Err(AuthError::Invalid);
            }
            if !explicit && operator && local {
                return Ok(local_principal());
            }
            match super::contract::principal::ApiPrincipal::resolve_input(
                &pool,
                input,
                jiff::Timestamp::now(),
            )
            .await
            {
                Ok(principal) => Ok(Self::principal(&principal)),
                Err(error) => Err(match error.status() {
                    axum::http::StatusCode::UNAUTHORIZED => AuthError::Invalid,
                    _ => AuthError::Store,
                }),
            }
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
                Err(error) => {
                    tracing::error!(%error, "storage diagnostics check failed");
                    access::DiagnosticsCheck {
                        name: "storage".to_owned(),
                        status: access::CheckStatus::Error,
                        summary: "Storage is unavailable".to_owned(),
                        details: vec![access::CheckDetail {
                            text: "storage query failed".to_owned(),
                            warn: false,
                        }],
                        remediation: Some("Check the configured database connection.".to_owned()),
                    }
                }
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

#[allow(dead_code)]
struct ScarlettSpaRoot;

impl SpaRoot for ScarlettSpaRoot {
    fn render<'a>(&'a self, headers: &'a HeaderMap) -> AccessFuture<'a, Response> {
        Box::pin(async move { super::route_registry_api::welcome_html(headers) })
    }
}

pub fn access_router(storage: &ProjectReads) -> Result<Router, access::AccessInitError> {
    let config = config_from_environment()?;
    let sessions = Arc::new(PostgresCliSessions::new(storage.pool.clone()));
    let state = AccessState::new(
        config.clone(),
        Arc::new(ScarlettCredentials {
            dev_token: config.dev_token.clone(),
            pool: storage.pool.clone(),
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
pub(crate) mod configuration;
pub(crate) mod control;
#[path = "control-presenter.rs"]
pub(crate) mod control_presenter;
pub(crate) mod installation;
pub(crate) mod run_listing;
pub(crate) mod run_control;
pub(crate) mod run_activity;
pub(crate) mod run_artifacts;
pub(crate) mod sandbox_operations;
pub(crate) mod pull_requests;
pub(crate) mod board_requests;
pub(crate) mod board_outcomes;
pub(crate) mod session_operations;
pub(crate) mod automations;
pub(crate) mod configuration_operations;
pub(crate) mod classifiers;
mod model_gateways;
pub(crate) mod model_catalog;
pub(crate) mod model_charge;
pub(crate) mod model_credentials;
pub(crate) mod model_completion;
pub(crate) mod model_routes;
pub(crate) mod model_wire;
pub(crate) mod insight_operations;
pub(crate) mod system_operations;
pub(crate) mod insights;
pub(crate) mod models;
pub(crate) mod production;
pub(crate) mod run_environment;
#[path = "runs.rs"]
pub(crate) mod runs;
#[path = "runs/production.rs"]
mod runs_production;
#[cfg(test)]
#[path = "runs/production-router-tests.rs"]
mod runs_production_router_tests;
#[path = "runs/store.rs"]
pub(crate) mod runs_store;

pub fn runs_production_state(pool: sqlx::PgPool) -> runs::RunsState {
    runs::RunsState {
        access: Arc::new(runs_production::ProductionAccess),
        store: Arc::new(runs_store::PgRunStore::new(pool)),
    }
}
pub(crate) mod system;
pub(crate) mod terminal;
pub(crate) mod vault;
#[cfg(test)]
#[path = "vault-tests.rs"]
mod vault_tests;
