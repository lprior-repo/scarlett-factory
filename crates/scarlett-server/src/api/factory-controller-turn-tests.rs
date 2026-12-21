use std::cell::Cell;
use std::sync::Arc;
use std::time::SystemTime;

use rig_core::completion::Usage;
use scarlett_runtime::live_sessions::live_runs::LiveRunRegistry;
use scarlett_runtime::providers::CompletedUsage;
use scarlett_runtime::run_start::session::RunBinding;
use scarlett_runtime::turn::FactoryError;
use scarlett_runtime::turn::approval_park::ApprovalHub;
use scarlett_runtime::turn::controller_turn::RowSink;
use serde_json::{Map, Value, json};

use super::super::ProjectReads;
use super::super::lifecycle::{Session, ensure_thread};
use super::super::test_support::{registry, storage_at};
use super::{
    SavedError, TurnMeter, TurnReadinessError, TurnRowSink, TurnRuntime, TurnStartError,
    TurnTerminal, attach_persisted_error, readiness_error,
};

const PROTECTED_ID_PREFIX: &str = "scarlett-queue:";

#[path = "factory-fleet-turn-tests.rs"]
mod fleet;

fn fixture_runtime(storage: &ProjectReads, model_configured: bool) -> TurnRuntime {
    let (provider_url, model) = if model_configured {
        ("http://127.0.0.1:9/v1", "openai/synthetic-turn-model")
    } else {
        ("", "")
    };
    TurnRuntime {
        pool: storage.pool.clone(),
        fleet_config: None,
        pressure_monitors: Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        provider_url: provider_url.to_owned(),
        api_key: "synthetic-turn-key".to_owned(),
        model: model.to_owned(),
        instructions: String::new(),
        sandbox: None,
        live_runs: Arc::new(LiveRunRegistry::default()),
    }
}

struct FakeSink {
    fail: bool,
}

impl RowSink for FakeSink {
    fn save(&mut self, _rows: &[Value]) -> Result<(), FactoryError> {
        if self.fail {
            Err(FactoryError::new("disk full"))
        } else {
            Ok(())
        }
    }
}

fn error_row(id: &str) -> Value {
    json!({"id": id, "role": "assistant", "content": {"parts": [{"type": "error"}]}})
}

fn text_row(id: &str) -> Value {
    json!({"id": id, "role": "assistant", "content": {"parts": [{"type": "text"}]}})
}

#[test]
fn timeout_drops_late_frames_and_never_publishes_a_second_terminal() {
    let terminal = TurnTerminal::default();
    let mut frames = Vec::new();
    terminal.publish(false, || frames.push("user message"));
    terminal.publish(true, || frames.push("timeout"));
    terminal.publish(false, || frames.push("late assistant delta"));
    terminal.publish(true, || frames.push("late completion"));
    assert_eq!(frames, ["user message", "timeout"]);
}

#[test]
fn unavailable_scoped_model_is_denied_without_becoming_a_storage_failure() {
    assert_eq!(
        readiness_error(TurnStartError::ModelUnavailable),
        TurnReadinessError::ModelUnavailable
    );
}

#[test]
fn storage_failure_remains_an_internal_readiness_error() {
    assert_eq!(
        readiness_error(TurnStartError::Storage(sqlx::Error::PoolClosed)),
        TurnReadinessError::Internal
    );
}

#[test]
fn missing_scoped_credential_is_deferred_without_becoming_storage_failure() {
    assert_eq!(
        readiness_error(TurnStartError::CredentialUnavailable(
            "missing synthetic key".into()
        )),
        TurnReadinessError::CredentialUnavailable
    );
}

#[test]
fn reserved_thread_is_a_distinct_readiness_refusal_not_a_model_failure() {
    assert_eq!(
        readiness_error(TurnStartError::ThreadReserved),
        TurnReadinessError::ThreadReserved
    );
    assert_ne!(
        readiness_error(TurnStartError::ThreadReserved),
        TurnReadinessError::ModelUnavailable
    );
}

