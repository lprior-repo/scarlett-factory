use axum::{
    Json, Router,
    body::{Body, to_bytes},
    http::{Method, Request, StatusCode, header},
    response::IntoResponse,
    routing::post,
};
use chrono::{DateTime, TimeDelta, Utc};
use replay_db_rs::{ReplayDb, ToolPaths};
use serde_json::{Value, json};
use sqlx::PgPool;
use std::{
    collections::BTreeSet,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    net::TcpListener,
    process::Command,
    sync::{Notify, watch},
    task::JoinSet,
    time::timeout,
};
use tower::ServiceExt;

use super::{CACHE_READ, Call, INPUT, OUTPUT, Price, REASONING};
use crate::units::{self, agent_controller::test_support::storage_at};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const PROJECT: &str = "a1000000-0000-4000-8000-000000000001";
const DECISION: &str = "a1000000-0000-4000-8000-000000000007";
const CHILD: &str = "SCARLETT_KICKOFF_TELEMETRY_TEST_CHILD";
const PROVIDER_CONTROL: &str = "SCARLETT_KICKOFF_TELEMETRY_TEST_PROVIDER_CONTROL";
const MOVED_PARENT: &str = "SCARLETT_KICKOFF_TELEMETRY_TEST_MOVED_PARENT";
const SECRET: &str = "raw-fixture-content-must-not-be-telemetry";
const LIMIT: Duration = Duration::from_secs(25);
const METRICS: &str = "/api/observability/metrics?organizationId=local&userId=local";

#[tokio::test]
async fn kickoff_telemetry_mounted_approval_settlement_and_retry() -> TestResult {
    match std::env::var(CHILD).as_deref() {
        Ok("enabled" | "disabled" | "shutdown") => {
            mounted(&std::env::var(CHILD).map_err(|error| format!("missing child mode: {error}"))?)
                .await
        }
        _ => {
            child_with_provider("enabled").await?;
            child_with_provider("disabled").await?;
            child_with_provider("shutdown").await
        }
    }
}

#[tokio::test]
async fn stopping_a_factory_run_from_its_card_frees_the_card() -> TestResult {
    match std::env::var(CHILD).as_deref() {
        Ok("stopped") => mounted("stopped").await,
        _ => child_with_provider("stopped").await,
    }
}

/// The provider answers 503 until the first attempt's grant is held by calls
/// with an unknown charge. The next attempt runs on its own grant.
#[tokio::test]
async fn a_funded_retry_after_a_provider_503_runs_on_its_own_grant() -> TestResult {
    match std::env::var(CHILD).as_deref() {
        Ok("retried") => mounted("retried").await,
        _ => child_with_provider("retried").await,
    }
}

/// The same 503, under a policy that allows one generation.
#[tokio::test]
async fn the_generation_cap_ends_a_funded_start_instead_of_retrying_it() -> TestResult {
    match std::env::var(CHILD).as_deref() {
        Ok("capped") => mounted("capped").await,
        _ => child_with_provider("capped").await,
    }
}

/// The repository moves while an attempt runs. Its successor runs on the new
/// parent, with the grant that was reserved for it.
#[tokio::test]
async fn the_successor_of_a_moved_parent_attempt_runs_on_the_new_parent() -> TestResult {
    match std::env::var(CHILD).as_deref() {
        Ok("moved") => mounted("moved").await,
        _ => child_with_provider("moved").await,
    }
}

type FundedAttempt = (i64, i64, String, i64, String);

async fn funded_attempts(pool: &PgPool) -> TestResult<Vec<FundedAttempt>> {
    Ok(sqlx::query_as(
        "SELECT work_item_generation, attempt_ordinal, status, granted_microusd, parent
         FROM factory_work_item_funding_reservations ORDER BY attempt_ordinal",
    )
    .fetch_all(pool)
    .await?)
}

/// Every reserved micro-USD must belong to a call whose charge is unknown.
async fn assert_only_unknown_calls_are_reserved(pool: &PgPool, calls: i64) -> TestResult {
    let (tickets, held, reserved): (i64, i64, i64) = sqlx::query_as(
        "SELECT count(*), COALESCE(sum(reserved_microusd) FILTER (WHERE status = 'unknown'), 0)::bigint,
             (SELECT reserved_microusd FROM factory_work_item_funding)
         FROM factory_work_item_funding_tickets",
    )
    .fetch_one(pool)
    .await?;
    assert_eq!(tickets, calls);
    assert_eq!(reserved, held);
    Ok(())
}

const RETRY_SENT: &str = "SELECT EXISTS (
    SELECT 1 FROM factory_deferred_decisions d
    JOIN factory_pending_starts s ON s.kickoff_key='decision:' || d.id::text || ':0'
    JOIN factory_open_runs r ON r.kickoff_id='factory-kickoff:' || s.id::text || ':' || s.attempts::text
    WHERE d.id=$1::uuid AND d.status='succeeded' AND s.status='sent' AND s.attempts > 1
      AND r.end_reason='complete' AND r.closed_at IS NOT NULL
      AND NOT EXISTS (SELECT 1 FROM factory_open_runs WHERE closed_at IS NULL))";

async fn assert_retry(pool: &PgPool) -> TestResult {
    until(pool, RETRY_SENT).await?;
    let attempts = funded_attempts(pool).await?;
    let shape: Vec<_> = attempts
        .iter()
        .map(|(generation, ordinal, status, granted, _)| {
            (*generation, *ordinal, status.as_str(), *granted)
        })
        .collect();
    assert_eq!(
        shape,
        [(1, 1, "released", 2_000_000), (2, 2, "released", 2_000_000)]
    );
    assert_only_unknown_calls_are_reserved(pool, 3).await
}

