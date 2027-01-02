use rig_reqwest::reqwest;
mod catalog_environment;
mod connection_metadata;
mod gitlab_group_review;
mod gitlab_pacing;
mod health_mode;
mod install_runtime;
mod launch_environment;
mod launch_root;
mod logging;
mod request_view;
mod server_process;

#[path = "api/identity/host-gate.rs"]
mod host_gate;
#[path = "api/http/input-guard.rs"]
mod input_guard;
#[path = "api/http/spa.rs"]
mod spa;
#[path = "api/http/units.rs"]
mod units;
pub(crate) use units::original;
use units::original as delegation;

#[path = "api/http/boot.rs"]
mod boot;
#[path = "api/schema/fresh-schema.rs"]
mod fresh_schema;
mod http1_front;
mod http1_serve;
mod model_router;
mod run_engine;
mod run_identity;
mod studio_assets;
#[path = "contract/agent_api/vault.rs"]
pub mod vault;
mod workflow_import_boot;
mod workflow_smoke;

use std::error::Error;
use std::future::Future;

use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use axum::{
    body::Body,
    extract::{Request, State},
    http::{Method, StatusCode, Uri, header, uri::Authority},
    middleware::{self, Next},
    response::{IntoResponse, Response},
};
use hyper::body::Incoming;
use launch_root::shutdown_signal;
use scarlett_runtime::environment;
use scarlett_runtime::workspace::local_sandbox::{LocalFactorySandbox, SandboxEnv};
use spa::UiDist;
use sqlx::{PgPool, postgres::PgPoolOptions};
use tokio::sync::watch;

#[cfg(feature = "e2e-lab")]
fn github_lab_token_result()
-> Result<Option<units::github_collaborator::GithubTokenAuth>, Box<dyn Error>> {
    let api_base = units::github_collaborator::github_lab_base()
        .map_err(|error| -> Box<dyn Error> { error.into() })?;
    Ok(Some(units::github_collaborator::github_lab_client(
        &api_base,
    )?))
}

fn github_test_root() -> Result<Option<reqwest::Certificate>, Box<dyn Error>> {
    if !launch_root::lab_mode() {
        return Ok(None);
    }
    let Some(path) = std::env::var_os("SCARLETT_GITHUB_CA_FILE") else {
        return Ok(None);
    };
    Ok(Some(reqwest::Certificate::from_pem(&std::fs::read(path)?)?))
}

fn database_url() -> Result<String, Box<dyn Error>> {
    launch_environment::var("DATABASE_URL")
        .filter(|url| !url.trim().is_empty())
        .ok_or_else(|| "DATABASE_URL is required".into())
}

fn listener_address(configured: Option<&str>, port: u16) -> Result<SocketAddr, std::io::Error> {
    let address = match configured {
        Some(value) => value.parse::<std::net::IpAddr>().map_err(|error| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!("SCARLETT_LISTEN_ADDRESS is invalid: {error}"),
            )
        })?,
        None => Ipv4Addr::LOCALHOST.into(),
    };
    if !address.is_loopback() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "SCARLETT_LISTEN_ADDRESS must be a loopback address",
        ));
    }
    Ok(SocketAddr::new(address, port))
}

#[cfg(test)]
mod listener_address_tests {
    use super::listener_address;
    use std::net::SocketAddr;

    #[test]
    fn defaults_to_ipv4_loopback() {
        assert_eq!(
            listener_address(None, 4112).ok(),
            Some(SocketAddr::from(([127, 0, 0, 1], 4112))),
        );
    }

    #[test]
    fn accepts_configured_ipv4_and_ipv6_loopback() {
        assert_eq!(
            listener_address(Some("127.0.0.2"), 4112).ok(),
            Some(SocketAddr::from(([127, 0, 0, 2], 4112))),
        );
        assert_eq!(
            listener_address(Some("::1"), 4112).ok(),
            Some(SocketAddr::from(([0, 0, 0, 0, 0, 0, 0, 1], 4112))),
        );
    }

    #[test]
    fn rejects_non_loopback_and_malformed_addresses() {
        for address in ["0.0.0.0", "192.0.2.1", "::"] {
            assert!(listener_address(Some(address), 4112).is_err());
        }
        assert!(listener_address(Some("localhost"), 4112).is_err());
    }
}