#[tokio::test]
async fn reserved_threads_refuse_readiness_regardless_of_resource_state_or_model_flags()
-> Result<(), Box<dyn std::error::Error>> {
    let db = replay_db_rs::ReplayDb::start(replay_db_rs::ToolPaths::from_path()?).await?;
    let storage = storage_at(&db.url());
    crate::fresh_schema::ensure_public_schema(&mut *storage.pool.acquire().await?).await?;

    let cold_session = format!("{PROTECTED_ID_PREFIX}readiness-cold");
    let warm_session = format!("{PROTECTED_ID_PREFIX}readiness-warm");
    let ordinary_session = "ordinary-readiness-session";
    ensure_thread(&storage.pool, &cold_session, "local", "").await?;
    ensure_thread(&storage.pool, &warm_session, "local", "").await?;
    ensure_thread(&storage.pool, ordinary_session, "local", "").await?;

    let registry = registry();
    registry.shard(&warm_session).lock().await.insert(
        warm_session.clone(),
        Session {
            resource: "local".to_owned(),
            thread: warm_session.clone(),
            tags: Map::new(),
            stream: None,
            hub: Arc::new(ApprovalHub::default()),
        },
    );

    let cold_runtime = fixture_runtime(&storage, false);
    let warm_runtime = fixture_runtime(&storage, true);

    assert_eq!(
        cold_runtime
            .ready_for_session(&registry, &storage, &cold_session)
            .await
            .unwrap_err(),
        TurnReadinessError::ThreadReserved
    );
    assert_eq!(
        warm_runtime
            .ready_for_session(&registry, &storage, &cold_session)
            .await
            .unwrap_err(),
        TurnReadinessError::ThreadReserved
    );
    assert_eq!(
        warm_runtime
            .ready_for_session(&registry, &storage, &warm_session)
            .await
            .unwrap_err(),
        TurnReadinessError::ThreadReserved
    );
    assert_eq!(
        cold_runtime
            .ready_for_session(&registry, &storage, &warm_session)
            .await
            .unwrap_err(),
        TurnReadinessError::ThreadReserved
    );

    let ordinary_warm = warm_runtime
        .ready_for_session(&registry, &storage, ordinary_session)
        .await;
    assert!(matches!(ordinary_warm, Ok(true)));
    assert_eq!(
        cold_runtime
            .ready_for_session(&registry, &storage, ordinary_session)
            .await
            .unwrap_err(),
        TurnReadinessError::ModelUnavailable
    );
    Ok(())
}

#[tokio::test]
async fn reserved_starts_are_refused_before_registration_or_effects()
-> Result<(), Box<dyn std::error::Error>> {
    let db = replay_db_rs::ReplayDb::start(replay_db_rs::ToolPaths::from_path()?).await?;
    let storage = storage_at(&db.url());
    crate::fresh_schema::ensure_public_schema(&mut *storage.pool.acquire().await?).await?;

    let resolved_session = format!("{PROTECTED_ID_PREFIX}start-resolved");
    ensure_thread(&storage.pool, &resolved_session, "local", "").await?;

    let registry = registry();
    let runtime = fixture_runtime(&storage, true);

    let absent = format!("{PROTECTED_ID_PREFIX}start-absent");
    assert!(matches!(
        runtime
            .start(
                &registry,
                &storage,
                &absent,
                Some(&absent),
                None,
                "run-absent",
                "hello"
            )
            .await,
        Err(TurnStartError::ThreadReserved)
    ));

    assert!(matches!(
        runtime
            .start(
                &registry,
                &storage,
                &resolved_session,
                None,
                None,
                "run-resolved",
                "hello"
            )
            .await,
        Err(TurnStartError::ThreadReserved)
    ));
    assert!(
        runtime
            .live_runs
            .blocking_run_on(&resolved_session)
            .is_none()
    );
    assert!(runtime.live_runs.active_thread_ids().is_empty());
    Ok(())
}

#[tokio::test]
async fn ordinary_start_passes_the_reservation_guard() -> Result<(), Box<dyn std::error::Error>> {
    let db = replay_db_rs::ReplayDb::start(replay_db_rs::ToolPaths::from_path()?).await?;
    let storage = storage_at(&db.url());
    crate::fresh_schema::ensure_public_schema(&mut *storage.pool.acquire().await?).await?;

    let session = "ordinary-start-session";
    ensure_thread(&storage.pool, session, "local", "").await?;

    let registry = registry();
    let runtime = fixture_runtime(&storage, true);

    let turn = runtime
        .start(
            &registry,
            &storage,
            session,
            None,
            None,
            "run-ordinary",
            "hello",
        )
        .await?;
    drop(turn);

    let turn = runtime
        .start(
            &registry,
            &storage,
            session,
            Some(session),
            None,
            "run-ordinary-matched",
            "hello",
        )
        .await?;
    drop(turn);
    Ok(())
}

