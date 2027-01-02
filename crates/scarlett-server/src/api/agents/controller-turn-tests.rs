use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::SystemTime;

use futures_util::StreamExt;
use rig_core::completion::Usage;
use scarlett_runtime::live_sessions::live_runs::LiveRunRegistry;
use scarlett_runtime::providers::CompletedUsage;
use scarlett_runtime::run_start::session::RunBinding;
use scarlett_runtime::turn::approval_park::ApprovalHub;
use scarlett_runtime::turn::controller_chat::{AsyncChatProvider, AsyncChatReply, CancelFlag};
use scarlett_runtime::turn::controller_turn::AsyncRowSink;
use scarlett_runtime::turn_pg::{PgTurnRowSink, TurnStoreScope};
use serde_json::{Map, Value, json};

const TEST_TURN_THREAD: &str = "controller-sink-thread";
const TEST_TURN_RESOURCE: &str = "controller-sink-resource";

async fn turn_sink_storage()
-> Result<(replay_db_rs::ReplayDb, ProjectReads), Box<dyn std::error::Error>> {
    let database = replay_db_rs::ReplayDb::start(replay_db_rs::ToolPaths::from_path()?).await?;
    let storage = storage_at(&database.url());
    crate::fresh_schema::ensure_public_schema(&mut *storage.pool.acquire().await?).await?;
    crate::fresh_schema::reconcile_scarlett_tables(&storage.pool).await?;
    ensure_thread(&storage.pool, TEST_TURN_THREAD, TEST_TURN_RESOURCE, "").await?;
    Ok((database, storage))
}

fn stored_row(id: &str, role: &str, kind: &str, parts: Value) -> Value {
    json!({
        "id": id,
        "role": role,
        "type": kind,
        "createdAt": "2026-01-01T00:00:00.000Z",
        "threadId": TEST_TURN_THREAD,
        "resourceId": TEST_TURN_RESOURCE,
        "content": {"parts": parts}
    })
}

fn error_row(id: &str) -> Value {
    stored_row(id, "assistant", "text", json!([{"type":"error"}]))
}

fn text_row(id: &str) -> Value {
    stored_row(id, "assistant", "text", json!([{"type":"text"}]))
}

fn turn_sink<N: FnMut() + Send>(
    storage: &ProjectReads,
    notify: N,
    saved_error: Arc<SavedError>,
) -> super::AsyncTurnRowSink<'static, N> {
    super::AsyncTurnRowSink {
        finish_wait: None,
        inner: PgTurnRowSink::new(
            storage.pool.clone(),
            TurnStoreScope::new(TEST_TURN_THREAD, TEST_TURN_RESOURCE),
        ),
        notify,
        saved_error,
    }
}

use super::super::ProjectReads;
use super::super::lifecycle::Session;
use super::super::test_support::registry;
pub(super) use super::super::{lifecycle::ensure_thread, test_support::storage_at};
use super::{
    Address, RUN_CARGO_TEST, ReauthorizingProvider, RouteAuthorization, SavedError, TurnMeter,
    TurnReadinessError, TurnRuntime, TurnStartError, TurnTerminal, attach_persisted_error,
    cargo_schema, dispatch_lease_scope, locked_packages, readiness_error,
    require_same_authorization, turn_session_id,
};

#[tokio::test]
async fn dispatched_lease_scope_requires_the_authenticated_project_mapping()
-> Result<(), Box<dyn std::error::Error>> {
    let database = replay_db_rs::ReplayDb::start(replay_db_rs::ToolPaths::from_path()?).await?;
    let storage = storage_at(&database.url());
    crate::fresh_schema::ensure_public_schema(&mut *storage.pool.acquire().await?).await?;
    crate::fresh_schema::reconcile_scarlett_tables(&storage.pool).await?;
    let project_id = uuid::Uuid::new_v4();
    sqlx::query(
        "INSERT INTO projects (id, org_id, created_by, name, created_at, updated_at) \
         VALUES ($1, 'local', 'local', 'Dispatch scope', now(), now())",
    )
    .bind(project_id)
    .execute(&storage.pool)
    .await?;
    let run = |project: &str, org: &str| {
        scarlett_runtime::pg::factory_open_runs::FactoryOpenRun {
            kickoff_id: "dispatch-scope-run".to_owned(),
            binding_id: "dispatch-scope-binding".to_owned(),
            role: "work".to_owned(),
            started_by: "local".to_owned(),
            org_id: org.to_owned(),
            factory_project_id: project.to_owned(),
            work_item_id: "dispatch-scope-card".to_owned(),
            work_item_name: None,
            session_id: "dispatch-scope-session".to_owned(),
            thread_id: "dispatch-scope-thread".to_owned(),
            branch: "main".to_owned(),
            owner_id: None,
            heartbeat_at: None,
            started_at: None,
        }
    };
    assert_eq!(
        dispatch_lease_scope(&storage.pool, None).await?,
        None
    );
    for project in [
        project_id.to_string(),
        project_id.to_string().to_uppercase(),
    ] {
        let mapped = run(&project, "local");
        assert_eq!(
            dispatch_lease_scope(&storage.pool, Some(&mapped)).await?,
            Some(("local".to_owned(), project_id))
        );
    }
    for ambiguous in [run("not-a-project-uuid", "local"), run(&project_id.to_string(), "other")] {
        assert!(matches!(
            dispatch_lease_scope(&storage.pool, Some(&ambiguous)).await,
            Err(TurnStartError::Failed(message))
                if message == "dispatched project scope is unavailable"
        ));
    }
    Ok(())
}

#[path = "controller-turn-restart-tests.rs"]
mod restart;

const PROTECTED_ID_PREFIX: &str = "scarlett-queue:";

#[path = "../fleet/fleet-turn-tests.rs"]
mod fleet;

#[cfg(target_os = "linux")]
#[path = "controller-approval-scope-rotation-tests.rs"]
mod approval_scope_rotation;
#[path = "controller-credential-scope-tests.rs"]
mod credential_scope;
#[path = "controller-model-discovery-refusal-tests.rs"]
mod model_discovery_refusal;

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
        cancellations: Arc::new(super::TurnCancellationRegistry::default()),
        funding_policy: None,
    }
}

#[test]
fn cancelling_a_session_thread_cancels_its_registered_turns_but_not_siblings() {
    let registry = Arc::new(super::TurnCancellationRegistry::default());
    let first_cancel = Arc::new(AtomicBool::new(false));
    let second_cancel = Arc::new(AtomicBool::new(false));
    let unrelated_cancel = Arc::new(AtomicBool::new(false));
    let make = |cancel: Arc<AtomicBool>| super::TurnCancellation {
        cancel,
        hub: Arc::new(ApprovalHub::default()),
        thread: "thread".to_owned(),
        run: "run".to_owned(),
    };
    let _first = registry.register("session-a".to_owned(), make(Arc::clone(&first_cancel)));
    let _second = registry.register("session-a".to_owned(), make(Arc::clone(&second_cancel)));
    let _unrelated = registry.register("session-b".to_owned(), make(Arc::clone(&unrelated_cancel)));

    assert!(registry.cancel_session_thread("session-a", "thread"));
    assert!(!registry.cancel_session_thread("session-a", "other-thread"));
    assert!(first_cancel.load(Ordering::Relaxed));
    assert!(second_cancel.load(Ordering::Relaxed));
    assert!(!unrelated_cancel.load(Ordering::Relaxed));
}

