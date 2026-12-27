use std::sync::Arc;

use replay_db_rs::{ReplayDb, ToolPaths};
use scarlett_core::fleet::{ModelTier, ResourceCharge};
use scarlett_runtime::fleet_config::FleetConfig;
use scarlett_runtime::live_sessions::live_runs::LiveRunRegistry;
use scarlett_runtime::pg::factory_open_runs::FactoryOpenRun;
use scarlett_runtime::run_start::pending_start::PendingStart;
use scarlett_runtime::run_start::session::RunBinding;
use serde_json::json;
use tempfile::TempDir;

use super::super::super::{
    FleetAdmission, FleetKickoff, FleetPrepareError, TurnDisposition, TurnRuntime,
};

pub(super) const ROLE_CONNECTION: &str = "b8100000-0000-4000-8000-000000000002";
pub(super) const ROLE_REPOSITORY: &str = "b8100000-0000-4000-8000-000000000003";
pub(super) const ROLE_SOURCE_SESSION: &str = "b8100000-0000-4000-8000-000000000004";
const PROJECT: &str = "b8100000-0000-4000-8000-000000000001";
const ROLE: &str = "work";
const PROVIDER: &str = "openai-codex";
const MODEL: &str = "gpt-6.2-sol";
const EFFORT: &str = "low";
const CHILD: &str = "SCARLETT_FLEET_SOL_TEST_CHILD";
const CHILD_DB: &str = "SCARLETT_FLEET_SOL_TEST_DB";
const CHILD_WORKSPACE: &str = "SCARLETT_FLEET_SOL_TEST_WORKSPACE";

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

struct Fixture {
    db: ReplayDb,
    workspace: TempDir,
}

async fn fixture() -> TestResult<Fixture> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let storage =
        crate::units::factory_scarlett_api_agent_controller::test_support::storage_at(&db.url());
    crate::fresh_schema::ensure_public_schema(&mut *storage.pool.acquire().await?).await?;
    let workspace = tempfile::tempdir()?;
    Ok(Fixture { db, workspace })
}

fn fleet_config(root: &std::path::Path) -> TestResult<FleetConfig> {
    let checkout = root.join("checkout");
    std::fs::create_dir(&checkout)?;
    let config_path = root.join("fleet.json");
    let config = json!({
        "active": true,
        "policy": {
            "globalCap": 24,
            "solLowAutoRatio": 20,
            "budgets": {"builds": 4, "gpuSlots": 4, "memoryBytes": 8000, "diskBytes": 8000}
        },
        "lanes": [{
            "key": "controller-sol",
            "projectId": PROJECT,
            "projectName": "trusted Sol fixture",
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
                "provider": PROVIDER,
                "model": MODEL,
                "effort": EFFORT,
                "resources": {"builds": 1, "gpuSlots": 1, "memoryBytes": 1000, "diskBytes": 2000}
            }]
        }]
    });
    std::fs::write(&config_path, serde_json::to_vec(&config)?)?;
    Ok(FleetConfig::load(&config_path)?)
}

pub(super) async fn start_auto_baseline(pool: &sqlx::PgPool) -> TestResult {
    use scarlett_runtime::pg::fleet::{
        PromotionOutcome, ReserveOutcome, ReserveRequest, promote, reserve,
    };

    for index in 0..20 {
        let reservation_id = format!("sol-auto-reservation-{index}");
        let work_id = format!("sol-auto-work-{index}");
        let owner_id = format!("sol-auto-owner-{index}");
        let reservation = match reserve(
            pool,
            "public",
            ReserveRequest {
                reservation_id: &reservation_id,
                work_id: &work_id,
                owner_id: &owner_id,
                repo_id: "sol-auto-baseline",
                role: "baseline",
                provider: "ai-deals",
                model: "auto",
                effort: None,
                model_tier: ModelTier::Auto,
                resources: ResourceCharge::ZERO,
                reserved_slots: 1,
                lease_ms: 60_000,
            },
        )
        .await?
        {
            ReserveOutcome::Granted(reservation) => reservation,
            outcome => {
                return Err(
                    format!("expected Auto baseline reservation {index}, got {outcome:?}").into(),
                );
            }
        };
        let worker_id = format!("sol-auto-worker-{index}");
        let provider_run_id = format!("sol-auto-run-{index}");
        if !matches!(
            promote(
                pool,
                "public",
                &reservation.fence,
                &worker_id,
                &provider_run_id
            )
            .await?,
            PromotionOutcome::Promoted(_)
        ) {
            return Err(format!("expected Auto baseline worker {index} to be running").into());
        }
    }
    Ok(())
}