async fn assert_capped(pool: &PgPool) -> TestResult {
    until(
        pool,
        "SELECT EXISTS (SELECT 1 FROM factory_pending_starts
        WHERE kickoff_key='decision:' || $1::uuid::text || ':0' AND status='failed')",
    )
    .await?;
    let (attempts, error): (i32, Option<String>) =
        sqlx::query_as("SELECT attempts, last_error FROM factory_pending_starts")
            .fetch_one(pool)
            .await?;
    assert_eq!(attempts, 2);
    assert!(
        error
            .as_deref()
            .is_some_and(|error| error.contains("generation cap")),
        "{error:?}"
    );
    assert_eq!(funded_attempts(pool).await?.len(), 1);
    assert_only_unknown_calls_are_reserved(pool, 2).await
}

/// Retires the running attempt as a publication that met `parent` does. The
/// call in flight is settled first: publication runs between calls.
async fn move_parent(pool: &PgPool, parent: &str) -> TestResult {
    use scarlett_runtime::funding_policy::{FundedRun, FundingPolicy};
    use scarlett_runtime::pg::factory_attempt_archive::{
        AttemptRetirement, MovedParentBoundary, RetirementOutcome, retire_moved_parent_attempt,
    };
    use scarlett_runtime::pg::work_item_funding::{AttemptIdentity, settle_call};

    let ticket: String =
        sqlx::query_scalar("SELECT ticket_id::text FROM factory_work_item_funding_tickets")
            .fetch_one(pool)
            .await?;
    settle_call(pool, &ticket, 0).await?;
    let (start, item, owner, claim, old, binding): (String, String, String, i64, String, String) = sqlx::query_as(
        "SELECT p.id::text, b.work_item_id, p.lease_owner, p.claim_generation, p.observed_parent, b.id::text
         FROM factory_pending_starts p JOIN factory_run_bindings b ON b.id::text = p.binding_id",
    )
    .fetch_one(pool)
    .await?;
    let turn = format!("factory-kickoff:{start}");
    let authorization = FundingPolicy::load_from_env()?
        .ok_or("the child has no funding policy")?
        .authorize(
            FundedRun {
                logical_turn_id: &turn,
                org_id: "local",
                project_id: PROJECT,
                work_item_id: &item,
            },
            "telemetry",
        )?;
    let run = units::run_outcome::AttemptIdentity {
        pending_start_id: start.clone(),
        run_id: format!("{turn}:1"),
        org_id: "local".into(),
        factory_project_id: PROJECT.into(),
        binding_id: binding,
        work_item_id: item.clone(),
        role: "build".into(),
        session_id: "fixture-session".into(),
        thread_id: "fixture-session".into(),
        resource_id: PROJECT.into(),
        logical_turn_id: turn.clone(),
        lease_owner: owner.clone(),
        attempt_ordinal: 1,
        claim_generation: claim,
    };
    let identity = AttemptIdentity {
        pending_start_id: start,
        org_id: "local".into(),
        factory_project_id: PROJECT.into(),
        work_item_id: item,
        work_item_generation: 1,
        attempt_ordinal: 1,
        parent: Some(old),
        lease_owner: owner,
        claim_generation: claim,
    };
    let mut tx = pool.begin().await?;
    let outcome = retire_moved_parent_attempt(
        &mut tx,
        AttemptRetirement {
            identity,
            observed_parent: parent.to_owned(),
            provider_funding_scope: "telemetry".into(),
            logical_turn_id: turn,
            effect_history: json!({}),
            boundary: MovedParentBoundary::Seal,
            now_ms: Utc::now().timestamp_millis(),
        },
        &authorization,
    )
    .await?;
    assert!(
        matches!(outcome, RetirementOutcome::Queued { .. }),
        "{outcome:?}"
    );
    let now = Utc::now().timestamp_millis();
    units::dispatch_runtime::kickoff_settlement::end_retired_run(&mut tx, &run, now).await?;
    tx.commit().await?;
    Ok(())
}

async fn assert_moved(pool: &PgPool) -> TestResult {
    let parent = std::env::var(MOVED_PARENT)?;
    move_parent(pool, &parent).await?;
    provider_control("POST", "/test/release").await?;
    if let Err(error) = provider_control("GET", "/test/wait").await {
        return Err(format!(
            "no successor called the provider: {error}: {}",
            settlement_facts(pool).await?
        )
        .into());
    }
    provider_control("POST", "/test/release").await?;
    until(pool, RETRY_SENT).await?;
    let attempts = funded_attempts(pool).await?;
    assert!(
        attempts.iter().all(|attempt| attempt.2 == "released"),
        "{attempts:?}"
    );
    let last = attempts.last().ok_or("no funded attempt")?;
    assert_eq!(
        (last.0, last.4.as_str()),
        (2, parent.as_str()),
        "{attempts:?}"
    );
    let ends: Vec<(String, Option<String>)> = sqlx::query_as(
        "SELECT outcome, failure_class FROM scarlett.event WHERE kind='run_end' ORDER BY attempt",
    )
    .fetch_all(pool)
    .await?;
    assert_eq!(
        ends,
        [
            ("error".to_owned(), Some("merge_conflict".to_owned())),
            ("complete".to_owned(), None)
        ]
    );
    assert_only_unknown_calls_are_reserved(pool, 2).await
}