#[test]
fn cancellation_registry_cancels_only_the_requested_session_thread() {
    let registry = Arc::new(super::TurnCancellationRegistry::default());
    let target_cancel = Arc::new(AtomicBool::new(false));
    let sibling_cancel = Arc::new(AtomicBool::new(false));
    let other_session_cancel = Arc::new(AtomicBool::new(false));
    let make = |cancel: Arc<AtomicBool>, thread: &str| super::TurnCancellation {
        cancel,
        hub: Arc::new(ApprovalHub::default()),
        thread: thread.to_owned(),
        run: "run".to_owned(),
    };
    let _target = registry.register(
        "session-a".to_owned(),
        make(Arc::clone(&target_cancel), "thread-a"),
    );
    let _sibling = registry.register(
        "session-a".to_owned(),
        make(Arc::clone(&sibling_cancel), "thread-b"),
    );
    let _other_session = registry.register(
        "session-b".to_owned(),
        make(Arc::clone(&other_session_cancel), "thread-a"),
    );

    assert!(registry.cancel_session_thread("session-a", "thread-a"));
    assert!(target_cancel.load(Ordering::Relaxed));
    assert!(!sibling_cancel.load(Ordering::Relaxed));
    assert!(!other_session_cancel.load(Ordering::Relaxed));
    assert!(!registry.cancel_session_thread("session-a", "missing-thread"));
}

#[test]
fn cancellation_registry_is_session_scoped_and_removes_only_its_own_registration() {
    let registry = Arc::new(super::TurnCancellationRegistry::default());
    let first_cancel = Arc::new(AtomicBool::new(false));
    let other_cancel = Arc::new(AtomicBool::new(false));
    let make_cancellation = |cancel: Arc<AtomicBool>| super::TurnCancellation {
        cancel,
        hub: Arc::new(ApprovalHub::default()),
        thread: "thread-a".to_owned(),
        run: "run-a".to_owned(),
    };

    let first = registry.register(
        "session-a".to_owned(),
        make_cancellation(Arc::clone(&first_cancel)),
    );
    let other = registry.register(
        "session-b".to_owned(),
        make_cancellation(Arc::clone(&other_cancel)),
    );
    assert!(!registry.cancel_session_thread("session-c", "thread-a"));
    assert!(registry.cancel_session_thread("session-a", "thread-a"));
    assert!(first_cancel.load(Ordering::Relaxed));
    assert!(!other_cancel.load(Ordering::Relaxed));
    drop(first);
    assert!(!registry.cancel_session_thread("session-a", "thread-a"));
    assert!(registry.cancel_session_thread("session-b", "thread-a"));
    assert!(other_cancel.load(Ordering::Relaxed));
    drop(other);
    assert!(!registry.cancel_session_thread("session-b", "thread-a"));
}

