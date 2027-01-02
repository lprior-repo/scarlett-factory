use std::sync::Arc;
use std::time::Instant;

use replay_db_rs::{ReplayDb, ToolPaths};
use scarlett_core::fleet::{BlockReason, FleetPolicy, ModelTier, ResourceBudget, ResourceCharge};
use scarlett_runtime::fleet_config::FleetConfig;
use scarlett_runtime::fleet_pressure::{PressureSnapshot, PressureStatus};
use scarlett_runtime::fleet_turn_lease::{
    ProviderOutcome, ReserveTurnOutcome, TurnExecution, execute_reserved_turn,
    release_reserved_turn, reserve_turn,
};
use scarlett_runtime::live_sessions::live_runs::LiveRunRegistry;
use scarlett_runtime::pg::factory_open_runs::FactoryOpenRun;
use scarlett_runtime::pg::fleet::{self, ReservationState, ReserveRequest};
use scarlett_runtime::run_start::pending_start::PendingStart;
use scarlett_runtime::run_start::session::RunBinding;
use serde_json::json;
use tempfile::TempDir;

use super::super::{FleetPreflightError, TurnRuntime};

#[path = "fleet-approval-tests.rs"]
mod sol_gateway_tests;

const PROJECT: &str = "b8100000-0000-4000-8000-000000000001";
const PROJECT_NAME: &str = "resumed role fixture";
const ROLE: &str = "work";
const ROUTE_MODEL: &str = "auto";
const ROUTE_PROVIDER: &str = "ai-deals";
const ROUTE_MEMORY: u64 = 1_000;
const ROUTE_DISK: u64 = 2_000;
const DISPATCH_CHILD: &str = "SCARLETT_FLEET_TURN_DISPATCH_CHILD";
const DISPATCH_DB: &str = "SCARLETT_FLEET_TURN_DISPATCH_DB";
const DISPATCH_PROVIDER: &str = "SCARLETT_FLEET_TURN_DISPATCH_PROVIDER";
const DISPATCH_WORKSPACE: &str = "SCARLETT_FLEET_TURN_DISPATCH_WORKSPACE";
const DISPATCH_KEY: &str = "SCARLETT_FLEET_TURN_DISPATCH_KEY";

fn runtime_config(
    root: &std::path::Path,
) -> Result<FleetConfig, Box<dyn std::error::Error + Send + Sync>> {
    let checkout = root.join("checkout");
    std::fs::create_dir(&checkout)?;
    let config_path = root.join("fleet.json");
    let config = json!({
        "active": true,
        "policy": {
            "globalCap": 4,
            "solLowAutoRatio": 99,
            "budgets": {"builds": 4, "gpuSlots": 4, "memoryBytes": 8_000, "diskBytes": 8_000}
        },
        "lanes": [{
            "key": "controller-turn",
            "projectId": PROJECT,
            "projectName": PROJECT_NAME,
            "projectPrefix": "fixture",
            "modelPrefix": "metadata-only",
            "repoId": "fixture-repo",
            "ownerId": "fixture-owner",
            "owner": "Fixture Owner",
            "workspaceRoot": root,
            "checkout": checkout,
            "stateFile": root.join("state.json"),
            "gpuSlots": 1,
            "maxActive": 4,
            "maxParked": 4,
            "pressure": {"lowDiskBytes": 100, "lowMemoryBytes": 100, "sampleIntervalSecs": 5, "maxAgeSecs": 15},
            "routes": [{
                "role": ROLE,
                "provider": ROUTE_PROVIDER,
                "model": ROUTE_MODEL,
                "resources": {"builds": 1, "gpuSlots": 1, "memoryBytes": ROUTE_MEMORY, "diskBytes": ROUTE_DISK}
            }]
        }]
    });
    std::fs::write(&config_path, serde_json::to_vec(&config)?)?;
    Ok(FleetConfig::load(&config_path)?)
}

fn funding_policy(endpoint: &str) -> Arc<scarlett_runtime::funding_policy::FundingPolicy> {
    let bytes = serde_json::to_vec(&json!({"entries": [{
        "logicalTurnId": "factory-kickoff:b8100000-0000-4000-8000-000000000008",
        "providerFundingScope": "fleet:b8100000-0000-4000-8000-000000000001:work",
        "provider": "ai-deals", "model": "auto", "credentialScope": concat!("environ", "ment"),
        "owner": null, "endpoint": endpoint,
        "orgId": "local", "projectId": PROJECT,
        "workItemId": "b8100000-0000-4000-8000-000000000005",
        "limitMicrousd": 5000000, "perCallMaxMicrousd": 1000000,
        "retryPolicy": {"generationCap": 3, "reservationMicrousd": 2000000, "retryDelayMs": 1500}
    }]}))
    .expect("funding policy fixture JSON");
    Arc::new(
        scarlett_runtime::funding_policy::FundingPolicy::from_json(&bytes)
            .expect("valid funding policy fixture"),
    )
}
fn runtime(config: FleetConfig, pool: sqlx::PgPool) -> TurnRuntime {
    TurnRuntime {
        pool,
        fleet_config: Some(Arc::new(config)),
        pressure_monitors: Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        provider_url: "http://127.0.0.1:9/v1".to_owned(),
        api_key: "untrusted-session-key".to_owned(),
        model: "openai/conflicting-session-default".to_owned(),
        instructions: String::new(),
        sandbox: None,
        live_runs: Arc::new(LiveRunRegistry::default()),
        cancellations: Default::default(),
        funding_policy: None,
    }
}

fn run(role: &str) -> FactoryOpenRun {
    FactoryOpenRun {
        kickoff_id: "factory-kickoff:b8100000-0000-4000-8000-000000000008:1".to_owned(),
        binding_id: "b8100000-0000-4000-8000-000000000007".to_owned(),
        role: role.to_owned(),
        started_by: "local".to_owned(),
        org_id: "local".to_owned(),
        factory_project_id: PROJECT.to_owned(),
        work_item_id: "b8100000-0000-4000-8000-000000000005".to_owned(),
        work_item_name: Some("Role fixture work".to_owned()),
        session_id: "controller-role-source-session".to_owned(),
        thread_id: "controller-role-resume-thread".to_owned(),
        branch: "work".to_owned(),
        owner_id: Some(
            "fleet-turn-dispatch-owner:1:1:550e8400-e29b-41d4-a716-446655440000".to_owned(),
        ),
        heartbeat_at: Some(1),
        started_at: Some(1),
    }
}

fn pressure(status: PressureStatus, memory: u64, disk: u64) -> PressureSnapshot {
    PressureSnapshot {
        available_disk_bytes: Some(disk),
        available_memory_bytes: Some(memory),
        budget: ResourceBudget {
            builds: 4,
            gpu_slots: 4,
            memory_bytes: memory,
            disk_bytes: disk,
        },
        sampled_at: Some(Instant::now()),
        status,
    }
}

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