fn run() -> FactoryOpenRun {
    FactoryOpenRun {
        kickoff_id: "factory-kickoff:b8100000-0000-4000-8000-000000000088:1".to_owned(),
        binding_id: "b8100000-0000-4000-8000-000000000007".to_owned(),
        role: ROLE.to_owned(),
        started_by: "local".to_owned(),
        org_id: "local".to_owned(),
        factory_project_id: PROJECT.to_owned(),
        work_item_id: "b8100000-0000-4000-8000-000000000005".to_owned(),
        work_item_name: Some("Sol gateway fixture".to_owned()),
        session_id: "trusted-sol-source-session".to_owned(),
        thread_id: "trusted-sol-thread".to_owned(),
        branch: "work".to_owned(),
        owner_id: Some(
            "trusted-sol-dispatch-owner:1:1:550e8400-e29b-41d4-a716-446655440000".to_owned(),
        ),
        heartbeat_at: Some(1),
        started_at: Some(1),
    }
}

fn funding_policy(endpoint: &str) -> Arc<scarlett_runtime::funding_policy::FundingPolicy> {
    let bytes = serde_json::to_vec(&json!({"entries": [{
        "logicalTurnId": "factory-kickoff:b8100000-0000-4000-8000-000000000088",
        "providerFundingScope": "fleet:b8100000-0000-4000-8000-000000000001:work",
        "provider": "openai-codex", "model": "gpt-6.2-sol", "credentialScope": concat!("environ", "ment"),
        "owner": null, "endpoint": endpoint,
        "orgId": "local", "projectId": PROJECT,
        "workItemId": "b8100000-0000-4000-8000-000000000005",
        "limitMicrousd": 5000000, "perCallMaxMicrousd": 1000000,
        "retryPolicy": {"generationCap": 3, "reservationMicrousd": 2000000, "retryDelayMs": 1500}
    }]})).expect("funding policy fixture JSON");
    Arc::new(
        scarlett_runtime::funding_policy::FundingPolicy::from_json(&bytes)
            .expect("valid funding policy fixture"),
    )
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

fn runtime(config: FleetConfig, pool: sqlx::PgPool) -> TurnRuntime {
    TurnRuntime {
        pool,
        fleet_config: Some(Arc::new(config)),
        pressure_monitors: Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        provider_url: "http://127.0.0.1:9/v1".to_owned(),
        api_key: "must-not-be-used".to_owned(),
        model: "openai/conflicting-session-default".to_owned(),
        instructions: String::new(),
        sandbox: None,
        live_runs: Arc::new(LiveRunRegistry::default()),
        cancellations: Default::default(),
        funding_policy: None,
    }
}

async fn spawn_child(
    fixture: &Fixture,
    provider: &crate::units::FleetLoopback,
    dedicated: bool,
) -> TestResult<std::process::Output> {
    use tokio::process::Command;

    let test_name = std::thread::current()
        .name()
        .ok_or("test harness thread has no name")?
        .to_owned();
    let test_args = ["--exact", test_name.as_str(), "--nocapture"];
    let mut command = Command::new(std::env::current_exe()?);
    command
        .args(test_args)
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
        .env(CHILD, "yes")
        .env(CHILD_DB, fixture.db.url())
        .env(CHILD_WORKSPACE, fixture.workspace.path())
        .env(
            "SCARLETT_LOCAL_REPOSITORY_MAP",
            fixture.workspace.path().join("repository-map.json"),
        )
        .env(
            "SCARLETT_SANDBOX_WORKTREE",
            fixture.workspace.path().join("roots/worktree"),
        )
        .env(
            "SCARLETT_SANDBOX_TEMP",
            fixture.workspace.path().join("roots/temp"),
        )
        .env("SCARLETT_TURN_PROVIDER_URL", provider.base())
        .env("SCARLETT_TURN_PROVIDER_KEY", provider.key())
        .env("SCARLETT_TURN_MODEL", "openai/conflicting-session-default")
        .kill_on_drop(true);
    let output = if dedicated {
        command
            .env("SCARLETT_SOL_PROVIDER_URL", provider.base())
            .env("SCARLETT_SOL_PROVIDER_KEY", provider.key())
            .output()
    } else {
        command.output()
    };
    let output = tokio::time::timeout(std::time::Duration::from_secs(45), output).await??;
    Ok(output)
}

async fn run_dispatch_child(expect_success: bool) -> TestResult {
    let db_url = std::env::var(CHILD_DB)?;
    let workspace = std::path::PathBuf::from(std::env::var(CHILD_WORKSPACE)?);
    let storage =
        crate::units::factory_scarlett_api_agent_controller::test_support::storage_at(&db_url);
    let provider_url = std::env::var("SCARLETT_TURN_PROVIDER_URL")?;
    let config = fleet_config(&workspace)?;
    scarlett_runtime::pg::fleet::ensure_fleet_schema_in(&storage.pool, "public", config.policy())
        .await?;
    sqlx::query(
        "INSERT INTO factory_projects (id, org_id, created_by, name, model_scope, default_model_id, created_at, updated_at) \
         VALUES ($1::uuid, 'local', 'local', 'trusted Sol dispatch fixture', 'factory', 'openai/conflicting-session-default', now(), now())",
    )
    .bind(PROJECT)
    .execute(&storage.pool)
    .await?;
    crate::units::factory_intake_registry::seed_new_project(&storage.pool, "local", PROJECT)
        .await?;
    let job = run();
    sqlx::query(
        "INSERT INTO factory_project_source_control_connections \
         (id, factory_project_id, integration_id, installation_id, created_by_user_id, created_at) \
         VALUES ($1::uuid, $2::uuid, 'github', 'fixture', 'local', now())",
    )
    .bind(ROLE_CONNECTION)
    .bind(PROJECT)
    .execute(&storage.pool)
    .await?;
    sqlx::query(
        "INSERT INTO factory_project_repositories \
         (id, connection_id, repository_id, created_at, updated_at) \
         VALUES ($1::uuid, $2::uuid, 'trusted-sol-fixture', now(), now())",
    )
    .bind(ROLE_REPOSITORY)
    .bind(ROLE_CONNECTION)
    .execute(&storage.pool)
    .await?;
    sqlx::query(
        "INSERT INTO source_control_sessions \
         (id, session_id, project_repository_id, factory_project_id, org_id, user_id, branch, base_branch, visibility, sandbox_workdir, materialized_at, created_at, updated_at) \
         VALUES ($1::uuid, $2, $3::uuid, $4::uuid, 'local', 'local', 'work', 'main', 'shared', '/unused', now(), now(), now())",
    )
    .bind(ROLE_SOURCE_SESSION)
    .bind(&job.session_id)
    .bind(ROLE_REPOSITORY)
    .bind(PROJECT)
    .execute(&storage.pool)
    .await?;
    super::super::super::super::lifecycle::ensure_thread(
        &storage.pool,
        &job.session_id,
        PROJECT,
        ROLE_REPOSITORY,
    )
    .await?;
    super::super::super::super::lifecycle::ensure_thread(
        &storage.pool,
        &job.thread_id,
        PROJECT,
        ROLE_REPOSITORY,
    )
    .await?;
    sqlx::query(
        "INSERT INTO factory_work_items (id, org_id, factory_project_id, title, created_at, updated_at) \
         VALUES ('b8100000-0000-4000-8000-000000000005'::uuid, 'local', $1::uuid, 'Sol fixture work', now(), now())",
    )
    .bind(PROJECT)
    .execute(&storage.pool)
    .await?;
    sqlx::query(
        "INSERT INTO factory_board_items \
         (id, org_id, factory_project_id, work_item_id, board, stages, stage_history, sessions, metadata, revision, created_by, created_at, updated_at, changed_at) \
         VALUES ('b8100000-0000-4000-8000-000000000006'::uuid, 'local', $1::uuid, 'b8100000-0000-4000-8000-000000000005'::uuid, 'work', '[\"execute\"]'::jsonb, \
                 '[{\"stage\":\"execute\",\"enteredAt\":\"2000-01-01T00:00:00.000Z\",\"by\":\"local\"}]'::jsonb, '{}', '{}', 1, 'local', now(), now(), now())",
    )
    .bind(PROJECT)
    .execute(&storage.pool)
    .await?;
    sqlx::query(
        "INSERT INTO factory_run_bindings \
         (id, org_id, factory_project_id, work_item_id, role, thread_id, resource_id, session_id, branch, status, created_at) \
         VALUES ('b8100000-0000-4000-8000-000000000007'::uuid, 'local', $1::uuid, 'b8100000-0000-4000-8000-000000000005', 'work', $2, $1, $3, 'work', 'active', now())",
    )
    .bind(PROJECT)
    .bind(&job.thread_id)
    .bind(&job.session_id)
    .execute(&storage.pool)
    .await?;
    sqlx::query(
        "INSERT INTO factory_pending_starts \
         (id, org_id, factory_project_id, binding_id, kickoff_key, message, status, attempts, claim_generation, available_at, lease_owner, lease_expires_at, created_at, updated_at, work_item_generation) \
         VALUES ('b8100000-0000-4000-8000-000000000088'::uuid, 'local', $1::uuid, 'b8100000-0000-4000-8000-000000000007'::uuid, 'sol-fixture', 'Run fixture', 'leased', 1, 1, now(), $2, 'infinity', now(), now(), 1)",
    )
    .bind(PROJECT)
    .bind(job.owner_id.as_deref().ok_or("missing owner")?)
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
    let repository_map = workspace.join("repository-map.json");
    std::fs::write(
        &repository_map,
        serde_json::to_vec(&json!([{
            "org_id": "local", "factory_project_id": PROJECT, "project_repository_id": ROLE_REPOSITORY,
            "mirror_path": mirror, "remote_url": null, "publish_branch": null, "token_env": null, "revision": revision
        }]))?,
    )?;
    let worktree = workspace.join("roots/worktree");
    let temp = workspace.join("roots/temp");
    std::fs::create_dir_all(&worktree)?;
    std::fs::create_dir_all(&temp)?;
    let mut turn_runtime = runtime(config, storage.pool.clone());
    turn_runtime.provider_url = provider_url.clone();
    turn_runtime.api_key = std::env::var("SCARLETT_TURN_PROVIDER_KEY")?;
    turn_runtime.funding_policy = Some(funding_policy(&provider_url));
    turn_runtime.sandbox = Some(scarlett_runtime::sandbox::AllowedRoots { worktree, temp });
    super::super::super::super::lifecycle::ensure_thread(
        &storage.pool,
        &job.session_id,
        PROJECT,
        ROLE_REPOSITORY,
    )
    .await?;
    super::super::super::super::lifecycle::ensure_thread(
        &storage.pool,
        &job.thread_id,
        PROJECT,
        ROLE_REPOSITORY,
    )
    .await?;
    sqlx::query(r#"UPDATE scarlett_threads SET metadata=metadata || $2::jsonb, "updatedAt"=now() WHERE id=$1"#)
        .bind(&job.thread_id)
        .bind(json!({"factorySessionId": job.session_id, "currentModelId": "openai/conflicting-session-default", "factoryModelSelection": {"kind": "model"}}))
        .execute(&storage.pool)
        .await?;
    sqlx::query(
        "INSERT INTO scarlett_messages (id, thread_id, content, role, type, \"createdAt\", \"createdAtZ\", \"resourceId\") \
         VALUES ('trusted-sol-prompt', $1, $2, 'user', 'text', now() AT TIME ZONE 'UTC', now(), $3)",
    )
    .bind(&job.thread_id)
    .bind(json!({"format": 2, "parts": [{"type": "text", "text": "Complete the trusted Sol fixture task."}]}))
    .bind(PROJECT)
    .execute(&storage.pool)
    .await?;

    start_auto_baseline(&storage.pool).await?;
    let admission = turn_runtime
        .reserve_fleet_turn(&job, &job.kickoff_id, &job.work_item_id)
        .await?;
    let (plan, turn) = match admission {
        FleetAdmission::Reserved { plan, turn } => (plan, turn),
        _ => return Err("configured Sol route did not reserve".into()),
    };
    let identity = plan.route_identity();
    if identity.provider() != PROVIDER
        || identity.model() != MODEL
        || identity.effort() != Some(EFFORT)
        || turn.reservation().provider != PROVIDER
        || turn.reservation().model != MODEL
        || turn.reservation().effort.as_deref() != Some(EFFORT)
    {
        return Err("fleet reservation did not retain exact Sol identity and low effort".into());
    }
    let (shutdown_sender, shutdown_receiver) = tokio::sync::watch::channel(false);
    let registry = super::super::super::super::lifecycle::Registry::with_shutdown_sender(
        shutdown_receiver,
        shutdown_sender,
    );
    let binding = RunBinding {
        id: job.binding_id.clone(),
        thread_id: job.thread_id.clone(),
        session_id: job.session_id.clone(),
        resource_id: PROJECT.to_owned(),
    };
    let record = PendingStart {
        id: "b8100000-0000-4000-8000-000000000088".to_owned(),
        org_id: "local".to_owned(),
        factory_project_id: PROJECT.to_owned(),
        binding_id: job.binding_id.clone(),
        message: Some("Trusted Sol controller turn fixture".to_owned()),
        kickoff_key: "sol-fixture".to_owned(),
        attempts: 1,
    };
    let claim = crate::units::factory_run_outcome::OutcomeClaim::new(
        &record,
        job.owner_id.as_deref().ok_or("missing owner")?,
    );
    let feed = Arc::new(crate::units::Feed::default());
    let prepare: Option<FleetKickoff<FleetPrepareError>> = Some(Box::new(|fence, _context| {
        Box::pin(async move { Ok(fence) })
    }));
    let (cancel, _registration) = turn_runtime
        .register_kickoff_cancellation(&registry, &storage, &job)
        .await
        .map_err(|error| error.to_string())?;
    let result = turn_runtime
        .dispatch(
            &registry,
            &storage,
            (&feed, &job),
            &binding,
            claim,
            ("Run the exact configured trusted Sol route.", None, &cancel),
            FleetAdmission::Reserved { plan, turn },
            prepare,
        )
        .await;

    if expect_success {
        let (meter, disposition) = result.map_err(|error| {
            std::io::Error::other(format!("trusted Sol dispatch failed: {error:?}"))
        })?;
        if !matches!(disposition, TurnDisposition::Complete)
            || meter.model.as_deref() != Some("openai-codex/gpt-6.2-sol")
        {
            return Err(format!("trusted Sol dispatch did not complete with the exact model: disposition={disposition:?}, model={:?}, meter={meter:?}", meter.model).into());
        }
    } else {
        match result {
            Err(_) | Ok((_, TurnDisposition::Failed(_))) => {}
            _ => {
                return Err(
                    "dispatch unexpectedly completed without the dedicated Sol gateway".into(),
                );
            }
        }
    }
    Ok(())
}

#[tokio::test]
async fn trusted_sol_route_dispatches_exact_model_and_low_effort() -> TestResult {
    if std::env::var_os(CHILD).is_some() {
        return run_dispatch_child(true).await;
    }
    let fixture = fixture().await?;
    let provider = crate::units::FleetLoopback::start(false).await?;
    let output = spawn_child(&fixture, &provider, true).await?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stdout}\n{stderr}");
    assert!(stdout.contains("1 passed"), "{stdout}\n{stderr}");
    let requests = provider.requests();
    assert_eq!(requests.len(), 1, "{stdout}\n{stderr}");
    assert_eq!(requests[0]["model"], MODEL);
    assert_eq!(requests[0]["reasoning"]["effort"], EFFORT);
    Ok(())
}

#[tokio::test]
async fn missing_sol_gateway_configuration_does_not_fall_back() -> TestResult {
    if std::env::var_os(CHILD).is_some() {
        return run_dispatch_child(false).await;
    }
    let fixture = fixture().await?;
    let provider = crate::units::FleetLoopback::start(false).await?;
    let output = spawn_child(&fixture, &provider, false).await?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stdout}\n{stderr}");
    assert!(stdout.contains("1 passed"), "{stdout}\n{stderr}");
    assert!(
        provider.requests().is_empty(),
        "gateway request issued despite missing dedicated Sol config: {stdout}\n{stderr}"
    );
    Ok(())
}