#[test]
fn stale_cancellation_registration_does_not_remove_replacement_turn() {
    let registry = Arc::new(super::TurnCancellationRegistry::default());
    let stale_cancel = Arc::new(AtomicBool::new(false));
    let replacement_cancel = Arc::new(AtomicBool::new(false));
    let make_cancellation = |cancel: Arc<AtomicBool>| super::TurnCancellation {
        cancel,
        hub: Arc::new(ApprovalHub::default()),
        thread: "thread-a".to_owned(),
        run: "run-a".to_owned(),
    };

    let stale = registry.register(
        "session-a".to_owned(),
        make_cancellation(Arc::clone(&stale_cancel)),
    );
    let replacement = registry.register(
        "session-a".to_owned(),
        make_cancellation(Arc::clone(&replacement_cancel)),
    );
    drop(stale);
    assert!(registry.cancel_session_thread("session-a", "thread-a"));
    assert!(!stale_cancel.load(Ordering::Relaxed));
    assert!(replacement_cancel.load(Ordering::Relaxed));
    drop(replacement);
    assert!(!registry.cancel_session_thread("session-a", "thread-a"));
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

#[tokio::test]
async fn later_provider_calls_fail_closed_when_route_authority_changes()
-> Result<(), Box<dyn std::error::Error>> {
    use axum::{Router, routing::post};
    use scarlett_runtime::providers::RigChatProvider;
    use tokio::net::TcpListener;

    let expected = RouteAuthorization {
        provider: "openai".to_owned(),
        model: "fixture-model".to_owned(),
        endpoint: "https://provider.example/v1".to_owned(),
        scope: Some(scarlett_core::contracts::model_selection::CredentialScope::Factory),
        owner: Some("fixture-owner".to_owned()),
    };
    let changed = Arc::new(AtomicBool::new(false));
    let effects = Arc::new(AtomicUsize::new(0));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let endpoint = format!("http://{}/v1", listener.local_addr()?);
    let route_effects = Arc::clone(&effects);
    let server = tokio::spawn(async move {
        let app = Router::new().route(
            "/v1/chat/completions",
            post(move || {
                route_effects.fetch_add(1, Ordering::SeqCst);
                async {
                    (
                        [(axum::http::header::CONTENT_TYPE, "text/event-stream")],
                        "data: {\"choices\":[{\"delta\":{\"content\":\"authorized\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n",
                    )
                }
            }),
        );
        axum::serve(listener, app).await
    });
    let resolve_changed = Arc::clone(&changed);
    let resolve_endpoint = endpoint.clone();
    let provider = ReauthorizingProvider::new(
        expected.clone(),
        Box::new(move |expected| {
            let expected = expected.clone();
            let endpoint = resolve_endpoint.clone();
            let changed = Arc::clone(&resolve_changed);
            Box::pin(async move {
                let mut current = expected.clone();
                if changed.load(Ordering::SeqCst) {
                    current.owner = Some("different-owner".to_owned());
                }
                require_same_authorization(&expected, &current)?;
                RigChatProvider::new(&endpoint, "synthetic-key")
            })
        }),
        None,
        sqlx::PgPool::connect_lazy("postgres://localhost/controller_test")?,
    );
    let cancel: CancelFlag = Arc::new(AtomicBool::new(false));
    let body = json!({
        "model": "fixture-model",
        "messages": [{"role":"user","content":"continue"}],
        "tools": [],
        "stream": true
    });
    let mut stream = match provider.stream(&body, &cancel).await? {
        AsyncChatReply::Stream(stream) => stream,
        AsyncChatReply::Status { status, .. } => panic!("unexpected provider HTTP status {status}"),
    };
    while let Some(chunk) = stream.next().await {
        chunk?;
    }
    assert_eq!(effects.load(Ordering::SeqCst), 1);

    changed.store(true, Ordering::SeqCst);
    let error = match provider.stream(&json!({}), &cancel).await {
        Ok(_) => panic!("changed authority must deny a later provider request"),
        Err(error) => error,
    };
    assert_eq!(error.to_string(), "session model authorization changed");
    assert_eq!(effects.load(Ordering::SeqCst), 1);
    server.abort();
    let _ = server.await;
    Ok(())
}

#[tokio::test]
async fn unsupported_inherited_and_direct_custom_models_are_refused_before_provider_effects()
-> Result<(), Box<dyn std::error::Error>> {
    let db = replay_db_rs::ReplayDb::start(replay_db_rs::ToolPaths::from_path()?).await?;
    let storage = storage_at(&db.url());
    crate::fresh_schema::ensure_public_schema(&mut *storage.pool.acquire().await?).await?;
    crate::fresh_schema::reconcile_scarlett_tables(&storage.pool).await?;
    crate::units::custom_provider_readiness::ensure_schema(&storage.pool).await?;

    let provider_id = "unsupported-turn-provider";
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let endpoint = format!("http://{}/v1", listener.local_addr()?);
    let provider_effects = Arc::new(AtomicUsize::new(0));
    let observed = Arc::clone(&provider_effects);
    let provider_router = axum::Router::new().route(
        "/v1/chat/completions",
        axum::routing::post(move || {
            let observed = Arc::clone(&observed);
            async move {
                observed.fetch_add(1, Ordering::SeqCst);
                axum::http::StatusCode::OK
            }
        }),
    );
    let provider_task = tokio::spawn(async move { axum::serve(listener, provider_router).await });
    let encrypted_key = storage
        .sandbox_env_key
        .encrypt(&"unsupported-turn-private-key")?;
    sqlx::query(
        "INSERT INTO custom_providers (id, org_id, created_by, provider_id, name, url, api_key, headers, auth_scheme, models, created_at, updated_at) VALUES ($1::uuid, 'local', 'local', $2, $2, $3, $4, NULL, 'bearer', $5::jsonb, now(), now())",
    )
    .bind("00000000-0000-4000-8000-000000000093")
    .bind(provider_id)
    .bind(&endpoint)
    .bind(encrypted_key)
    .bind(json!(["supported-model"]))
    .execute(&storage.pool)
    .await?;

    const PROJECT: &str = "00000000-0000-4000-8000-000000000094";
    let session = PROJECT;
    ensure_thread(&storage.pool, session, PROJECT, "").await?;
    let inherited_packs = json!([{"id":"unsupported-inherited-pack","name":"Unsupported inherited","models":[{"modelId":"opencode/o4-mini","thinkingLevel":"low"}]}]);
    sqlx::query(
        "INSERT INTO projects (id, org_id, created_by, name, model_scope, default_model_id, model_packs, default_model_pack_id, created_at, updated_at) VALUES ($1::uuid, 'local', 'local', 'Unsupported turn fixture', 'factory', $2, $3::jsonb, 'unsupported-inherited-pack', now(), now())",
    )
    .bind(PROJECT)
    .bind("opencode/o4-mini")
    .bind(inherited_packs)
    .execute(&storage.pool)
    .await?;

    let registry = registry();
    let runtime = fixture_runtime(&storage, false);
    sqlx::query(r#"UPDATE scarlett_threads SET metadata=metadata - 'factoryModelSelection' - 'factoryModelPacks' - 'currentModelId' WHERE id=$1"#)
        .bind(session)
        .execute(&storage.pool)
        .await?;
    let inherited = runtime
        .start(
            &registry,
            &storage,
            session,
            None,
            None,
            "unsupported-inherited",
            "hello",
        )
        .await;
    assert!(matches!(
        inherited,
        Err(TurnStartError::ChatRouteUnavailable(reason))
            if reason == crate::units::model_chat_route::UNSUPPORTED_ROUTE_REASON
    ));
    assert!(runtime.live_runs.active_thread_ids().is_empty());
    let inherited_current: Option<String> = sqlx::query_scalar(
        r#"SELECT metadata->>'currentModelId' FROM scarlett_threads WHERE id=$1"#,
    )
    .bind(session)
    .fetch_one(&storage.pool)
    .await?;
    assert_eq!(inherited_current, None);
    assert_eq!(provider_effects.load(Ordering::SeqCst), 0);

    sqlx::query(r#"UPDATE scarlett_threads SET metadata=metadata || $2::jsonb WHERE id=$1"#)
        .bind(session)
        .bind(json!({
            "currentModelId":"missing-turn-provider/not-configured",
            "factoryModelSelection":{"kind":"model"}
        }))
        .execute(&storage.pool)
        .await?;
    assert!(matches!(
        runtime
            .start(
                &registry,
                &storage,
                session,
                None,
                None,
                "unsupported-direct",
                "hello"
            )
            .await,
        Err(TurnStartError::CustomProviderUnavailable)
    ));
    assert!(runtime.live_runs.active_thread_ids().is_empty());
    let direct_current: String = sqlx::query_scalar(
        r#"SELECT metadata->>'currentModelId' FROM scarlett_threads WHERE id=$1"#,
    )
    .bind(session)
    .fetch_one(&storage.pool)
    .await?;
    assert_eq!(direct_current, "missing-turn-provider/not-configured");
    assert_eq!(provider_effects.load(Ordering::SeqCst), 0);
    provider_task.abort();
    let _ = provider_task.await;
    Ok(())
}

#[tokio::test]
async fn explicitly_retired_gateway_selection_is_unavailable_before_provider_effects()
-> Result<(), Box<dyn std::error::Error>> {
    let db = replay_db_rs::ReplayDb::start(replay_db_rs::ToolPaths::from_path()?).await?;
    let storage = storage_at(&db.url());
    crate::fresh_schema::ensure_public_schema(&mut *storage.pool.acquire().await?).await?;
    let session = "retired-explicit-model-session";
    ensure_thread(&storage.pool, session, "local", "").await?;
    sqlx::query(r#"UPDATE scarlett_threads SET metadata=metadata || $2::jsonb WHERE id=$1"#)
        .bind(session)
        .bind(json!({
            "currentModelId": "scarlett/retired-model",
            "factoryModelSelection": {"kind":"model"}
        }))
        .execute(&storage.pool)
        .await?;

    let registry = registry();
    let runtime = fixture_runtime(&storage, false);
    assert!(matches!(
        runtime
            .start(
                &registry,
                &storage,
                session,
                None,
                None,
                "retired-run",
                "hello"
            )
            .await,
        Err(TurnStartError::ModelUnavailable)
    ));
    assert!(runtime.live_runs.active_thread_ids().is_empty());
    Ok(())
}

#[test]
fn unavailable_scoped_model_is_denied_without_becoming_a_storage_failure() {
    assert_eq!(
        readiness_error(TurnStartError::ModelUnavailable),
        TurnReadinessError::ModelUnavailable
    );
}

#[test]
fn unavailable_chat_route_keeps_its_user_actionable_reason() {
    assert_eq!(
        readiness_error(TurnStartError::ChatRouteUnavailable(
            crate::units::model_chat_route::UNSUPPORTED_ROUTE_REASON,
        )),
        TurnReadinessError::ChatRouteUnavailable(
            crate::units::model_chat_route::UNSUPPORTED_ROUTE_REASON,
        )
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
async fn a_start_refused_by_a_busy_thread_keeps_its_manual_consent()
-> Result<(), Box<dyn std::error::Error>> {
    const PROJECT: &str = "a9400000-0000-4000-8000-000000000001";
    const DECISION: &str = "a9400000-0000-4000-8000-000000000002";
    const CARD: &str = "a9400000-0000-4000-8000-000000000003";
    const BINDING: &str = "a9400000-0000-4000-8000-000000000004";
    const PENDING: &str = "a9400000-0000-4000-8000-000000000005";
    const OWNER: &str = "pending:1:1:550e8400-e29b-41d4-a716-446655440001";
    let session = "manual-consent-session";
    let db = replay_db_rs::ReplayDb::start(replay_db_rs::ToolPaths::from_path()?).await?;
    let storage = storage_at(&db.url());
    crate::fresh_schema::ensure_public_schema(&mut *storage.pool.acquire().await?).await?;
    ensure_thread(&storage.pool, session, PROJECT, "").await?;
    let record = scarlett_runtime::run_start::pending_start::PendingStart {
        id: PENDING.to_owned(),
        org_id: "local".to_owned(),
        factory_project_id: PROJECT.to_owned(),
        binding_id: BINDING.to_owned(),
        message: Some("Build".to_owned()),
        kickoff_key: format!("decision:{DECISION}:0"),
        attempts: 1,
    };
    let claim = super::run_outcome::OutcomeClaim::new(&record, OWNER);
    let run_id = claim.run_id();
    for statement in [
        format!(
            "INSERT INTO projects (id, org_id, created_by, name, created_at, updated_at)
             VALUES ('{PROJECT}', 'local', 'local', 'Consent', now(), now())"
        ),
        format!(
            "INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id, board, stages, stage_history, sessions, metadata, revision, autonomy_armed_at, created_by, created_at, updated_at, changed_at)
             VALUES ('{CARD}', 'local', '{PROJECT}', 'work', 'work', '[\"planning\"]', '[]', '{{}}', '{{}}', 1, now(), 'local', now(), now(), now())"
        ),
        format!(
            "INSERT INTO factory_deferred_decisions (id, org_id, factory_project_id, evaluation_id, work_item_id, idempotency_key, causal_chain, decision, status, attempts, claim_generation, delivery_generation, failure_occurrence, approved_by, available_at, created_at, updated_at)
             VALUES ('{DECISION}', 'local', '{PROJECT}', 'evaluation', '{CARD}', 'key', '[]', '{{\"type\":\"invokeSkill\"}}', 'pending', 0, 1, 0, 0, 'local', now(), now(), now())"
        ),
        format!(
            "INSERT INTO factory_manual_run_consents (org_id, factory_project_id, decision_id, delivery_generation, actor_id, authorized_revision)
             VALUES ('local', '{PROJECT}', '{DECISION}', 0, 'local', 1)"
        ),
        format!(
            "INSERT INTO factory_run_bindings (id, org_id, factory_project_id, work_item_id, role, thread_id, resource_id, session_id, branch, status, created_at)
             VALUES ('{BINDING}', 'local', '{PROJECT}', '{CARD}', 'work', '{session}', '{PROJECT}', '{session}', 'main', 'active', now())"
        ),
        format!(
            "INSERT INTO factory_pending_starts (id, org_id, factory_project_id, binding_id, kickoff_key, message, status, attempts, claim_generation, available_at, lease_owner, lease_expires_at, created_at, updated_at, work_item_generation)
             VALUES ('{PENDING}', 'local', '{PROJECT}', '{BINDING}', 'decision:{DECISION}:0', 'Build', 'leased', 1, 1, now(), '{OWNER}', now() + interval '5 minutes', now(), now(), 1)"
        ),
        format!(
            "INSERT INTO factory_open_runs (kickoff_id, binding_id, role, started_by, org_id, factory_project_id, work_item_id, session_id, thread_id, branch, owner_id, created_at)
             VALUES ('{run_id}', '{BINDING}', 'work', 'local', 'local', '{PROJECT}', '{CARD}', '{session}', '{session}', 'main', '{OWNER}', now())"
        ),
    ] {
        sqlx::query(&statement).execute(&storage.pool).await?;
    }
    let run = scarlett_runtime::pg::factory_open_runs::FactoryOpenRun {
        kickoff_id: run_id.clone(),
        binding_id: BINDING.to_owned(),
        role: "work".to_owned(),
        started_by: "local".to_owned(),
        org_id: "local".to_owned(),
        factory_project_id: PROJECT.to_owned(),
        work_item_id: CARD.to_owned(),
        work_item_name: None,
        session_id: session.to_owned(),
        thread_id: session.to_owned(),
        branch: "main".to_owned(),
        owner_id: Some(OWNER.to_owned()),
        heartbeat_at: None,
        started_at: None,
    };
    let binding = RunBinding {
        id: BINDING.to_owned(),
        thread_id: session.to_owned(),
        session_id: session.to_owned(),
        resource_id: PROJECT.to_owned(),
    };
    let attempt = claim
        .try_attempt_identity(&run, &binding)
        .map_err(|error| error.to_string())?;
    let feed = Arc::new(super::Feed::default());
    let cancel = Arc::new(AtomicBool::new(false));
    let registry = registry();
    let runtime = fixture_runtime(&storage, true);

    let busy = runtime.live_runs.reserve(session).map_err(|_| "busy")?;
    let refused = runtime
        .start(
            &registry,
            &storage,
            session,
            Some(session),
            Some(super::Dispatch {
                feed: &feed,
                fleet_plan: None,
                run: &run,
                project: PROJECT,
                role: None,
                skill: None,
                cancel: &cancel,
                binding: &binding,
                claim,
                meter: Arc::default(),
            }),
            &run_id,
            "Build",
        )
        .await;
    let refused = refused.err().ok_or("a busy thread started")?;
    assert!(matches!(refused, TurnStartError::Conflict(_)), "{refused}");
    drop(busy);

    crate::units::manual_run_consent::consume(&storage.pool, &attempt).await?;
    assert!(matches!(
        crate::units::manual_run_consent::check(&storage.pool, &attempt).await,
        Err(sqlx::Error::RowNotFound)
    ));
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
    sqlx::query("INSERT INTO projects (id,org_id,created_by,name,created_at,updated_at) VALUES ('00000000-0000-4000-8000-000000000001','local','local','Fixture',now(),now())").execute(&storage.pool).await?;
    ensure_thread(&storage.pool, thread, "local", "").await?;
    sqlx::query("UPDATE scarlett_threads SET org_id='local', project_id='00000000-0000-4000-8000-000000000001' WHERE id=$1").bind(thread).execute(&storage.pool).await?;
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
            .extension(crate::connection_metadata::loopback())
            .header("host", "localhost")
            .header("origin", "http://localhost")
            .header("x-scarlett-project", "00000000-0000-4000-8000-000000000001")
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
        sqlx::query_scalar("SELECT count(*) FROM scarlett_messages WHERE thread_id=$1")
            .bind(thread)
            .fetch_one(&pool)
            .await?;
    assert_eq!(messages, 0);
    Ok(())
}

#[tokio::test]
async fn commit_after_timeout_still_notifies_the_feed_without_publishing_late_frames()
-> Result<(), Box<dyn std::error::Error>> {
    let (_database, storage) = turn_sink_storage().await?;
    let frames = std::sync::Mutex::new(Vec::new());
    let terminal = TurnTerminal::default();
    terminal.publish(true, || frames.lock().expect("frames").push("timeout"));
    let notifies = Arc::new(AtomicUsize::new(0));
    let saved_error = Arc::new(SavedError::default());
    let notify_count = Arc::clone(&notifies);
    let mut sink = turn_sink(
        &storage,
        move || {
            terminal.publish_after_terminal(|| {
                notify_count.fetch_add(1, Ordering::SeqCst);
            })
        },
        saved_error,
    );
    sink.save(&[text_row("a1")]).await.expect("commit succeeds");
    assert_eq!(notifies.load(Ordering::SeqCst), 1);
    assert_eq!(*frames.lock().expect("frames"), ["timeout"]);
    Ok(())
}

#[test]
fn observed_provider_usage_sums_once_and_preserves_prior_session_usage() {
    let mut meter = TurnMeter::default();
    let sample = CompletedUsage {
        provider: Some(Arc::from("auto")),
        model: Some("reported-model".to_owned()),
        provider_reported_cost: None,
        billable: Default::default(),
        started_at: SystemTime::UNIX_EPOCH,
        ended_at: SystemTime::UNIX_EPOCH,
        usage: Usage::new()
            .input_tokens(11)
            .output_tokens(3)
            .total_tokens(14)
            .cached_input_tokens(5)
            .cache_creation_input_tokens(2),
    };
    meter.record_completion(sample.clone());
    meter.record_completion(sample);
    assert_eq!(
        meter.token_usage(),
        Some(json!({
            "promptTokens":22,
            "completionTokens":6,
            "totalTokens":28,
            "cachedInputTokens":10,
            "cacheCreationInputTokens":4
        }))
    );
    assert_eq!(
        TurnMeter::add_persisted_usage(
            &json!({"promptTokens":22,"completionTokens":6,"totalTokens":28,"cachedInputTokens":10,"cacheCreationInputTokens":4}),
            &json!({"promptTokens":7,"totalTokens":8,"legacy":true}),
        ),
        Some(json!({
            "promptTokens":29,
            "completionTokens":6,
            "totalTokens":36,
            "cachedInputTokens":10,
            "cacheCreationInputTokens":4,
            "legacy":true
        }))
    );
    assert_eq!(
        TurnMeter::add_persisted_usage(
            &json!({"promptTokens":22,"completionTokens":6,"totalTokens":28,"cachedInputTokens":10,"cacheCreationInputTokens":4}),
            &json!({"promptTokens":7}),
        ),
        Some(json!({
            "promptTokens":29,
            "completionTokens":6,
            "totalTokens":28,
            "cachedInputTokens":10,
            "cacheCreationInputTokens":4
        }))
    );
}

#[tokio::test]
async fn observed_controller_usage_persists_and_reloads_without_fabrication()
-> Result<(), Box<dyn std::error::Error>> {
    let db = replay_db_rs::ReplayDb::start(replay_db_rs::ToolPaths::from_path()?).await?;
    let storage = storage_at(&db.url());
    crate::fresh_schema::ensure_public_schema(&mut *storage.pool.acquire().await?).await?;
    let thread = "reported-usage-thread";
    ensure_thread(&storage.pool, thread, "local", "").await?;
    let mut meter = TurnMeter::default();
    meter.record_completion(CompletedUsage {
        provider: Some(Arc::from("auto")),
        model: Some("reported-model".to_owned()),
        provider_reported_cost: None,
        billable: Default::default(),
        started_at: SystemTime::UNIX_EPOCH,
        ended_at: SystemTime::UNIX_EPOCH,
        usage: Usage::new()
            .input_tokens(11)
            .output_tokens(3)
            .total_tokens(14),
    });
    super::persist_token_usage(
        &storage.pool,
        "local",
        thread,
        &meter.token_usage().ok_or("missing provider usage")?,
    )
    .await
    .map_err(std::io::Error::other)?;
    let metadata = sqlx::query_scalar::<_, Option<Value>>(
        r#"SELECT metadata FROM scarlett_threads WHERE id=$1 AND "resourceId"=$2"#,
    )
    .bind(thread)
    .bind("local")
    .fetch_one(&storage.pool)
    .await?;
    let saved_metadata = metadata.as_ref().ok_or("thread metadata was null")?;
    let snapshot = super::super::stream::Snapshot::new(Some(saved_metadata));
    let usage = &saved_metadata["tokenUsage"];
    assert_eq!(
        usage,
        &json!({"promptTokens":11,"completionTokens":3,"totalTokens":14})
    );
    let frame = match snapshot.full() {
        scarlett_runtime::stream::session_sse::SseMessage::Raw(frame) => frame,
        _ => return Err(std::io::Error::other("snapshot was not a raw SSE frame").into()),
    };
    let replay: Value = serde_json::from_str(
        frame
            .as_str()
            .strip_prefix("data: ")
            .ok_or("snapshot missing SSE data prefix")?
            .trim(),
    )?;
    assert_eq!(
        replay["displayState"]["tokenUsage"],
        json!({
            "promptTokens":11,
            "completionTokens":3,
            "totalTokens":14,
            "cachedInputTokens":0,
            "cacheCreationInputTokens":0
        })
    );
    assert!(TurnMeter::default().token_usage().is_none());
    Ok(())
}

#[test]
fn unreported_provider_usage_is_not_fabricated_or_counted_twice() {
    let mut meter = TurnMeter::default();
    meter.add(&json!({"total_tokens":14}));
    assert_eq!(meter.token_usage(), None);
    let sample = CompletedUsage {
        provider: Some(Arc::from("auto")),
        model: Some("reported-model".to_owned()),
        provider_reported_cost: None,
        billable: Default::default(),
        started_at: SystemTime::UNIX_EPOCH,
        ended_at: SystemTime::UNIX_EPOCH,
        usage: Usage::new().input_tokens(11).output_tokens(3),
    };
    meter.record_completion(sample);
    assert_eq!(
        meter.token_usage(),
        Some(json!({"promptTokens":11,"completionTokens":3}))
    );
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
        provider_reported_cost: None,
        billable: Default::default(),
    };
    meter.record_completion(first.clone());
    meter.add(&json!({"total_tokens": null, "cost_usd": null}));
    let limit = u64::try_from(super::MAX_METERED_COMPLETIONS).unwrap_or(u64::MAX);
    for tokens in 1..=limit {
        meter.record_completion(CompletedUsage {
            usage: Usage::new().output_tokens(tokens),
            ..first.clone()
        });
        meter.add(&json!({"total_tokens": tokens, "cost_usd": 0.25}));
        assert_eq!(meter.completion_overflow(), tokens == limit);
    }
    let retained = meter.completions();
    assert_eq!(retained.first(), Some(&first));
    assert_eq!(
        retained
            .iter()
            .skip(1)
            .map(|call| call.usage.output_tokens)
            .collect::<Vec<_>>(),
        (1..limit).map(Some).collect::<Vec<_>>()
    );
    assert_eq!(meter.tokens(), Some((1..=limit).sum()));
    assert_eq!(meter.cost_usd(), None);
}

#[tokio::test]
async fn rejected_commit_neither_notifies_nor_records_an_error_id()
-> Result<(), Box<dyn std::error::Error>> {
    let (_database, storage) = turn_sink_storage().await?;
    storage.pool.close().await;
    let notifies = Arc::new(AtomicUsize::new(0));
    let saved_error = Arc::new(SavedError::default());
    let notify_count = Arc::clone(&notifies);
    let mut sink = turn_sink(
        &storage,
        move || {
            notify_count.fetch_add(1, Ordering::SeqCst);
        },
        Arc::clone(&saved_error),
    );
    assert!(sink.save(&[error_row("e1")]).await.is_err());
    assert_eq!(notifies.load(Ordering::SeqCst), 0);
    assert_eq!(saved_error.take(), None);
    Ok(())
}

#[tokio::test]
async fn persisted_error_id_attaches_only_to_error_agent_end_and_only_once()
-> Result<(), Box<dyn std::error::Error>> {
    let (_database, storage) = turn_sink_storage().await?;
    let saved_error = Arc::new(SavedError::default());
    let mut sink = turn_sink(&storage, || {}, Arc::clone(&saved_error));
    sink.save(&[text_row("a1"), error_row("e1")])
        .await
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
    Ok(())
}

#[tokio::test]
async fn user_row_with_error_part_is_not_recorded_as_a_persisted_error()
-> Result<(), Box<dyn std::error::Error>> {
    let (_database, storage) = turn_sink_storage().await?;
    let saved_error = Arc::new(SavedError::default());
    let mut sink = turn_sink(&storage, || {}, Arc::clone(&saved_error));
    let user = stored_row("u1", "signal", "text", json!([{"type":"error"}]));
    sink.save(&[user]).await.expect("commit succeeds");
    assert_eq!(saved_error.take(), None);
    Ok(())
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

pub(super) type RoleTestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

#[tokio::test]
async fn resumed_controller_dispatch_enforces_role_with_persisted_history() -> RoleTestResult {
    if std::env::var_os(RESUMED_ROLE_CHILD).is_some() {
        return resumed_role_child().await;
    }

    use axum::{Json, Router, response::IntoResponse, routing::post};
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
                use axum::http::{StatusCode, header::CONTENT_TYPE};
                let stream = match request_number {
                    1 => ROLE_TOOL_STREAM,
                    2 => ROLE_FINAL_STREAM,
                    _ => {
                        let at_once = [("retry-after-ms", "0")];
                        return (StatusCode::SERVICE_UNAVAILABLE, at_once, "busy").into_response();
                    }
                };
                ([(CONTENT_TYPE, "text/event-stream")], stream).into_response()
            }
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let provider_url = format!("http://{}/v1", listener.local_addr()?);
    let funding_policy = fixture_root.join("funding-policy.json");
    std::fs::write(
        &funding_policy,
        serde_json::to_vec(&json!({
            "entries": [{
                "logicalTurnId": format!("factory-kickoff:{ROLE_PENDING}"),
                "providerFundingScope": "resumed-role-fixture",
                "provider": ROLE_PROVIDER_ID,
                "model": "alpha",
                "credentialScope": "system",
                "owner": "local",
                "endpoint": provider_url,
                "orgId": "local",
                "projectId": ROLE_PROJECT,
                "workItemId": ROLE_CARD,
                "limitMicrousd": 5_000_000,
                "perCallMaxMicrousd": 1_000_000,
                "retryPolicy": {
                    "generationCap": 3,
                    "reservationMicrousd": 4_000_000,
                    "retryDelayMs": 1_500
                }
            }]
        }))?,
    )?;
    let funding_policy_path = funding_policy
        .to_str()
        .ok_or("funding policy path is not UTF-8")?;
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
        .env("SCARLETT_FUNDING_POLICY", funding_policy_path)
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
    assert!(requests.len() > 2, "{stdout}\n{stderr}");
    for request in &requests[..2] {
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
                let texts = message["content"].as_array().into_iter().flatten()
                    .filter_map(|part| part["text"].as_str()).collect::<Vec<_>>();
                message["role"] == "user"
                    && matches!(texts.as_slice(), [history, phase, card, request]
                        if *history == RESUMED_ROLE_HISTORY
                            && phase.starts_with("<factory-phase ") && phase.contains("role=\"work\"")
                            && card.starts_with("<factory-work-item ")
                            && *request == "Resume using the saved plan.")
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
        "SELECT content::jsonb FROM scarlett_messages WHERE thread_id=$1 AND \"resourceId\"=$2",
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
    // The two provider requests above, the two refused ones and the one the grant could
    // not pay for were charged to the kickoff's durable budget, which a retried attempt
    // of the same pending start resumes.
    let rounds = i64::try_from(super::MAX_STEPS)?;
    let budget: (i64, i64) = sqlx::query_as(
        "SELECT initial_rounds, remaining_rounds FROM public.scarlett_controller_turn_budgets \
         WHERE thread_id=$1 AND resource_id=$2 AND logical_turn_id=$3",
    )
    .bind(ROLE_THREAD)
    .bind(ROLE_PROJECT)
    .bind(format!("factory-kickoff:{ROLE_PENDING}"))
    .fetch_one(&storage.pool)
    .await?;
    assert_eq!(budget, (rounds, rounds - 5));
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
    crate::fresh_schema::reconcile_scarlett_tables(&storage.pool).await?;
    crate::units::custom_provider_readiness::ensure_schema(&storage.pool).await?;
    sqlx::query(
        "INSERT INTO projects (id, org_id, created_by, name, model_scope, default_model_id, created_at, updated_at) \
         VALUES ($1::uuid, 'local', 'local', 'resumed role fixture', 'factory', $2, now(), now())",
    )
    .bind(ROLE_PROJECT)
    .bind(ROLE_MODEL)
    .execute(&storage.pool)
    .await?;
    crate::units::intake_registry::seed_new_project(&storage.pool, "local", ROLE_PROJECT)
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
    sqlx::query(r#"UPDATE scarlett_threads SET metadata=metadata || $2::jsonb, "updatedAt"=now() WHERE id=$1"#)
        .bind(ROLE_THREAD)
        .bind(json!({
            "factorySessionId": ROLE_SESSION,
            "currentModelId": ROLE_MODEL,
            "factoryModelSelection": {"kind":"model"}
        }))
        .execute(&storage.pool)
        .await?;
    sqlx::query(
        "INSERT INTO scarlett_messages \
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
         (id, org_id, factory_project_id, binding_id, kickoff_key, message, status, attempts, claim_generation, available_at, lease_owner, lease_expires_at, created_at, updated_at, work_item_generation) \
         VALUES ($1::uuid, 'local', $2::uuid, $3::uuid, 'role-fixture', 'Continue the plan', 'leased', 1, 1, now(), $4, 'infinity', now(), now(), 1)",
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
    let claim = crate::units::run_outcome::OutcomeClaim::new(&record, ROLE_LEASE_OWNER);
    let (_stop, stopped) = tokio::sync::watch::channel(false);
    let runtime = crate::units::DispatchRuntime::new(storage.pool.clone(), stopped);
    let feed = Arc::new(crate::units::Feed::default());
    let (cancel, _registration) = runtime
        .turns
        .register_kickoff_cancellation(&runtime.registry, &storage, &run)
        .await
        .map_err(|error| error.to_string())?;
    let (meter, disposition) = runtime
        .turns
        .dispatch(
            &runtime.registry,
            &storage,
            (&feed, &run),
            &binding,
            claim,
            ("Resume using the saved plan.", None, &cancel),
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
            super::TurnDisposition::Deferred { available_at_ms } => {
                format!("deferred until {available_at_ms}")
            }
        };
        return Err(format!(
            "resumed controller dispatch did not complete after the denied tool ({detail})"
        )
        .into());
    }
    assert_eq!(meter.model.as_deref(), Some(ROLE_MODEL));
    assert_eq!(meter.failure, None);

    // The same run again: from its third request on, the provider answers 503.
    let claim = crate::units::run_outcome::OutcomeClaim::new(&record, ROLE_LEASE_OWNER);
    let (meter, disposition) = runtime
        .turns
        .dispatch(
            &runtime.registry,
            &storage,
            (&feed, &run),
            &binding,
            claim,
            ("Go on.", None, &cancel),
            super::FleetAdmission::Unconfigured,
            None,
        )
        .await
        .map_err(|_| std::io::Error::other("refused dispatch did not reach the provider"))?;
    assert!(
        matches!(disposition, super::TurnDisposition::Failed(_)),
        "{disposition:?}"
    );
    assert_eq!(
        meter.failure,
        Some(scarlett_core::failure::FailureClass::EnvFailure),
        "{disposition:?}"
    );
    Ok(())
}

pub(super) fn role_fixture_git(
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

/// A provider that rejects the key, and one that fails inside the stream, both
/// quoting a key. Neither quote may reach the operator's log.
#[tokio::test]
async fn provider_error_text_never_reaches_the_log() -> Result<(), Box<dyn std::error::Error>> {
    use crate::logging::capture::Capture;
    use axum::http::{HeaderMap, StatusCode};
    use axum::response::IntoResponse;
    use std::ffi::OsStr;

    const PROJECT: &str = "00000000-0000-4000-8000-0000000000a4";
    const LEAK: &str = "sk-fake-0123456789";
    let db = replay_db_rs::ReplayDb::start(replay_db_rs::ToolPaths::from_path()?).await?;
    let storage = storage_at(&db.url());
    crate::fresh_schema::ensure_public_schema(&mut *storage.pool.acquire().await?).await?;
    crate::fresh_schema::reconcile_scarlett_tables(&storage.pool).await?;
    scarlett_runtime::events::ensure_schema(&storage.pool).await?;
    crate::units::custom_provider_readiness::ensure_schema(&storage.pool).await?;

    let error =
        json!({"error":{"message":format!("Incorrect API key provided: {LEAK}")}}).to_string();
    let (rejected, streamed) = (error.clone(), format!("data: {error}\n\n"));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let endpoint = format!("http://{}", listener.local_addr()?);
    let router = axum::Router::new()
        .route(
            "/rejected/chat/completions",
            axum::routing::post(async move || (StatusCode::UNAUTHORIZED, rejected.clone())),
        )
        .route(
            "/streamed/chat/completions",
            axum::routing::post(async move || {
                ([("content-type", "text/event-stream")], streamed.clone()).into_response()
            }),
        );
    let provider = tokio::spawn(async move { axum::serve(listener, router).await });
    let key = storage.sandbox_env_key.encrypt("synthetic-turn-key")?;
    for name in ["rejected", "streamed"] {
        sqlx::query(
            "INSERT INTO custom_providers (id, org_id, created_by, provider_id, name, url, api_key,
                 auth_scheme, models, created_at, updated_at)
             VALUES (gen_random_uuid(), 'local', 'local', $1, $1, $2, $3, 'bearer', '[\"alpha\"]', now(), now())",
        )
        .bind(name)
        .bind(format!("{endpoint}/{name}"))
        .bind(&key)
        .execute(&storage.pool)
        .await?;
    }
    sqlx::query(
        "INSERT INTO projects (id, org_id, created_by, name, model_scope, default_model_id, created_at, updated_at)
         VALUES ($1::uuid, 'local', 'local', 'Log fixture', 'factory', 'rejected/alpha', now(), now())",
    )
    .bind(PROJECT)
    .execute(&storage.pool)
    .await?;
    super::super::lifecycle::ensure_thread_on(
        &mut *storage.pool.acquire().await?,
        PROJECT,
        PROJECT,
        "",
        "scarlett-code",
        Some(&crate::units::contract::ProjectScope::new("local", PROJECT.parse()?)),
    )
    .await?;
    let (_stop, shutdown) = tokio::sync::watch::channel(false);
    let registry = super::Registry::new(shutdown);
    let runtime = fixture_runtime(&storage, false);
    let logged = async |filter: Option<&str>,
                        name: &str|
           -> Result<String, Box<dyn std::error::Error>> {
        sqlx::query(r#"UPDATE scarlett_threads SET metadata=metadata || $2::jsonb WHERE id=$1"#)
            .bind(PROJECT)
            .bind(json!({"currentModelId":format!("{name}/alpha"),"factoryModelSelection":{"kind":"model"}}))
            .execute(&storage.pool)
            .await?;
        let capture = Capture::default();
        let (subscriber, problem) =
            crate::logging::subscriber(filter.map(OsStr::new), capture.clone());
        assert_eq!(problem, None);
        // The runtime is single-threaded, so the spawned turn logs here too.
        let _logging = tracing::subscriber::set_default(subscriber);
        let response = super::submit_message(
            &runtime,
            &registry,
            &storage,
            PROJECT.to_owned(),
            None,
            "hello",
            &HeaderMap::new(),
            super::TurnIdentity::local(),
        )
        .await;
        assert_eq!(
            response.status(),
            StatusCode::OK,
            "{name}: {}",
            capture.text()
        );
        // A provider that cannot be reached is asked again after 2, 4, 8 and 16 seconds.
        for _ in 0..1800 {
            if capture.text().contains("controller turn failed") {
                return Ok(capture.text());
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        Err(format!("{name}: the failed turn was not logged: {}", capture.text()).into())
    };

    for filter in [
        None,
        Some("dev=debug,scarlett_runtime=debug,scarlett_core=debug,info"),
        Some("trace"),
    ] {
        let output = logged(filter, "rejected").await?;
        assert!(
            output.contains(r#"kind="ProviderResponseError" status=401"#),
            "{filter:?}: {output}"
        );
        assert!(!output.contains(LEAK), "{filter:?}: {output}");
        let output = logged(filter, "streamed").await?;
        assert!(
            output.contains(r#"kind="ProviderResponseError""#),
            "{filter:?}: {output}"
        );
        assert!(!output.contains(LEAK), "{filter:?}: {output}");
    }
    // No reply at all: the log says why the provider could not be reached.
    let unused = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await?
        .local_addr()?;
    sqlx::query("UPDATE custom_providers SET url = $1 WHERE name = 'rejected'")
        .bind(format!("http://{unused}/rejected"))
        .execute(&storage.pool)
        .await?;
    let output = logged(None, "rejected").await?;
    assert!(
        output.contains(r#"kind="HttpError" transport="connection refused""#),
        "{output}"
    );
    assert!(!output.contains(&unused.to_string()), "{output}");
    // The dependency does log the stream error once its target is named, so the
    // checks above are not passing for want of an event.
    let output = logged(Some("info,rig_core=warn"), "streamed").await?;
    assert!(output.contains(LEAK), "{output}");
    provider.abort();
    let _ = provider.await;
    Ok(())
}

#[test]
fn failure_kind_repeats_only_its_own_words() {
    use super::failure_kind;

    assert_eq!(
        failure_kind("invalid authentication: status 401 Unauthorized: sk-secret"),
        ("invalid authentication", Some(401))
    );
    assert_eq!(
        failure_kind("controller turn timed out"),
        ("controller turn timed out", None)
    );
    assert_eq!(failure_kind("sk-secret: status sk-secret"), ("other", None));
    assert_eq!(failure_kind("status \u{e9}\u{e9}"), ("other", None));
    assert_eq!(failure_kind("JsonError: sk-secret"), ("JsonError", None));
    assert_eq!(
        failure_kind("database error: SQLSTATE 55P03"),
        ("database error", None)
    );
}

#[tokio::test]
async fn a_turn_that_ends_waiting_for_a_person_says_so() {
    use super::{UNANSWERED_REQUEST, within_turn};
    use scarlett_runtime::turn::approval_park::ParkingApprovalGate;
    use scarlett_runtime::turn::controller_turn::AsyncApprovalGate;

    let limit = std::time::Duration::from_millis(100);
    let hub = Arc::new(ApprovalHub::default());
    let mut gate = ParkingApprovalGate::new(Arc::clone(&hub), "thread", "run");
    let args = json!({});
    let waiting = gate.decide("call", "cargo_test", &args);
    let ended = within_turn(limit, waiting, &hub, "thread", "run").await;
    assert_eq!(ended.err(), Some(UNANSWERED_REQUEST));
    let open = hub.with_state(|state| state.pending_tool_for("thread", "run"));
    assert_eq!(open.unwrap(), None, "the request is withdrawn");

    // Another run's open request is not this run's reason.
    let mut other = ParkingApprovalGate::new(Arc::clone(&hub), "other", "run");
    other.arm("call", "cargo_test", &args).await.unwrap();
    let stuck = std::future::pending::<()>();
    let ended = within_turn(limit, stuck, &hub, "thread", "run").await;
    assert_eq!(ended, Err("controller turn timed out"));
}

#[test]
fn a_failure_label_names_the_cause_without_repeating_foreign_text() {
    use super::failure_label;

    let store = scarlett_runtime::turn::FactoryError::database(&sqlx::Error::PoolTimedOut);
    assert_eq!(failure_label(&store.0).kind, "database pool timed out");
    assert_eq!(
        failure_label("database error: SQLSTATE 55P03").sqlstate,
        Some("55P03")
    );
    for forged in [
        "database error: SQLSTATE sk-se",
        "ProviderError: database error: SQLSTATE 55P03",
    ] {
        assert_eq!(failure_label(forged).sqlstate, None, "{forged}");
    }
    let refused = failure_label("HttpError: Http client error: no route [connection refused]");
    assert_eq!(
        (refused.kind, refused.transport),
        ("HttpError", Some("connection refused"))
    );
    assert_eq!(
        failure_label("ProviderError: x [connection refused]").transport,
        None
    );
    let charged = failure_label(
        "fleet turn charge uncertain (RenewalUnconfirmed): Some(Provider(Unknown(\"sk-secret\")))",
    );
    assert_eq!(
        charged.kind,
        "fleet turn charge uncertain (RenewalUnconfirmed)"
    );
}

#[test]
fn a_failed_turn_gets_its_class_from_how_it_ended() {
    use super::{spent_allowance, turn_failure_class};
    use scarlett_core::failure::FailureClass;
    use scarlett_runtime::turn::{
        FactoryError,
        controller_turn::{FailedRepairEvidence, TurnTerminalReason},
    };

    let repair = TurnTerminalReason::FailedRepair(FailedRepairEvidence {
        tree: "t".into(),
        package: "p".into(),
        exit_code: 101,
        stdout_tail: String::new(),
        stderr_tail: String::new(),
    });
    let model = Some(FailureClass::ModelCapability);
    let environment = Some(FailureClass::EnvFailure);
    for (outcome, class, spent) in [
        (Ok(TurnTerminalReason::BudgetExhausted), model, true),
        (Ok(repair), model, true),
        (Ok(TurnTerminalReason::ProviderError), environment, false),
        (
            Err(FactoryError::answered("busy", Some(503))),
            environment,
            false,
        ),
        (
            Err(FactoryError::new("ProviderResponseError: status 503 x")),
            None,
            false,
        ),
        (Ok(TurnTerminalReason::Complete), None, false),
        (Ok(TurnTerminalReason::Aborted), None, false),
    ] {
        assert_eq!(turn_failure_class(&outcome), class, "{outcome:?}");
        assert_eq!(spent_allowance(&outcome), spent, "{outcome:?}");
    }
}

/// The kind and SQLSTATE of a real PostgreSQL error, whose message quotes the row.
#[tokio::test]
async fn a_database_failure_keeps_its_sqlstate_and_drops_the_stored_value()
-> Result<(), Box<dyn std::error::Error>> {
    let (_database, storage) = turn_sink_storage().await?;
    let error = sqlx::query("SELECT 'sk-secret'::int")
        .execute(&storage.pool)
        .await
        .err()
        .ok_or("the cast succeeded")?;
    assert!(error.to_string().contains("sk-secret"));
    let text = scarlett_runtime::turn::FactoryError::database(&error).0;
    assert_eq!(text, "database error: SQLSTATE 22P02");
    assert_eq!(super::failure_label(&text).sqlstate, Some("22P02"));
    Ok(())
}

#[test]
fn cargo_tools_list_the_packages_of_the_checkout() {
    let lock = r#"
version = 4

[[package]]
name = "inventory-fleet-core"
version = "0.1.0"
dependencies = ["serde"]

[[package]]
name = "serde"
version = "1.0.0"
source = "registry+https://github.com/rust-lang/crates.io-index"
"#;
    let packages = locked_packages(lock);
    assert_eq!(packages, ["inventory-fleet-core"]);
    let package = |packages: &[String]| {
        cargo_schema(RUN_CARGO_TEST, packages)["function"]["parameters"]["properties"]["package"]
            .clone()
    };
    assert_eq!(package(&packages)["enum"], json!(["inventory-fleet-core"]));
    assert_eq!(package(&[]), json!({"type":"string"}));
    assert!(locked_packages("not a lock file").is_empty());
}

#[test]
fn locked_packages_are_deterministically_sorted_and_deduplicated() {
    let lock_a = r#"
version = 4

[[package]]
name = "zeta-crate"
version = "0.1.0"

[[package]]
name = "alpha-crate"
version = "0.1.0"

[[package]]
name = "zeta-crate"
version = "0.2.0"

[[package]]
name = "middle-crate"
version = "0.1.0"

[[package]]
name = "external-crate"
version = "1.0.0"
source = "registry+https://github.com/rust-lang/crates.io-index"
"#;
    let lock_b = r#"
version = 4

[[package]]
name = "middle-crate"
version = "0.1.0"

[[package]]
name = "zeta-crate"
version = "0.1.0"

[[package]]
name = "alpha-crate"
version = "0.1.0"
"#;
    let expected = vec![
        "alpha-crate".to_owned(),
        "middle-crate".to_owned(),
        "zeta-crate".to_owned(),
    ];
    assert_eq!(locked_packages(lock_a), expected);
    assert_eq!(locked_packages(lock_b), expected);
    assert_eq!(
        cargo_schema(RUN_CARGO_TEST, &locked_packages(lock_a)),
        cargo_schema(RUN_CARGO_TEST, &locked_packages(lock_b)),
    );
}

#[test]
fn turn_session_id_is_bounded_deterministic_and_router_safe() {
    let simple = turn_session_id(Address {
        resource: "factory-project:p1",
        thread: "thread-123_abc.v1",
        session: "sess-1",
    });
    assert_eq!(simple, "thread-123_abc.v1");

    let long_thread = "t".repeat(80);
    let hashed_a = turn_session_id(Address {
        resource: "factory-project:p1",
        thread: &long_thread,
        session: "sess-1",
    });
    let hashed_b = turn_session_id(Address {
        resource: "factory-project:p1",
        thread: &long_thread,
        session: "sess-1",
    });
    assert_eq!(hashed_a, hashed_b);
    assert!(hashed_a.len() <= 64);
    assert!(hashed_a.starts_with("turn-"));
    assert!(
        hashed_a
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
    );

    let colon_thread = turn_session_id(Address {
        resource: "res",
        thread: "bad:colon/thread",
        session: "sess-2",
    });
    assert!(colon_thread.len() <= 64);
    assert!(colon_thread.starts_with("turn-"));
    assert!(
        colon_thread
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
    );
}

#[test]
fn unreviewed_complete_fails_only_on_complete_with_verdict_offered() {
    use scarlett_runtime::turn::controller_turn::TurnTerminalReason as T;
    assert!(super::unreviewed_complete(T::Complete, true, false));
    assert!(!super::unreviewed_complete(T::Complete, true, true));
    assert!(!super::unreviewed_complete(T::Complete, false, false));
    for terminal in [
        T::BudgetExhausted,
        T::Aborted,
        T::ProviderError,
        T::Detached,
    ] {
        assert!(!super::unreviewed_complete(terminal, true, false));
    }
}