struct Fixture {
    _db: ReplayDb,
    _workspace: TempDir,
    runtime: TurnRuntime,
}

async fn fixture() -> TestResult<Fixture> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let storage =
        crate::units::agent_controller::test_support::storage_at(&db.url());
    crate::fresh_schema::ensure_public_schema(&mut *storage.pool.acquire().await?).await?;
    scarlett_runtime::events::ensure_schema(&storage.pool).await?;
    let workspace = tempfile::tempdir()?;
    let config = runtime_config(workspace.path())?;
    let policy = config.policy();
    scarlett_runtime::pg::fleet::ensure_fleet_schema_in(&storage.pool, "public", policy).await?;
    Ok(Fixture {
        _db: db,
        _workspace: workspace,
        runtime: runtime(config, storage.pool),
    })
}
#[tokio::test]
async fn configured_factory_role_and_pressure_denials_do_not_issue_provider_requests() -> TestResult
{
    let fixture = fixture().await?;
    let provider = crate::units::FleetLoopback::start(false).await?;

    let wrong_role = fixture.runtime.fleet_preflight(
        &run("Work"),
        &pressure(PressureStatus::Ready, 4_000, 4_000),
        0,
    );
    assert!(matches!(wrong_role, Err(FleetPreflightError::MissingRoute)));

    let below_budget = fixture.runtime.fleet_preflight(
        &run(ROLE),
        &pressure(PressureStatus::Ready, ROUTE_MEMORY - 1, ROUTE_DISK),
        0,
    );
    assert!(matches!(
        below_budget,
        Err(FleetPreflightError::PressureDeferred { .. })
    ));

    let below_disk = fixture.runtime.fleet_preflight(
        &run(ROLE),
        &pressure(PressureStatus::Ready, 4_000, ROUTE_DISK - 1),
        0,
    );
    assert!(matches!(
        below_disk,
        Err(FleetPreflightError::PressureDeferred { .. })
    ));

    let unavailable = fixture.runtime.fleet_preflight(
        &run(ROLE),
        &pressure(
            PressureStatus::Unavailable("fixture pressure failure".to_owned()),
            4_000,
            4_000,
        ),
        0,
    );
    assert!(matches!(
        unavailable,
        Err(FleetPreflightError::PressureDeferred { .. })
    ));

    let mut different_project = run(ROLE);
    different_project.factory_project_id = "b8100000-0000-4000-8000-000000000099".to_owned();
    assert!(
        fixture
            .runtime
            .fleet_preflight(
                &different_project,
                &pressure(PressureStatus::Ready, 4_000, 4_000),
                0
            )?
            .is_none()
    );
    assert!(provider.requests().is_empty());
    Ok(())
}

#[tokio::test]
async fn admitted_fleet_dispatch_uses_loopback_and_settles_ledger_terminal() -> TestResult {
    if std::env::var_os(DISPATCH_CHILD).is_some() {
        return admitted_fleet_dispatch_child().await;
    }

    let provider = crate::units::FleetLoopback::start(false).await?;
    let (stdout, stderr) = run_dispatch_child(provider.base(), provider.key(), false).await?;

    let requests = provider.requests();
    assert_eq!(requests.len(), 1, "{stdout}\\n{stderr}");
    assert_eq!(requests[0]["model"], ROUTE_MODEL);
    let tool_names: Vec<&str> = requests[0]["tools"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|tool| tool["function"]["name"].as_str())
        .collect();
    for expected in [
        "factory_read_file",
        "factory_apply_patch",
        "factory_publish",
    ] {
        assert!(
            tool_names.contains(&expected),
            "expected {expected} in fleet dispatch tools: {tool_names:?}"
        );
    }
    assert!(requests[0]["messages"].as_array().is_some_and(|messages| {
        messages.iter().any(|message| {
            message["role"] == "user"
                && (message["content"]
                    .as_str()
                    .is_some_and(|content| content.contains("Complete the fixture task."))
                    || message["content"].as_array().is_some_and(|parts| {
                        parts.iter().any(|part| {
                            part.as_str()
                                .is_some_and(|text| text.contains("Complete the fixture task."))
                                || part["text"]
                                    .as_str()
                                    .is_some_and(|text| text.contains("Complete the fixture task."))
                        })
                    }))
        })
    }));
    Ok(())
}

#[tokio::test]
async fn errored_fleet_turn_gives_its_capacity_back() -> TestResult {
    if std::env::var_os(DISPATCH_CHILD).is_some() {
        return admitted_fleet_dispatch_child().await;
    }

    let provider = crate::units::FleetLoopback::start(false).await?;
    let (stdout, stderr) = run_dispatch_child(&provider.empty_base(), provider.key(), false).await?;
    assert!(!provider.requests().is_empty(), "{stdout}\n{stderr}");
    Ok(())
}

#[tokio::test]
async fn admitted_fleet_dispatch_uses_the_verified_destination_grant() -> TestResult {
    use crate::model_router::tests::{MARKET_KEY, ScopedMarket, scoped_market};
    if std::env::var_os(DISPATCH_CHILD).is_some() {
        return admitted_fleet_dispatch_child().await;
    }
    let ScopedMarket { router, calls, market, state: _state } =
        scoped_market(["local", PROJECT, "local"]).await?;
    let (stdout, stderr) = run_dispatch_child(&router.base_url(), MARKET_KEY, true).await?;
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2, "{stdout}\n{stderr}");
    router.shutdown().await?;
    market.abort();
    Ok(())
}

