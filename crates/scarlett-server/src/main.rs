use rig_reqwest::reqwest;
mod catalog_environment;
mod connection_metadata;
mod gitlab_group_review;
mod gitlab_pacing;
mod server_process;
mod health_mode;
mod install_runtime;
mod launch_environment;
mod launch_root;
mod logging;
mod request_view;

#[path = "api/factory-spa.rs"]
mod factory_spa;
#[path = "api/factory-host-gate.rs"]
mod host_gate;
#[path = "api/factory-input-guard.rs"]
mod input_guard;
#[path = "api/factory-units.rs"]
mod units;
pub(crate) use units::original;
use units::original as delegation;

#[path = "api/factory-boot.rs"]
mod boot;
#[path = "api/factory-fresh-schema.rs"]
mod fresh_schema;
mod http1_front;
mod http1_serve;
mod model_router;
mod run_engine;
mod run_identity;
mod studio_assets;
#[path = "parity/mastra/vault.rs"]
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
use factory_spa::UiDist;
use hyper::body::Incoming;
use launch_root::shutdown_signal;
use scarlett_runtime::environment;
use scarlett_runtime::workspace::local_sandbox::{LocalFactorySandbox, SandboxEnv};
use sqlx::{PgPool, postgres::PgPoolOptions};
use tokio::sync::watch;