#[tokio::test]
async fn reserved_bindings_are_refused_before_resume_and_after_resolution()
-> Result<(), Box<dyn std::error::Error>> {
    let db = replay_db_rs::ReplayDb::start(replay_db_rs::ToolPaths::from_path()?).await?;
    let storage = storage_at(&db.url());
    crate::fresh_schema::ensure_public_schema(&mut *storage.pool.acquire().await?).await?;

    let resolved_session = format!("{PROTECTED_ID_PREFIX}binding-resolved");
    ensure_thread(&storage.pool, &resolved_session, "local", "").await?;

    let registry = registry();
    let runtime = fixture_runtime(&storage, true);

    let binding = RunBinding {
        id: "binding-reserved-thread".to_owned(),
        thread_id: format!("{PROTECTED_ID_PREFIX}binding-thread"),
        session_id: "missing-binding-session".to_owned(),
        resource_id: "local".to_owned(),
    };
    assert_eq!(
        runtime
            .ready_for_binding(&registry, &storage, &binding, None)
            .await
            .unwrap_err(),
        TurnReadinessError::ThreadReserved
    );

    let binding = RunBinding {
        id: "binding-resolved-thread".to_owned(),
        thread_id: "stale-thread".to_owned(),
        session_id: resolved_session.clone(),
        resource_id: "local".to_owned(),
    };
    assert_eq!(
        runtime
            .ready_for_binding(&registry, &storage, &binding, None)
            .await
            .unwrap_err(),
        TurnReadinessError::ThreadReserved
    );
    Ok(())
}