fn source_control_integrations(
    github: bool,
    gitlab: bool,
) -> Result<&'static [&'static str], Box<dyn Error>> {
    match std::env::var("SCARLETT_SOURCE_CONTROL_FIXTURE").as_deref() {
        Ok("github,gitlab" | "gitlab") => Ok(&["github", "gitlab"]),
        Ok("github") => Ok(&["github"]),
        Err(std::env::VarError::NotPresent) if gitlab && !github => Ok(&["gitlab"]),
        Err(std::env::VarError::NotPresent) if gitlab => Ok(&["github", "gitlab"]),
        Err(std::env::VarError::NotPresent) => Ok(&["github"]),
        _ => Err("unknown disposable source-control fixture configuration".into()),
    }
}

fn build_source_control_config() -> Result<environment::SourceControlConfig, String> {
    environment::build_source_control_config(
        launch_environment::var,
        environment::gh_cli_auth_token,
    )
}

fn loopback(host: &str) -> bool {
    host.eq_ignore_ascii_case("localhost")
        || host
            .rsplit_once('.')
            .is_some_and(|(_, suffix)| suffix.eq_ignore_ascii_case("localhost"))
        || host == "[::1]"
        || host
            .parse::<Ipv4Addr>()
            .is_ok_and(|address| address.is_loopback())
}

fn local_ui_request(request: &Request) -> bool {
    let mut hosts = request.headers().get_all(header::HOST).iter();
    let Some(host) = hosts.next().and_then(|value| value.to_str().ok()) else {
        return false;
    };
    let Ok(host) = Authority::try_from(host) else {
        return false;
    };
    if request.uri().authority().is_some() || hosts.next().is_some() || !loopback(host.host()) {
        return false;
    }
    let mut origins = request.headers().get_all(header::ORIGIN).iter();
    origins.next().is_none_or(|origin| {
        origins.next().is_none()
            && origin
                .to_str()
                .ok()
                .and_then(|origin| url::Url::parse(origin).ok())
                .is_some_and(|origin| origin.host_str().is_some_and(loopback))
    })
}

#[derive(Clone)]
struct UiRoutes {
    studio: Option<UiDist>,
    dioxus: Option<UiDist>,
}

fn dioxus_install_redirect(routes: &UiRoutes, request: &Request) -> Option<Response> {
    if routes.dioxus.is_none()
        || !matches!(*request.method(), Method::GET | Method::HEAD)
        || !local_ui_request(request)
        || !host_gate::is_bare_install_page(request.uri().path())
    {
        return None;
    }
    let path = request.uri().path();
    let destination = match request.uri().query() {
        Some(query) => format!("/dioxus{path}?{query}"),
        None => format!("/dioxus{path}"),
    };
    let mut response = (StatusCode::FOUND, [(header::LOCATION, destination)]).into_response();
    units::add_cors(request.headers(), response.headers_mut());
    Some(response)
}

fn strip_dioxus_prefix(uri: &Uri) -> Option<Uri> {
    let rest = uri.path().strip_prefix("/dioxus")?;
    if !rest.is_empty() && !rest.starts_with('/') {
        return None;
    }
    let rest = if rest.is_empty() { "/" } else { rest };
    let path_and_query = match uri.query() {
        Some(query) => format!("{rest}?{query}"),
        None => rest.to_owned(),
    };
    Uri::builder().path_and_query(path_and_query).build().ok()
}

fn dioxus_home_redirect(routes: &UiRoutes, request: &Request) -> Option<Response> {
    if routes.dioxus.is_none()
        || !matches!(*request.method(), Method::GET | Method::HEAD)
        || request.uri().path() != "/"
        || !local_ui_request(request)
        || !request
            .headers()
            .get(header::ACCEPT)
            .is_some_and(|value| value.to_str().is_ok_and(spa::explicitly_accepts_html))
    {
        return None;
    }
    let destination = match request.uri().query() {
        Some(query) => format!("/dioxus/?{query}"),
        None => "/dioxus/".to_owned(),
    };
    let mut response = (StatusCode::FOUND, [(header::LOCATION, destination)]).into_response();
    units::add_cors(request.headers(), response.headers_mut());
    Some(response)
}