async fn run_dispatch_child(base: &str, key: &str, embedded: bool) -> TestResult<(String, String)> {
    use tokio::process::Command;

    let fixture = fixture().await?;
    let workspace = tempfile::tempdir()?;
    let test_name = std::thread::current()
        .name()
        .ok_or("test harness thread has no name")?
        .to_owned();
    let mut command = Command::new(std::env::current_exe()?);
    command.args(["--exact", &test_name, "--nocapture"])
        .env_clear()
        .env(
            "PATH",
            std::env::var_os("PATH").ok_or("PATH is unavailable")?,
        )
        .env(
            "CARGO",
            std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()),
        )
        .env(
            "RUSTC",
            std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into()),
        )
        .env(
            "SCARLETT_CARGO",
            std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()),
        )
        .env(
            "SCARLETT_RUSTC",
            std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into()),
        )
        .env(DISPATCH_CHILD, "yes")
        .env(DISPATCH_DB, fixture._db.url())
        .env(DISPATCH_PROVIDER, base)
        .env(DISPATCH_WORKSPACE, workspace.path())
        .env(DISPATCH_KEY, key)
        .env(
            "SCARLETT_LOCAL_REPOSITORY_MAP",
            workspace.path().join("repository-map.json"),
        )
        .env(
            "SCARLETT_SANDBOX_WORKTREE",
            workspace.path().join("roots/worktree"),
        )
        .env("SCARLETT_SANDBOX_TEMP", workspace.path().join("roots/temp"))
        .env(
            "SCARLETT_ARTIFACT_STORE",
            workspace.path().join("artifacts"),
        )
        .env(
            "SCARLETT_VERIFICATION_REQUESTS",
            workspace.path().join("requests"),
        )
        .env(
            "SCARLETT_VERIFIED_RECEIPTS",
            workspace.path().join("receipts"),
        )
        .env(
            "SCARLETT_VERIFIER_PUBLIC_KEY",
            workspace.path().join("verifier.pub"),
        )
        .env(
            "SCARLETT_VERIFIER_POLICY",
            workspace.path().join("verifier-policy.json"),
        )
        .env("SCARLETT_TURN_PROVIDER_URL", base)
        .env("SCARLETT_TURN_PROVIDER_KEY", key)
        .kill_on_drop(true);
    if embedded {
        let url = rig_reqwest::reqwest::Url::parse(base)?;
        let port = url.port().ok_or("missing test router port")?;
        command.env("SCARLETT_ROUTER_LISTEN", format!("127.0.0.1:{port}"));
    }
    let output = tokio::time::timeout(std::time::Duration::from_secs(45), command.output()).await??;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stdout}\\n{stderr}");
    assert!(stdout.contains("1 passed"), "{stdout}\\n{stderr}");

    Ok((stdout.into_owned(), stderr.into_owned()))
}