#[tokio::test]
async fn mounted_controller_refuses_reserved_resolved_thread()
-> Result<(), Box<dyn std::error::Error>> {
    use axum::{
        body::{Body, to_bytes},
        http::{Request, StatusCode},
    };
    use tower::ServiceExt;

    let db = replay_db_rs::ReplayDb::start(replay_db_rs::ToolPaths::from_path()?).await?;
    let storage = storage_at(&db.url());
    crate::fresh_schema::ensure_public_schema(&mut *storage.pool.acquire().await?).await?;
    let session = "guarded-controller-session";
    let thread = "scarlett-queue:malformed-fixture";
    ensure_thread(&storage.pool, thread, "local", "").await?;
    let (_stop, stopped) = tokio::sync::watch::channel(false);
    let runtime = crate::units::DispatchRuntime::new(storage.pool.clone(), stopped);
    runtime.registry.shard(session).lock().await.insert(
        session.into(),
        Session {
            resource: "local".into(),
            thread: thread.into(),
            tags: Map::new(),
            stream: None,
            hub: Arc::new(ApprovalHub::default()),
        },
    );
    let runs = runtime.live_runs.clone();
    let pool = storage.pool.clone();
    let router = crate::units::router(
        storage,
        Arc::default(),
        Arc::default(),
        crate::units::Original::Disabled,
        runtime,
    );
    let response = router
        .oneshot(
            Request::post(format!(
                "/api/agent-controller/code/sessions/{session}/messages"
            ))
            .header("host", "localhost")
            .header("origin", "http://localhost")
            .header("content-type", "application/json")
            .body(Body::from(r#"{"message":"hello"}"#))?,
        )
        .await?;
    let status = response.status();
    let body: Value = serde_json::from_slice(&to_bytes(response.into_body(), 4096).await?)?;
    assert_eq!(
        (status, body),
        (
            StatusCode::CONFLICT,
            json!({"error":"Thread is reserved for queued turns"})
        )
    );
    assert!(runs.blocking_run_on(thread).is_none());
    let messages: i64 =
        sqlx::query_scalar("SELECT count(*) FROM mastra_messages WHERE thread_id=$1")
            .bind(thread)
            .fetch_one(&pool)
            .await?;
    assert_eq!(messages, 0);
    Ok(())
}

#[test]
fn commit_after_timeout_still_notifies_the_feed_without_publishing_late_frames() {
    let terminal = TurnTerminal::default();
    let mut frames = Vec::new();
    terminal.publish(true, || frames.push("timeout"));
    let notifies = Cell::new(0);
    let saved_error = std::sync::Arc::new(SavedError::default());
    let mut sink = TurnRowSink {
        inner: FakeSink { fail: false },
        notify: || terminal.publish_after_terminal(|| notifies.set(notifies.get() + 1)),
        saved_error,
    };
    sink.save(&[text_row("a1")]).expect("commit succeeds");
    assert_eq!(notifies.get(), 1);
    assert_eq!(frames, ["timeout"]);
}

#[test]
fn completion_limit_preserves_retained_samples_and_does_not_cap_audit_totals() {
    let mut meter = TurnMeter::default();
    let first = CompletedUsage {
        provider: Some(Arc::from("anthropic")),
        model: Some("fixture".to_owned()),
        started_at: SystemTime::UNIX_EPOCH,
        ended_at: SystemTime::UNIX_EPOCH,
        usage: Usage::new().input_tokens(0),
    };
    meter.record_completion(first.clone());
    meter.add(&json!({"total_tokens": null, "cost_usd": null}));
    for tokens in 1..=12 {
        meter.record_completion(CompletedUsage {
            usage: Usage::new().output_tokens(tokens),
            ..first.clone()
        });
        meter.add(&json!({"total_tokens": tokens, "cost_usd": 0.25}));
        assert_eq!(meter.completion_overflow(), tokens == 12);
    }
    let retained = meter.completions();
    assert_eq!(retained.first(), Some(&first));
    assert_eq!(
        retained
            .iter()
            .skip(1)
            .map(|call| call.usage.output_tokens)
            .collect::<Vec<_>>(),
        (1..=11).map(Some).collect::<Vec<_>>()
    );
    assert_eq!(meter.tokens(), Some(78));
    assert_eq!(meter.cost_usd(), None);
}

#[test]
fn rejected_commit_neither_notifies_nor_records_an_error_id() {
    let notifies = Cell::new(0);
    let saved_error = std::sync::Arc::new(SavedError::default());
    let mut sink = TurnRowSink {
        inner: FakeSink { fail: true },
        notify: || notifies.set(notifies.get() + 1),
        saved_error: std::sync::Arc::clone(&saved_error),
    };
    assert!(sink.save(&[error_row("e1")]).is_err());
    assert_eq!(notifies.get(), 0);
    assert_eq!(saved_error.take(), None);
}

#[test]
fn persisted_error_id_attaches_only_to_error_agent_end_and_only_once() {
    let saved_error = std::sync::Arc::new(SavedError::default());
    let mut sink = TurnRowSink {
        inner: FakeSink { fail: false },
        notify: || {},
        saved_error: std::sync::Arc::clone(&saved_error),
    };
    sink.save(&[text_row("a1"), error_row("e1")])
        .expect("commit succeeds");

    let mut suspend = json!({"type": "agent_end", "reason": "suspend"});
    attach_persisted_error(&mut suspend, &saved_error);
    assert!(suspend.get("persistedErrorMessageId").is_none());

    let mut failed = json!({"type": "agent_end", "reason": "error"});
    attach_persisted_error(&mut failed, &saved_error);
    assert_eq!(failed["persistedErrorMessageId"], "e1");

    let mut second = json!({"type": "agent_end", "reason": "error"});
    attach_persisted_error(&mut second, &saved_error);
    assert!(second.get("persistedErrorMessageId").is_none());
}

#[test]
fn user_row_with_error_part_is_not_recorded_as_a_persisted_error() {
    let saved_error = std::sync::Arc::new(SavedError::default());
    let mut sink = TurnRowSink {
        inner: FakeSink { fail: false },
        notify: || {},
        saved_error: std::sync::Arc::clone(&saved_error),
    };
    let user = json!({"id": "u1", "role": "user", "content": {"parts": [{"type": "error"}]}});
    sink.save(&[user]).expect("commit succeeds");
    assert_eq!(saved_error.take(), None);
}

const RESUMED_ROLE_CHILD: &str = "SCARLETT_CONTROLLER_RESUMED_ROLE_CHILD";
const RESUMED_ROLE_DB: &str = "SCARLETT_CONTROLLER_RESUMED_ROLE_DB";
const RESUMED_ROLE_PROVIDER: &str = "SCARLETT_CONTROLLER_RESUMED_ROLE_PROVIDER";
const RESUMED_ROLE_INSTRUCTIONS: &str = "Continue the persisted plan without changing its scope.";
const RESUMED_ROLE_HISTORY: &str = "Persisted implementation plan: retain the public contract.";
const DENIED_TOOL_RESULT: &str = "tool is not permitted for this role";
const ROLE_PROJECT: &str = "b8100000-0000-4000-8000-000000000001";
const ROLE_CONNECTION: &str = "b8100000-0000-4000-8000-000000000002";
const ROLE_REPOSITORY: &str = "b8100000-0000-4000-8000-000000000003";
const ROLE_SOURCE_SESSION: &str = "b8100000-0000-4000-8000-000000000004";
const ROLE_WORK: &str = "b8100000-0000-4000-8000-000000000005";
const ROLE_CARD: &str = "b8100000-0000-4000-8000-000000000006";
const ROLE_BINDING: &str = "b8100000-0000-4000-8000-000000000007";
const ROLE_PENDING: &str = "b8100000-0000-4000-8000-000000000008";
const ROLE_THREAD: &str = "controller-role-resume-thread";
const ROLE_SESSION: &str = "controller-role-source-session";
const ROLE_PROVIDER_ID: &str = "turn-oracle-provider";
const ROLE_MODEL: &str = "turn-oracle-provider/alpha";
const ROLE_PROFILE: &str = r#"{"model":"role-model-must-not-override-selection","instructions":"Continue the persisted plan without changing its scope.","allowed_tools":["factory_report_outcome"]}"#;
const ROLE_LEASE_OWNER: &str = "controller-role-test:1:1:00000000-0000-4000-8000-000000000001";
const ROLE_TOOL_STREAM: &str = "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"denied-read\",\"type\":\"function\",\"function\":{\"name\":\"run_cargo_check\",\"arguments\":\"{\\\"package\\\":\\\"fixture\\\"}\"}}]},\"finish_reason\":\"tool_calls\"}]}\n\ndata: [DONE]\n\n";
const ROLE_FINAL_STREAM: &str = "data: {\"choices\":[{\"delta\":{\"content\":\"Continued after the denied tool.\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";

type RoleTestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

#[tokio::test]
async fn resumed_controller_dispatch_enforces_role_with_persisted_history() -> RoleTestResult {
    if std::env::var_os(RESUMED_ROLE_CHILD).is_some() {
        return resumed_role_child().await;
    }

    use axum::{Json, Router, routing::post};
    use replay_db_rs::{ReplayDb, ToolPaths};
    use std::sync::Mutex;
    use tokio::{net::TcpListener, process::Command, time::Duration};

    let database = ReplayDb::start(ToolPaths::from_path()?).await?;
    let checkout_fixture = tempfile::tempdir()?;
    let fixture_root = checkout_fixture.path().to_path_buf();
    let source = checkout_fixture.path().join("source");
    let source_path = source.clone();
    let mirror = checkout_fixture.path().join("mirror.git");
    std::fs::create_dir(&source)?;
    role_fixture_git(&source, &["init", "--quiet"])?;
    role_fixture_git(&source, &["config", "user.name", "Scarlett fixture"])?;
    role_fixture_git(
        &source,
        &["config", "user.email", "scarlett-fixture@example.invalid"],
    )?;
    role_fixture_git(
        &source,
        &["commit", "--quiet", "--allow-empty", "-m", "fixture"],
    )?;
    let revision = String::from_utf8(role_fixture_git(&source, &["rev-parse", "HEAD"])?.stdout)?
        .trim()
        .to_owned();
    let source_path_str = source_path.to_str().ok_or("source path is not UTF-8")?;
    let mirror_path = mirror.to_str().ok_or("mirror path is not UTF-8")?;
    role_fixture_git(
        checkout_fixture.path(),
        &["clone", "--quiet", "--bare", source_path_str, mirror_path],
    )?;
    let worktree_root = fixture_root.join("worktree-root");
    let sandbox_temp_root = fixture_root.join("sandbox-temp");
    std::fs::create_dir(&worktree_root)?;
    std::fs::create_dir(&sandbox_temp_root)?;
    let repository_map = fixture_root.join("repository-map.json");
    let repository_map_path = repository_map
        .to_str()
        .ok_or("repository-map path is not UTF-8")?;
    std::fs::write(
        &repository_map,
        serde_json::to_vec(&json!([{
            "org_id": "local",
            "factory_project_id": ROLE_PROJECT,
            "project_repository_id": ROLE_REPOSITORY,
            "mirror_path": mirror,
            "remote_url": null,
            "publish_branch": null,
            "token_env": null,
            "revision": revision,
        }]))?,
    )?;
    let requests = Arc::new(Mutex::new(Vec::<Value>::new()));
    let captured = Arc::clone(&requests);
    let provider = Router::new().route(
        "/v1/chat/completions",
        post(move |Json(body): Json<Value>| {
            let captured = Arc::clone(&captured);
            async move {
                let request_number = {
                    let mut captured = captured.lock().expect("captured provider requests");
                    captured.push(body);
                    captured.len()
                };
                let stream = if request_number == 1 {
                    ROLE_TOOL_STREAM
                } else {
                    ROLE_FINAL_STREAM
                };
                (
                    [(axum::http::header::CONTENT_TYPE, "text/event-stream")],
                    stream,
                )
            }
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let provider_url = format!("http://{}/v1", listener.local_addr()?);
    let server = tokio::spawn(async move { axum::serve(listener, provider).await });
    let test_name = std::thread::current()
        .name()
        .ok_or("test harness thread has no name")?
        .to_owned();
    let repository_map_env = repository_map_path.to_owned();
    let worktree_env = worktree_root.into_os_string();
    let sandbox_temp_env = sandbox_temp_root.into_os_string();
    let child = Command::new(std::env::current_exe()?)
        .args(["--exact", &test_name, "--nocapture"])
        .env_clear()
        .env(
            "PATH",
            std::env::var_os("PATH").ok_or("PATH is unavailable")?,
        )
        .env(RESUMED_ROLE_CHILD, "yes")
        .env(RESUMED_ROLE_DB, database.url())
        .env(RESUMED_ROLE_PROVIDER, provider_url)
        .env("SCARLETT_TURN_PROVIDER_URL", "http://127.0.0.1:9/v1")
        .env("SCARLETT_TURN_PROVIDER_KEY", "controller-role-key")
        .env("SCARLETT_TURN_MODEL", "openai/controller-role-default")
        .env("SCARLETT_ROLE_CODER", ROLE_PROFILE)
        .env("SCARLETT_LOCAL_REPOSITORY_MAP", repository_map_env)
        .env("SCARLETT_SANDBOX_WORKTREE", worktree_env)
        .env("SCARLETT_SANDBOX_TEMP", sandbox_temp_env)
        .env(
            "SCARLETT_CARGO",
            std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()),
        )
        .env(
            "SCARLETT_RUSTC",
            std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into()),
        )
        .kill_on_drop(true)
        .output();
    let output = tokio::time::timeout(Duration::from_secs(60), child).await;
    server.abort();
    let _ = server.await;
    let output = output??;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stdout}\n{stderr}");
    assert!(stdout.contains("1 passed"), "{stdout}\n{stderr}");

    let requests = requests.lock().expect("captured provider requests");
    assert_eq!(requests.len(), 2, "{stdout}\n{stderr}");
    for request in requests.iter() {
        assert_eq!(request["model"], "alpha");
        let messages = request["messages"]
            .as_array()
            .ok_or("provider messages absent")?;
        assert!(messages.iter().any(|message| {
            message["role"] == "system"
                && message["content"] == json!([{"type":"text","text":RESUMED_ROLE_INSTRUCTIONS}])
        }));
        let tools = request["tools"].as_array().ok_or("provider tools absent")?;
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0]["function"]["name"], "factory_report_outcome");
        assert!(
            !tools
                .iter()
                .any(|tool| tool["function"]["name"] == "run_cargo_check")
        );
        // Rig groups consecutive user turns into ordered text blocks.
        assert!(
            messages.iter().any(|message| {
                message["role"] == "user"
                    && message["content"][0]["text"] == RESUMED_ROLE_HISTORY
                    && message["content"][1]["text"] == "Resume using the saved plan."
            }),
            "{messages:?}"
        );
    }
    assert!(
        requests[0]["messages"]
            .as_array()
            .is_some_and(|messages| !messages.iter().any(|message| message["role"] == "tool"))
    );
    assert!(requests[1]["messages"].as_array().is_some_and(|messages| {
        messages
            .iter()
            .any(|message| message["role"] == "tool" && message["content"] == DENIED_TOOL_RESULT)
    }));
    drop(requests);

    let storage = storage_at(&database.url());
    let persisted: Vec<Value> = sqlx::query_scalar(
        "SELECT content::jsonb FROM mastra_messages WHERE thread_id=$1 AND \"resourceId\"=$2",
    )
    .bind(ROLE_THREAD)
    .bind(ROLE_PROJECT)
    .fetch_all(&storage.pool)
    .await?;
    assert!(persisted.iter().any(|content| {
        content["parts"].as_array().is_some_and(|parts| {
            parts.iter().any(|part| {
                part["toolInvocation"]["state"] == "output-denied"
                    && part["toolInvocation"]["toolName"] == "run_cargo_check"
                    && part["toolInvocation"]["approval"]["reason"] == DENIED_TOOL_RESULT
            })
        })
    }));
    assert!(persisted.iter().any(|content| {
        content["parts"].as_array().is_some_and(|parts| {
            parts.iter().any(|part| {
                part["type"] == "text" && part["text"] == "Continued after the denied tool."
            })
        })
    }));
    let phase_outcome: Option<Value> = sqlx::query_scalar(
        "SELECT metadata->'phaseOutcome' FROM factory_board_items WHERE id=$1::uuid",
    )
    .bind(ROLE_CARD)
    .fetch_one(&storage.pool)
    .await?;
    assert_eq!(phase_outcome, None, "a denied tool must not execute");
    Ok(())
}

