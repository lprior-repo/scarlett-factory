//! The durable request budget as the server wires it: one budget per logical
//! turn, charged through the mounted controller, resumed from storage.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode, header::CONTENT_TYPE},
    routing::post,
};
use scarlett_runtime::live_sessions::live_runs::LiveRunRegistry;
use scarlett_runtime::run_start::pending_start::PendingStart;
use serde_json::{Value, json};
use tower::ServiceExt;

use super::super::lifecycle::ensure_thread;
use super::super::test_support::storage_at;
use super::{MAX_STEPS, TurnDisposition, TurnRuntime};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;
type BudgetRow = (String, i64, i64, i64, i64);

const FINAL_STREAM: &str = "data: {\"choices\":[{\"delta\":{\"content\":\"Done.\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
const EXHAUSTED: &str = "controller turn budget exhausted";
const PENDING: &str = "b7e1c1f0-0000-4000-8000-000000000001";
const RESOURCE: &str = "local";
const PROJECT: &str = "00000000-0000-4000-8000-000000000001";
const MARKET_CHILD: &str = "SCARLETT_TEST_CONTROLLER_DESTINATION_CHILD";

fn pending(id: &str, attempts: i64) -> PendingStart {
    PendingStart {
        id: id.to_owned(),
        org_id: RESOURCE.to_owned(),
        factory_project_id: "budget-project".to_owned(),
        binding_id: "budget-binding".to_owned(),
        message: None,
        kickoff_key: "budget-kickoff".to_owned(),
        attempts,
    }
}

#[test]
fn kickoff_retries_resume_one_logical_turn_while_each_attempt_is_a_new_run() {
    use crate::units::run_outcome::OutcomeClaim;

    let first = OutcomeClaim::new(&pending(PENDING, 1), "factory:before-restart");
    let retried = OutcomeClaim::new(&pending(PENDING, 2), "factory:after-restart");
    let unrelated = OutcomeClaim::new(&pending("another-kickoff", 1), "factory:before-restart");

    assert_ne!(first.run_id(), retried.run_id());
    assert_eq!(first.logical_turn_id(), retried.logical_turn_id());
    assert_ne!(first.logical_turn_id(), unrelated.logical_turn_id());
    assert!((1..=256).contains(&first.logical_turn_id().len()));
}