async fn assert_stop_frees_the_card(pool: &PgPool, app: &Router) -> TestResult {
    const CARD: &str = "a1000000-0000-4000-8000-000000000006";
    sqlx::query("UPDATE factory_board_items SET stages = '[\"planning\"]' WHERE id = $1::uuid")
        .bind(CARD)
        .execute(pool)
        .await?;
    // Session creation always records an owner; the shared fixture thread leaves it out.
    sqlx::query(
        r#"UPDATE scarlett_threads SET metadata = metadata::jsonb || '{"ownerId":"scarlett-code"}'::jsonb
           WHERE id = 'fixture-session'"#,
    )
    .execute(pool)
    .await?;
    let running = request(
        app,
        Method::GET,
        "/api/agent-controller/code/active-runs",
        None,
    )
    .await?;
    assert_eq!(
        running["runs"][0]["threadId"], "fixture-session",
        "{running}"
    );
    request(
        app,
        Method::POST,
        "/api/agent-controller/code/sessions/fixture-session/abort",
        None,
    )
    .await?;
    // The provider may already have charged for the call, so the run closes with no known outcome.
    until(
        pool,
        "SELECT EXISTS (
        SELECT 1 FROM factory_pending_starts s
        JOIN factory_open_runs r ON r.kickoff_id='factory-kickoff:' || s.id::text || ':1'
        WHERE s.kickoff_key='decision:' || $1::uuid::text || ':0' AND s.status='failed'
          AND r.closed_at IS NOT NULL)",
    )
    .await?;
    sqlx::query("UPDATE factory_board_items SET metadata=jsonb_set(COALESCE(metadata, '{}'::jsonb), '{planType}', to_jsonb('planned'::text)) WHERE id=$1::uuid")
        .bind(CARD).execute(pool).await?;
    let revision: i32 =
        sqlx::query_scalar("SELECT revision FROM factory_board_items WHERE id = $1::uuid")
            .bind(CARD)
            .fetch_one(pool)
            .await?;
    let moved = request(
        app,
        Method::POST,
        &format!("/web/factory/projects/{PROJECT}/work-items/{CARD}/transition"),
        Some(
            json!({"board":"work","stage":"canceled","expectedRevision":revision,
            "requestId":"a1000000-0000-4000-8000-00000000000a","cause":"Stopped by a person"}),
        ),
    )
    .await?;
    assert_eq!(moved["result"]["stage"], "canceled");
    let plan: String = sqlx::query_scalar("SELECT metadata->>'planType' FROM factory_board_items WHERE id=$1::uuid")
        .bind(CARD).fetch_one(pool).await?;
    assert_eq!(plan, "canceled");
    Ok(())
}

async fn child_with_provider(mode: &str) -> TestResult {
    let hits = Arc::new(Mutex::new(Vec::new()));
    let capture = hits.clone();
    let refused_calls = if matches!(mode, "retried" | "capped") {
        2
    } else {
        0
    };
    let provider_started = Arc::new(Notify::new());
    let provider_release = Arc::new(Notify::new());
    let started = provider_started.clone();
    let release = provider_release.clone();
    let wait_started = provider_started.clone();
    let release_provider = provider_release.clone();
    let app = Router::new()
        .route(
            "/v1/chat/completions",
            post(move |Json(body): Json<Value>| {
                let capture = capture.clone();
                let started = started.clone();
                let release = release.clone();
                async move {
                    let call = {
                        let mut hits = capture.lock().unwrap();
                        hits.push(body);
                        hits.len()
                    };
                    if call <= refused_calls {
                        return (StatusCode::SERVICE_UNAVAILABLE, "overloaded").into_response();
                    }
                    started.notify_one();
                    release.notified().await;
                    (
                        [(header::CONTENT_TYPE, "text/event-stream")],
                        provider_stream(),
                    )
                        .into_response()
                }
            }),
        )
        .route(
            "/test/wait",
            axum::routing::get(move || {
                let started = wait_started.clone();
                async move {
                    started.notified().await;
                    StatusCode::OK
                }
            }),
        )
        .route(
            "/test/release",
            post(move || {
                let release = release_provider.clone();
                async move {
                    release.notify_one();
                    StatusCode::OK
                }
            }),
        );
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let mut server = JoinSet::new();
    server.spawn(async move { axum::serve(listener, app).await });
    let test = std::thread::current()
        .name()
        .ok_or("test harness thread has no name")?
        .to_owned();
    let root = tempfile::tempdir()?;
    let git = |args: &[&str]| -> TestResult<String> {
        let output = std::process::Command::new("git")
            .current_dir(root.path())
            .args(args)
            .output()?;
        if !output.status.success() {
            return Err(String::from_utf8(output.stderr)?.into());
        }
        Ok(String::from_utf8(output.stdout)?.trim().to_owned())
    };
    git(&["init", "-q", "-b", "main", "source"])?;
    git(&[
        "-C",
        "source",
        "-c",
        "user.name=Fixture",
        "-c",
        "user.email=test@example.invalid",
        "commit",
        "-q",
        "--allow-empty",
        "-m",
        "fixture",
    ])?;
    let revision = git(&["-C", "source", "rev-parse", "HEAD"])?;
    // A later commit, which only a successor of a moved parent may check out.
    git(&[
        "-C",
        "source",
        "-c",
        "user.name=Fixture",
        "-c",
        "user.email=test@example.invalid",
        "commit",
        "-q",
        "--allow-empty",
        "-m",
        "moved",
    ])?;
    let moved = git(&["-C", "source", "rev-parse", "HEAD"])?;
    git(&["clone", "-q", "--bare", "source", "mirror.git"])?;
    for name in ["worktrees", "sandbox"] {
        std::fs::create_dir(root.path().join(name))?;
    }
    let map = root.path().join("repositories.json");
    std::fs::write(
        &map,
        serde_json::to_vec(&json!([{
            "org_id":"local", "factory_project_id":PROJECT,
            "project_repository_id":"a1000000-0000-4000-8000-000000000003",
            "mirror_path":root.path().join("mirror.git"), "revision":revision,
            "remote_url":null, "publish_branch":null, "token_env":null
        }]))?,
    )?;
    let policy = root.path().join("funding.json");
    std::fs::write(
        &policy,
        serde_json::to_vec(&json!({"entries":[{
            "logicalTurnId":"factory-kickoff:a1000000-0000-4000-8000-000000000009",
            "providerFundingScope":"telemetry", "provider":"openai", "model":"fixture-chat",
            "credentialScope":"environment", "endpoint":format!("http://{addr}/v1"),
            "orgId":"local", "projectId":PROJECT, "workItemId":"a1000000-0000-4000-8000-000000000006",
            "limitMicrousd":5000000, "perCallMaxMicrousd":1000000,
            "retryPolicy":{"generationCap":if mode == "capped" { 1 } else { 3 },
                "reservationMicrousd":2000000,"retryDelayMs":100}
        }]}))?,
    )?;
    let stderr_path = root.path().join("child-stderr.log");
    let stderr = std::fs::File::create(&stderr_path)?;
    let output = timeout(
        LIMIT + LIMIT,
        Command::new(std::env::current_exe()?)
            .arg("--exact")
            .arg(test)
            .arg("--nocapture")
            .env_clear()
            .env("PATH", std::env::var_os("PATH").ok_or("missing PATH")?)
            .env(CHILD, mode)
            .env("SCARLETT_FUNDING_POLICY", policy)
            .env("SCARLETT_LOCAL_REPOSITORY_MAP", map)
            .env("SCARLETT_SANDBOX_WORKTREE", root.path().join("worktrees"))
            .env("SCARLETT_SANDBOX_TEMP", root.path().join("sandbox"))
            .env(
                "SCARLETT_CARGO",
                std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()),
            )
            .env(
                "SCARLETT_RUSTC",
                std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into()),
            )
            .env(
                "SCARLETT_LOCAL_OBSERVABILITY",
                if mode == "disabled" { "0" } else { "1" },
            )
            .env("SCARLETT_TURN_PROVIDER_URL", format!("http://{addr}/v1"))
            .env(PROVIDER_CONTROL, addr.to_string())
            .env(MOVED_PARENT, moved)
            .env("SCARLETT_TURN_PROVIDER_KEY", "fixture-key")
            .env("SCARLETT_TURN_MODEL", "fixture-chat")
            .stderr(stderr)
            .kill_on_drop(true)
            .output(),
    )
    .await
    .map_err(|_| {
        let stderr = std::fs::read_to_string(&stderr_path)
            .unwrap_or_else(|error| format!("could not read child stderr: {error}"));
        format!("{mode}: timed out waiting for child test\n{stderr}")
    })??;
    let stderr = std::fs::read_to_string(&stderr_path)?;
    assert!(
        output.status.success() && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
        "{mode}: {}\n{}",
        String::from_utf8_lossy(&output.stdout),
        stderr
    );
    let hits = hits.lock().unwrap();
    assert_eq!(
        hits.len(),
        match mode {
            "retried" => 3,
            "capped" | "moved" => 2,
            _ => 1,
        },
        "{mode}: provider must not be reinvoked on settlement retry"
    );
    assert_eq!(hits[0]["stream"], true);
    assert!(
        hits[0]["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|message| {
                message["role"] == "user" && message["content"].to_string().contains(SECRET)
            })
    );
    Ok(())
}

