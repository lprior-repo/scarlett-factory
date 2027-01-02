mod session;

use std::io;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::ws::WebSocketUpgrade;
use axum::extract::{FromRequestParts, Path, Request};
use axum::http::request::Parts;
use axum::http::{HeaderMap, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use futures_util::future::BoxFuture;
use futures_util::FutureExt;
use scarlett_runtime::workspace::local_sandbox::LocalSandboxSpec;
use serde_json::json;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, watch};
use url::Url;
use uuid::Uuid;

use crate::units::contract::{
    ApiError, ApiPrincipal, CredentialStore, Family, Operation, PrincipalKind, ProjectScope, State,
    typed_not_implemented,
};

pub(crate) const PATH: &str = "/api/v1/runs/{id}/terminal";

const UNAVAILABLE: Operation = Operation {
    family: Family::RunApi,
    operation: "runTerminal",
    method: "GET",
    path: PATH,
    slice: "Terminal",
    state: State::Typed501,
    public: false,
    body_limit: 4_718_592,
};
const PROTOCOL: &str = "scarlett.v1";
const MAX_TERMINALS: u32 = 16;
const MAX_MESSAGE_BYTES: usize = 1024 * 1024;
const WRITE_BUFFER_BYTES: usize = 64 * 1024;
const DRAIN_BUDGET: Duration = Duration::from_secs(12);

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TerminalProject {
    pub org_id: String,
    pub project_id: Uuid,
    pub principal: ApiPrincipal,
}

#[derive(Debug)]
pub(crate) enum RunSandbox {
    UnknownRun,
    Missing,
    Unsupported,
    Local(LocalSandboxSpec),
}

pub(crate) trait TerminalAccess: Send + Sync + 'static {
    fn project<'a>(&'a self, parts: &'a Parts) -> BoxFuture<'a, Result<TerminalProject, Response>>;

    fn run_sandbox<'a>(
        &'a self,
        project: &'a TerminalProject,
        run: Uuid,
    ) -> BoxFuture<'a, Result<RunSandbox, Response>>;

    fn still_authorized<'a>(
        &'a self,
        project: &'a TerminalProject,
        run: Uuid,
    ) -> BoxFuture<'a, Result<(), Response>>;
}

#[derive(Clone)]
pub(crate) struct DatabaseAccess {
    pool: sqlx::PgPool,
}

impl DatabaseAccess {
    pub(crate) fn new(pool: sqlx::PgPool) -> Self {
        Self { pool }
    }

    async fn sandbox_ref(&self, project: &TerminalProject, run: Uuid) -> Result<Option<String>, Response> {
        sqlx::query_scalar(
            "SELECT s.sandbox_ref FROM public.scarlett_api_runs m
             JOIN flow.run r ON r.run_id=m.run_id AND r.project_id=m.project_id
             JOIN flow.scope s ON s.run_id=r.run_id AND s.execution=r.execution
             WHERE m.org=$1 AND m.project_id=$2 AND m.run_id=$3
               AND s.state='held' AND s.sandbox_ref IS NOT NULL
             ORDER BY s.scope, s.instance DESC LIMIT 1",
        )
        .bind(&project.org_id)
        .bind(project.project_id.to_string())
        .bind(run)
        .fetch_optional(&self.pool)
        .await
        .map(|value| value.flatten())
        .map_err(|_| error_response(StatusCode::INTERNAL_SERVER_ERROR, "Run lookup failed."))
    }

    async fn run_exists(&self, project: &TerminalProject, run: Uuid) -> Result<bool, Response> {
        sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM public.scarlett_api_runs \
             WHERE org=$1 AND project_id=$2 AND run_id=$3)",
        )
        .bind(&project.org_id)
        .bind(project.project_id.to_string())
        .bind(run)
        .fetch_one(&self.pool)
        .await
        .map_err(|_| error_response(StatusCode::INTERNAL_SERVER_ERROR, "Run lookup failed."))
    }
}

impl TerminalAccess for DatabaseAccess {
    fn project<'a>(&'a self, parts: &'a Parts) -> BoxFuture<'a, Result<TerminalProject, Response>> {
        let project = match (
            parts.extensions.get::<ProjectScope>(),
            parts.extensions.get::<ApiPrincipal>(),
        ) {
            (Some(scope), Some(principal)) => Ok(TerminalProject {
                org_id: scope.org_id().to_owned(),
                project_id: scope.project_id(),
                principal: principal.clone(),
            }),
            _ => Err(error_response(
                StatusCode::UNAUTHORIZED,
                "Authentication required.",
            )),
        };
        async move { project }.boxed()
    }