/// A provider that always answers with a final message and counts its calls.
async fn provider() -> TestResult<(String, Arc<AtomicUsize>, tokio::task::JoinHandle<()>)> {
    let requests = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&requests);
    let router = Router::new().route(
        "/v1/chat/completions",
        post(move || {
            let counted = Arc::clone(&counted);
            async move {
                counted.fetch_add(1, Ordering::SeqCst);
                ([(CONTENT_TYPE, "text/event-stream")], FINAL_STREAM)
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}/v1", listener.local_addr()?);
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    Ok((url, requests, server))
}

/// The dispatch runtime the router mounts, with its turns pointed at the
/// provider. The sender keeps the controller registry's shutdown channel open.
fn runtime_for(
    pool: &sqlx::PgPool,
    provider_url: String,
) -> (
    tokio::sync::watch::Sender<bool>,
    crate::units::DispatchRuntime,
) {
    let (stop, stopped) = tokio::sync::watch::channel(false);
    let mut runtime = crate::units::DispatchRuntime::new(pool.clone(), stopped);
    runtime.turns = Arc::new(TurnRuntime::for_test_provider(
        pool.clone(),
        Arc::clone(&runtime.live_runs),
        provider_url,
    ));
    (stop, runtime)
}

async fn budgets(pool: &sqlx::PgPool, thread: &str) -> Result<Vec<BudgetRow>, sqlx::Error> {
    sqlx::query_as(
        "SELECT logical_turn_id, initial_rounds, remaining_rounds, initial_tokens, remaining_tokens
           FROM public.scarlett_controller_turn_budgets
          WHERE thread_id = $1 AND resource_id = $2
          ORDER BY logical_turn_id",
    )
    .bind(thread)
    .bind(RESOURCE)
    .fetch_all(pool)
    .await
}

async fn prompt(router: &Router, session: &str, message: &str) -> TestResult<(StatusCode, Value)> {
    let response = router
        .clone()
        .oneshot(
            Request::post(format!(
                "/api/agent-controller/code/sessions/{session}/messages"
            ))
            .extension(crate::connection_metadata::loopback())
            .header("host", "localhost")
            .header("origin", "http://localhost")
            .header("x-scarlett-project", PROJECT)
            .header("content-type", "application/json")
            .body(Body::from(json!({ "message": message }).to_string()))?,
        )
        .await?;
    let status = response.status();
    let body = serde_json::from_slice(&to_bytes(response.into_body(), 4096).await?)?;
    Ok((status, body))
}

/// The mounted route answers before the turn runs; wait for it to finish.
async fn settled(runs: &LiveRunRegistry, thread: &str) -> TestResult {
    tokio::time::timeout(Duration::from_secs(30), async {
        while runs.blocking_run_on(thread).is_some() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .map_err(|_| "controller turn did not settle within 30s")?;
    Ok(())
}

#[tokio::test]
async fn mounted_controller_uses_the_verified_project_on_cold_and_warm_turns() -> TestResult {
    use crate::model_router::tests::{ScopedMarket, scoped_market, scoped_market_child};
    if std::env::var_os(MARKET_CHILD).is_some() {
        return mounted_destination_child().await;
    }
    let ScopedMarket { router, calls, market, state: _state } =
        scoped_market(["local", PROJECT, "local"])
            .await
            .map_err(std::io::Error::other)?;
    scoped_market_child(&router.base_url(), MARKET_CHILD).await.map_err(std::io::Error::other)?;
    assert_eq!(calls.load(Ordering::SeqCst), 3);
    router.shutdown().await?;
    market.abort();
    Ok(())
}

async fn mounted_destination_child() -> TestResult {
    let db = replay_db_rs::ReplayDb::start(replay_db_rs::ToolPaths::from_path()?).await?;
    let storage = storage_at(&db.url());
    crate::fresh_schema::ensure_public_schema(&mut *storage.pool.acquire().await?).await?;
    crate::fresh_schema::reconcile_scarlett_tables(&storage.pool).await?;
    let session = "scoped-market-controller-session";
    sqlx::query("INSERT INTO projects (id,org_id,created_by,name,created_at,updated_at) VALUES ($1::uuid,'local','local','Fixture',now(),now())")
        .bind(PROJECT).execute(&storage.pool).await?;
    ensure_thread(&storage.pool, session, RESOURCE, "").await?;
    sqlx::query("UPDATE scarlett_threads SET org_id='local', project_id=$2::uuid WHERE id=$1")
        .bind(session).bind(PROJECT).execute(&storage.pool).await?;
    let pool = storage.pool.clone();
    let (_stop, stopped) = tokio::sync::watch::channel(false);
    let runtime = crate::units::DispatchRuntime::with_fleet_config(pool.clone(), stopped, None, None);
    let runs = Arc::clone(&runtime.live_runs);
    let router = crate::units::router(
        storage, Arc::default(), Arc::default(), crate::units::Original::Disabled, runtime,
    );
    for (message, expected) in [("first", 1_i64), ("second", 2)] {
        assert_eq!(prompt(&router, session, message).await?, (StatusCode::OK, json!({"ok":true})));
        settled(&runs, session).await?;
        let replies: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM scarlett_messages WHERE thread_id=$1 AND content::text LIKE '%gpt-6.2-sol answered%'",
        ).bind(session).fetch_one(&pool).await?;
        assert_eq!(replies, expected, "turn did not persist the approved seller's response");
    }
    Ok(())
}

#[tokio::test]
async fn mounted_controller_charges_each_prompt_to_its_own_durable_budget() -> TestResult {
    let db = replay_db_rs::ReplayDb::start(replay_db_rs::ToolPaths::from_path()?).await?;
    let storage = storage_at(&db.url());
    crate::fresh_schema::ensure_public_schema(&mut *storage.pool.acquire().await?).await?;
    crate::fresh_schema::reconcile_scarlett_tables(&storage.pool).await?;
    let session = "budgeted-controller-session";
    sqlx::query("INSERT INTO projects (id,org_id,created_by,name,created_at,updated_at) VALUES ('00000000-0000-4000-8000-000000000001','local','local','Fixture',now(),now())").execute(&storage.pool).await?;
    ensure_thread(&storage.pool, session, RESOURCE, "").await?;
    sqlx::query("UPDATE scarlett_threads SET org_id='local', project_id='00000000-0000-4000-8000-000000000001' WHERE id=$1").bind(session).execute(&storage.pool).await?;
    let (provider_url, provider_requests, server) = provider().await?;

    let (_stop, runtime) = runtime_for(&storage.pool, provider_url);
    let runs = Arc::clone(&runtime.live_runs);
    let pool = storage.pool.clone();
    let router = crate::units::router(
        storage,
        Arc::default(),
        Arc::default(),
        crate::units::Original::Disabled,
        runtime,
    );
    let rounds = i64::try_from(MAX_STEPS)?;

    let accepted = (StatusCode::OK, json!({"ok": true}));
    assert_eq!(prompt(&router, session, "first").await?, accepted);
    settled(&runs, session).await?;
    let after_first = budgets(&pool, session).await?;
    assert_eq!(
        after_first.len(),
        1,
        "the first prompt must open exactly one durable budget in storage (provider calls: {}): {after_first:?}",
        provider_requests.load(Ordering::SeqCst),
    );
    let (_, initial_rounds, remaining_rounds, initial_tokens, remaining_tokens) =
        after_first[0].clone();
    assert_eq!((initial_rounds, remaining_rounds), (rounds, rounds - 1));
    assert!(
        remaining_tokens < initial_tokens,
        "the request's tokens are debited"
    );

    assert_eq!(prompt(&router, session, "second").await?, accepted);
    settled(&runs, session).await?;
    let after_second = budgets(&pool, session).await?;
    server.abort();
    assert_eq!(provider_requests.load(Ordering::SeqCst), 2);
    assert_eq!(
        after_second.len(),
        2,
        "a later prompt in the thread is a new logical turn, not a thread-wide cap: {after_second:?}"
    );
    assert!(after_second.contains(&after_first[0]));
    for (_, initial_rounds, remaining_rounds, ..) in &after_second {
        assert_eq!((*initial_rounds, *remaining_rounds), (rounds, rounds - 1));
    }
    Ok(())
}

#[tokio::test]
async fn resumed_turn_with_a_spent_budget_fails_as_exhausted_without_asking_the_provider()
-> TestResult {
    let db = replay_db_rs::ReplayDb::start(replay_db_rs::ToolPaths::from_path()?).await?;
    let storage = storage_at(&db.url());
    crate::fresh_schema::ensure_public_schema(&mut *storage.pool.acquire().await?).await?;
    crate::fresh_schema::reconcile_scarlett_tables(&storage.pool).await?;
    let session = "spent-controller-session";
    let run_id = "resumed-controller-run";
    ensure_thread(&storage.pool, session, RESOURCE, "").await?;
    let (provider_url, provider_requests, server) = provider().await?;
    // What an earlier execution of this logical turn left behind: every round
    // spent, tokens untouched, so only the round allowance can refuse it.
    sqlx::query(
        "INSERT INTO public.scarlett_controller_turn_budgets
            (thread_id, resource_id, logical_turn_id,
             initial_rounds, initial_tokens, remaining_rounds, remaining_tokens)
         VALUES ($1, $2, $3, 12, 131072, 0, 131072)",
    )
    .bind(session)
    .bind(RESOURCE)
    .bind(run_id)
    .execute(&storage.pool)
    .await?;

    let (_stop, runtime) = runtime_for(&storage.pool, provider_url);
    let turn = runtime
        .turns
        .start(
            &runtime.registry,
            &storage,
            session,
            None,
            None,
            run_id,
            "continue",
        )
        .await?;
    let disposition = turn.await;
    server.abort();

    match disposition {
        TurnDisposition::Failed(reason) => assert_eq!(reason, EXHAUSTED),
        TurnDisposition::Complete => {
            return Err("a turn with no budget left must not report completion".into());
        }
        TurnDisposition::Unknown(reason) => {
            return Err(format!("exhaustion must be terminal, not unknown: {reason}").into());
        }
        TurnDisposition::Cancelled => {
            return Err("budget exhaustion must not be reported as cancellation".into());
        }
        TurnDisposition::Deferred { available_at_ms } => {
            return Err(format!(
                "budget exhaustion must not defer the turn until {available_at_ms}"
            )
            .into());
        }
    }
    assert_eq!(provider_requests.load(Ordering::SeqCst), 0);
    assert_eq!(
        budgets(&storage.pool, session).await?,
        [(run_id.to_owned(), 12, 0, 131_072, 131_072)],
        "an exhausted reservation debits nothing"
    );
    Ok(())
}
