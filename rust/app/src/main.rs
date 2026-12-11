mod catalog_environment;
mod health_mode;
mod launch_environment;
mod launch_root;

#[path = "../../parity/factory-spa.rs"]
mod factory_spa;
#[cfg(not(feature = "native-only"))]
#[path = "original.rs"]
mod generated_original;
#[path = "../../parity/factory-host-gate.rs"]
mod host_gate;
#[path = "../../parity/factory-units.rs"]
mod units;

#[path = "../../parity/factory-fresh-schema.rs"]
mod fresh_schema;
mod http1_front;
mod http1_serve;
#[path = "../../parity/factory-pg-mastra-schemas.rs"]
mod mastra_schemas;
mod studio_assets;

use std::error::Error;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use axum::{
    body::Body,
    extract::{Request, State},
    http::{Method, StatusCode, Uri, header, uri::Authority},
    middleware::{self, Next},
    response::{IntoResponse, Response},
};
use dev::environment;
use factory_spa::UiDist;
use hyper::body::Incoming;
use launch_root::shutdown_signal;
use mastra_sandbox::local_sandbox::{LocalFactorySandbox, SandboxEnv};
use sqlx::postgres::PgPoolOptions;
use tokio::sync::{Notify, watch};

fn github_test_root() -> Result<Option<reqwest::Certificate>, Box<dyn Error>> {
    if !launch_root::native_only() {
        return Ok(None);
    }
    let Some(path) = std::env::var_os("SCARLETT_PARITY_GITHUB_CA_FILE") else {
        return Ok(None);
    };
    Ok(Some(reqwest::Certificate::from_pem(&std::fs::read(path)?)?))
}

#[cfg(feature = "native-only")]
fn disposable_database_url() -> Result<String, Box<dyn Error>> {
    launch_environment::var("DATABASE_URL")
        .filter(|url| !url.trim().is_empty())
        .ok_or_else(|| "DATABASE_URL is required".into())
}

#[cfg(not(feature = "native-only"))]
fn is_parity_database_name(name: &str) -> bool {
    let Some(rest) = name.strip_prefix("scarlett_rust_parity") else {
        return false;
    };
    if rest.is_empty() {
        return true;
    }
    let Some(ids) = rest.strip_prefix('_') else {
        return false;
    };
    let digits = |part: &str| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit());
    let mut parts = ids.split('_');
    matches!((parts.next(), parts.next(), parts.next()), (Some(pid), Some(rand), None) if digits(pid) && digits(rand))
}

#[cfg(not(feature = "native-only"))]
fn disposable_database_url() -> Result<String, Box<dyn Error>> {
    if std::env::var("SCARLETT_PARITY_DISPOSABLE_DB").as_deref() != Ok("yes") {
        return Err("the Rust front door requires the isolated Scarlett parity database".into());
    }
    let database_url = std::env::var("DATABASE_URL")?;
    if let Some(socket_dir) =
        database_url.strip_prefix("postgres://factory@localhost/scarlett_rust_parity?host=")
    {
        if !socket_dir.starts_with('/') {
            return Err(
                "the Rust front door requires an absolute parity database socket dir".into(),
            );
        }
        return Ok(database_url);
    }
    let (port, database) = database_url
        .strip_prefix("postgres://factory:factory@127.0.0.1:")
        .and_then(|value| value.split_once('/'))
        .ok_or("the Rust front door requires the isolated Scarlett parity database")?;
    if !is_parity_database_name(database) {
        return Err("the Rust front door requires the isolated Scarlett parity database".into());
    }
    if port.parse::<u16>().is_err() {
        return Err("the Rust front door requires a loopback parity database port".into());
    }
    Ok(database_url)
}
mod original {
    #[cfg(feature = "native-only")]
    use std::convert::Infallible;

    use axum::{
        extract::{Request, State},
        http::StatusCode,
        response::{IntoResponse, Response},
    };

    #[cfg(not(feature = "native-only"))]
    use super::generated_original;

    #[cfg(not(feature = "native-only"))]
    type ComparisonProcess = generated_original::Original;
    #[cfg(feature = "native-only")]
    type ComparisonProcess = Infallible;

    #[derive(Clone)]
    pub enum Original {
        #[cfg_attr(feature = "native-only", allow(dead_code))]
        Comparison(ComparisonProcess),
        Disabled,
    }