fn provider_stream() -> String {
    let mut usage = json!({
        "prompt_tokens": 13, "completion_tokens": 7, "total_tokens": 99, "cost": 0.125,
        "prompt_tokens_details": {"cached_tokens": 5, "cache_write_tokens": 11},
        "completion_tokens_details": {"reasoning_tokens": 2},
    });
    usage["private"] = json!(SECRET);
    let frame = |choices, usage| json!({"id": SECRET, "object": "chat.completion.chunk", "model": SECRET, "choices": choices, "usage": usage});
    let content = frame(
        json!([{"index": 0, "delta":{"content": SECRET}, "finish_reason":"stop"}]),
        Value::Null,
    );
    let metrics = frame(json!([]), usage);
    format!("data: {content}\n\ndata: {metrics}\n\ndata: [DONE]\n\n")
}

async fn mounted(mode: &str) -> TestResult {
    let retry = mode == "enabled";
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let mut storage = storage_at(&db.url());
    storage.integrations = &["github"];
    storage.native_features |= mode == "stopped";
    let pool = &storage.pool;
    crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
    crate::fresh_schema::reconcile_scarlett_tables(pool).await?;
    units::observability_store::ensure_schema(pool).await?;
    scarlett_runtime::events::ensure_schema(pool).await?;
    sqlx::raw_sql(include_str!(
        "../../../tests/fixtures/factory-dispatch-telemetry-settlement-fixture.sql"
    ))
    .execute(pool)
    .await?;
    // Pin the generated ID in this disposable database so the preloaded
    // policy authorizes only this kickoff, including settlement retries.
    sqlx::raw_sql(
        r#"
        UPDATE scarlett_threads SET metadata = metadata::jsonb ||
            '{"factoryProjectRepositoryId":"a1000000-0000-4000-8000-000000000003"}'::jsonb
            WHERE id='fixture-session';
        CREATE FUNCTION pin_fixture_kickoff() RETURNS trigger LANGUAGE plpgsql AS $$
        BEGIN
            NEW.id := 'a1000000-0000-4000-8000-000000000009';
            RETURN NEW;
        END $$;
        CREATE TRIGGER pin_fixture_kickoff BEFORE INSERT ON factory_pending_starts
            FOR EACH ROW EXECUTE FUNCTION pin_fixture_kickoff();
    "#,
    )
    .execute(pool)
    .await?;
    units::intake_registry::seed_new_project(pool, "local", PROJECT).await?;
    if retry {
        sqlx::query(
            "ALTER TABLE scarlett_observability_events ADD CONSTRAINT reject_reasoning
            CHECK (payload->>'name' <> 'scarlett_model_output_reasoning_tokens')",
        )
        .execute(pool)
        .await?;
    }
    let (stop, shutdown) = watch::channel(false);
    let feed = Arc::default();
    let runtime = units::DispatchRuntime::new(pool.clone(), shutdown.clone());
    let app = units::router(
        storage.clone(),
        Arc::clone(&feed),
        Arc::new(Notify::new()),
        units::Original::Disabled,
        runtime.clone(),
    );
    let approved = request(
        &app,
        Method::POST,
        &format!("/web/factory/projects/{PROJECT}/decisions/{DECISION}/approve"),
        None,
    )
    .await?;
    assert_eq!(approved["decision"]["status"], "pending");
    let mut worker = JoinSet::new();
    worker.spawn(runtime.clone().run(storage.clone(), feed.clone(), shutdown));
    if mode == "capped" {
        assert_capped(pool).await?;
        stop.send(true)?;
        return join_dispatcher(&mut worker, mode).await;
    }
    if let Err(error) = provider_control("GET", "/test/wait").await {
        return Err(format!("{error}: {}", settlement_facts(pool).await?).into());
    }
    if matches!(mode, "retried" | "moved") {
        if mode == "moved" {
            assert_moved(pool).await?;
        } else {
            provider_control("POST", "/test/release").await?;
            assert_retry(pool).await?;
        }
        stop.send(true)?;
        return join_dispatcher(&mut worker, mode).await;
    }
    if mode == "stopped" {
        assert_stop_frees_the_card(pool, &app).await?;
        stop.send(true)?;
        join_dispatcher(&mut worker, mode).await?;
        const NEXT: &str = "a1000000-0000-4000-8000-00000000000b";
        sqlx::query(
            "INSERT INTO factory_deferred_decisions (id, org_id, factory_project_id, work_item_id,
                 evaluation_id, idempotency_key, causal_chain, actor, decision, status, attempts,
                 available_at, created_at, updated_at)
             SELECT $2::uuid, org_id, factory_project_id, work_item_id, evaluation_id, 'next', '[]',
                 actor, decision, 'proposed', 0, now(), now(), now()
             FROM factory_deferred_decisions WHERE id = $1::uuid",
        )
        .bind(DECISION)
        .bind(NEXT)
        .execute(pool)
        .await?;
        let next = request(
            &app,
            Method::POST,
            &format!("/web/factory/projects/{PROJECT}/decisions/{NEXT}/approve"),
            None,
        )
        .await?;
        assert_eq!(
            next["decision"]["status"], "pending",
            "a stopped run must not block the next one"
        );
        return Ok(());
    }
    for _ in 0..32 {
        runtime.wake.notify_one();
    }
    if mode == "shutdown" {
        stop.send(true)?;
    }
    provider_control("POST", "/test/release").await?;
    if retry {
        assert_replayed(pool, &app).await?;
    } else if mode == "shutdown" {
        // Drain accepted work first. A new dispatcher must pick up any decision
        // not claimed before shutdown, without replaying the provider request.
        join_dispatcher(&mut worker, mode).await?;
        assert_eq!(receipt_counts(pool).await?, (0, 0, 0));
        assert_eq!(counts(pool).await?, (2, 4));
        assert_eq!(
            sqlx::query_scalar::<_, i64>(
                "SELECT count(*) FROM scarlett.event WHERE kind='run_end' AND outcome='complete'"
            )
            .fetch_one(pool)
            .await?,
            1
        );
        let (restart_stop, restart) = watch::channel(false);
        let next = units::DispatchRuntime::new(pool.clone(), restart.clone());
        worker.spawn(next.run(storage.clone(), feed, restart));
        until(pool, SENT).await?;
        restart_stop.send(true)?;
    } else {
        until(pool, SENT).await?;
    }
    if mode != "shutdown" {
        stop.send(true)?;
    }
    join_dispatcher(&mut worker, mode).await?;
    assert_single_run_end(pool).await?;
    assert_eq!(receipt_counts(pool).await?, (0, 0, 0));
    if mode == "disabled" {
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM public.scarlett_ai_spans")
                .fetch_one(pool)
                .await?,
            0
        );
        assert!(
            !sqlx::query_scalar::<_, bool>(
                "SELECT to_regclass('public.scarlett_observability_events') IS NOT NULL"
            )
            .fetch_one(pool)
            .await?
        );
    } else {
        assert_eq!(counts(pool).await?, (2, 4));
    }
    Ok(())
}