    fn run_sandbox<'a>(
        &'a self,
        project: &'a TerminalProject,
        run: Uuid,
    ) -> BoxFuture<'a, Result<RunSandbox, Response>> {
        async move {
            if !self.run_exists(project, run).await? {
                return Ok(RunSandbox::UnknownRun);
            }
            match self.sandbox_ref(project, run).await? {
                Some(directory) => Ok(RunSandbox::Local(LocalSandboxSpec {
                    id: run.to_string(),
                    working_directory: directory,
                    timeout_ms: scarlett_runtime::workspace::local_sandbox::LOCAL_SANDBOX_TIMEOUT_MS,
                    env: Default::default(),
                })),
                None => Ok(RunSandbox::Missing),
            }
        }
        .boxed()
    }

    fn still_authorized<'a>(
        &'a self,
        project: &'a TerminalProject,
        run: Uuid,
    ) -> BoxFuture<'a, Result<(), Response>> {
        async move {
            let principal = match project.principal.kind() {
                PrincipalKind::Local => ApiPrincipal::local_for_request(&self.pool)
                    .await
                    .map_err(reauthorization_error)?,
                PrincipalKind::Operator => {
                    return Err(error_response(
                        StatusCode::UNAUTHORIZED,
                        "Authentication required.",
                    ));
                }
                PrincipalKind::Session { credential_id }
                | PrincipalKind::Token { credential_id }
                | PrincipalKind::Worker { credential_id, .. } => {
                    CredentialStore::new(self.pool.clone())
                        .reauthorize(*credential_id, jiff::Timestamp::now())
                        .await
                        .map_err(reauthorization_error)?
                }
            };
            if principal.org_id() != project.org_id
                || !principal.allows_project(project.project_id)
            {
                return Err(error_response(
                    StatusCode::UNAUTHORIZED,
                    "Authentication required.",
                ));
            }
            ProjectScope::resolve(
                &self.pool,
                &principal,
                Some(&project.project_id.to_string()),
            )
            .await
            .map_err(reauthorization_error)?;
            if self.run_exists(project, run).await? {
                Ok(())
            } else {
                Err(error_response(StatusCode::UNAUTHORIZED, "Authentication required."))
            }
        }
        .boxed()
    }
}

#[derive(Clone)]
pub(crate) struct Access(pub Arc<dyn TerminalAccess>);

#[derive(Debug, Clone)]
pub(crate) struct Terminals {
    slots: Arc<Semaphore>,
    stop: watch::Receiver<bool>,
    host_path: Option<Arc<str>>,
}

impl Terminals {
    pub(crate) fn new(stop: watch::Receiver<bool>, host_path: Option<String>) -> Self {
        Self {
            slots: Arc::new(Semaphore::new(MAX_TERMINALS as usize)),
            stop,
            host_path: host_path.map(Arc::from),
        }
    }

    pub(crate) async fn drain(&self) -> io::Result<()> {
        match tokio::time::timeout(DRAIN_BUDGET, self.slots.acquire_many(MAX_TERMINALS)).await {
            Ok(Ok(_)) => Ok(()),
            Ok(Err(error)) => Err(io::Error::other(error)),
            Err(_) => Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "run terminals did not close",
            )),
        }
    }

    fn reserve(&self) -> Result<OwnedSemaphorePermit, Response> {
        if *self.stop.borrow() {
            return Err(error_response(
                StatusCode::SERVICE_UNAVAILABLE,
                "Server is shutting down.",
            ));
        }
        Arc::clone(&self.slots).try_acquire_owned().map_err(|_| {
            error_response(
                StatusCode::TOO_MANY_REQUESTS,
                "Too many terminals are open.",
            )
        })
    }
}

pub(crate) fn router<S: Clone + Send + Sync + 'static>() -> Router<S> {
    Router::new().route(PATH, get(run_terminal))
}

pub(crate) fn registered(method: &Method, path: &str) -> bool {
    method == Method::GET && crate::units::contract::path_matches(PATH, path)
}

pub(crate) fn preflight(request: &Request) -> bool {
    terminal_preflight(request.uri().query())
}