async fn resumed_role_child() -> RoleTestResult {
    use scarlett_runtime::pg::factory_open_runs::FactoryOpenRun;
    use scarlett_runtime::run_start::pending_start::PendingStart;
    use scarlett_runtime::run_start::session::RunBinding;
    use serde_json::json;

    let database = std::env::var(RESUMED_ROLE_DB)?;
    let provider = std::env::var(RESUMED_ROLE_PROVIDER)?;
    let mut storage = storage_at(&database);
    storage.integrations = &["github"];
    crate::fresh_schema::ensure_public_schema(&mut *storage.pool.acquire().await?).await?;
    crate::fresh_schema::reconcile_mastra_tables(&storage.pool).await?;
    crate::units::factory_custom_provider_readiness::ensure_schemas(
        &mut *storage.pool.acquire().await?,
    )
    .await?;
    sqlx::query(
        "INSERT INTO factory_projects (id, org_id, created_by, name, model_scope, default_model_id, created_at, updated_at) \
         VALUES ($1::uuid, 'local', 'local', 'resumed role fixture', 'factory', $2, now(), now())",
    )
    .bind(ROLE_PROJECT)
    .bind(ROLE_MODEL)
    .execute(&storage.pool)
    .await?;
    crate::units::factory_intake_registry::seed_new_project(&storage.pool, "local", ROLE_PROJECT)
        .await?;
    sqlx::query(
        "INSERT INTO factory_project_source_control_connections \
         (id, factory_project_id, integration_id, installation_id, created_by_user_id, created_at) \
         VALUES ($1::uuid, $2::uuid, 'github', 'fixture', 'local', now())",
    )
    .bind(ROLE_CONNECTION)
    .bind(ROLE_PROJECT)
    .execute(&storage.pool)
    .await?;
    sqlx::query(
        "INSERT INTO factory_project_repositories \
         (id, connection_id, repository_id, created_at, updated_at) \
         VALUES ($1::uuid, $2::uuid, 'role-fixture', now(), now())",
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
    .bind(ROLE_SESSION)
    .bind(ROLE_REPOSITORY)
    .bind(ROLE_PROJECT)
    .execute(&storage.pool)
    .await?;
    let encrypted_key = storage.sandbox_env_key.encrypt("controller-role-key")?;
    sqlx::query(
        "INSERT INTO custom_providers \
         (id, org_id, created_by, provider_id, name, url, api_key, auth_scheme, models, created_at, updated_at) \
         VALUES ('b8100000-0000-4000-8000-000000000009'::uuid, 'local', 'local', $1, 'Role fixture', $2, $3, 'bearer', '[\"alpha\"]'::jsonb, now(), now())",
    )
    .bind(ROLE_PROVIDER_ID)
    .bind(provider)
    .bind(encrypted_key)
    .execute(&storage.pool)
    .await?;

    // Cold lookup resolves the resource through the session's original thread.
    ensure_thread(&storage.pool, ROLE_SESSION, ROLE_PROJECT, ROLE_REPOSITORY).await?;
    ensure_thread(&storage.pool, ROLE_THREAD, ROLE_PROJECT, ROLE_REPOSITORY).await?;
    sqlx::query(r#"UPDATE mastra_threads SET metadata=metadata || $2::jsonb, "updatedAt"=now() WHERE id=$1"#)
        .bind(ROLE_THREAD)
        .bind(json!({
            "factorySessionId": ROLE_SESSION,
            "currentModelId": ROLE_MODEL,
            "factoryModelSelection": {"kind":"model"}
        }))
        .execute(&storage.pool)
        .await?;
    sqlx::query(
        "INSERT INTO mastra_messages \
         (id, thread_id, content, role, type, \"createdAt\", \"createdAtZ\", \"resourceId\") \
         VALUES ('controller-role-persisted-plan', $1, $2, 'user', 'text', now() AT TIME ZONE 'UTC', now(), $3)",
    )
    .bind(ROLE_THREAD)
    .bind(json!({"format":2,"parts":[{"type":"text","text":RESUMED_ROLE_HISTORY}]}))
    .bind(ROLE_PROJECT)
    .execute(&storage.pool)
    .await?;
    sqlx::query(
        "INSERT INTO factory_work_items (id, org_id, factory_project_id, title, created_at, updated_at) \
         VALUES ($1::uuid, 'local', $2::uuid, 'Role fixture work', now(), now())",
    )
    .bind(ROLE_WORK)
    .bind(ROLE_PROJECT)
    .execute(&storage.pool)
    .await?;
    sqlx::query(
        "INSERT INTO factory_board_items \
         (id, org_id, factory_project_id, work_item_id, board, stages, stage_history, sessions, metadata, revision, created_by, created_at, updated_at, changed_at) \
         VALUES ($1::uuid, 'local', $2::uuid, $3::uuid, 'work', '[\"execute\"]'::jsonb, \
                 '[{\"stage\":\"execute\",\"enteredAt\":\"2000-01-01T00:00:00.000Z\",\"by\":\"local\"}]'::jsonb, '{}', '{}', 1, 'local', now(), now(), now())",
    )
    .bind(ROLE_CARD)
    .bind(ROLE_PROJECT)
    .bind(ROLE_WORK)
    .execute(&storage.pool)
    .await?;
    sqlx::query(
        "INSERT INTO factory_run_bindings \
         (id, org_id, factory_project_id, work_item_id, role, thread_id, resource_id, session_id, branch, status, created_at) \
         VALUES ($1::uuid, 'local', $2::uuid, $3::uuid, 'work', $4, $2, $5, 'work', 'active', now())",
    )
    .bind(ROLE_BINDING)
    .bind(ROLE_PROJECT)
    .bind(ROLE_CARD)
    .bind(ROLE_THREAD)
    .bind(ROLE_SESSION)
    .execute(&storage.pool)
    .await?;
    sqlx::query(
        "INSERT INTO factory_pending_starts \
         (id, org_id, factory_project_id, binding_id, kickoff_key, message, status, attempts, claim_generation, available_at, lease_owner, lease_expires_at, created_at, updated_at) \
         VALUES ($1::uuid, 'local', $2::uuid, $3::uuid, 'role-fixture', 'Continue the plan', 'leased', 1, 1, now(), $4, 'infinity', now(), now())",
    )
    .bind(ROLE_PENDING)
    .bind(ROLE_PROJECT)
    .bind(ROLE_BINDING)
    .bind(ROLE_LEASE_OWNER)
    .execute(&storage.pool)
    .await?;

    let binding = RunBinding {
        id: ROLE_BINDING.to_owned(),
        thread_id: ROLE_THREAD.to_owned(),
        session_id: ROLE_SESSION.to_owned(),
        resource_id: ROLE_PROJECT.to_owned(),
    };
    let run = FactoryOpenRun {
        kickoff_id: format!("factory-kickoff:{ROLE_PENDING}:1"),
        binding_id: ROLE_BINDING.to_owned(),
        role: "work".to_owned(),
        started_by: "local".to_owned(),
        org_id: "local".to_owned(),
        factory_project_id: ROLE_PROJECT.to_owned(),
        work_item_id: ROLE_CARD.to_owned(),
        work_item_name: Some("Role fixture work".to_owned()),
        session_id: ROLE_SESSION.to_owned(),
        thread_id: ROLE_THREAD.to_owned(),
        branch: "work".to_owned(),
        owner_id: Some(ROLE_LEASE_OWNER.to_owned()),
        heartbeat_at: Some(1),
        started_at: Some(1),
    };
    let record = PendingStart {
        id: ROLE_PENDING.to_owned(),
        org_id: "local".to_owned(),
        factory_project_id: ROLE_PROJECT.to_owned(),
        binding_id: ROLE_BINDING.to_owned(),
        message: Some("Continue the plan".to_owned()),
        kickoff_key: "role-fixture".to_owned(),
        attempts: 1,
    };
    let claim = crate::units::factory_run_outcome::OutcomeClaim::new(&record, ROLE_LEASE_OWNER);
    let (_stop, stopped) = tokio::sync::watch::channel(false);
    let runtime = crate::units::DispatchRuntime::new(storage.pool.clone(), stopped);
    let feed = Arc::new(crate::units::Feed::default());
    let (meter, disposition) = runtime
        .turns
        .dispatch(
            &runtime.registry,
            &storage,
            (&feed, &run),
            &binding,
            claim,
            "Resume using the saved plan.",
            super::FleetAdmission::Unconfigured,
            None,
        )
        .await
        .map_err(|_| std::io::Error::other("controller dispatch failed"))?;
    if !matches!(disposition, super::TurnDisposition::Complete) {
        let detail = match &disposition {
            super::TurnDisposition::Complete => "complete".to_owned(),
            super::TurnDisposition::Failed(reason) => format!("failed: {reason}"),
            super::TurnDisposition::Cancelled => "cancelled".to_owned(),
            super::TurnDisposition::Unknown(reason) => format!("unknown: {reason}"),
            super::TurnDisposition::Deferred { available_at_ms } => format!("deferred until {available_at_ms}"),
        };
        return Err(format!(
            "resumed controller dispatch did not complete after the denied tool ({detail})"
        )
        .into());
    }
    assert_eq!(meter.model.as_deref(), Some(ROLE_MODEL));
    Ok(())
}

fn role_fixture_git(
    directory: &std::path::Path,
    args: &[&str],
) -> RoleTestResult<std::process::Output> {
    let output = std::process::Command::new("git")
        .current_dir(directory)
        .args(args)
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