    pub async fn proxy(State(original): State<Original>, request: Request) -> Response {
        match original {
            Original::Comparison(process) => comparison_proxy(process, request).await,
            Original::Disabled => {
                drop(request);
                (
                    StatusCode::NOT_IMPLEMENTED,
                    axum::Json(serde_json::json!({ "error": "native_route_unavailable" })),
                )
                    .into_response()
            }
        }
    }

    #[cfg(not(feature = "native-only"))]
    async fn comparison_proxy(
        original: generated_original::Original,
        mut request: Request,
    ) -> Response {
        super::units::restore_raw_uri(&mut request);
        generated_original::proxy(State(original), request).await
    }

    #[cfg(feature = "native-only")]
    async fn comparison_proxy(original: Infallible, _request: Request) -> Response {
        match original {}
    }
}

fn lab_integrations() -> Result<&'static [&'static str], Box<dyn Error>> {
    match std::env::var("SCARLETT_PARITY_SOURCE_CONTROL").as_deref() {
        Ok("github,gitlab") => Ok(&["github", "gitlab"]),
        Ok("github") => Ok(&["github"]),
        Ok("gitlab") => Ok(&["github", "gitlab"]),
        Err(std::env::VarError::NotPresent) => Ok(&["github"]),
        _ => Err("unknown disposable source-control fixture configuration".into()),
    }
}

fn session_repository_registered(config: &environment::SourceControlConfig) -> bool {
    match std::env::var("SCARLETT_PARITY_SOURCE_CONTROL") {
        Err(std::env::VarError::NotPresent) => config.github.is_some() || config.gitlab.is_some(),
        _ => true,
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
                .and_then(|origin| reqwest::Url::parse(origin).ok())
                .is_some_and(|origin| origin.host_str().is_some_and(loopback))
    })
}