async fn join_dispatcher(worker: &mut JoinSet<u64>, mode: &str) -> TestResult {
    timeout(LIMIT, worker.join_next())
        .await
        .map_err(|_| format!("{mode}: timed out waiting for dispatcher shutdown"))?
        .ok_or("dispatcher was not running")??;
    Ok(())
}

async fn provider_control(method: &str, path: &str) -> TestResult {
    let address = std::env::var(PROVIDER_CONTROL)?;
    let client = rig_reqwest::reqwest::Client::new();
    let response = match method {
        "GET" => timeout(LIMIT, client.get(format!("http://{address}{path}")).send())
            .await
            .map_err(|_| format!("timed out waiting for provider control GET {path}"))??,
        "POST" => timeout(LIMIT, client.post(format!("http://{address}{path}")).send())
            .await
            .map_err(|_| format!("timed out waiting for provider control POST {path}"))??,
        _ => return Err(format!("unsupported provider control method: {method}").into()),
    };
    response.error_for_status()?;
    Ok(())
}

async fn assert_single_run_end(pool: &PgPool) -> TestResult {
    let ends = sqlx::query_scalar::<_, i64>(
        "SELECT count(*) FROM factory_deferred_decisions d
         JOIN factory_pending_starts s ON s.org_id=d.org_id
           AND s.factory_project_id=d.factory_project_id
           AND s.kickoff_key='decision:' || d.id::text || ':' || d.delivery_generation::text
         JOIN factory_open_runs r ON r.kickoff_id='factory-kickoff:' || s.id::text || ':1'
           AND r.org_id=s.org_id AND r.factory_project_id=s.factory_project_id
           AND r.binding_id=s.binding_id
         JOIN scarlett.event e ON e.kind='run_end' AND e.idem_key='run:' || r.kickoff_id || ':end'
           AND e.run_id=r.kickoff_id AND e.org_id=r.org_id
           AND e.factory_project_id=r.factory_project_id
           AND e.work_item_id=r.work_item_id AND e.role=r.role AND e.attempt=1
           AND e.outcome='complete' AND (extract(epoch FROM e.at)*1000)::bigint=r.ended_at
         WHERE d.id=$1::uuid AND d.status='succeeded' AND d.delivery_generation=0
           AND d.attempts=1 AND s.status='sent' AND s.attempts=1
           AND r.end_reason='complete' AND r.ended_at IS NOT NULL AND r.closed_at=r.ended_at",
    )
    .bind(DECISION)
    .fetch_one(pool)
    .await?;
    assert_eq!(ends, 1, "dispatcher must settle the kickoff only once");
    Ok(())
}