async fn serve_ui(
    State((routes, mcp_discovery_mounted, mcp_enabled)): State<(UiRoutes, bool, bool)>,
    request: Request,
    next: Next,
) -> Response {
    if matches!(*request.method(), Method::GET | Method::HEAD)
        && request.uri().path() == "/"
        && units::run_api::access::root_json_requested(request.headers())
    {
        return next.run(request).await;
    }
    if units::builtin_mcp::discovery_path(request.uri().path())
        || request.uri().path().starts_with("/browser/")
    {
        return next.run(request).await;
    }
    if let Some(response) =
        units::login_redirect(&request).or_else(|| dioxus_home_redirect(&routes, &request))
    {
        return response;
    }
    // Browsers can request the origin icon before the WASM document link loads.
    if routes.dioxus.is_some()
        && request.uri().path() == "/favicon.ico"
        && matches!(*request.method(), Method::GET | Method::HEAD)
        && local_ui_request(&request)
    {
        let icon = include_str!("../../scarlett-web/assets/favicon.svg");
        return (
            [
                (header::CONTENT_TYPE, "image/svg+xml"),
                (header::CACHE_CONTROL, "no-cache"),
            ],
            if request.method() == Method::HEAD {
                ""
            } else {
                icon
            },
        )
            .into_response();
    }
    if let Some(response) = dioxus_install_redirect(&routes, &request) {
        return response;
    }
    let dioxus_route = match &routes.dioxus {
        Some(dist) => strip_dioxus_prefix(request.uri()).map(|uri| (dist, uri)),
        None => None,
    };
    let install_route = dioxus_route.is_some()
        && matches!(*request.method(), Method::GET | Method::HEAD)
        && host_gate::is_install_page(request.uri().path());
    let (dist, uri) = match dioxus_route {
        Some(route) => route,
        None => match &routes.studio {
            Some(studio) => (studio, request.uri().clone()),
            None => return next.run(request).await,
        },
    };
    let allow_vite_html_fallback = if mcp_enabled {
        units::should_serve_vite_html_fallback(
            request.method(),
            request.uri().path(),
            request.headers(),
        )
    } else {
        units::should_serve_vite_html_fallback_mcp_disabled(
            request.method(),
            request.uri().path(),
            request.headers(),
        )
    };
    let served = dist
        .serve(
            request.method(),
            &uri,
            request.headers(),
            allow_vite_html_fallback || install_route,
            mcp_discovery_mounted,
            mcp_enabled,
        )
        .await;
    match served {
        Ok(Some(mut response)) => {
            if !local_ui_request(&request) {
                if request.uri().path() == "/api"
                    && matches!(*request.method(), Method::GET | Method::HEAD)
                {
                    return next.run(request).await;
                }
                if let Some(gated) = units::native_request_gate(&request) {
                    return gated;
                }
            }
            units::add_cors(request.headers(), response.headers_mut());
            response
        }
        Ok(None) => next.run(request).await,
        Err(error) => {
            eprintln!("Could not serve UI asset: {error}");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

#[cfg(test)]
mod ui_entry_tests {
    use super::*;
    use axum::{Router, routing::get};
    use tower::ServiceExt;

    #[tokio::test]
    async fn packaged_browser_root_redirects_without_intercepting_api_or_studio()
    -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        std::fs::write(temp.path().join("index.html"), "Dioxus bundle")?;
        std::fs::create_dir(temp.path().join("assets"))?;
        std::fs::write(temp.path().join("assets/app.js"), "standalone loader")?;
        let dioxus = UiDist::open(temp.path()).await?;
        let app = |dioxus| {
            Router::new()
                .route("/api/fixture", get(|| async { "API response" }))
                .fallback(|| async { "Studio fallback" })
                .layer(middleware::from_fn_with_state(
                    (
                        UiRoutes {
                            studio: None,
                            dioxus,
                        },
                        false,
                        false,
                    ),
                    serve_ui,
                ))
        };
        let request = |method, path, accept| {
            Request::builder()
                .extension(crate::connection_metadata::loopback())
                .method(method)
                .uri(path)
                .header(header::HOST, "localhost")
                .header(header::ACCEPT, accept)
                .body(Body::empty())
        };
        let mounted = app(Some(dioxus));
        let response = mounted
            .clone()
            .oneshot(request(Method::GET, "/?tab=work%20items", "text/html")?)
            .await?;
        assert_eq!(response.status(), StatusCode::FOUND);
        assert_eq!(
            response
                .headers()
                .get(header::LOCATION)
                .and_then(|header| header.to_str().ok()),
            Some("/dioxus/?tab=work%20items")
        );
        let response = mounted
            .clone()
            .oneshot(request(Method::HEAD, "/", "text/html")?)
            .await?;
        assert_eq!(response.status(), StatusCode::FOUND);
        assert_eq!(
            response
                .headers()
                .get(header::LOCATION)
                .and_then(|header| header.to_str().ok()),
            Some("/dioxus/")
        );
        for (app, method, path, accept, expected) in [
            (
                mounted.clone(),
                Method::GET,
                "/dioxus/",
                "text/html",
                "Dioxus bundle",
            ),
            (
                mounted.clone(),
                Method::GET,
                "/dioxus/assets/app.js",
                "*/*",
                "standalone loader",
            ),
            (
                mounted.clone(),
                Method::GET,
                "/api/fixture",
                "text/html",
                "API response",
            ),
            (
                mounted.clone(),
                Method::GET,
                "/",
                "application/json",
                "Studio fallback",
            ),
            (mounted, Method::POST, "/", "text/html", "Studio fallback"),
            (app(None), Method::GET, "/", "text/html", "Studio fallback"),
        ] {
            let response = app.oneshot(request(method, path, accept)?).await?;
            assert_eq!(response.status(), StatusCode::OK, "{path}");
            assert_eq!(
                axum::body::to_bytes(response.into_body(), 128).await?,
                expected
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn installer_token_url_redirects_to_dioxus_without_intercepting_api() -> anyhow::Result<()>
    {
        let temp = tempfile::tempdir()?;
        std::fs::write(temp.path().join("index.html"), "Dioxus bundle")?;
        let dioxus = UiDist::open(temp.path()).await?;
        let app = Router::new()
            .route("/install/session", get(|| async { "API response" }))
            .fallback(|| async { "Studio fallback" })
            .layer(middleware::from_fn_with_state(
                (
                    UiRoutes {
                        studio: None,
                        dioxus: Some(dioxus),
                    },
                    false,
                    false,
                ),
                serve_ui,
            ));
        let request = |path| {
            Request::builder()
                .extension(crate::connection_metadata::loopback())
                .method(Method::GET)
                .uri(path)
                .header(header::HOST, "localhost")
                .header(header::ACCEPT, "text/html")
                .body(Body::empty())
        };
        for (path, destination, body) in [
            (
                "/install?token=secret",
                Some("/dioxus/install?token=secret"),
                None,
            ),
            (
                "/install/server?token=secret",
                Some("/dioxus/install/server?token=secret"),
                None,
            ),
            ("/install/session", None, Some("API response")),
            ("/install/other", None, Some("Studio fallback")),
            ("/dioxus/install?token=secret", None, Some("Dioxus bundle")),
        ] {
            let response = app.clone().oneshot(request(path)?).await?;
            assert_eq!(
                response
                    .headers()
                    .get(header::LOCATION)
                    .and_then(|header| header.to_str().ok()),
                destination,
                "{path}"
            );
            match body {
                Some(expected) => {
                    assert_eq!(response.status(), StatusCode::OK, "{path}");
                    assert_eq!(
                        axum::body::to_bytes(response.into_body(), 128).await?,
                        expected
                    );
                }
                None => assert_eq!(response.status(), StatusCode::FOUND, "{path}"),
            }
        }
        Ok(())
    }
}

fn is_js_whitespace(character: char) -> bool {
    character == '\u{feff}' || (character.is_whitespace() && character != '\u{85}')
}

const BUILD_MODE: &str = "scarlett-build-mode:native-only";

fn configured_project_matches(
    expected_id: &str,
    expected_name: &str,
    actual: Option<(&str, &str)>,
) -> bool {
    actual == Some((expected_id, expected_name))
}

async fn validate_fleet_catalog(
    pool: &PgPool,
    config: Option<&scarlett_runtime::fleet_config::FleetConfig>,
) -> Result<(), Box<dyn Error>> {
    let Some(config) = config else {
        return Ok(());
    };
    for lane in config.lanes() {
        let actual = sqlx::query_as::<_, (String, String)>(
            "SELECT id::text, name FROM projects WHERE org_id = 'local' AND id::text = $1",
        )
        .bind(lane.project_id())
        .fetch_optional(pool)
        .await?;
        if !configured_project_matches(
            lane.project_id(),
            lane.project_name(),
            actual
                .as_ref()
                .map(|(id, name)| (id.as_str(), name.as_str())),
        ) {
            return Err(std::io::Error::other(format!(
                "Fleet startup failed: configured project {} is missing from the trusted local Factory catalog or its name does not match",
                lane.project_id()
            ))
            .into());
        }
    }
    Ok(())
}

#[cfg(test)]
mod fleet_catalog_startup_tests {
    use super::configured_project_matches;

    #[test]
    fn enabled_catalog_rejects_a_configured_name_mismatch() {
        assert!(!configured_project_matches(
            "configured-id",
            "Trusted project",
            Some(("configured-id", "Different project")),
        ));
    }

    #[test]
    fn enabled_catalog_rejects_an_id_mismatch() {
        assert!(!configured_project_matches(
            "configured-id",
            "Trusted project",
            Some(("other-id", "Trusted project")),
        ));
    }
}

mod queue_workers;
mod startup;
mod startup_workers;

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    startup::run().await
}

async fn serve_until_shutdown<S, Sig>(
    serving: S,
    signal: Sig,
    drain_budget: Duration,
) -> std::io::Result<()>
where
    S: Future<Output = std::io::Result<()>>,
    Sig: Future<Output = ()>,
{
    tokio::pin!(serving);
    tokio::pin!(signal);
    tokio::select! {
        biased;
        () = &mut signal => {
            tokio::time::timeout(drain_budget, &mut serving)
                .await
                .unwrap_or_else(|_| Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "HTTP listener did not drain",
                )))
        },
        result = &mut serving => result,
    }
}

#[cfg(test)]
mod serve_until_shutdown_tests {
    use super::serve_until_shutdown;
    use std::{io, time::Duration};
    use tokio::sync::watch;

    #[tokio::test]
    async fn shutdown_signal_stops_workers_before_listener_drain() {
        let (stop, mut stop_rx) = watch::channel(false);
        let serving = async move {
            stop_rx.changed().await.map_err(io::Error::other)?;
            if !*stop_rx.borrow() {
                return Err(io::Error::other("listener woke without stop signal"));
            }
            Ok(())
        };
        let signal = async move {
            stop.send_replace(true);
        };

        let result = serve_until_shutdown(serving, signal, Duration::from_secs(1)).await;

        assert!(result.is_ok());
    }

    #[tokio::test]
    async fn shutdown_timeout_returns_error_after_signal() {
        let (stop, _stop_rx) = watch::channel(false);
        let signal = async move {
            stop.send_replace(true);
        };

        let result = serve_until_shutdown(
            std::future::pending::<Result<(), io::Error>>(),
            signal,
            Duration::ZERO,
        )
        .await;

        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::TimedOut);
    }

    #[tokio::test]
    async fn listener_exit_does_not_wait_for_shutdown_signal() {
        let result = serve_until_shutdown(
            std::future::ready(Ok(())),
            std::future::pending::<()>(),
            Duration::from_secs(1),
        )
        .await;

        assert!(result.is_ok());
    }
}

async fn serve_health_only(address: std::net::SocketAddrV4) -> Result<(), Box<dyn Error>> {
    let listener = tokio::net::TcpListener::bind(address).await?;
    let router = scarlett_runtime::health::probe_router();
    axum::serve(listener, router)
        .with_graceful_shutdown(shutdown_signal())
        .await?;
    Ok(())
}

trait DrainReport {
    fn settled_message(self) -> String;
}

impl DrainReport for u64 {
    fn settled_message(self) -> String {
        format!("; {self} decisions settled")
    }
}

impl DrainReport for () {
    fn settled_message(self) -> String {
        String::new()
    }
}

async fn drain_dispatch_worker<T: DrainReport + Send + 'static>(
    lane: &str,
    worker: Option<tokio::task::JoinHandle<T>>,
    budget: Duration,
) -> std::io::Result<()> {
    let Some(mut worker) = worker else {
        return Ok(());
    };
    match tokio::time::timeout(budget, &mut worker).await {
        Ok(Ok(settled)) => {
            eprintln!("Native {lane} worker drained{}", settled.settled_message());
            Ok(())
        }
        Ok(Err(error)) => Err(std::io::Error::other(error)),
        Err(_) => {
            worker.abort();
            if let Ok(Err(error)) = tokio::time::timeout(Duration::from_secs(1), worker).await
                && !error.is_cancelled()
            {
                return Err(std::io::Error::other(error));
            }
            Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                format!("native {lane} worker did not drain"),
            ))
        }
    }
}

fn sandbox_factory() -> Result<LocalFactorySandbox, Box<dyn Error>> {
    let host = scarlett_runtime::workspace::local_sandbox::host_env(launch_environment::var);
    let home = host.get("HOME").cloned().unwrap_or_default();
    let env_root =
        launch_environment::var(scarlett_runtime::workspace::local_sandbox::ROOT_ENV_KEY);
    let root =
        scarlett_runtime::workspace::local_sandbox::resolve_root(None, env_root.as_deref(), &home);
    let session_root = root.clone();
    Ok(LocalFactorySandbox::new(
        root,
        SandboxEnv::PerSession(Box::new(move |session_id| {
            scarlett_runtime::workspace::local_sandbox::scarlett_session_env(
                &host,
                &session_root,
                session_id,
            )
            .1
        })),
    ))
}