async fn admitted_fleet_dispatch_child() -> TestResult {
    let db_url = std::env::var(DISPATCH_DB)?;
    let provider_url = std::env::var(DISPATCH_PROVIDER)?;
    let workspace_root = std::env::var(DISPATCH_WORKSPACE)?;
    let repository_map_path = std::env::var("SCARLETT_LOCAL_REPOSITORY_MAP")?;
    let worktree_root = std::env::var("SCARLETT_SANDBOX_WORKTREE")?;
    let sandbox_temp_root = std::env::var("SCARLETT_SANDBOX_TEMP")?;
    if std::env::var("SCARLETT_TURN_PROVIDER_URL")? != provider_url {
        return Err("fleet provider endpoint does not match loopback endpoint".into());
    }
    let storage =
        crate::units::agent_controller::test_support::storage_at(&db_url);
    let workspace = std::path::PathBuf::from(workspace_root);
    let config = runtime_config(&workspace)?;
    scarlett_runtime::pg::fleet::ensure_fleet_schema_in(&storage.pool, "public", config.policy())
        .await?;
    sqlx::query(
        "INSERT INTO projects (id, org_id, created_by, name, model_scope, default_model_id, created_at, updated_at) \
         VALUES ($1::uuid, 'local', 'local', 'fleet dispatch fixture', 'factory', 'openai/conflicting-session-default', now(), now())",
    )
    .bind(PROJECT)
    .execute(&storage.pool)
    .await?;
    crate::units::intake_registry::seed_new_project(&storage.pool, "local", PROJECT)
        .await?;
    let run = run(ROLE);
    sqlx::query(
        "INSERT INTO factory_project_source_control_connections \
         (id, factory_project_id, integration_id, installation_id, created_by_user_id, created_at) \
         VALUES ($1::uuid, $2::uuid, 'github', 'fixture', 'local', now())",
    )
    .bind(super::ROLE_CONNECTION)
    .bind(PROJECT)
    .execute(&storage.pool)
    .await?;
    sqlx::query(
        "INSERT INTO factory_project_repositories \
         (id, connection_id, repository_id, created_at, updated_at) \
         VALUES ($1::uuid, $2::uuid, 'fleet-dispatch-fixture', now(), now())",
    )
    .bind(super::ROLE_REPOSITORY)
    .bind(super::ROLE_CONNECTION)
    .execute(&storage.pool)
    .await?;
    sqlx::query(
        "INSERT INTO source_control_sessions \
         (id, session_id, project_repository_id, factory_project_id, org_id, user_id, branch, base_branch, visibility, sandbox_workdir, materialized_at, created_at, updated_at) \
         VALUES ($1::uuid, $2, $3::uuid, $4::uuid, 'local', 'local', 'work', 'main', 'shared', '/unused', now(), now(), now())",
    )
    .bind(super::ROLE_SOURCE_SESSION)
    .bind(&run.session_id)
    .bind(super::ROLE_REPOSITORY)
    .bind(PROJECT)
    .execute(&storage.pool)
    .await?;
    super::super::super::lifecycle::ensure_thread(
        &storage.pool,
        &run.session_id,
        PROJECT,
        super::ROLE_REPOSITORY,
    )
    .await?;
    sqlx::query(
        "INSERT INTO factory_work_items (id, org_id, factory_project_id, title, created_at, updated_at) \
         VALUES ($1::uuid, 'local', $2::uuid, 'Fleet fixture work', now(), now())",
    )
    .bind(super::ROLE_WORK)
    .bind(PROJECT)
    .execute(&storage.pool)
    .await?;
    sqlx::query(
        "INSERT INTO factory_board_items \
         (id, org_id, factory_project_id, work_item_id, board, stages, stage_history, sessions, metadata, revision, created_by, created_at, updated_at, changed_at) \
         VALUES ($1::uuid, 'local', $2::uuid, $3::uuid, 'work', '[\"execute\"]'::jsonb, \
                 '[{\"stage\":\"execute\",\"enteredAt\":\"2000-01-01T00:00:00.000Z\",\"by\":\"local\"}]'::jsonb, '{}', '{}', 1, 'local', now(), now(), now())",
    )
    .bind(super::ROLE_CARD)
    .bind(PROJECT)
    .bind(super::ROLE_WORK)
    .execute(&storage.pool)
    .await?;
    sqlx::query(
        "INSERT INTO factory_run_bindings \
         (id, org_id, factory_project_id, work_item_id, role, thread_id, resource_id, session_id, branch, status, created_at) \
         VALUES ($1::uuid, 'local', $2::uuid, $3::uuid, 'work', $4, $2, $5, 'work', 'active', now())",
    )
    .bind(&run.binding_id)
    .bind(PROJECT)
    .bind(super::ROLE_WORK)
    .bind(&run.thread_id)
    .bind(&run.session_id)
    .execute(&storage.pool)
    .await?;
    sqlx::query(
        "INSERT INTO factory_pending_starts \
         (id, org_id, factory_project_id, binding_id, kickoff_key, message, status, attempts, claim_generation, available_at, lease_owner, lease_expires_at, created_at, updated_at, work_item_generation) \
         VALUES ($1::uuid, 'local', $2::uuid, $3::uuid, 'fleet-fixture', 'Run fixture', 'leased', 1, 1, now(), $4, 'infinity', now(), now(), 1)",
    )
    .bind(super::ROLE_PENDING)
    .bind(PROJECT)
    .bind(&run.binding_id)
    .bind(run.owner_id.as_deref().ok_or("missing owner")?)
    .execute(&storage.pool)
    .await?;
    let source = workspace.join("source");
    let mirror = workspace.join("mirror.git");
    std::fs::create_dir(&source)?;
    fleet_fixture_git(&source, &["init", "--quiet"])?;
    fleet_fixture_git(&source, &["config", "user.name", "Scarlett fixture"])?;
    fleet_fixture_git(
        &source,
        &["config", "user.email", "scarlett-fixture@example.invalid"],
    )?;
    fleet_fixture_git(
        &source,
        &["commit", "--quiet", "--allow-empty", "-m", "fixture"],
    )?;
    let revision = String::from_utf8(fleet_fixture_git(&source, &["rev-parse", "HEAD"])?.stdout)?
        .trim()
        .to_owned();
    fleet_fixture_git(
        workspace.as_path(),
        &[
            "clone",
            "--quiet",
            "--bare",
            source.to_str().ok_or("source path not UTF-8")?,
            mirror.to_str().ok_or("mirror path not UTF-8")?,
        ],
    )?;
    let repository_map = std::path::PathBuf::from(repository_map_path);
    std::fs::write(
        &repository_map,
        serde_json::to_vec(&json!([{
            "org_id": "local", "factory_project_id": PROJECT, "project_repository_id": super::ROLE_REPOSITORY,
            "mirror_path": mirror, "remote_url": "https://example.invalid/repo.git",
            "publish_branch": "scarlett/fixture", "token_env": null, "revision": revision
        }]))?,
    )?;
    for dir in [
        workspace.join("artifacts"),
        workspace.join("requests"),
        workspace.join("receipts"),
    ] {
        std::fs::create_dir_all(&dir)?;
    }
    std::fs::write(workspace.join("verifier.pub"), [7_u8; 32])?;
    let policy_path = workspace.join("verifier-policy.json");
    std::fs::write(
        &policy_path,
        serde_json::to_vec(&json!({"repositories": [{
            "org_id": "local", "factory_project_id": PROJECT,
            "repository": "https://example.invalid/repo.git",
            "mirror_path": mirror, "trusted_ref": "refs/heads/main",
            "packages": [{"name": "fixture", "required_tests": ["example"]}]
        }]}))?,
    )?;
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&policy_path, std::fs::Permissions::from_mode(0o600))?;
    }
    let worktree = std::path::PathBuf::from(worktree_root);
    let temp = std::path::PathBuf::from(sandbox_temp_root);
    std::fs::create_dir_all(&worktree)?;
    std::fs::create_dir_all(&temp)?;
    let mut turn_runtime = runtime(config, storage.pool.clone());
    turn_runtime.provider_url = provider_url.clone();
    turn_runtime.api_key = std::env::var(DISPATCH_KEY)?;
    turn_runtime.funding_policy = Some(funding_policy(&provider_url));
    turn_runtime.sandbox = Some(scarlett_runtime::sandbox::AllowedRoots { worktree, temp });
    super::super::super::lifecycle::ensure_thread(
        &storage.pool,
        &run.session_id,
        PROJECT,
        super::ROLE_REPOSITORY,
    )
    .await?;
    super::super::super::lifecycle::ensure_thread(
        &storage.pool,
        &run.thread_id,
        PROJECT,
        super::ROLE_REPOSITORY,
    )
    .await?;
    sqlx::query(r#"UPDATE scarlett_threads SET metadata=metadata || $2::jsonb, "updatedAt"=now() WHERE id=$1"#)
        .bind(&run.thread_id)
        .bind(json!({"factorySessionId": run.session_id, "currentModelId": "openai/conflicting-session-default", "factoryModelSelection": {"kind": "model"}}))
        .execute(&storage.pool)
        .await?;
    sqlx::query(
        "INSERT INTO scarlett_messages (id, thread_id, content, role, type, \"createdAt\", \"createdAtZ\", \"resourceId\") \
         VALUES ('fleet-dispatch-prompt', $1, $2, 'user', 'text', now() AT TIME ZONE 'UTC', now(), $3)",
    )
    .bind(&run.thread_id)
    .bind(json!({"format": 2, "parts": [{"type": "text", "text": "Complete the fixture task."}]}))
    .bind(PROJECT)
    .execute(&storage.pool)
    .await?;
    let admission = turn_runtime
        .reserve_fleet_turn(&run, &run.kickoff_id, &run.work_item_id)
        .await?;
    match &admission {
        super::super::FleetAdmission::Reserved { plan, turn } => {
            if plan.route_identity().model() != ROUTE_MODEL
                || turn.reservation().model != ROUTE_MODEL
            {
                return Err("admission did not preserve the configured route identity".into());
            }
        }
        _ => return Err("configured live fleet work did not reserve".into()),
    }
    let (shutdown_sender, shutdown_receiver) = tokio::sync::watch::channel(false);
    let registry = super::super::super::lifecycle::Registry::with_shutdown_sender(
        shutdown_receiver,
        shutdown_sender,
    );
    let binding = RunBinding {
        id: run.binding_id.clone(),
        thread_id: run.thread_id.clone(),
        session_id: run.session_id.clone(),
        resource_id: PROJECT.to_owned(),
    };
    let record = PendingStart {
        id: super::ROLE_PENDING.to_owned(),
        org_id: "local".to_owned(),
        factory_project_id: PROJECT.to_owned(),
        binding_id: run.binding_id.clone(),
        message: Some("Controller turn fixture".to_owned()),
        kickoff_key: "fleet-fixture".to_owned(),
        attempts: 1,
    };
    let claim = crate::units::run_outcome::OutcomeClaim::new(
        &record,
        run.owner_id.as_deref().ok_or("missing owner")?,
    );
    let feed = Arc::new(crate::units::Feed::default());
    let open_pool = storage.pool.clone();
    let open_run = run.clone();
    let prepare: Option<super::super::FleetKickoff<super::super::FleetPrepareError>> = Some(
        Box::new(move |fence, _| {
            Box::pin(async move {
                sqlx::query(
                    "INSERT INTO factory_open_runs (kickoff_id, binding_id, role, started_by, org_id, factory_project_id, work_item_id, session_id, thread_id, branch, owner_id, created_at) \
                     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, now())",
                )
                .bind(&open_run.kickoff_id)
                .bind(&open_run.binding_id)
                .bind(&open_run.role)
                .bind(&open_run.started_by)
                .bind(&open_run.org_id)
                .bind(&open_run.factory_project_id)
                .bind(&open_run.work_item_id)
                .bind(&open_run.session_id)
                .bind(&open_run.thread_id)
                .bind(&open_run.branch)
                .bind(&open_run.owner_id)
                .execute(&open_pool)
                .await
                .map_err(|_| super::super::FleetPrepareError::Ledger(scarlett_runtime::fleet_turn_lease::TurnLeaseError::SupervisorFailed))?;
                Ok(fence)
            })
        }),
    );
    let (cancel, _registration) = turn_runtime
        .register_kickoff_cancellation(&registry, &storage, &run)
        .await
        .map_err(|error| error.to_string())?;
    let dispatch_result = turn_runtime
        .dispatch(
            &registry,
            &storage,
            (&feed, &run),
            &binding,
            claim,
            ("Run the configured fleet controller turn.", None, &cancel),
            admission,
            prepare,
        )
        .await;
    let (meter, disposition) = dispatch_result.map_err(|error| {
        std::io::Error::other(format!("fleet controller dispatch failed: {error:?}"))
    })?;
    if provider_url.contains("/empty/") {
        assert!(
            matches!(&disposition, super::super::TurnDisposition::Unknown(_)),
            "{disposition:?}"
        );
        let receipt = fleet::get_reservation(&turn_runtime.pool, "public", &run.kickoff_id)
            .await?
            .ok_or("terminal fleet reservation was not persisted")?;
        assert_eq!(receipt.state, ReservationState::Completed);
        return Ok(());
    }
    if !matches!(disposition, super::super::TurnDisposition::Complete) {
        return Err(std::io::Error::other(format!(
            "fleet controller dispatch did not complete: {disposition:?}"
        ))
        .into());
    }
    if meter.model.as_deref() != Some(&format!("{ROUTE_PROVIDER}/{ROUTE_MODEL}")) {
        return Err(format!("controller meter used unexpected model: {:?}", meter.model).into());
    }
    let receipt = fleet::get_reservation(&turn_runtime.pool, "public", &run.kickoff_id)
        .await?
        .ok_or("terminal fleet reservation was not persisted")?;
    if receipt.state != ReservationState::Completed
        || receipt.provider != ROUTE_PROVIDER
        || receipt.model != ROUTE_MODEL
    {
        return Err("fleet reservation did not settle successfully".into());
    }
    Ok(())
}