fn terminal_preflight(query: Option<&str>) -> bool {
    query.is_some_and(|query| {
        query
            .split('&')
            .any(|part| part.split_once('=').map_or(part, |(key, _)| key) == "preflight")
    })
}

pub(crate) fn foreign_origin(request: &Request) -> Option<Response> {
    (registered(request.method(), request.uri().path()) && !origin_allowed(request.headers()))
        .then(origin_refused)
}

async fn run_terminal(Path(run): Path<String>, request: Request) -> Response {
    let (mut parts, _) = request.into_parts();
    match admit(&run, &mut parts).await {
        Ok(response) | Err(response) => response,
    }
}

async fn admit(run: &str, parts: &mut Parts) -> Result<Response, Response> {
    if !origin_allowed(&parts.headers) {
        return Err(origin_refused());
    }
    let (Some(Access(access)), Some(terminals)) = (
        parts.extensions.get::<Access>().cloned(),
        parts.extensions.get::<Terminals>().cloned(),
    ) else {
        return Err(typed_not_implemented(&UNAVAILABLE, &parts.headers));
    };
    let project = access.project(parts).await?;
    let run = Uuid::parse_str(run)
        .map_err(|_| error_response(StatusCode::BAD_REQUEST, "Invalid run ID."))?;
    if terminal_preflight(parts.uri.query()) {
        let sandbox = access.run_sandbox(&project, run).await?;
        return match sandbox {
            RunSandbox::UnknownRun => {
                Err(error_response(StatusCode::NOT_FOUND, "Run not found."))
            }
            RunSandbox::Local(spec)
                if std::path::Path::new(&spec.working_directory).is_dir() =>
            {
                Ok(StatusCode::NO_CONTENT.into_response())
            }
            RunSandbox::Local(_) | RunSandbox::Missing => Err(error_response(
                StatusCode::CONFLICT,
                "No terminal sandbox is available for this run.",
            )),
            RunSandbox::Unsupported => Err(error_response(
                StatusCode::NOT_IMPLEMENTED,
                "This sandbox provider does not support terminals.",
            )),
        };
    }
    let sandbox = match access.run_sandbox(&project, run).await? {
        RunSandbox::UnknownRun => {
            return Err(error_response(StatusCode::NOT_FOUND, "Run not found."));
        }
        sandbox => sandbox,
    };
    let upgrade = WebSocketUpgrade::from_request_parts(parts, &())
        .await
        .map_err(IntoResponse::into_response)?;
    let slot = terminals.reserve()?;
    let access = Arc::clone(&access);
    Ok(upgrade
        .protocols([PROTOCOL])
        .max_message_size(MAX_MESSAGE_BYTES)
        .max_frame_size(MAX_MESSAGE_BYTES)
        .write_buffer_size(WRITE_BUFFER_BYTES)
        .max_write_buffer_size(MAX_MESSAGE_BYTES)
        .on_upgrade(move |socket| async move {
            session::serve(
                socket,
                sandbox,
                access,
                project,
                run,
                terminals.host_path.as_deref(),
                terminals.stop,
            )
            .await;
            drop(slot);
        }))
}

pub(in crate::units) fn origin_allowed(headers: &HeaderMap) -> bool {
    let mut origins = headers.get_all(header::ORIGIN).iter();
    let Some(origin) = origins.next() else {
        return true;
    };
    let origin = origin
        .to_str()
        .ok()
        .and_then(|value| Url::parse(value).ok());
    let host = headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok());
    let (Some(origin), Some(host), None) = (origin, host, origins.next()) else {
        return false;
    };
    Url::parse(&format!("{}://{host}", origin.scheme())).is_ok_and(|host| {
        origin.host().is_some()
            && origin.host() == host.host()
            && origin.port_or_known_default() == host.port_or_known_default()
    })
}

fn origin_refused() -> Response {
    error_response(StatusCode::FORBIDDEN, "WebSocket origin is not allowed.")
}

fn reauthorization_error(error: ApiError) -> Response {
    error_response(error.status(), &error.to_string())
}

fn error_response(status: StatusCode, detail: &str) -> Response {
    let body = json!({"errors": [{
        "status": status.as_u16().to_string(),
        "title": status.canonical_reason().unwrap_or("Unknown"),
        "detail": detail,
    }]});
    (status, Json(body)).into_response()
}

#[cfg(test)]
#[path = "terminal_tests.rs"]
mod tests;