#[derive(Clone)]
struct UiRoutes {
    studio: Option<UiDist>,
    dioxus: Option<UiDist>,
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

async fn serve_ui(
    State((routes, mcp_discovery_mounted, mcp_enabled)): State<(UiRoutes, bool, bool)>,
    request: Request,
    next: Next,
) -> Response {
    if let Some(response) = units::login_redirect(&request) {
        return response;
    }
    let dioxus_route = match &routes.dioxus {
        Some(dist) => strip_dioxus_prefix(request.uri()).map(|uri| (dist, uri)),
        None => None,
    };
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
            allow_vite_html_fallback,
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

fn is_js_whitespace(character: char) -> bool {
    character == '\u{feff}' || (character.is_whitespace() && character != '\u{85}')
}

#[cfg(feature = "native-only")]
const BUILD_MODE: &str = "scarlett-build-mode:native-only";
#[cfg(not(feature = "native-only"))]
const BUILD_MODE: &str = "scarlett-build-mode:node-comparison";

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--build-mode")) {
        println!("{BUILD_MODE}");
        return Ok(());
    }
    if let Some(address) = health_mode::address(std::env::args_os().skip(1))? {
        return serve_health_only(address).await;
    }
    launch_environment::load(launch_root::root())?;
    let database_url = disposable_database_url()?;
    let raw = match launch_environment::var("FACTORY_CREDENTIAL_ENCRYPTION_KEY") {
        Some(raw) if !raw.trim_matches(is_js_whitespace).is_empty() => raw,
        _ => {
            eprintln!("Error: FACTORY_CREDENTIAL_ENCRYPTION_KEY is required. See .env.example.");
            std::process::exit(1);
        }
    };
    let sandboxes = sandbox_factory()?;
    let Some(sandbox_env_key) = units::SandboxEnvKey::from_config(&raw) else {
        eprintln!("Error: [FactorySecretEncryption] Key \"v1\" must be exactly 32 bytes.");
        std::process::exit(1);
    };
    let port = match launch_environment::var("PORT") {
        Some(port) => port.parse()?,
        None => 8080,
    };
    if let Some(app_dir) = catalog_environment::app_data_dir() {
        let settings_path = app_dir.join("settings.json");
        let settings = match mastra_settings::load_settings(&app_dir, &settings_path) {
            Ok(settings) => settings,
            Err(error) => {
                eprintln!("Error: loadSettings failed at startup: {error}");
                std::process::exit(1);
            }
        };
        if let Err(error) = mastra_settings::load::check_boot_mode_defaults(&settings) {
            eprintln!("Error: applyModeDefaultsToModes failed at startup: {error}");
            std::process::exit(1);
        }
    }
    let integrations = lab_integrations()?;
    let source_control_config = build_source_control_config()?;
    let cold_session_integrations: Option<&'static [&'static str]> =
        (std::env::var("SCARLETT_PARITY_COLD_SESSIONS").as_deref() == Ok("yes")).then(|| {
            if integrations.contains(&"gitlab") {
                &["github", "gitlab"][..]
            } else {
                &["github"][..]
            }
        });
    let ui_routes = UiRoutes {
        studio: match launch_environment::var("MASTRACODE_UI_DIST") {
            Some(path) if !path.is_empty() => Some(UiDist::open(path).await?),
            Some(_) => None,
            None => match studio_assets::default_dist(&launch_root::root()) {
                Some(path) => Some(UiDist::open(path).await?),
                None => None,
            },
        },
        dioxus: match launch_environment::var("SCARLETT_DIOXUS_UI_DIST") {
            Some(path) if !path.is_empty() => Some(UiDist::open(path).await?),
            _ => None,
        },
    };
    let pool = PgPoolOptions::new()
        .max_connections(4)
        .connect(&database_url)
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
    let altered = fresh_schema::reconcile_mastra_tables(&pool).await?;
    eprintln!("reconciled {altered} existing mastra table(s) to expected columns");
    if launch_environment::var("MASTRA_FACTORY_WORK_ITEM_SPLIT").as_deref() == Some("dry-run") {
        let migrated: bool =
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM factory_board_items)")
                .fetch_one(&mut *connection)
                .await?;
        if migrated {
            return Err(
                "MASTRA_FACTORY_WORK_ITEM_SPLIT=dry-run cannot serve a database with migrated board items."
                    .into(),
            );
        }
    }
    units::preload_boards(&pool).await;
    drop(connection);
    let split_window = units::SplitWindow::default();
    if std::env::var("MASTRA_FACTORY_WORK_ITEM_SPLIT").as_deref() != Ok("dry-run") {
        units::begin_split_window(&pool, &split_window).await?;
        let opened = units::migrate_open_legacy_cards(&pool, &split_window).await?;
        eprintln!("work item split open pass copied {opened} legacy card(s)");
    }
    units::run_boot_source_migrations(&pool).await;
    let listener =
        tokio::net::TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, port))).await?;
    launch_root::report_fallbacks();
    let custom_providers = Arc::new(units::CustomProviders::new(
        pool.clone(),
        sandbox_env_key.clone(),
        launch_environment::var("MASTRA_DEPLOYMENT_ID")
            .is_some_and(|id| !id.trim_matches(is_js_whitespace).is_empty()),
    ));
    let integration_readiness =
        units::IntegrationReadiness::start(pool.clone(), sandbox_env_key.clone()).await;
    let native_only = launch_root::native_only();
    let mcp_configuration = units::mcp_metadata::discover();
    let native_features =
        launch_environment::var("MASTRA_FACTORY_MCP_AUTHORIZATION_SERVER").is_none();
    let catalog_state = if native_features {
        catalog_environment::catalog_state()
    } else {
        catalog_environment::CatalogState::Unavailable
    };
    let gitlab = (native_only
        && launch_environment::var("MASTRA_DEPLOYMENT_ID").is_none()
        && std::env::var("SCARLETT_PARITY_LOCAL_GITLAB_STATUS").as_deref() == Ok("yes"))
    .then_some(source_control_config.gitlab.as_ref())
    .flatten()
    .map(|gitlab_auth| {
        let base_url = gitlab_auth
            .base_url
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or("https://gitlab.com");
        units::gitlab::DirectGitLab::new(base_url, &gitlab_auth.access_token).map(Arc::new)
    })
    .transpose()?;
    #[cfg(feature = "native-only")]
    let original = original::Original::Disabled;
    #[cfg(not(feature = "native-only"))]
    let original = if native_only {
        original::Original::Disabled
    } else {
        original::Original::Comparison(generated_original::Original::start().await)
    };
    let feed = Arc::new(units::Feed::default());
    let stage_wake = Arc::new(Notify::new());
    let route_again_wake = units::RouteAgainWake::default();
    let live_runs = Arc::new(factory_live_sessions::live_runs::LiveRunRegistry::default());
    let (stop, worker_shutdown) = watch::channel(false);
    let http_shutdown = stop.subscribe();
    let backfill = (std::env::var("MASTRA_FACTORY_WORK_ITEM_SPLIT").as_deref() != Ok("dry-run"))
        .then(|| {
            let (pool, window, stop) = (pool.clone(), split_window.clone(), stop.subscribe());
            tokio::spawn(async move { units::run_split_backfill(&pool, &window, stop).await })
        });
    let signal = async {
        shutdown_signal().await;
        stop.send_replace(true);
    };
    tokio::pin!(signal);
    let package_dir = dev::provider_registry_sync::package_root(&launch_root::root());
    let dist_json = package_dir.join("dist/provider-registry.json");
    let registry_candidates =
        dev::provider_registry_sync::load::candidate_paths(&package_dir, &std::env::current_dir()?);
    units::reload_bundled_registry(
        dev::provider_registry_sync::load::load_registry(&registry_candidates).as_ref(),
    );
    if let Some(home) = std::env::var_os("HOME")
        .map(std::path::PathBuf::from)
        .filter(|_| {
            dev::provider_registry_sync::auto_refresh_enabled(
                launch_environment::var("MASTRA_OFFLINE").as_deref(),
                launch_environment::var("MASTRA_AUTO_REFRESH_PROVIDERS").as_deref(),
                launch_environment::var("MASTRA_DEV").as_deref(),
            )
        })
    {
        let cache = home.join(".cache/mastra");
        let targets = dev::provider_registry_sync::Targets {
            global_json: cache.join("provider-registry.json"),
            global_types: cache.join("provider-types.generated.d.ts"),
            dist_json,
            dist_types: package_dir.join("dist/llm/model/provider-types.generated.d.ts"),
            refresh_time: cache.join("gateway-refresh-time"),
            registry_candidates: registry_candidates.clone(),
        };
        let upstreams = dev::provider_registry_sync::Upstreams::from_env();
        let client = reqwest::Client::builder()
            .no_proxy()
            .retry(reqwest::retry::never())
            .build()?;
        tokio::spawn(async move {
            dev::provider_registry_sync::run_auto_refresh(
                &client,
                &upstreams,
                &targets,
                dev::provider_registry_sync::REFRESH_INTERVAL,
                move || {
                    units::reload_bundled_registry(
                        dev::provider_registry_sync::load::load_registry(&registry_candidates)
                            .as_ref(),
                    )
                },
            )
            .await
        });
    }
    let dispatch_enabled = native_only
        && native_features
        && launch_environment::var("MASTRA_FACTORY_WORK_ITEM_SPLIT").as_deref() != Some("dry-run");
    let dispatch_ledger = factory_dispatcher::slots::SlotsLedger::new();
    let dispatch_limits =
        mastra_contracts::factory_dispatch_policy::DispatchLimits::new(Some(8.0), Some(2.0));
    let stage_messages = dispatch_enabled.then(|| {
        let (pool, feed, wake) = (pool.clone(), Arc::clone(&feed), Arc::clone(&stage_wake));
        let worker_shutdown = worker_shutdown.clone();
        tokio::spawn(async move {
            units::run_stage_messages(&pool, &feed, &wake, worker_shutdown).await
        })
    });
    let dispatcher = dispatch_enabled.then(|| {
        let (pool, ledger) = (pool.clone(), dispatch_ledger.clone());
        let worker_shutdown = worker_shutdown.clone();
        tokio::spawn(async move {
            units::run_dispatch_worker(pool, ledger, dispatch_limits, worker_shutdown).await
        })
    });
    let route_again = dispatch_enabled.then(|| {
        let (pool, feed, wake) = (pool.clone(), Arc::clone(&feed), route_again_wake.clone());
        tokio::spawn(
            async move { units::run_route_again(&pool, &feed, &wake, worker_shutdown).await },
        )
    });
    let app = units::router(
        units::ProjectReads {
            pool,
            split_window,
            integrations,
            session_repository_registered: session_repository_registered(&source_control_config),
            version_control_configured: source_control_config.github.is_some()
                || source_control_config.gitlab.is_some(),
            native_features,
            mcp_configuration: mcp_configuration.clone(),
            absent_integration_status: std::env::var("SCARLETT_PARITY_ABSENT_INTEGRATION_STATUS")
                .as_deref()
                == Ok("yes"),
            cold_session_integrations,
            cold_run_queue: native_only
                && std::env::var("SCARLETT_PARITY_COLD_RUN_QUEUE").as_deref() == Ok("yes"),
            sandbox_env_key,
            integrations_readiness: integration_readiness,
            sessions: Arc::new(dev::session_runtime::SessionRegistry::new(sandboxes)),
            cold_model_catalog: native_features
                && std::env::var("SCARLETT_PARITY_COLD_MODEL_CATALOG").as_deref() == Ok("yes")
                && launch_environment::var("MASTRA_DEPLOYMENT_ID").is_none()
                && launch_environment::var("MASTRA_GATEWAY_API_KEY").is_none()
                && launch_environment::var("MASTRA_GATEWAY_VERSION").as_deref() != Some("v2"),
            catalog_state,
            gitlab,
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
            local_factory_settings: launch_environment::var("MASTRA_DEPLOYMENT_ID")
                .is_none_or(|id| id.is_empty()),
            run_slots: dispatch_ledger,
            dispatch_limits,
        },
        feed,
        stage_wake,
        original.clone(),
        stop.subscribe(),
    )
    .layer(axum::Extension(route_again_wake))
    .layer(axum::Extension(live_runs))
    .layer(axum::Extension(Arc::clone(&custom_providers)));
    let mcp_discovery_mounted =
        units::mcp_metadata::discovery_mounted(mcp_configuration.as_deref());
    let mcp_enabled = units::mcp_metadata::routes_enabled(mcp_configuration.as_deref());
    let app = units::mcp_metadata::mount(app, mcp_configuration, original.clone());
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
        .map_request(units::route_on_hono_path)
        .service(app);
    let serving = http1_serve::serve(listener, app, async move {
        let mut shutdown = http_shutdown;
        drop(shutdown.wait_for(|stopped| *stopped).await);
    });
    tokio::pin!(serving);
    let result = tokio::select! {
        served = &mut serving => served,
        () = &mut signal => tokio::time::timeout(Duration::from_secs(10), &mut serving)
            .await
            .unwrap_or_else(|_| Err(std::io::Error::new(std::io::ErrorKind::TimedOut, "parity listener did not drain"))),
    };
    stop.send_replace(true);
    let (stage_result, intake_result, custom_provider_result, dispatch_result) = tokio::join!(
        drain_dispatch_worker("stage-message", stage_messages),
        drain_dispatch_worker("route-again", route_again),
        tokio::time::timeout(Duration::from_secs(5), custom_providers.drain()),
        drain_dispatch_worker("dispatch", dispatcher),
    );
    if let Some(backfill) = backfill {
        drop(backfill.await);
    }
    #[cfg(not(feature = "native-only"))]
    if let original::Original::Comparison(process) = original {
        process.stop();
    }
    result?;
    stage_result?;
    intake_result?;
    custom_provider_result??;
    dispatch_result?;
    Ok(())
}