fn fleet_fixture_git(root: &std::path::Path, args: &[&str]) -> TestResult<std::process::Output> {
    let output = std::process::Command::new("git")
        .args(args)
        .current_dir(root)
        .output()?;
    if !output.status.success() {
        return Err(format!(
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr)
        )
        .into());
    }
    Ok(output)
}

#[tokio::test]
async fn configured_factory_role_selects_trusted_route_over_conflicting_session_default()
-> TestResult {
    let fixture = fixture().await?;
    let pressure = pressure(PressureStatus::Ready, 4_000, 4_000);
    let plan = fixture
        .runtime
        .fleet_preflight(&run(ROLE), &pressure, 0)?
        .ok_or("configured route did not produce a plan")?;

    assert_eq!(plan.route_identity().provider(), ROUTE_PROVIDER);
    assert_eq!(plan.route_identity().model(), ROUTE_MODEL);
    assert_eq!(plan.route_identity().effort(), None);
    assert_ne!(plan.route_identity().model(), fixture.runtime.model);
    Ok(())
}

fn reserve_request<'a>(
    plan: &'a super::super::FleetDispatchPlan,
    reservation_id: &'a str,
    work_id: &'a str,
) -> ReserveRequest<'a> {
    let identity = plan.route_identity();
    ReserveRequest {
        project_id: "fixture-project",
        reservation_id,
        work_id,
        owner_id: "fixture-owner",
        repo_id: "fixture-repo",
        role: ROLE,
        provider: identity.provider(),
        model: identity.model(),
        effort: identity.effort(),
        model_tier: ModelTier::Auto,
        resources: ResourceCharge {
            builds: 1,
            gpu_slots: 1,
            memory_bytes: ROUTE_MEMORY,
            disk_bytes: ROUTE_DISK,
        },
        reserved_slots: 1,
        lease_ms: 30_000,
    }
}

#[tokio::test]
async fn fleet_admission_uses_exact_factory_role_and_releases_retryable_reservation() -> TestResult
{
    let fixture = fixture().await?;
    let provider = crate::units::FleetLoopback::start(false).await?;
    let denied = fixture
        .runtime
        .reserve_fleet_turn(
            &run("Work"),
            "fixture-kickoff-wrong-role",
            "fixture-work-wrong-role",
        )
        .await;
    assert!(matches!(
        denied,
        Err(super::super::FleetAdmissionFailure::Preflight(
            FleetPreflightError::MissingRoute
        ))
    ));
    assert!(provider.requests().is_empty());

    let first = fixture
        .runtime
        .reserve_fleet_turn(&run(ROLE), "fixture-kickoff-first", "fixture-work-retry")
        .await?;
    let (plan, reserved) = match first {
        super::super::FleetAdmission::Reserved { plan, turn } => (plan, turn),
        _ => return Err("ready configured work did not reserve".into()),
    };
    assert_eq!(reserved.reservation().provider, ROUTE_PROVIDER);
    assert_eq!(reserved.reservation().model, ROUTE_MODEL);
    assert_eq!(reserved.reservation().effort, None);

    let duplicate = fixture
        .runtime
        .reserve_fleet_turn(
            &run(ROLE),
            "fixture-kickoff-duplicate",
            "fixture-work-retry",
        )
        .await;
    assert!(matches!(
        duplicate,
        Err(super::super::FleetAdmissionFailure::Ledger(
            scarlett_runtime::fleet_turn_lease::TurnLeaseError::Rejected(
                BlockReason::DuplicateWork
            )
        ))
    ));
    let first_id = reserved.reservation().fence.reservation_id.clone();
    release_reserved_turn(&fixture.runtime.pool, "public", reserved).await?;
    let cancelled = fleet::get_reservation(&fixture.runtime.pool, "public", &first_id)
        .await?
        .ok_or("first reservation disappeared")?;
    assert_eq!(cancelled.state, ReservationState::Cancelled);

    let retry = fixture
        .runtime
        .reserve_fleet_turn(&run(ROLE), "fixture-kickoff-retry", "fixture-work-retry")
        .await?;
    let retried = match retry {
        super::super::FleetAdmission::Reserved {
            plan: retry_plan,
            turn,
        } => {
            assert_eq!(
                retry_plan.route_identity().provider(),
                plan.route_identity().provider()
            );
            assert_eq!(
                retry_plan.route_identity().model(),
                plan.route_identity().model()
            );
            assert_eq!(
                retry_plan.route_identity().effort(),
                plan.route_identity().effort()
            );
            turn
        }
        _ => return Err("released logical work was not retryable".into()),
    };
    let retry_id = retried.reservation().fence.reservation_id.clone();
    release_reserved_turn(&fixture.runtime.pool, "public", retried).await?;
    let terminal = fleet::get_reservation(&fixture.runtime.pool, "public", &retry_id)
        .await?
        .ok_or("retry reservation disappeared")?;
    assert_eq!(terminal.state, ReservationState::Cancelled);
    assert!(provider.requests().is_empty());
    Ok(())
}

