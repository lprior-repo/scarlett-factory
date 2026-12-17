use std::cell::Cell;
use std::sync::Arc;
use std::time::SystemTime;

use factory_live_sessions::live_runs::LiveRunRegistry;
use factory_rig::{CompletedUsage, UsagePrice};
use factory_run_start::session::RunBinding;
use factory_turn::FactoryError;
use factory_turn::approval_park::ApprovalHub;
use factory_turn::controller_turn::RowSink;
use serde_json::{Map, Value, json};

use super::super::ProjectReads;
use super::super::lifecycle::{Session, ensure_thread};
use super::super::test_support::{registry, storage_at};
use super::{
    SavedError, TurnMeter, TurnReadinessError, TurnRowSink, TurnRuntime, TurnStartError,
    TurnTerminal, attach_persisted_error, readiness_error,
};

const PROTECTED_ID_PREFIX: &str = "scarlett-queue:";

fn fixture_runtime(storage: &ProjectReads, model_configured: bool) -> TurnRuntime {
    let (provider_url, model) = if model_configured {
        ("http://127.0.0.1:9/v1", "openai/synthetic-turn-model")
    } else {
        ("", "")
    };
    TurnRuntime {
        pool: storage.pool.clone(),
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
            .ready_for_binding(&registry, &storage, &binding)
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
            .ready_for_binding(&registry, &storage, &binding)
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
        input_tokens: Some(0),
        output_tokens: None,
        cache_read_tokens: None,
        reasoning_tokens: None,
        price: Some(UsagePrice::PartialUsd(0.125)),
    };
    meter.record_completion(first.clone());
    meter.add(&json!({"total_tokens": null, "cost_usd": null}));
    for tokens in 1..=12 {
        meter.record_completion(CompletedUsage {
            input_tokens: None,
            output_tokens: Some(tokens),
            price: None,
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
            .map(|call| call.output_tokens)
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