async fn serve_health_only(address: std::net::SocketAddrV4) -> Result<(), Box<dyn Error>> {
    let listener = tokio::net::TcpListener::bind(address).await?;
    let router = axum::Router::new().route(
        "/health",
        axum::routing::get(|| async { scarlett_health_rs::get(&axum::http::HeaderMap::new()) }),
    );
    axum::serve(listener, router)
        .with_graceful_shutdown(shutdown_signal())
        .await?;
    Ok(())
}

async fn drain_dispatch_worker(
    lane: &str,
    worker: Option<tokio::task::JoinHandle<u64>>,
) -> std::io::Result<()> {
    let Some(mut worker) = worker else {
        return Ok(());
    };
    match tokio::time::timeout(Duration::from_secs(5), &mut worker).await {
        Ok(Ok(settled)) => {
            eprintln!("Native {lane} worker drained; {settled} decisions settled");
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
    let host = mastra_sandbox::local_sandbox::host_env(launch_environment::var);
    let home = host.get("HOME").cloned().unwrap_or_default();
    let env_root = launch_environment::var(mastra_sandbox::local_sandbox::ROOT_ENV_KEY);
    let root = mastra_sandbox::local_sandbox::resolve_root(None, env_root.as_deref(), &home);
    let session_root = root.clone();
    Ok(LocalFactorySandbox::new(
        root,
        SandboxEnv::PerSession(Box::new(move |session_id| {
            mastra_sandbox::local_sandbox::scarlett_session_env(&host, &session_root, session_id).1
        })),
    ))
}