#[tokio::test]
async fn a_card_moves_to_the_stronger_model_after_three_failed_tries() -> TestResult {
    use scarlett_core::failure::FailureClass;
    use scarlett_runtime::events::{Run, RunEnd, RunOutcome, record_run_end};
    use scarlett_runtime::fleet_config::RouteTier;

    let mut fixture = fixture().await?;
    let path = fixture._workspace.path().join("fleet.json");
    let mut config: serde_json::Value = serde_json::from_slice(&std::fs::read(&path)?)?;
    config["policy"]["globalCap"] = json!(24);
    config["policy"]["solLowAutoRatio"] = json!(20);
    config["lanes"][0]["routes"][0]["escalation"] = json!({
        "afterFailures": 3,
        "reason": "cheap tries stop helping",
        "removeWhen": "fewer than 1 in 50 cards escalate",
        "route": {
            "provider": "openai-codex", "model": "gpt-6.2-sol", "effort": "low",
            "resources": {"builds": 1, "gpuSlots": 0, "memoryBytes": ROUTE_MEMORY, "diskBytes": ROUTE_DISK}
        }
    });
    std::fs::write(&path, serde_json::to_vec(&config)?)?;
    let config = FleetConfig::load(&path)?;
    let pool = fixture.runtime.pool.clone();
    let current = fleet::policy(&pool, "public").await?;
    fleet::set_policy(
        &pool,
        "public",
        current.generation,
        config.policy(),
        "fixture",
        "room for a stronger model",
    )
    .await?;
    fixture.runtime.fleet_config = Some(Arc::new(config));
    scarlett_runtime::events::ensure_schema(&pool).await?;
    sol_gateway_tests::start_auto_baseline(&pool).await?;

    let card = run(ROLE);
    for (failed, tier, model) in [
        (0, RouteTier::Base, "auto"),
        (1, RouteTier::Base, "auto"),
        (2, RouteTier::Base, "auto"),
        (3, RouteTier::Escalated, "gpt-6.2-sol"),
    ] {
        if failed > 0 {
            let id = format!("failed-try-{failed}");
            let failed_run = Run {
                run_id: &id,
                org_id: &card.org_id,
                factory_project_id: &card.factory_project_id,
                work_item_id: &card.work_item_id,
                role: &card.role,
                attempt: failed,
            };
            let end = RunEnd {
                outcome: RunOutcome::Error,
                failure: Some(FailureClass::ModelCapability),
                model: None,
                usage: None,
                allowance_spent: false,
            };
            record_run_end(&pool, &failed_run, 1_797_210_000_000, &end).await?;
        }
        let admission = fixture
            .runtime
            .reserve_fleet_turn(&card, &format!("kickoff-{failed}"), &card.work_item_id)
            .await?;
        let super::super::FleetAdmission::Reserved { plan, turn } = admission else {
            return Err(format!("try after {failed} failures was not admitted").into());
        };
        assert_eq!(plan.tier(), tier);
        assert_eq!(turn.reservation().model, model);
        release_reserved_turn(&pool, "public", turn).await?;
    }
    Ok(())
}

#[tokio::test]
async fn local_gpu_failures_of_every_class_exhaust_cheap_then_reserve_mid() -> TestResult {
    use scarlett_core::failure::FailureClass;
    use scarlett_runtime::events::{Run, RunEnd, RunOutcome, record_run_end};
    let mut fixture = fixture().await?;
    let path = fixture._workspace.path().join("fleet.json");
    let mut config: serde_json::Value = serde_json::from_slice(&std::fs::read(&path)?)?;
    let route = &mut config["lanes"][0]["routes"][0];
    route["provider"] = json!("glimmer-5090");
    route["model"] = json!("glimmer-15-30b");
    route["escalation"] = json!({"reason":"retry limit", "removeWhen":"triage moves",
        "route":{"provider":"topapi","model":"gpt-5.6-luna","resources":
            {"builds":1,"gpuSlots":0,"memoryBytes":ROUTE_MEMORY,"diskBytes":ROUTE_DISK}}});
    std::fs::write(&path, serde_json::to_vec(&config)?)?;
    fixture.runtime.fleet_config = Some(Arc::new(FleetConfig::load(&path)?));
    let pool = &fixture.runtime.pool;
    scarlett_runtime::events::ensure_schema(pool).await?;
    let card = run(ROLE);
    for (index, failure) in [Some(FailureClass::EnvFailure), Some(FailureClass::MissingContext), None, None].into_iter().enumerate() {
        let id = format!("budgeted-build-{index}");
        let admission = fixture.runtime.reserve_fleet_turn(&card, &id, &card.work_item_id).await?;
        let super::super::FleetAdmission::Reserved { turn, .. } = admission else {
            return Err("Expected a fleet reservation".into());
        };
        let expected = if index == 3 { ModelTier::Mid } else { ModelTier::LocalGpu };
        assert_eq!(turn.reservation().model_tier, expected);
        release_reserved_turn(pool, "public", turn).await?;
        if index < 3 {
            let event_run = Run {run_id:&id, org_id:&card.org_id, factory_project_id:&card.factory_project_id,
                work_item_id:&card.work_item_id, role:&card.role, attempt:i64::try_from(index)? + 1};
            record_run_end(pool, &event_run, 1_797_210_000_000, &RunEnd {
                outcome:RunOutcome::Error, failure, model:None, usage:None, allowance_spent:false,
            }).await?;
        }
    }
    Ok(())
}

