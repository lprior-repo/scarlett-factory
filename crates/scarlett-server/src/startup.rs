use super::*;
use super::startup_workers::{Workers, drain_index, refresh_until_stop};

pub(super) async fn run() -> Result<(), Box<dyn Error>> {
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
        if let Some(url) = units::run_api::installation::generated_bootstrap_url() {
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
    let vector_store = match units::vector_pg::VectorPgConfig::from_env(
        launch_environment::var,
    )
    .map_err(|error| -> Box<dyn Error> { error.message.into() })?
    {
        Some(config) => Some(Arc::new(
            units::vector_pg::VectorPgStore::open_http(pool.clone(), config)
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
        launch_environment::var("AGENT_API_FACTORY_WORK_ITEM_SPLIT").as_deref() == Some("dry-run");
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
    if let Some(directory) = launch_environment::var("SCARLETT_AGENT_DIRECTORY") {
        units::stored_agents::file_agents::load(&pool, std::path::Path::new(&directory)).await?;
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
    let trace_export = units::observability_store::trace_export::start(&pool, offline).await;
    let http_shutdown = stop.subscribe();
    let workers = Workers::new(stop.subscribe());
    let termination = run_engine.as_ref().map(run_engine::Engine::termination);
    let signal = async {
        let engine_exit = async {
            match termination {
                Some(token) => token.cancelled().await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            () = workers.failed() => {}
            () = engine_exit => {}
            () = shutdown_signal() => {}
            () = install_runtime::restart_requested() => {}
            // Every turn would fail without it, so let the supervisor restart us.
            () = router_failure => {}
        }
        units::background_tasks::close();
        queue_workers::QUEUE.close();
        stop.send_replace(true);
    };
    tokio::pin!(signal);
    let dist_dir = PathBuf::from(".").join("dist");
    let provider_refresh = if let Some(home) = std::env::var_os("HOME")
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
        Some(tokio::spawn(refresh_until_stop(stop.subscribe(), async move {
            scarlett_runtime::provider_registry_sync::run_auto_refresh(
                &client,
                &upstreams,
                &targets,
                scarlett_runtime::provider_registry_sync::REFRESH_INTERVAL,
            )
            .await
        })))
    } else {
        None
    };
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
                units::session_workspace::Mappings::load(std::path::Path::new(&path))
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
    let run_api_access = units::run_api::access_router(&projects)?;
    let listener_port = listener.local_addr()?.port();
    let group_review = group_review
        .map(|worker| workers.spawn("GitLab group review", worker.run(projects.dispatch_pause.clone(), stop.subscribe())));
    let gitlab_backlog = (projects.gitlab.is_some()
        && projects.integrations.contains(&"gitlab")
        && !offline)
        .then(|| {
            workers.spawn("GitLab backlog", units::run_gitlab_backlog(
                projects.clone(),
                Arc::clone(&feed),
                stop.subscribe(),
            ))
        });
    let review_comments = (!offline).then(|| {
        workers.spawn("review comments", units::run_review_comments(
            projects.clone(),
            stop.subscribe(),
        ))
    });
    let github_backlog = ((projects.github_app.is_some() || projects.github_token.is_some())
        && projects.integrations.contains(&"github")
        && !offline)
        .then(|| {
            workers.spawn("GitHub backlog", units::run_github_backlog(
                projects.clone(),
                Arc::clone(&feed),
                stop.subscribe(),
            ))
        });
    let notifications = projects
        .gitlab
        .is_some()
        .then(|| workers.spawn("notification", units::run_notifications(projects.clone(), stop.subscribe())));
    let stored_judge = units::stored_judge_runtime::StoredJudgeConfig::from_process_env();
    let experiment_scoring = units::ScoringRuntime::new(stored_judge.clone());
    let experiment_scorers = workers.spawn("experiment-scoring",
        experiment_scoring
            .clone()
            .run(projects.pool.clone(), stop.subscribe()),
    );
    let managed_dataset_runs =
        workers.spawn("managed-dataset-runs", units::ManagedDatasetRuntime::new(projects.clone()).run(stop.subscribe()));
    let schedule_wake = units::ScheduleWake::default();
    let schedules = workers.spawn("schedule", units::run_schedules(
        projects.clone(),
        stop.subscribe(),
        schedule_wake.clone(),
    ));
    let project_schedules_wake = std::sync::Arc::new(tokio::sync::Notify::new());
    let project_schedules = workers.spawn("schedule-schedules", units::run_schedules_contract(
        projects.clone(),
        stop.subscribe(),
        project_schedules_wake,
    ));
    let workflow_recovery = workers.spawn("workflow recovery", units::run_workflow_recovery(
        projects.clone(),
        stop.subscribe(),
    ));
    let lease_recovery = workers.spawn("lease recovery", units::run_lease_recovery(
        projects.clone(),
        stop.subscribe(),
    ));
    let agent_queue_recovery = workers.spawn("agent queue recovery", units::run_agent_queue_recovery(
        projects.clone(),
        stop.subscribe(),
    ));
    let dispatcher = workers.spawn("dispatch", runtime.clone().run(
        projects.clone(),
        feed.clone(),
        stop.subscribe(),
    ));
    let background_task_reads = units::BackgroundTaskReads::from_setting(
        launch_environment::var("SCARLETT_BACKGROUND_TASK_READS").as_deref(),
    );
    // Mount the RunApi access routes after units::router so they sit outside the
    // Scarlett request gate: the RunApi handlers own their own authentication and
    // error bodies (matching upstream), instead of the gate's catch-all 401/404.
    // `/health` stays with the existing health router.
    let remote_cleanup = workers.spawn("remote sandbox cleanup",
        std::sync::Arc::new(units::run_api_sandboxes_cleanup::RemoteCleanup::new(
            projects.pool.clone(),
            units::run_api_sandboxes_driver::DriverProviders::new(projects.pool.clone()),
        ))
        .run(stop.subscribe()),
    );
    let terminals =
        units::run_api::terminal::Terminals::new(stop.subscribe(), launch_environment::var("PATH"));
    let app = units::router(projects, feed, stage_wake, original.clone(), runtime)
        .merge(run_api_access)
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
        units::builtin_mcp::discover(listener_port),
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
    units::background_tasks::close();
    queue_workers::QUEUE.close();
    stop.send_replace(true);
    let (
        refresh_result,
        performance_result,
        observability_result,
        notification_result,
        backlog_result,
        gitlab_backlog_result,
        group_review_result,
        review_comments_result,
        schedule_result,
        project_schedules_result,
        workflow_recovery_result,
        lease_recovery_result,
        agent_queue_recovery_result,
        queue_result,
        experiment_scoring_result,
        managed_dataset_result,
        custom_provider_result,
        dispatch_result,
        cleanup_result,
        terminal_result,
        run_engine_result,
        background_result,
    ) = tokio::join!(
        drain_dispatch_worker("provider refresh", provider_refresh, Duration::from_secs(5)),
        drain_index("performance", performance_indexes),
        drain_index("observability", observability_indexes),
        drain_dispatch_worker("notification", notifications, Duration::from_secs(5)),
        drain_dispatch_worker("GitHub backlog", github_backlog, Duration::from_secs(5)),
        drain_dispatch_worker("GitLab backlog", gitlab_backlog, Duration::from_secs(5)),
        drain_dispatch_worker("GitLab group review", group_review, Duration::from_secs(5)),
        drain_dispatch_worker("review comments", review_comments, Duration::from_secs(5)),
        drain_dispatch_worker("schedule", Some(schedules), units::SCHEDULE_DRAIN_BUDGET),
        drain_dispatch_worker(
            "schedule-schedules",
            Some(project_schedules),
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
        queue_workers::QUEUE.drain(Duration::from_secs(10)),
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
    if let Some(worker) = trace_export { worker.shutdown().await; }
    // Turns call the router, so it stops after the workers.
    let router_result = match model_router {
        Some(router) => router.shutdown().await,
        None => Ok(()),
    };
    result?;
    workers.result()?;
    refresh_result?;
    performance_result?;
    observability_result?;
    notification_result?;
    backlog_result?;
    gitlab_backlog_result?;
    group_review_result?;
    review_comments_result?;
    schedule_result?;
    project_schedules_result?;
    workflow_recovery_result?;
    lease_recovery_result?;
    agent_queue_recovery_result?;
    queue_result?;
    background_result?;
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