#[cfg(feature = "e2e-lab")]
fn github_lab_token_result() -> Result<Option<units::github_collaborator::GithubTokenAuth>, Box<dyn Error>> {
    let api_base = units::github_collaborator::github_lab_base().map_err(|error| -> Box<dyn Error> { error.into() })?;
    Ok(Some(units::github_collaborator::github_lab_client(&api_base)?))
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
        || !request.headers().get(header::ACCEPT).is_some_and(|value| {
            value
                .to_str()
                .is_ok_and(factory_spa::explicitly_accepts_html)
        })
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
        && units::fabro::access::root_json_requested(request.headers())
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
            "SELECT id::text, name FROM factory_projects WHERE org_id = 'local' AND id::text = $1",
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

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    logging::install();
    server_process::mark_started();
    if let Some(address) = health_mode::address(std::env::args_os().skip(1))? {
        return serve_health_only(address).await;
    }
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--build-mode")) {
        println!("{BUILD_MODE}");
        return Ok(());
    }
    match std::env::args_os()
        .nth(1)
        .as_deref()
        .and_then(std::ffi::OsStr::to_str)
    {
        Some("workflow-smoke") => return workflow_smoke::run().await,
        Some("verify") => {
            return scarlett_runtime::cli::verify::run(std::env::args_os().skip(2)).await;
        }
        Some("fleet-control") => {
            if let Err(error) =
                scarlett_runtime::cli::fleet_control::run(std::env::args_os().skip(2)).await
            {
                eprintln!("fleet control failed: {error}");
                std::process::exit(1);
            }
            return Ok(());
        }
        _ => {}
    }
    launch_environment::load(PathBuf::from("."))?;
    let offline = matches!(
        launch_environment::var("SCARLETT_OFFLINE").as_deref(),
        Some("1" | "true")
    );
    let group_review = gitlab_group_review::Worker::load(offline)?;
    let dispatch_pause = scarlett_runtime::dispatcher::pause::DispatchPause::from_config(
        launch_environment::var(scarlett_runtime::dispatcher::pause::PAUSE_FILE_ENV).as_deref(),
    )?;
    let funding_policy = scarlett_runtime::funding_policy::FundingPolicy::load_from_env()
        .map_err(|error| {
            std::io::Error::other(format!("SCARLETT_FUNDING_POLICY cannot be used: {error}"))
        })?
        .map(Arc::new);
    let port = match launch_environment::var("PORT") {
        Some(port) => port.parse()?,
        None => 8080,
    };
    let address = listener_address(
        launch_environment::var("SCARLETT_LISTEN_ADDRESS")
            .or_else(|| {
                launch_environment::var("HOST").map(|host| {
                    if host.eq_ignore_ascii_case("localhost") {
                        Ipv4Addr::LOCALHOST.to_string()
                    } else {
                        host
                    }
                })
            })
            .as_deref(),
        port,
    )?;
    let database_url = database_url()?;
    let raw = match launch_environment::var("FACTORY_CREDENTIAL_ENCRYPTION_KEY") {
        Some(raw) if !raw.trim_matches(is_js_whitespace).is_empty() => raw,
        _ => {
            eprintln!("Error: FACTORY_CREDENTIAL_ENCRYPTION_KEY is required. See .env.example.");
            std::process::exit(1);
        }
    };
    let Some(sandbox_env_key) = units::SandboxEnvKey::from_config(&raw) else {
        eprintln!("Error: [FactorySecretEncryption] Key \"v1\" must be exactly 32 bytes.");
        std::process::exit(1);
    };
    let browser = if let Some(app_dir) = catalog_environment::app_data_dir() {
        let settings_path = app_dir.join("settings.json");
        let settings = match scarlett_runtime::settings::load_settings(&app_dir, &settings_path) {
            Ok(settings) => settings,
            Err(error) => {
                eprintln!("Error: loadSettings failed at startup: {error}");
                std::process::exit(1);
            }
        };
        if let Err(error) = scarlett_runtime::settings::load::check_boot_mode_defaults(&settings) {
            eprintln!("Error: applyModeDefaultsToModes failed at startup: {error}");
            std::process::exit(1);
        }
        settings
            .doc
            .get("browser")
            .and_then(units::browser::Runtime::configured)
    } else {
        None
    };
    let ui_routes = UiRoutes {
        studio: match launch_environment::var("SCARLETT_UI_DIST") {
            Some(path) if !path.is_empty() => Some(UiDist::open(path).await?),
            Some(_) | None => None,
        },
        dioxus: match launch_environment::var("SCARLETT_DIOXUS_UI_DIST") {
            Some(path) if !path.is_empty() => Some(UiDist::open(path).await?),
            Some(_) => None,
            None => match studio_assets::installed_dioxus_dist() {
                Some(path) => Some(UiDist::open(path).await?),
                None => None,
            },
        },
    };
    let capacity = |name: &'static str, default: u32, min: u32| -> Result<u32, std::io::Error> {
        match launch_environment::var(name) {
            None => Ok(default),
            Some(value) => value
                .parse::<u32>()
                .ok()
                .filter(|v| (min..=256).contains(v))
                .ok_or_else(|| std::io::Error::other(format!("{name} must be in {min}..=256"))),
        }
    };
    let runs = capacity("SCARLETT_RUN_SLOTS", 8, 1)?;
    let interactive = capacity("SCARLETT_INTERACTIVE_SLOTS", 2, 1)?;
    let pool = PgPoolOptions::new()
        .max_connections(capacity("SCARLETT_DB_CONNECTIONS", 4, 4)?)
        .connect_with(scarlett_runtime::pg::native_database::connect_options(
            &database_url,
        )?)
        .await?;
    let mut connection = pool.acquire().await?;
    let schema_outcome = match fresh_schema::ensure_public_schema(&mut connection).await {
        Ok(outcome) => outcome,
        Err(error) => {
            eprintln!("native startup schema check failed: {error}");
            return Err(error.into());
        }
    };
    eprintln!("public schema startup: {schema_outcome:?}");
    let ddl = fresh_schema::startup_ddl_pool(&pool).await?;
    let altered = fresh_schema::reconcile_scarlett_tables(&ddl).await?;
    eprintln!("reconciled {altered} existing scarlett table(s) to expected columns");
    boot::initialize(&ddl)
        .await
        .map_err(std::io::Error::other)?;
    let reconciled = scarlett_runtime::api_runs::reconcile_interrupted(&pool)
        .await
        .map_err(std::io::Error::other)?;
    eprintln!("reconciled {reconciled} interrupted API run definition(s)");
    let performance_indexes = match fresh_schema::performance_index_pool(&pool).await {
        Ok(indexes) => Some(tokio::spawn(fresh_schema::ensure_performance_indexes(indexes))),
        Err(error) => {
            eprintln!("could not open a connection for performance indexes: {error}");
            None
        }
    };
    units::recover_start_leases(&pool).await;
    let installed_environment = install_runtime::load(&pool, &raw).await?;
    let pending_environment = install_runtime::pending_environment(&installed_environment);
    if install_runtime::has_completed_install() && !pending_environment.is_empty() {
        install_runtime::re_exec(&pending_environment)?;
        return Ok(());
    }
    if install_runtime::mode() == "install" {
        if let Some(url) = units::fabro::fb02::generated_bootstrap_url() {
            eprintln!("Scarlett install: http://127.0.0.1:{port}{url}");
        }
    }
    let sandboxes = sandbox_factory()?;
    let source_control_config = if install_runtime::mode() == "install" {
        environment::build_source_control_config(
            |name| {
                (name != "GITHUB_ACCESS_TOKEN" && !name.starts_with("GITHUB_APP_"))
                    .then(|| launch_environment::var(name))
                    .flatten()
            },
            || None,
        )
        .map_err(std::io::Error::other)?
    } else {
        build_source_control_config().map_err(std::io::Error::other)?
    };
    let mcp_configuration = units::mcp_metadata::discover();
    let fleet_config = scarlett_runtime::fleet_config::FleetConfig::load_from_env()?.map(Arc::new);
    units::observability_store::ensure_schema(&ddl).await?;
    let observability_indexes =
        match units::observability_scope::performance_index_pool(&pool).await {
            Ok(indexes) => Some(tokio::spawn(
                units::observability_scope::ensure_performance_indexes(indexes),
            )),
            Err(error) => {
                eprintln!("could not open a connection for observability indexes: {error}");
                None
            }
        };
    match scarlett_runtime::events::ensure_schema(&ddl).await {
        Ok(installed) => eprintln!("scarlett outcome events: {installed:?}"),
        Err(error) => {
            return Err(
                std::io::Error::other(format!("kickoff dispatcher schema: {error}")).into(),
            );
        }
    }
    validate_fleet_catalog(&pool, fleet_config.as_deref()).await?;
    if let Some(config) = fleet_config.as_ref() {
        scarlett_runtime::pg::fleet::ensure_fleet_schema_in(&ddl, "public", config.policy())
            .await
            .map_err(|error| {
                let detail = match error {
                    scarlett_runtime::pg::fleet::FleetError::PolicyMismatch => {
                        "SCARLETT_FLEET_CONFIG policy differs from the persisted public fleet policy; align the config with the stored policy or update it through the Fleet policy CAS API".to_owned()
                    }
                    error => format!("could not ensure the public schema: {error}"),
                };
                std::io::Error::other(format!("Fleet startup failed: {detail}"))
            })?;
    }
    ddl.close().await;
    drop(connection);
    let vector_store = match units::factory_scarlett_api_vector_pg::VectorPgConfig::from_env(
        launch_environment::var,
    )
    .map_err(|error| -> Box<dyn Error> { error.message.into() })?
    {
        Some(config) => Some(Arc::new(
            units::factory_scarlett_api_vector_pg::VectorPgStore::open_http(pool.clone(), config)
                .await
                .map_err(|error| -> Box<dyn Error> { error.message.into() })?,
        )),
        None => None,
    };
    let oauth_gitlab_token = if source_control_config.gitlab.is_none()
        && launch_environment::var("SCARLETT_DEPLOYMENT_ID").is_none()
    {
        units::load_gitlab_oauth_access_token(&pool, &sandbox_env_key).await?
    } else {
        None
    };
    let gitlab = if launch_environment::var("SCARLETT_DEPLOYMENT_ID").is_some() {
        None
    } else {
        let base = source_control_config
            .gitlab
            .as_ref()
            .and_then(|auth| auth.base_url.as_deref())
            .map(str::trim)
            .filter(|base| !base.is_empty())
            .map(str::to_owned)
            .or_else(|| {
                launch_environment::var("GITLAB_BASE_URL").filter(|base| !base.trim().is_empty())
            })
            .unwrap_or_else(|| "https://gitlab.com".to_owned());
        let token = source_control_config
            .gitlab
            .as_ref()
            .map(|auth| auth.access_token.clone())
            .or(oauth_gitlab_token);
        token
            .map(|token| units::gitlab::DirectGitLab::new(&base, &token).map(Arc::new))
            .transpose()?
    };
    let gitlab_oauth_configured = launch_environment::var("GITLAB_OAUTH_CLIENT_ID").is_some()
        && launch_environment::var("GITLAB_OAUTH_CLIENT_SECRET").is_some();
    let integrations = source_control_integrations(
        source_control_config.github.is_some(),
        gitlab.is_some() || gitlab_oauth_configured,
    )?;
    let linear = ["LINEAR_ACCESS_TOKEN", "LINEAR_API_KEY", "LINEAR_CLIENT_ID"]
        .iter().any(|key| launch_environment::var(key).is_some_and(|v| !v.trim().is_empty()))
        || sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM integration_connections WHERE integration_id='linear' AND org_id='local' AND user_id='local')")
            .fetch_one(&pool).await?;
    let integrations: &'static [&'static str] = match (linear, integrations) {
        (true, ["github"]) => &["github", "linear"],
        (true, ["gitlab"]) => &["gitlab", "linear"],
        (true, _) => &["github", "gitlab", "linear"],
        (false, ids) => ids,
    };
    let version_control_configured = source_control_config.github.is_some() || gitlab.is_some();
    let split_dry_run =
        launch_environment::var("MASTRA_FACTORY_WORK_ITEM_SPLIT").as_deref() == Some("dry-run");
    let split_window = units::SplitWindow::default();
    if !split_dry_run {
        let copied = units::complete_older_split(&pool, &split_window).await?;
        eprintln!("work item split copied {copied} legacy card(s)");
    }
    units::preload_boards(&pool).await;
    units::run_boot_source_migrations(&pool).await;
    if let Err(error) = units::migrate_sessions(&pool).await {
        tracing::warn!(%error, "Could not load sessions for resource migration");
    }
    let retired = workflow_import_boot::complete(&pool).await?;
    eprintln!(
        "workflow history import complete; confirmed retirement of {retired} legacy snapshot(s)"
    );
    let listener = tokio::net::TcpListener::bind(address).await?;
    server_process::mark_listening(listener.local_addr()?);
    let custom_providers = Arc::new(units::CustomProviders::new(
        pool.clone(),
        sandbox_env_key.clone(),
        launch_environment::var("SCARLETT_DEPLOYMENT_ID")
            .is_some_and(|id| !id.trim_matches(is_js_whitespace).is_empty()),
    ));
    let integration_readiness =
        units::IntegrationReadiness::start(pool.clone(), sandbox_env_key.clone()).await;

    let catalog_state = catalog_environment::catalog_state();
    let original = delegation::Original::Disabled;
    let feed = Arc::new(units::Feed::default());
    let (stop, _) = watch::channel(false);
    let model_router = model_router::start().await?;
    let engine_model = model_router
        .as_ref()
        .map(|router| (router.base_url(), "local".to_owned()));
    let identity = Arc::new(
        tokio::task::spawn_blocking(|| {
            run_identity::RunIdentity::load(
                run_engine::workspace_root()?,
                run_engine::configured_machine(),
            )
        })
        .await
        .map_err(|error| std::io::Error::other(format!("run engine identity: {error}")))?
        .map_err(|error| std::io::Error::other(format!("run engine identity: {error}")))?,
    );
    let run_engine = run_engine::start(&pool, Arc::clone(&identity), engine_model).await?;
    let router_failure = model_router.as_ref().map(|router| router.failure());
    let router_failure = async {
        match router_failure {
            Some(failure) => failure.await,
            None => std::future::pending().await,
        }
    };
    let runtime = units::DispatchRuntime::with_fleet_config(
        pool.clone(),
        stop.subscribe(),
        fleet_config.clone(),
        funding_policy,
    );
    let http_shutdown = stop.subscribe();
    let signal = async {
        tokio::select! {
            () = shutdown_signal() => {}
            () = install_runtime::restart_requested() => {}
            // Every turn would fail without it, so let the supervisor restart us.
            () = router_failure => {}
        }
        stop.send_replace(true);
    };
    tokio::pin!(signal);
    let dist_dir = PathBuf::from(".").join("dist");
    if let Some(home) = std::env::var_os("HOME")
        .map(std::path::PathBuf::from)
        .filter(|_| {
            scarlett_runtime::provider_registry_sync::auto_refresh_enabled(
                launch_environment::var("SCARLETT_OFFLINE").as_deref(),
                launch_environment::var("SCARLETT_AUTO_REFRESH_PROVIDERS").as_deref(),
                launch_environment::var("SCARLETT_DEV").as_deref(),
            )
        })
    {
        let cache = home.join(".cache/scarlett");
        let targets = scarlett_runtime::provider_registry_sync::Targets {
            global_json: cache.join("provider-registry.json"),
            global_types: cache.join("provider-types.generated.d.ts"),
            dist_json: dist_dir.join("provider-registry.json"),
            dist_types: dist_dir.join("llm/model/provider-types.generated.d.ts"),
            refresh_time: cache.join("gateway-refresh-time"),
        };
        let upstreams = scarlett_runtime::provider_registry_sync::Upstreams::default();
        let client = reqwest::Client::builder()
            .no_proxy()
            .retry(reqwest::retry::never())
            .build()?;
        tokio::spawn(async move {
            scarlett_runtime::provider_registry_sync::run_auto_refresh(
                &client,
                &upstreams,
                &targets,
                scarlett_runtime::provider_registry_sync::REFRESH_INTERVAL,
            )
            .await
        });
    }
    let stage_wake = runtime.wake.clone();
    let route_again_wake = units::RouteAgainWake(runtime.wake.clone());
    let dispatch_ledger = scarlett_runtime::dispatcher::slots::SlotsLedger::new();
    let dispatch_limits = scarlett_core::contracts::factory_dispatch_policy::DispatchLimits::new(
        Some(runs.into()),
        Some(interactive.into()),
    );
    let projects = units::ProjectReads {
        pool: pool.clone(),
        run_identity: Some(Arc::clone(&identity)),
        fleet_config: fleet_config.clone(),
        integrations,
        session_repository_registered: version_control_configured
            || std::env::var_os("SCARLETT_SOURCE_CONTROL_FIXTURE").is_some(),
        version_control_configured,
        #[cfg(target_os = "linux")]
        session_workspace_map: std::env::var_os("SCARLETT_SESSION_WORKSPACE_MAP")
            .map(|path| {
                units::factory_session_workspace::Mappings::load(std::path::Path::new(&path))
            })
            .transpose()?
            .map(Arc::new),
        native_features: true,
        mcp_configuration: mcp_configuration.clone(),
        github_configured: source_control_config.github.is_some()
            || std::env::var_os("SCARLETT_SOURCE_CONTROL_FIXTURE").is_some()
                && integrations.contains(&"github"),
        dispatch_enabled: true,
        sandbox_env_key,
        integrations_readiness: integration_readiness,
        sessions: Arc::new(scarlett_runtime::session_runtime::SessionRegistry::new(
            sandboxes,
        )),
        cold_model_catalog: std::env::var("SCARLETT_COLD_MODEL_CATALOG").as_deref() == Ok("yes")
            && launch_environment::var("SCARLETT_DEPLOYMENT_ID").is_none(),
        bm25_search: std::env::var("SCARLETT_WORKSPACE_BM25").as_deref() == Ok("yes"),
        catalog_state,
        gitlab,
        review_group: group_review.as_ref().map(|worker| worker.group.clone()),
        github_webhook_secret: match &source_control_config.github {
            Some(environment::GithubAuth::App { webhook_secret, .. }) => {
                webhook_secret.clone().unwrap_or_default()
            }
            _ => String::new(),
        },
        github_app: match &source_control_config.github {
            Some(environment::GithubAuth::App {
                app_id,
                private_key,
                slug,
                ..
            }) => Some(Arc::new(units::github_collaborator::GithubAppAuth::new(
                app_id.clone(),
                private_key.clone(),
                slug.clone(),
                github_test_root()?,
            )?)),
            _ => None,
        },
        github_token: match &source_control_config.github {
            Some(environment::GithubAuth::Token(token)) => {
                #[cfg(feature = "e2e-lab")]
                {
                    let lab = github_lab_token_result()?;
                    lab.or(Some(Arc::new(units::github_collaborator::GithubTokenAuth::new(
                        token.clone(),
                        github_test_root()?,
                    )?)))
                }
                #[cfg(not(feature = "e2e-lab"))]
                Some(Arc::new(units::github_collaborator::GithubTokenAuth::new(
                    token.clone(),
                    github_test_root()?,
                )?))
            }
            _ => None,
        },
        gitlab_webhook_secret: source_control_config
            .gitlab
            .as_ref()
            .and_then(|gitlab| gitlab.webhook_secret.clone())
            .unwrap_or_default(),
        provider_check_client: reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .build()?,
        run_slots: dispatch_ledger,
        dispatch_limits,
        dispatch_pause,
        vector_store,
        split_window,
    };
    let group_review = group_review
        .map(|worker| tokio::spawn(worker.run(projects.dispatch_pause.clone(), stop.subscribe())));
    let gitlab_backlog = (projects.gitlab.is_some()
        && projects.integrations.contains(&"gitlab")
        && !offline)
        .then(|| {
            tokio::spawn(units::run_gitlab_backlog(
                projects.clone(),
                Arc::clone(&feed),
                stop.subscribe(),
            ))
        });
    let review_comments = (!offline).then(|| {
        tokio::spawn(units::run_review_comments(
            projects.clone(),
            stop.subscribe(),
        ))
    });
    let github_backlog = ((projects.github_app.is_some() || projects.github_token.is_some())
        && projects.integrations.contains(&"github")
        && !offline)
        .then(|| {
            tokio::spawn(units::run_github_backlog(
                projects.clone(),
                Arc::clone(&feed),
                stop.subscribe(),
            ))
        });
    let notifications = projects
        .gitlab
        .is_some()
        .then(|| tokio::spawn(units::run_notifications(projects.clone(), stop.subscribe())));
    let stored_judge = units::factory_stored_judge_runtime::StoredJudgeConfig::from_process_env();
    let experiment_scoring = units::ScoringRuntime::new(stored_judge.clone());
    let experiment_scorers = tokio::spawn(
        experiment_scoring
            .clone()
            .run(projects.pool.clone(), stop.subscribe()),
    );
    let managed_dataset_runs =
        tokio::spawn(units::ManagedDatasetRuntime::new(projects.clone()).run(stop.subscribe()));
    let schedule_wake = units::ScheduleWake::default();
    let schedules = tokio::spawn(units::run_schedules(
        projects.clone(),
        stop.subscribe(),
        schedule_wake.clone(),
    ));
    let schedules_ma18_wake = std::sync::Arc::new(tokio::sync::Notify::new());
    let schedules_ma18 = tokio::spawn(units::run_schedules_ma18(
        projects.clone(),
        stop.subscribe(),
        schedules_ma18_wake,
    ));
    let workflow_recovery = tokio::spawn(units::run_workflow_recovery(
        projects.clone(),
        stop.subscribe(),
    ));
    let lease_recovery = tokio::spawn(units::run_lease_recovery(
        projects.clone(),
        stop.subscribe(),
    ));
    let agent_queue_recovery = tokio::spawn(units::run_agent_queue_recovery(
        projects.clone(),
        stop.subscribe(),
    ));
    let dispatcher = tokio::spawn(runtime.clone().run(
        projects.clone(),
        feed.clone(),
        stop.subscribe(),
    ));
    let background_task_reads = units::BackgroundTaskReads::from_setting(
        launch_environment::var("SCARLETT_BACKGROUND_TASK_READS").as_deref(),
    );
    // Mount the Fabro access routes after units::router so they sit outside the
    // Scarlett request gate: the Fabro handlers own their own authentication and
    // error bodies (matching upstream), instead of the gate's catch-all 401/404.
    // `/health` stays with the existing health router.
    let remote_cleanup = tokio::spawn(
        std::sync::Arc::new(units::fabro_sandboxes_cleanup::RemoteCleanup::new(
            projects.pool.clone(),
            units::fabro_sandboxes_driver::DriverProviders::new(projects.pool.clone()),
        ))
        .run(stop.subscribe()),
    );
    let fabro_access = units::fabro::access_router(&projects)?;
    let terminals =
        units::fabro::terminal::Terminals::new(stop.subscribe(), launch_environment::var("PATH"));
    let app = units::router(projects, feed, stage_wake, original.clone(), runtime)
        .merge(fabro_access)
        .layer(axum::Extension(Arc::clone(&identity)))
        .layer(axum::Extension(route_again_wake))
        .layer(axum::Extension(schedule_wake))
        .layer(axum::Extension(background_task_reads))
        .layer(axum::Extension(Arc::clone(&custom_providers)))
        .layer(axum::Extension(experiment_scoring))
        .layer(axum::Extension(stored_judge))
        .layer(axum::Extension(terminals.clone()));
    let app = app.layer(axum::Extension(dispatcher.abort_handle()));
    let mcp_discovery_mounted =
        units::mcp_metadata::discovery_mounted(mcp_configuration.as_deref());
    let mcp_enabled = units::mcp_metadata::routes_enabled(mcp_configuration.as_deref());
    let app = units::mcp_metadata::mount(app, mcp_configuration, original.clone());
    let app = match browser {
        Some(runtime) => app.layer(axum::Extension(runtime)),
        None => app,
    };
    let app = units::builtin_mcp::mount(
        app,
        units::builtin_mcp::discover(listener.local_addr()?.port()),
    );
    let app = if ui_routes.studio.is_some() || ui_routes.dioxus.is_some() {
        app.layer(middleware::from_fn_with_state(
            (ui_routes, mcp_discovery_mounted, mcp_enabled),
            serve_ui,
        ))
    } else {
        app
    };
    let app = tower::ServiceBuilder::new()
        .map_request(|request: Request<Incoming>| request.map(Body::new))
        .layer(middleware::from_fn(host_gate::host_gate))
        .layer(middleware::from_fn(input_guard::input_guard))
        .map_request(units::route_on_hono_path)
        .service(app);
    let serving = http1_serve::serve(listener, app, async move {
        let mut shutdown = http_shutdown;
        drop(shutdown.wait_for(|stopped| *stopped).await);
    });
    let result = serve_until_shutdown(serving, signal, Duration::from_secs(10)).await;
    stop.send_replace(true);
    let (
        notification_result,
        backlog_result,
        gitlab_backlog_result,
        group_review_result,
        review_comments_result,
        schedule_result,
        schedules_ma18_result,
        workflow_recovery_result,
        lease_recovery_result,
        agent_queue_recovery_result,
        experiment_scoring_result,
        managed_dataset_result,
        custom_provider_result,
        dispatch_result,
        cleanup_result,
        terminal_result,
        run_engine_result,
        _background_tasks,
    ) = tokio::join!(
        drain_dispatch_worker("notification", notifications, Duration::from_secs(5)),
        drain_dispatch_worker("GitHub backlog", github_backlog, Duration::from_secs(5)),
        drain_dispatch_worker("GitLab backlog", gitlab_backlog, Duration::from_secs(5)),
        drain_dispatch_worker("GitLab group review", group_review, Duration::from_secs(5)),
        drain_dispatch_worker("review comments", review_comments, Duration::from_secs(5)),
        drain_dispatch_worker("schedule", Some(schedules), units::SCHEDULE_DRAIN_BUDGET),
        drain_dispatch_worker(
            "schedule-ma18",
            Some(schedules_ma18),
            units::SCHEDULE_DRAIN_BUDGET,
        ),
        drain_dispatch_worker(
            "workflow recovery",
            Some(workflow_recovery),
            Duration::from_secs(5)
        ),
        drain_dispatch_worker(
            "lease recovery",
            Some(lease_recovery),
            Duration::from_secs(5)
        ),
        drain_dispatch_worker(
            "agent queue recovery",
            Some(agent_queue_recovery),
            Duration::from_secs(5)
        ),
        drain_dispatch_worker(
            "experiment-scoring",
            Some(experiment_scorers),
            units::ScoringRuntime::DRAIN_BUDGET,
        ),
        drain_dispatch_worker(
            "managed-dataset-runs",
            Some(managed_dataset_runs),
            Duration::from_secs(5)
        ),
        tokio::time::timeout(Duration::from_secs(5), custom_providers.drain()),
        drain_dispatch_worker("dispatch", Some(dispatcher), Duration::from_secs(5)),
        drain_dispatch_worker(
            "remote sandbox cleanup",
            Some(remote_cleanup),
            Duration::from_secs(5)
        ),
        terminals.drain(),
        run_engine::drain(run_engine),
        units::background_tasks::drain(Duration::from_secs(10)),
    );
    if let Some(mut indexes) = performance_indexes
        && tokio::time::timeout(Duration::from_secs(5), &mut indexes)
            .await
            .is_err()
    {
        indexes.abort();
        let _ = indexes.await;
        eprintln!("performance index builds stopped at shutdown; the next start resumes them");
    }
    if let Some(mut indexes) = observability_indexes
        && tokio::time::timeout(Duration::from_secs(5), &mut indexes)
            .await
            .is_err()
    {
        indexes.abort();
        let _ = indexes.await;
        eprintln!("observability index builds stopped at shutdown; the next start resumes them");
    }
    // Turns call the router, so it stops after the workers.
    let router_result = match model_router {
        Some(router) => router.shutdown().await,
        None => Ok(()),
    };
    result?;
    notification_result?;
    backlog_result?;
    gitlab_backlog_result?;
    group_review_result?;
    review_comments_result?;
    schedule_result?;
    schedules_ma18_result?;
    workflow_recovery_result?;
    lease_recovery_result?;
    agent_queue_recovery_result?;
    experiment_scoring_result?;
    managed_dataset_result?;
    custom_provider_result??;
    dispatch_result?;
    terminal_result?;
    cleanup_result?;
    run_engine_result?;
    router_result?;
    if install_runtime::restart_is_requested() {
        let installed_environment = install_runtime::load(&pool, &raw).await?;
        install_runtime::re_exec(&install_runtime::pending_environment(
            &installed_environment,
        ))?;
    }
    Ok(())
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
            if let Err(error) = worker.await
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