#[tokio::test]
async fn full_fleet_defers_admission_until_the_holder_releases() -> TestResult {
    let fixture = fixture().await?;
    let pool = &fixture.runtime.pool;
    let plan = fixture
        .runtime
        .fleet_preflight(
            &run(ROLE),
            &pressure(PressureStatus::Ready, 4_000, 4_000),
            0,
        )?
        .ok_or("missing plan")?;
    let mut request = reserve_request(&plan, "fixture-holder", "fixture-holder-work");
    request.resources.gpu_slots = 4;
    let ReserveTurnOutcome::Granted(holder) = reserve_turn(pool, "public", request).await? else {
        return Err("holder was not granted".into());
    };

    let blocked = fixture
        .runtime
        .reserve_fleet_turn(
            &run(ROLE),
            "fixture-kickoff-blocked",
            "fixture-work-blocked",
        )
        .await?;
    assert!(matches!(
        blocked,
        super::super::FleetAdmission::Deferred { .. }
    ));

    release_reserved_turn(pool, "public", holder).await?;
    let admitted = fixture
        .runtime
        .reserve_fleet_turn(
            &run(ROLE),
            "fixture-kickoff-blocked",
            "fixture-work-blocked",
        )
        .await?;
    let super::super::FleetAdmission::Reserved { turn, .. } = admitted else {
        return Err("waiting work was not admitted after release".into());
    };
    release_reserved_turn(pool, "public", turn).await?;

    let current = fleet::policy(pool, "public").await?;
    let mut budgets = current.policy.budgets;
    budgets.memory_bytes = ROUTE_MEMORY - 1;
    fleet::set_policy(
        pool,
        "public",
        current.generation,
        FleetPolicy::new(
            current.policy.global_cap,
            current.policy.sol_low_auto_ratio,
            budgets,
        )?,
        "fixture",
        "smaller than one route",
    )
    .await?;
    let oversized = fixture
        .runtime
        .reserve_fleet_turn(&run(ROLE), "fixture-kickoff-large", "fixture-work-large")
        .await;
    assert!(matches!(
        oversized,
        Err(super::super::FleetAdmissionFailure::Ledger(
            scarlett_runtime::fleet_turn_lease::TurnLeaseError::Rejected(
                BlockReason::ResourceBudget
            )
        ))
    ));
    Ok(())
}