const SENT: &str = "SELECT EXISTS (
    SELECT 1 FROM factory_deferred_decisions d
    JOIN factory_pending_starts s USING (org_id, factory_project_id)
    JOIN factory_open_runs r ON r.kickoff_id='factory-kickoff:' || s.id::text || ':1'
        AND r.org_id=s.org_id AND r.factory_project_id=s.factory_project_id AND r.binding_id=s.binding_id
    JOIN scarlett.event e ON e.kind='run_end' AND e.run_id=r.kickoff_id AND e.org_id=r.org_id
        AND e.factory_project_id=r.factory_project_id AND e.outcome='complete' AND e.attempt=1
        AND (extract(epoch FROM e.at)*1000)::bigint=r.ended_at
    WHERE d.id=$1::uuid AND d.status='succeeded' AND d.delivery_generation=0 AND d.attempts=1
        AND s.kickoff_key='decision:' || d.id::text || ':0' AND s.status='sent' AND s.attempts=1
        AND r.end_reason='complete' AND r.ended_at IS NOT NULL AND r.closed_at=r.ended_at)";

async fn until(pool: &PgPool, statement: &str) -> TestResult {
    match timeout(LIMIT, async {
        loop {
            if sqlx::query_scalar::<_, bool>(statement)
                .bind(DECISION)
                .fetch_one(pool)
                .await?
            {
                return Ok::<(), sqlx::Error>(());
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    {
        Ok(result) => Ok(result?),
        Err(_) => {
            let facts = if statement == SENT {
                format!("; settlement facts: {}", settlement_facts(pool).await?)
            } else {
                String::new()
            };
            Err(format!("timed out waiting for database predicate: {statement}{facts}").into())
        }
    }
}

async fn settlement_facts(pool: &PgPool) -> TestResult<String> {
    Ok(sqlx::query_scalar::<_, String>(
        "SELECT format(
            'decision_status=%s delivery_generation=%s decision_attempts=%s pending_status=%s pending_attempts=%s run_end_reason=%s run_ended_at=%s run_closed_at=%s run_end_events=%s completion_receipts=%s usage_receipts=%s',
            coalesce(d.status, 'missing'), coalesce(d.delivery_generation::text, 'missing'),
            coalesce(d.attempts::text, 'missing'), coalesce(s.status, 'missing'),
            coalesce(s.attempts::text, 'missing'), coalesce(r.end_reason, 'missing'),
            coalesce(r.ended_at::text, 'missing'), coalesce(r.closed_at::text, 'missing'),
            coalesce((SELECT string_agg(format('%s/%s/%s', e.outcome, e.attempt,
                (extract(epoch FROM e.at)*1000)::bigint), ',')
             FROM scarlett.event e
             WHERE e.kind='run_end' AND e.run_id='factory-kickoff:' || s.id::text || ':1'), 'missing'),
            (SELECT count(*)::text FROM scarlett.kickoff_completion c
             WHERE c.run_id='factory-kickoff:' || s.id::text || ':1'),
            (SELECT count(*)::text FROM scarlett.kickoff_completion_telemetry t
             WHERE t.run_id='factory-kickoff:' || s.id::text || ':1'))
         FROM factory_deferred_decisions d
         LEFT JOIN factory_pending_starts s ON s.org_id=d.org_id
           AND s.factory_project_id=d.factory_project_id
           AND s.kickoff_key='decision:' || d.id::text || ':0'
         LEFT JOIN factory_open_runs r ON r.kickoff_id='factory-kickoff:' || s.id::text || ':1'
           AND r.org_id=s.org_id AND r.factory_project_id=s.factory_project_id
           AND r.binding_id=s.binding_id
         WHERE d.id=$1::uuid",
    )
    .bind(DECISION)
    .fetch_optional(pool)
    .await?
    .unwrap_or_else(|| "decision=missing".to_owned()))
}

async fn receipt_counts(pool: &PgPool) -> TestResult<(i64, i64, i64)> {
    Ok(sqlx::query_as(
        "SELECT (SELECT count(*) FROM scarlett.kickoff_completion),
        (SELECT count(*) FROM scarlett.kickoff_completion_telemetry),
        (SELECT count(*) FROM scarlett.kickoff_telemetry_drain)",
    )
    .fetch_one(pool)
    .await?)
}

async fn counts(pool: &PgPool) -> TestResult<(i64, i64)> {
    Ok(sqlx::query_as(
        "SELECT (SELECT count(*) FROM public.scarlett_ai_spans),
        (SELECT count(*) FROM public.scarlett_observability_events)",
    )
    .fetch_one(pool)
    .await?)
}

async fn assert_replayed(pool: &PgPool, app: &Router) -> TestResult {
    until(pool, "SELECT EXISTS (
        SELECT 1 FROM factory_pending_starts s
        JOIN scarlett.kickoff_completion_telemetry t ON t.run_id='factory-kickoff:' || s.id::text || ':1'
          AND t.org_id=s.org_id AND t.factory_project_id=s.factory_project_id AND t.attempt=1
        JOIN scarlett.kickoff_completion r USING (run_id, at_ms)
        WHERE s.kickoff_key='decision:' || $1::uuid::text || ':0' AND s.status='pending' AND s.attempts=0)").await?;
    assert_eq!(receipt_counts(pool).await?, (1, 1, 0));
    assert_eq!(counts(pool).await?, (0, 0));
    assert_eq!(
        request(app, Method::GET, METRICS, None).await?["metrics"],
        json!([])
    );
    let (run, attempt, at, evidence): (String, i64, i64, Value) = sqlx::query_as(
        "SELECT t.run_id,t.attempt,t.at_ms,t.evidence FROM scarlett.kickoff_completion_telemetry t
         JOIN scarlett.kickoff_completion r USING(run_id, at_ms)
         JOIN public.factory_open_runs o ON o.kickoff_id=t.run_id AND o.org_id=t.org_id
           AND o.factory_project_id=t.factory_project_id AND o.ended_at IS NULL",
    )
    .fetch_one(pool)
    .await?;
    assert_eq!(attempt, 1);
    assert!(!evidence.to_string().contains(SECRET));
    let calls = evidence["calls"].as_array().unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0]["input_tokens"], 13);
    assert_eq!(calls[0]["output_tokens"], 7);
    assert_eq!(calls[0]["cache_read_tokens"], 5);
    assert_eq!(calls[0]["reasoning_tokens"], 2);
    assert_eq!(calls[0]["price"], json!({"complete":0.125}));
    let expected_stamp = calls[0]["ended_at_ms"]
        .as_i64()
        .and_then(DateTime::<Utc>::from_timestamp_millis)
        .ok_or("staged call has no valid end timestamp")?;
    sqlx::query("ALTER TABLE scarlett_observability_events DROP CONSTRAINT reject_reasoning")
        .execute(pool)
        .await?;
    until(pool, SENT).await?;
    assert_eq!(receipt_counts(pool).await?, (0, 0, 0));
    assert_eq!(counts(pool).await?, (2, 4));
    let ended: Vec<(String, i64, i64)> = sqlx::query_as(
        "SELECT run_id, attempt, (extract(epoch FROM at)*1000)::bigint
        FROM scarlett.event WHERE kind='run_end'",
    )
    .fetch_all(pool)
    .await?;
    assert_eq!(ended, [(run, attempt, at)]);
    let (trace, child) = assert_spans(pool, at, expected_stamp).await?;
    assert_metrics(app, &trace, &child, expected_stamp).await?;
    assert_aggregate(app).await
}

async fn assert_spans(
    pool: &PgPool,
    at: i64,
    expected_stamp: DateTime<Utc>,
) -> TestResult<(String, String)> {
    let spans: Vec<Value> = sqlx::query_scalar(
        r#"SELECT to_jsonb(s) FROM public.scarlett_ai_spans s ORDER BY "parentSpanId" NULLS FIRST"#,
    )
    .fetch_all(pool)
    .await?;
    let [root, child] = spans.as_slice() else {
        panic!("expected root and exactly one model call")
    };
    assert_eq!(root["spanType"], "agent_run");
    assert_eq!(child["spanType"], "model_generation");
    assert_eq!(child["parentSpanId"], root["spanId"]);
    assert_eq!(child["traceId"], root["traceId"]);
    let ended = root["endedAtZ"]
        .as_str()
        .unwrap()
        .parse::<DateTime<Utc>>()?;
    assert_eq!(ended.timestamp_millis(), at);
    let model_ended = child["endedAtZ"]
        .as_str()
        .unwrap()
        .parse::<DateTime<Utc>>()?;
    assert_eq!(
        model_ended.timestamp_micros(),
        expected_stamp.timestamp_micros()
    );
    for span in &spans {
        assert_eq!(span["organizationId"], "local");
        assert_eq!(span["userId"], "local");
        assert!(!span.to_string().contains(SECRET));
        for field in [
            "runId",
            "threadId",
            "sessionId",
            "resourceId",
            "input",
            "output",
            "metadata",
            "requestContext",
            "model",
        ] {
            assert!(span[field].is_null(), "unexpected {field}");
        }
    }
    Ok((
        root["traceId"].as_str().unwrap().to_owned(),
        child["spanId"].as_str().unwrap().to_owned(),
    ))
}

async fn assert_metrics(
    app: &Router,
    trace: &str,
    model_span: &str,
    timestamp: DateTime<Utc>,
) -> TestResult {
    assert_eq!(trace.len(), 32);
    assert!(trace.bytes().all(|byte| byte.is_ascii_hexdigit()));
    let listing = request(app, Method::GET, METRICS, None).await?;
    let samples = listing["metrics"].as_array().unwrap();
    assert_eq!(samples.len(), 4);
    let mut ids = BTreeSet::new();
    let usage_id = samples[0]["usageId"].as_str().unwrap();
    assert_eq!(usage_id, format!("{trace}:{model_span}"));
    assert_eq!(model_span.len(), 16);
    assert!(model_span.bytes().all(|byte| byte.is_ascii_hexdigit()));
    for sample in samples {
        let name = sample["name"].as_str().unwrap();
        let (value, cost) = match name {
            INPUT => (13, json!(0.125)),
            OUTPUT => (7, Value::Null),
            CACHE_READ => (5, Value::Null),
            REASONING => (2, Value::Null),
            _ => panic!("unrecognized metric {name}"),
        };
        assert!(ids.insert(sample["metricId"].as_str().unwrap()));
        assert_eq!(sample["traceId"], trace);
        assert_eq!(sample["spanId"], model_span);
        assert_eq!(sample["usageId"], usage_id);
        assert_eq!(sample["metricId"], format!("{usage_id}:{name}"));
        assert_eq!(sample["value"], value);
        assert_eq!(sample["estimatedCost"], cost);
        assert_eq!(
            sample["timestamp"]
                .as_str()
                .unwrap()
                .parse::<DateTime<Utc>>()?,
            timestamp
        );
        assert!(!sample.to_string().contains(SECRET));
        if name == INPUT {
            assert_eq!(sample["costUnit"], "USD");
            assert_eq!(sample["costMetadata"], json!({"allocation":"query_total"}));
        }
    }
    Ok(())
}

async fn assert_aggregate(app: &Router) -> TestResult {
    let now = Utc::now();
    let aggregate = request(app, Method::POST, "/api/observability/traces/aggregate", Some(json!({
        "timeRange":{"from":(now-TimeDelta::minutes(2)).to_rfc3339(),"to":(now+TimeDelta::minutes(1)).to_rfc3339()},
        "measures":["count","tokens.input.sum","tokens.output.sum","tokens.total.sum","tokens.reasoning.sum","tokens.cached.sum","cost.sum"],
    }))).await?;
    let rows = aggregate["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    for (key, value) in [
        ("count", 1.0),
        ("tokens.input.sum", 13.0),
        ("tokens.output.sum", 7.0),
        ("tokens.total.sum", 20.0),
        ("tokens.reasoning.sum", 2.0),
        ("tokens.cached.sum", 5.0),
        ("cost.sum", 0.125),
    ] {
        assert_eq!(row["measures"][key].as_f64(), Some(value), "{row}");
    }
    assert_eq!(row["cost"]["coverage"].as_f64(), Some(1.0));
    assert_eq!(row["cost"]["unit"], "USD");
    assert_eq!(aggregate["truncated"], false);
    Ok(())
}

#[test]
fn kickoff_telemetry_price_requires_one_real_total() {
    let at = Utc::now();
    let mut call = Call {
        started_at_ms: at.timestamp_millis(),
        ended_at_ms: at.timestamp_millis(),
        provider: None,
        model: None,
        input_tokens: None,
        output_tokens: None,
        cache_read_tokens: std::num::NonZeroU64::new(5),
        reasoning_tokens: None,
        price: Some(Price::Partial(0.25)),
    };
    let events = |call: &Call| {
        call.metrics()
            .map(|(name, value, price)| {
                let mut payload = json!({"name":name,"value":value});
                if let Some(price) = price {
                    price.allocate(&mut payload);
                }
                payload
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(events(&call), [json!({"name":CACHE_READ,"value":5})]);
    call.output_tokens = Some(0);
    assert_eq!(
        events(&call),
        [
            json!({"name":OUTPUT,"value":0,"estimatedCost":0.25,
        "costUnit":"USD","costMetadata":{"allocation":"query_total","error":"partial_cost"}}),
            json!({"name":CACHE_READ,"value":5})
        ]
    );
    call.price = Some(Price::Invalid);
    assert_eq!(
        events(&call)[0],
        json!({"name":OUTPUT,"value":0,
        "costMetadata":{"allocation":"query_total","error":"invalid_cost"}})
    );
    call.price = None;
    assert_eq!(events(&call)[0], json!({"name":OUTPUT,"value":0}));
}

#[test]
fn a_full_receipt_fits_its_database_row() -> TestResult {
    let at = std::time::SystemTime::now();
    let count = 9_999_999;
    let mut usage = rig_core::completion::Usage::new();
    usage.input_tokens = Some(count);
    usage.output_tokens = Some(count);
    usage.total_tokens = Some(count);
    usage.reasoning_tokens = Some(count);
    usage.cached_input_tokens = Some(count);
    usage.cache_creation_input_tokens = Some(count);
    let calls = vec![
        scarlett_runtime::providers::CompletedUsage {
            provider: None,
            model: None,
            started_at: at,
            ended_at: at,
            provider_reported_cost: None,
            billable: Default::default(),
            usage,
        };
        100
    ];
    let evidence = super::Evidence {
        calls: Vec::new(),
        interrupted_calls: (0..super::MAX_CALLS)
            .map(|_| super::InterruptedCall {
                started_at_ms: Utc::now().timestamp_millis(),
                interrupted_at_ms: Utc::now().timestamp_millis(),
                provider: Some(super::Provider::Anthropic),
                model: Some("m".repeat(32)),
                input_tokens: Some(count),
                output_tokens: Some(count),
                cache_read_tokens: std::num::NonZeroU64::new(count),
                reasoning_tokens: std::num::NonZeroU64::new(count),
                price: Some(Price::Complete(0.123_456_789_012_345_6)),
            })
            .collect(),
        incomplete: true,
        audit_only: true,
        audit_usage: super::audit_usage(&calls),
    };
    let text = serde_json::to_string(&evidence)?;
    let stored = text.len() + text.matches([',', ':']).count();
    assert!(stored <= 8192, "{stored}");
    Ok(())
}

#[test]
fn a_receipt_staged_before_the_rename_still_decodes() -> TestResult {
    let evidence: super::Evidence = serde_json::from_value(json!({"calls":[{
        "started_at_ms":1,"ended_at_ms":2,"provider":"agent_api","model":null,"input_tokens":3,
        "output_tokens":4,"cache_read_tokens":null,"reasoning_tokens":null,"price":null
    }],"incomplete":false}))?;
    assert_eq!(
        serde_json::to_value(evidence)?["calls"][0]["provider"],
        "scarlett"
    );
    Ok(())
}

async fn request(
    app: &Router,
    method: Method,
    path: &str,
    body: Option<Value>,
) -> TestResult<Value> {
    let req = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(&method)
        .uri(path)
        .header("origin", "http://localhost")
        .header(header::HOST, "localhost")
        .header("X-Scarlett-Project", PROJECT)
        .header(header::CONTENT_TYPE, "application/json")
        .body(body.map_or_else(Body::empty, |body| Body::from(body.to_string())))?;
    let response = timeout(LIMIT, app.clone().oneshot(req))
        .await
        .map_err(|_| format!("timed out waiting for HTTP {method} {path}"))??;
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 64 * 1024).await?;
    assert_eq!(
        status,
        StatusCode::OK,
        "{path}: {}",
        String::from_utf8_lossy(&bytes)
    );
    Ok(serde_json::from_slice(&bytes)?)
}