#[tokio::test]
async fn abandoned_turn_stops_renewing_while_provider_drains() -> TestResult {
    let fixture = fixture().await?;
    let pressure = pressure(PressureStatus::Ready, 4_000, 4_000);
    let plan = fixture
        .runtime
        .fleet_preflight(&run(ROLE), &pressure, 0)?
        .ok_or("missing plan")?;
    let pool = &fixture.runtime.pool;
    let id = "controller-abandoned";
    let mut request = reserve_request(&plan, id, "abandoned-work");
    request.lease_ms = 1_000;
    let ReserveTurnOutcome::Granted(reserved) = reserve_turn(pool, "public", request).await? else {
        return Err("reservation was not granted".into());
    };
    let (started, ready) = tokio::sync::oneshot::channel();
    let (cancelled, observed) = tokio::sync::oneshot::channel();
    let (finish, drain) = tokio::sync::oneshot::channel();
    let turn = execute_reserved_turn(
        pool,
        "public",
        reserved,
        "fixture-owner",
        "fixture-worker",
        "abandoned-provider",
        |_| async { Ok::<_, &'static str>(()) },
        |guard, _| async move { Ok(guard) },
        move |(), mut cancel| async move {
            let _ = started.send(());
            if cancel.changed().await.is_ok() && *cancel.borrow() {
                let _ = cancelled.send(());
            }
            let _ = drain.await;
            ProviderOutcome::<(), &'static str>::Cancelled
        },
    );
    let mut turn = Box::pin(turn);
    tokio::select! {
        result = ready => result?,
        _ = &mut turn => return Err("turn ended before provider started".into()),
    }
    drop(turn);
    tokio::time::timeout(std::time::Duration::from_secs(3), observed).await??;
    let before = fleet::get_reservation(pool, "public", id)
        .await?
        .ok_or("missing lease")?;
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    let after = fleet::get_reservation(pool, "public", id)
        .await?
        .ok_or("missing lease")?;
    assert_eq!(after.lease_expires_at_ms, before.lease_expires_at_ms);
    finish
        .send(())
        .map_err(|_| "provider exited before drain")?;
    Ok(())
}

#[tokio::test]
async fn preparation_runs_after_reservation_and_before_provider_with_terminal_cleanup() -> TestResult
{
    let fixture = fixture().await?;
    let pressure = pressure(PressureStatus::Ready, 4_000, 4_000);
    let plan = fixture
        .runtime
        .fleet_preflight(&run(ROLE), &pressure, 0)?
        .ok_or("configured route did not produce a plan")?;
    let request = reserve_request(&plan, "controller-success", "controller-logical-work");
    let reserved = match reserve_turn(&fixture.runtime.pool, "public", request).await? {
        ReserveTurnOutcome::Granted(reserved) => reserved,
        ReserveTurnOutcome::Waiting { .. } => return Err("unexpected reservation deferral".into()),
        ReserveTurnOutcome::Rejected(_) => return Err("fleet reservation was rejected".into()),
    };
    assert_eq!(reserved.reservation().state, ReservationState::Reserved);
    let stage = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let prepare_stage = Arc::clone(&stage);
    let provider_stage = Arc::clone(&stage);
    let execution = execute_reserved_turn(
        &fixture.runtime.pool,
        "public",
        reserved,
        "fixture-owner",
        "fixture-worker",
        "provider-run-success",
        move |_| async move {
            prepare_stage.store(1, std::sync::atomic::Ordering::SeqCst);
            Ok::<_, &'static str>(())
        },
        |guard, _| async move { Ok::<_, &'static str>(guard) },
        move |(), _| async move {
            let order = provider_stage.swap(2, std::sync::atomic::Ordering::SeqCst);
            ProviderOutcome::<_, &'static str>::Succeeded(("done", order))
        },
    )
    .await?;
    assert_eq!(stage.load(std::sync::atomic::Ordering::SeqCst), 2);
    let receipt = match execution {
        TurnExecution::Completed { output, receipt } => {
            assert_eq!(output, ("done", 1));
            receipt
        }
        _ => return Err("provider turn did not complete".into()),
    };
    assert_eq!(receipt.state, ReservationState::Completed);

    let retry_request = reserve_request(&plan, "controller-retry", "controller-logical-work");
    let retry = match reserve_turn(&fixture.runtime.pool, "public", retry_request).await? {
        ReserveTurnOutcome::Granted(reserved) => reserved,
        ReserveTurnOutcome::Waiting { .. } => {
            return Err("same-work retry was unexpectedly deferred".into());
        }
        ReserveTurnOutcome::Rejected(_) => return Err("same-work retry was rejected".into()),
    };
    assert_eq!(retry.reservation().provider, receipt.provider);
    assert_eq!(retry.reservation().model, receipt.model);
    assert_eq!(retry.reservation().effort, receipt.effort);
    let retry_id = retry.reservation().fence.reservation_id.clone();
    release_reserved_turn(&fixture.runtime.pool, "public", retry).await?;
    let retry_receipt = fleet::get_reservation(&fixture.runtime.pool, "public", &retry_id)
        .await?
        .ok_or("retry reservation disappeared")?;
    assert_eq!(retry_receipt.state, ReservationState::Cancelled);

    let failed_request = reserve_request(
        &plan,
        "controller-prepare-failure",
        "controller-failed-work",
    );
    let reserved = match reserve_turn(&fixture.runtime.pool, "public", failed_request).await? {
        ReserveTurnOutcome::Granted(reserved) => reserved,
        ReserveTurnOutcome::Waiting { .. } => return Err("unexpected reservation deferral".into()),
        ReserveTurnOutcome::Rejected(_) => return Err("fleet reservation was rejected".into()),
    };
    let failed_id = reserved.reservation().fence.reservation_id.clone();
    let provider_called = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let provider_called_after = Arc::clone(&provider_called);
    let execution = execute_reserved_turn(
        &fixture.runtime.pool,
        "public",
        reserved,
        "fixture-owner",
        "fixture-worker",
        "provider-run-failed-prepare",
        |_| async { Err::<(), _>("workspace setup failed") },
        |guard, _| async move { Ok::<_, &'static str>(guard) },
        move |(), _| async move {
            provider_called_after.store(true, std::sync::atomic::Ordering::SeqCst);
            ProviderOutcome::<(), &'static str>::Succeeded(())
        },
    )
    .await?;
    assert!(matches!(
        execution,
        TurnExecution::PreparationFailed {
            error: "workspace setup failed"
        }
    ));
    assert!(!provider_called.load(std::sync::atomic::Ordering::SeqCst));
    let released = fleet::get_reservation(&fixture.runtime.pool, "public", &failed_id)
        .await?
        .ok_or("reservation disappeared")?;
    assert_eq!(released.state, ReservationState::Cancelled);
    Ok(())
}

#[tokio::test]
async fn kickoff_failure_is_terminal_and_promotion_rejection_never_opens_run() -> TestResult {
    let fixture = fixture().await?;
    let pressure = pressure(PressureStatus::Ready, 4_000, 4_000);
    let plan = fixture
        .runtime
        .fleet_preflight(&run(ROLE), &pressure, 0)?
        .ok_or("configured route did not produce a plan")?;

    let kickoff_request = reserve_request(
        &plan,
        "controller-kickoff-failure",
        "controller-kickoff-failed-work",
    );
    let reserved = match reserve_turn(&fixture.runtime.pool, "public", kickoff_request).await? {
        ReserveTurnOutcome::Granted(reserved) => reserved,
        ReserveTurnOutcome::Waiting { .. } => return Err("unexpected reservation deferral".into()),
        ReserveTurnOutcome::Rejected(_) => return Err("fleet reservation was rejected".into()),
    };
    let kickoff_id = reserved.reservation().fence.reservation_id.clone();
    let kickoff_called = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let provider_called = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let kickoff_called_after = Arc::clone(&kickoff_called);
    let provider_called_after = Arc::clone(&provider_called);
    let execution = execute_reserved_turn(
        &fixture.runtime.pool,
        "public",
        reserved,
        "fixture-owner",
        "fixture-worker",
        "provider-run-kickoff-failed",
        |_| async { Ok::<_, &'static str>(()) },
        move |_guard, _| async move {
            kickoff_called_after.store(true, std::sync::atomic::Ordering::SeqCst);
            Err::<_, &'static str>("permanent kickoff setup failure")
        },
        move |(), _| async move {
            provider_called_after.store(true, std::sync::atomic::Ordering::SeqCst);
            ProviderOutcome::<(), &'static str>::Succeeded(())
        },
    )
    .await?;
    match execution {
        TurnExecution::KickoffFailed { error, receipt } => {
            assert_eq!(error, "permanent kickoff setup failure");
            assert_eq!(receipt.state, ReservationState::Completed);
            assert_eq!(
                receipt.outcome,
                scarlett_runtime::pg::fleet::TerminalOutcome::Failed
            );
        }
        _ => return Err("permanent kickoff setup failure was deferred or misclassified".into()),
    }
    assert!(kickoff_called.load(std::sync::atomic::Ordering::SeqCst));
    assert!(!provider_called.load(std::sync::atomic::Ordering::SeqCst));
    let failed_kickoff = fleet::get_reservation(&fixture.runtime.pool, "public", &kickoff_id)
        .await?
        .ok_or("kickoff-failed reservation disappeared")?;
    assert_eq!(failed_kickoff.state, ReservationState::Completed);

    let rejection_request = reserve_request(
        &plan,
        "controller-promotion-rejected",
        "controller-promotion-rejected-work",
    );
    let reserved = match reserve_turn(&fixture.runtime.pool, "public", rejection_request).await? {
        ReserveTurnOutcome::Granted(reserved) => reserved,
        ReserveTurnOutcome::Waiting { .. } => return Err("unexpected reservation deferral".into()),
        ReserveTurnOutcome::Rejected(_) => return Err("fleet reservation was rejected".into()),
    };
    let rejected_id = reserved.reservation().fence.reservation_id.clone();
    let fence = reserved.reservation().fence.clone();
    let pool = fixture.runtime.pool.clone();
    let kickoff_opened = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let provider_called = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let kickoff_opened_after = Arc::clone(&kickoff_opened);
    let provider_called_after = Arc::clone(&provider_called);
    let execution = execute_reserved_turn(
        &fixture.runtime.pool,
        "public",
        reserved,
        "fixture-owner",
        "fixture-worker",
        "provider-run-promote-rejected",
        move |_| async move {
            let receipt = fleet::release(
                &pool,
                "public",
                &fence,
                scarlett_runtime::pg::fleet::TerminalOutcome::Cancelled,
            )
            .await
            .map_err(|_| "failed to release fixture reservation")?;
            if receipt.is_none() {
                return Err("fixture reservation was not released");
            }
            Ok::<_, &'static str>(())
        },
        move |guard, _| async move {
            kickoff_opened_after.store(true, std::sync::atomic::Ordering::SeqCst);
            Ok::<_, &'static str>(guard)
        },
        move |(), _| async move {
            provider_called_after.store(true, std::sync::atomic::Ordering::SeqCst);
            ProviderOutcome::<(), &'static str>::Succeeded(())
        },
    )
    .await;
    assert!(matches!(
        execution,
        Err(scarlett_runtime::fleet_turn_lease::TurnLeaseError::Ledger(
            fleet::FleetError::StaleReservation
        ))
    ));
    assert!(!kickoff_opened.load(std::sync::atomic::Ordering::SeqCst));
    assert!(!provider_called.load(std::sync::atomic::Ordering::SeqCst));
    let rejected = fleet::get_reservation(&fixture.runtime.pool, "public", &rejected_id)
        .await?
        .ok_or("promotion-rejected reservation disappeared")?;
    assert_eq!(rejected.state, ReservationState::Cancelled);
    Ok(())
}
