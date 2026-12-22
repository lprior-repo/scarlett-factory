use std::{error::Error, time::Duration};

use axum::{Json, Router, http::Method, routing::post};
use sqlx::postgres::PgPoolOptions;
use tokio::{
    sync::{mpsc, watch},
    task::JoinHandle,
    time::timeout,
};

use super::super::{
    schedule_worker::{self, ScheduleWake},
    tests::{mounted_router, request},
};
use super::*;
use crate::units::factory_scarlett_api_agent_controller::test_support::storage_at;

const AGENT: &str = "schedule-test-published-agent";
const MODEL: &str = "gpt-4o-mini";
const INSTRUCTIONS: &str = "Summarize the fixture evidence for the schedule owner.";
const PROMPT: &str = "Summarize the two unexpected schedule outcomes.";
const MANUAL_PROMPT: &str = "Explain what changed after the first schedule fired.";
const WAIT: Duration = Duration::from_secs(8);
const PATH: &str = "/api/schedules/agent_nightly-check";
const TRIGGERS: &str = "/api/schedules/agent_nightly-check/triggers";
const RUN: &str = "/api/schedules/agent_nightly-check/run";
const FILLER: &str = "/api/schedules/agent_manual-filler";
const FILLER_RUN: &str = "/api/schedules/agent_manual-filler/run";

struct OwnedTask<T>(JoinHandle<T>);

impl<T> Drop for OwnedTask<T> {
    fn drop(&mut self) {
        self.0.abort();
    }
}

async fn provider() -> Result<
    (
        ScheduleWake,
        mpsc::Receiver<Value>,
        OwnedTask<std::io::Result<()>>,
    ),
    Box<dyn Error>,
> {
    provider_with_status(StatusCode::OK).await
}

async fn provider_with_status(
    status: StatusCode,
) -> Result<
    (
        ScheduleWake,
        mpsc::Receiver<Value>,
        OwnedTask<std::io::Result<()>>,
    ),
    Box<dyn Error>,
> {
    let (sent, seen) = mpsc::channel(8);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let mut wake = ScheduleWake::default();
    wake.endpoint = Some(generate::ProviderEndpointOverride {
        base: format!("http://{}/v1", listener.local_addr()?),
        key: "schedule-test-key".to_owned(),
    });
    let app = Router::new().route(
        "/v1/responses",
        post(move |Json(body): Json<Value>| {
            let sent = sent.clone();
            async move {
                sent.try_send(body).expect("capture provider call");
                (
                    status,
                    Json(json!({
                        "id":"response-schedule", "status":"completed",
                        "output":[{"type":"message","id":"message-schedule","role":"assistant",
                            "content":[{"type":"output_text","text":"Fixture answer."}]}],
                        "usage":{"input_tokens":13,"output_tokens":3,"total_tokens":16}
                    })),
                )
            }
        }),
    );
    let server = OwnedTask(tokio::spawn(
        async move { axum::serve(listener, app).await },
    ));
    Ok((wake, seen, server))
}

async fn publish(router: &Router, id: &str, publish: bool) -> Result<(), Box<dyn Error>> {
    let (status, value) = request(
        router,
        Method::POST,
        "/api/stored/agents",
        Some(json!({
            "id":id, "name":"Scheduled analysis", "instructions":INSTRUCTIONS,
            "model":{"provider":"openai","name":MODEL}, "autoPublish":publish
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{value}");
    assert_eq!(value["status"], if publish { "published" } else { "draft" });
    Ok(())
}

async fn create_once(router: &Router, slot: i64) -> Result<Value, Box<dyn Error>> {
    let (status, created) = request(
        router,
        Method::POST,
        "/api/schedules",
        Some(json!({
            "id":"Nightly Check", "agentId":AGENT, "prompt":PROMPT, "runAt":slot,
            "name":"Scheduled analysis", "metadata":{"source":"acceptance"}
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    assert_eq!(created["id"], "agent_nightly-check");
    assert_eq!(created["agentId"], AGENT);
    assert_eq!(created["prompt"], PROMPT);
    assert_eq!(created["nextFireAt"], slot);
    assert_eq!(created["metadata"], json!({"source":"acceptance"}));
    assert!(created.get(CALLER_KEY).is_none());
    Ok(created)
}

async fn read_triggers(router: &Router) -> Result<Vec<Value>, Box<dyn Error>> {
    let (status, body) = request(router, Method::GET, TRIGGERS, None).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    Ok(body["triggers"]
        .as_array()
        .ok_or("triggers are not an array")?
        .clone())
}

async fn wait_for_triggers(router: &Router, count: usize) -> Result<Vec<Value>, Box<dyn Error>> {
    timeout(WAIT, async {
        loop {
            let triggers = read_triggers(router).await?;
            if triggers.len() >= count {
                return Ok(triggers);
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await?
}

fn assert_completed(trigger: &Value, kind: &str, timestamp: i64) {
    assert_eq!(trigger["outcome"], "succeeded", "{trigger}");
    assert_eq!(trigger["triggerKind"], kind);
    assert_eq!(trigger["scheduledFireAt"], timestamp);
    assert_eq!(trigger["scheduleId"], "agent_nightly-check");
    assert_eq!(trigger["runId"], trigger["id"]);
    assert!(trigger["runId"].as_str().is_some_and(|id| !id.is_empty()));
    assert!(trigger.get("error").is_none());
    assert!(trigger.get("metadata").is_none());
}

async fn provider_prompt(seen: &mut mpsc::Receiver<Value>) -> Result<String, Box<dyn Error>> {
    let wire = timeout(WAIT, seen.recv())
        .await?
        .ok_or("model capture closed")?;
    assert_eq!(wire["model"], MODEL);
    let input = wire["input"]
        .as_array()
        .ok_or("provider input is not an array")?;
    let includes = |role: &str, expected: &str| {
        input
            .iter()
            .filter(|turn| turn["role"] == role)
            .any(|turn| {
                turn["content"] == expected
                    || turn["content"]
                        .as_array()
                        .is_some_and(|parts| parts.iter().any(|part| part["text"] == expected))
            })
    };
    assert!(
        includes("system", INSTRUCTIONS) || includes("developer", INSTRUCTIONS),
        "{wire}"
    );
    let prompt = [PROMPT, MANUAL_PROMPT]
        .into_iter()
        .find(|text| includes("user", text))
        .ok_or_else(|| format!("unexpected provider prompt in {wire}"))?;
    Ok(prompt.to_owned())
}

#[tokio::test]
async fn scheduled_agent_due_and_manual_claims_survive_worker_restart_and_generate_once_each()
-> Result<(), Box<dyn Error>> {
    let (db, router) = mounted_router().await?;
    let storage = storage_at(&db.url());
    let pool = &storage.pool;
    let (wake, mut seen, _server) = provider().await?;
    let router = router.layer(Extension(wake.clone()));
    publish(&router, AGENT, true).await?;
    let (status, created) = request(
        &router,
        Method::POST,
        "/api/schedules",
        Some(json!({
            "id":"Nightly Check", "agentId":AGENT, "prompt":PROMPT,
            "cron":"* * * * *", "timezone":"UTC"
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let slot = created["nextFireAt"]
        .as_i64()
        .ok_or("recurring slot missing")?;
    assert!(!schedule_worker::tick(pool, slot - 1).await?);
    let (first, second) = tokio::join!(
        schedule_worker::tick(pool, slot),
        schedule_worker::tick(pool, slot)
    );
    assert_ne!(first?, second?);
    let (status, after_due) = request(&router, Method::GET, PATH, None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(after_due["status"], "active");
    assert_eq!(after_due["lastFireAt"], slot);
    assert_eq!(after_due["nextFireAt"], slot + 60_000);
    assert!(read_triggers(&router).await?.is_empty());

    let (status, updated) = request(
        &router,
        Method::PATCH,
        PATH,
        Some(json!({"prompt":MANUAL_PROMPT})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(updated["prompt"], MANUAL_PROMPT);
    let (status, manual) = request(&router, Method::POST, RUN, None).await?;
    assert_eq!(status, StatusCode::OK, "{manual}");
    assert_eq!(manual["scheduleId"], "agent_nightly-check");
    assert_ne!(manual["claimId"], after_due["lastRunId"]);
    assert_eq!(request(&router, Method::GET, PATH, None).await?.1, updated);
    assert!(seen.try_recv().is_err());
    let (stop, stopped) = watch::channel(false);
    let (stop_other, stopped_other) = watch::channel(false);
    let mut worker = OwnedTask(tokio::spawn(schedule_worker::run(
        storage_at(&db.url()),
        stopped,
        wake.clone(),
    )));
    let mut other = OwnedTask(tokio::spawn(schedule_worker::run(
        storage_at(&db.url()),
        stopped_other,
        wake,
    )));
    let mut prompts = [
        provider_prompt(&mut seen).await?,
        provider_prompt(&mut seen).await?,
    ];
    prompts.sort_unstable();
    assert_eq!(
        prompts.each_ref().map(String::as_str),
        [MANUAL_PROMPT, PROMPT]
    );
    let triggers = wait_for_triggers(&router, 2).await?;
    stop.send_replace(true);
    stop_other.send_replace(true);
    assert_eq!(
        timeout(WAIT, &mut worker.0).await?? + timeout(WAIT, &mut other.0).await??,
        2
    );
    let due = triggers
        .iter()
        .find(|t| t["id"] == after_due["lastRunId"])
        .ok_or("due trigger missing")?;
    let manual_trigger = triggers
        .iter()
        .find(|t| t["id"] == manual["claimId"])
        .ok_or("manual trigger missing")?;
    assert_completed(due, "schedule-fire", slot);
    assert_completed(
        manual_trigger,
        "manual",
        manual["scheduledFireAt"]
            .as_i64()
            .ok_or("manual time missing")?,
    );
    assert!(!schedule_worker::tick(pool, slot + 59_999).await?);
    assert!(seen.try_recv().is_err());
    assert_eq!(read_triggers(&router).await?.len(), 2);
    Ok(())
}

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

async fn take_claim(pool: &PgPool) -> TestResult<Option<Claim>> {
    let (claim, _) = take(pool).await?;
    Ok(claim)
}

#[tokio::test]
async fn scheduled_agent_worker_recovers_stale_claim_before_dispatching_pending_work() -> TestResult
{
    let (db, _router) = mounted_router().await?;
    let storage = storage_at(&db.url());
    let pool = &storage.pool;
    let stale = Claim {
        id: "stale-running".to_owned(),
        target: Some(sqlx::types::Json(
            json!({"type":"agent","agentId":AGENT,"prompt":PROMPT}),
        )),
    };
    let schedule_id = "agent_recovery-fixture";
    let age = 130_000_i64;
    let outcome = "native-agent-running";
    let claim = &stale;
    sqlx::query(r#"
            INSERT INTO public.scarlett_schedule_triggers
                (id, schedule_id, scheduled_fire_at, actual_fire_at, outcome, trigger_kind, metadata)
            VALUES ($1,$2,0,(extract(epoch FROM transaction_timestamp()) * 1000)::bigint - $3,$4,'manual',$5)
        "#)
        .bind(&claim.id)
        .bind(schedule_id)
        .bind(age)
        .bind(outcome)
        .bind(&claim.target)
        .execute(pool)
        .await?;

    assert!(
        settle_one(&storage, None).await?,
        "recovery was not reported as work"
    );
    let recovered: (String, String, Option<String>, Option<Value>) = sqlx::query_as(
        "SELECT outcome, error, run_id, metadata FROM public.scarlett_schedule_triggers WHERE id=$1",
    )
    .bind(&stale.id)
    .fetch_one(pool)
    .await?;
    assert_eq!(recovered.0, "failed");
    assert_eq!(
        recovered.1,
        "Scheduled agent worker stopped; provider outcome is unknown"
    );
    assert_eq!(recovered.2, None);
    assert_eq!(recovered.3, None);
    Ok(())
}

async fn outstanding(pool: &PgPool) -> sqlx::Result<(i64, i64, i64)> {
    sqlx::query_as(
        r#"
        SELECT count(*) FILTER (WHERE outcome='native-agent-pending'),
               count(*) FILTER (WHERE outcome='native-agent-running'),
               count(*) FILTER (WHERE outcome='native-agent-detached-running')
        FROM public.scarlett_schedule_triggers
    "#,
    )
    .fetch_one(pool)
    .await
}

async fn waiting_backend(pool: &PgPool, blocker: i32) -> TestResult<i32> {
    Ok(timeout(WAIT, async {
        loop {
            let waiter = sqlx::query_scalar::<_, i32>(
                r#"
                SELECT pid FROM pg_stat_activity
                WHERE datname=current_database() AND $1=ANY(pg_blocking_pids(pid))
            "#,
            )
            .bind(blocker)
            .fetch_optional(pool)
            .await?;
            if let Some(pid) = waiter {
                return Ok::<_, sqlx::Error>(pid);
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await??)
}

async fn race_for_last_slot(pool: &PgPool, router: &Router, slot: i64) -> TestResult {
    sqlx::raw_sql(
        r#"
        CREATE FUNCTION hold_manual_claim() RETURNS trigger LANGUAGE plpgsql AS $$
        BEGIN
            PERFORM pg_advisory_xact_lock(813, 49);
            RETURN NEW;
        END; $$;
        CREATE TRIGGER hold_manual_claim AFTER INSERT ON public.scarlett_schedule_triggers
        FOR EACH ROW WHEN (NEW.trigger_kind = 'manual') EXECUTE FUNCTION hold_manual_claim();
    "#,
    )
    .execute(pool)
    .await?;
    let mut gate = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(813, 49)")
        .execute(&mut *gate)
        .await?;
    let gate_pid = sqlx::query_scalar::<_, i32>("SELECT pg_backend_pid()")
        .fetch_one(&mut *gate)
        .await?;
    let manual = request(router, Method::POST, FILLER_RUN, None);
    let due = schedule_worker::tick(pool, slot);
    tokio::pin!(manual, due);
    let manual_pid = tokio::select! {
        result = &mut manual => return Err(format!("manual claim did not wait after insert: {result:?}").into()),
        pid = waiting_backend(pool, gate_pid) => pid?,
    };
    tokio::select! {
        result = &mut due => return Err(format!("due admission did not wait on a different schedule's claim: {result:?}").into()),
        pid = waiting_backend(pool, manual_pid) => { pid?; }
    }
    gate.commit().await?;
    let (manual, due) = timeout(WAIT, async { tokio::join!(manual, due) }).await?;
    assert_eq!(manual?.0, StatusCode::OK);
    assert!(due?);
    Ok(())
}

#[tokio::test]
async fn scheduled_agent_admission_serializes_across_schedules_and_recovers() -> TestResult {
    let (db, router) = mounted_router().await?;
    let storage = storage_at(&db.url());
    let pool = &storage.pool;
    publish(&router, AGENT, true).await?;
    let (status, schedule) = request(&router, Method::POST, "/api/schedules", Some(json!({
        "id":"Nightly Check", "agentId":AGENT, "prompt":PROMPT, "cron":"* * * * *", "timezone":"UTC"
    }))).await?;
    assert_eq!(status, StatusCode::CREATED, "{schedule}");
    let slot = schedule["nextFireAt"]
        .as_i64()
        .ok_or("first slot missing")?;
    let (status, filler) = request(
        &router,
        Method::POST,
        "/api/schedules",
        Some(json!({
            "id":"Manual Filler", "agentId":AGENT, "prompt":PROMPT, "runAt":slot + 3_600_000
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::CREATED, "{filler}");
    for _ in 0..31 {
        assert_eq!(
            request(&router, Method::POST, FILLER_RUN, None).await?.0,
            StatusCode::OK
        );
    }
    let running = take_claim(pool)
        .await?
        .ok_or("worker did not reserve a claim")?;
    assert_eq!(outstanding(pool).await?, (30, 1, 0));
    let due_pool = PgPoolOptions::new()
        .after_connect(|conn, _| {
            Box::pin(async move {
                sqlx::query("SET default_transaction_isolation = 'repeatable read'")
                    .execute(conn)
                    .await?;
                Ok(())
            })
        })
        .connect(&db.url())
        .await?;
    race_for_last_slot(&due_pool, &router, slot).await?;
    assert_eq!(outstanding(pool).await?, (31, 1, 0));
    assert_eq!(
        request(&router, Method::POST, FILLER_RUN, None).await?,
        (
            StatusCode::TOO_MANY_REQUESTS,
            json!({"error":"Scheduled agent queue is full"})
        )
    );
    assert_eq!(request(&router, Method::GET, FILLER, None).await?.1, filler);
    let (status, history) =
        request(&router, Method::GET, &format!("{FILLER}/triggers"), None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        history["triggers"],
        json!([]),
        "rejected manual run wrote history"
    );

    let (status, advanced) = request(&router, Method::GET, PATH, None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(advanced["nextFireAt"], slot + 60_000);
    assert_eq!(advanced["lastFireAt"], slot);
    assert!(advanced.get("lastRunId").is_none());
    assert!(!schedule_worker::tick(pool, slot).await?);
    let failures = read_triggers(&router).await?;
    assert_eq!(failures.len(), 1);
    assert_eq!(failures[0]["outcome"], "failed");
    assert_eq!(failures[0]["error"], "Scheduled agent queue is full");
    assert_eq!(failures[0]["triggerKind"], "schedule-fire");
    assert_eq!(failures[0]["scheduledFireAt"], slot);
    assert_eq!(failures[0]["runId"], Value::Null);
    assert!(failures[0].get("metadata").is_none());

    let (wake, mut seen, _server) = provider().await?;
    let result = execute(&storage, &running, wake.endpoint.as_ref()).await;
    assert_eq!(result.as_deref(), Ok(running.id.as_str()));
    assert_eq!(provider_prompt(&mut seen).await?, PROMPT);
    finish(pool, &running, result).await?;
    assert_eq!(outstanding(pool).await?, (31, 0, 0));
    assert_eq!(
        request(&router, Method::POST, FILLER_RUN, None).await?.0,
        StatusCode::OK
    );
    assert_eq!(outstanding(pool).await?, (32, 0, 0));

    assert!(settle_one(&storage, wake.endpoint.as_ref()).await?);
    assert_eq!(provider_prompt(&mut seen).await?, PROMPT);
    assert!(schedule_worker::tick(&due_pool, slot + 60_000).await?);
    assert_eq!(outstanding(pool).await?, (32, 0, 0));
    let (_, resumed) = request(&router, Method::GET, PATH, None).await?;
    assert_eq!(resumed["lastFireAt"], slot + 60_000);
    let claim_id = resumed["lastRunId"]
        .as_str()
        .ok_or("recovered due claim missing")?;
    let outcome: String =
        sqlx::query_scalar("SELECT outcome FROM public.scarlett_schedule_triggers WHERE id=$1")
            .bind(claim_id)
            .fetch_one(pool)
            .await?;
    assert_eq!(outcome, "native-agent-pending");
    assert_eq!(read_triggers(&router).await?, failures);
    Ok(())
}

#[tokio::test]
async fn scheduled_agent_pause_keeps_claims_and_delete_releases_only_cancelled_or_finished_work()
-> TestResult {
    let (db, router) = mounted_router().await?;
    let storage = storage_at(&db.url());
    let pool = &storage.pool;
    publish(&router, AGENT, true).await?;
    let slot = Utc::now().timestamp_millis() + 60_000;
    create_once(&router, slot).await?;
    for _ in 0..3 {
        assert_eq!(
            request(&router, Method::POST, RUN, None).await?.0,
            StatusCode::OK
        );
    }
    let (status, paused) = request(&router, Method::POST, &format!("{PATH}/pause"), None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(paused["status"], "paused");
    assert!(!schedule_worker::tick(pool, slot).await?);
    let finished = take_claim(pool)
        .await?
        .ok_or("pause discarded admitted work")?;
    let abandoned = take_claim(pool)
        .await?
        .ok_or("second admitted claim missing")?;
    assert_eq!(outstanding(pool).await?, (1, 2, 0));
    assert_eq!(
        request(&router, Method::DELETE, PATH, None).await?.0,
        StatusCode::OK
    );
    assert_eq!(
        request(&router, Method::POST, RUN, None).await?.0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(outstanding(pool).await?, (0, 0, 2));
    assert!(
        take_claim(pool).await?.is_none(),
        "deleted pending work was dispatched"
    );

    create_once(&router, Utc::now().timestamp_millis() + 60_000).await?;
    for _ in 0..30 {
        assert_eq!(
            request(&router, Method::POST, RUN, None).await?.0,
            StatusCode::OK
        );
    }
    assert_eq!(
        request(&router, Method::POST, RUN, None).await?.0,
        StatusCode::TOO_MANY_REQUESTS
    );
    finish(pool, &finished, Ok(finished.id.clone())).await?;
    assert_eq!(outstanding(pool).await?, (30, 0, 1));
    assert_eq!(
        request(&router, Method::POST, RUN, None).await?.0,
        StatusCode::OK
    );
    sqlx::query("UPDATE public.scarlett_schedule_triggers SET actual_fire_at=actual_fire_at-130000 WHERE id=$1")
        .bind(&abandoned.id).execute(pool).await?;
    let replacement = take_claim(pool)
        .await?
        .ok_or("new pending work was not claimed")?;
    assert_ne!(
        replacement.id, abandoned.id,
        "deleted running work was replayed"
    );
    assert_eq!(outstanding(pool).await?, (30, 1, 0));
    assert_eq!(
        request(&router, Method::POST, RUN, None).await?.0,
        StatusCode::OK
    );
    assert!(
        read_triggers(&router).await?.is_empty(),
        "deleted history reappeared"
    );
    Ok(())
}

#[tokio::test]
async fn scheduled_agent_prompt_limit_uses_utf8_bytes_at_create_and_update() -> TestResult {
    let (_db, router) = mounted_router().await?;
    publish(&router, AGENT, true).await?;
    let max = "é".repeat(8192);
    let oversized = format!("{max}x");
    let slot = Utc::now().timestamp_millis() + 60_000;
    let (status, rejected) = request(
        &router,
        Method::POST,
        "/api/schedules",
        Some(json!({
            "id":"Nightly Check", "agentId":AGENT, "prompt":oversized, "runAt":slot
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(rejected["issues"][0]["field"], "prompt");
    assert_eq!(
        request(&router, Method::GET, PATH, None).await?.0,
        StatusCode::NOT_FOUND
    );
    create_once(&router, slot).await?;
    let (status, accepted) =
        request(&router, Method::PATCH, PATH, Some(json!({"prompt":max}))).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(accepted["prompt"], max);
    assert_eq!(
        request(
            &router,
            Method::PATCH,
            PATH,
            Some(json!({"prompt":oversized}))
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(request(&router, Method::GET, PATH, None).await?.1, accepted);
    Ok(())
}

#[tokio::test]
async fn scheduled_agent_claim_and_cursor_commit_together_and_manual_keeps_cursor()
-> Result<(), Box<dyn Error>> {
    let (db, router) = mounted_router().await?;
    let storage = storage_at(&db.url());
    let pool = &storage.pool;
    publish(&router, AGENT, true).await?;
    let slot = Utc::now().timestamp_millis() + 60_000;
    let created = create_once(&router, slot).await?;
    db.apply("ALTER TABLE public.scarlett_schedule_triggers ADD CONSTRAINT reject_claim CHECK (outcome <> 'native-agent-pending');").await?;
    assert!(matches!(
        schedule_worker::tick(pool, slot).await,
        Err(schedule_worker::TickError::Store(_))
    ));
    assert_eq!(
        request(&router, Method::POST, RUN, None).await?.0,
        StatusCode::INTERNAL_SERVER_ERROR
    );
    assert_eq!(request(&router, Method::GET, PATH, None).await?.1, created);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM public.scarlett_schedule_triggers")
            .fetch_one(pool)
            .await?,
        0
    );
    db.apply("ALTER TABLE public.scarlett_schedule_triggers DROP CONSTRAINT reject_claim;")
        .await?;
    db.apply("ALTER TABLE public.scarlett_schedules ADD CONSTRAINT reject_completion CHECK (status <> 'completed');").await?;
    assert!(matches!(
        schedule_worker::tick(pool, slot).await,
        Err(schedule_worker::TickError::Store(_))
    ));
    assert_eq!(request(&router, Method::GET, PATH, None).await?.1, created);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM public.scarlett_schedule_triggers")
            .fetch_one(pool)
            .await?,
        0
    );
    db.apply("ALTER TABLE public.scarlett_schedules DROP CONSTRAINT reject_completion;")
        .await?;
    assert_eq!(
        request(&router, Method::POST, RUN, None).await?.0,
        StatusCode::OK
    );
    assert_eq!(request(&router, Method::GET, PATH, None).await?.1, created);
    assert!(schedule_worker::tick(pool, slot).await?);
    assert!(!schedule_worker::tick(pool, slot).await?);
    assert_eq!(sqlx::query_scalar::<_, i64>("SELECT count(*) FROM public.scarlett_schedule_triggers WHERE outcome='native-agent-pending'").fetch_one(pool).await?, 2);
    Ok(())
}

#[tokio::test]
async fn scheduled_agent_never_dispatches_an_unpublished_or_foreign_private_agent()
-> Result<(), Box<dyn Error>> {
    let (db, router) = mounted_router().await?;
    let storage = storage_at(&db.url());
    let pool = &storage.pool;
    publish(&router, AGENT, true).await?;
    publish(&router, "draft-agent", false).await?;
    let slot = Utc::now().timestamp_millis() + 60_000;
    let created = create_once(&router, slot).await?;
    let (wake, mut seen, _server) = provider().await?;
    let (status, result) = request(
        &router,
        Method::POST,
        "/api/schedules",
        Some(json!({
            "id":"never-written", "agentId":AGENT, "prompt":PROMPT, "runAt":slot,
            "threadId":"another-thread", "resourceId":"another-resource"
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_IMPLEMENTED, "{result}");
    db.apply("UPDATE public.scarlett_agents SET \"authorId\"='other-owner' WHERE id='schedule-test-published-agent';").await?;
    for (agent, status) in [
        (AGENT, StatusCode::NOT_FOUND),
        ("draft-agent", StatusCode::NOT_FOUND),
        ("missing-agent", StatusCode::NOT_FOUND),
        ("code-agent", StatusCode::NOT_IMPLEMENTED),
    ] {
        let (actual, result) = request(
            &router,
            Method::POST,
            "/api/schedules",
            Some(json!({
                "id":"never-written", "agentId":agent, "prompt":PROMPT, "runAt":slot
            })),
        )
        .await?;
        assert_eq!(actual, status, "{result}");
    }
    assert_eq!(
        request(
            &router,
            Method::GET,
            "/api/schedules/agent_never-written",
            None
        )
        .await?
        .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(request(&router, Method::GET, PATH, None).await?.1, created);
    assert!(schedule_worker::tick(pool, slot).await?);
    assert!(settle_one(&storage, wake.endpoint.as_ref()).await?);
    assert!(!settle_one(&storage, wake.endpoint.as_ref()).await?);
    let triggers = read_triggers(&router).await?;
    assert_eq!(triggers.len(), 1);
    assert_eq!(triggers[0]["outcome"], "failed");
    assert_eq!(
        triggers[0]["error"],
        "Scheduled agent is no longer available to its owner"
    );
    assert_eq!(triggers[0]["runId"], Value::Null);
    assert!(seen.try_recv().is_err());
    Ok(())
}

#[tokio::test]
async fn scheduled_agent_uses_the_native_resolver_for_persisted_default_options()
-> Result<(), Box<dyn Error>> {
    let (db, router) = mounted_router().await?;
    let storage = storage_at(&db.url());
    let (wake, mut seen, _server) = provider().await?;
    publish(&router, AGENT, true).await?;
    let version_id: String =
        sqlx::query_scalar(r#"SELECT "activeVersionId" FROM public.scarlett_agents WHERE id=$1"#)
            .bind(AGENT)
            .fetch_one(&storage.pool)
            .await?;
    sqlx::query(r#"UPDATE public.scarlett_agent_versions SET "defaultOptions"=$1 WHERE id=$2"#)
        .bind(json!({"toolChoice":"none","maxSteps":1}))
        .bind(&version_id)
        .execute(&storage.pool)
        .await?;
    let slot = Utc::now().timestamp_millis() + 60_000;
    let (status, unsupported) = request(
        &router,
        Method::POST,
        "/api/schedules",
        Some(json!({
            "id":"unsupported-policy", "agentId":AGENT, "prompt":PROMPT, "runAt":slot
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_IMPLEMENTED, "{unsupported}");
    assert_eq!(
        request(
            &router,
            Method::GET,
            "/api/schedules/agent_unsupported-policy",
            None
        )
        .await?
        .0,
        StatusCode::NOT_FOUND
    );
    sqlx::query(r#"UPDATE public.scarlett_agent_versions SET "defaultOptions"=$1 WHERE id=$2"#)
        .bind(json!({"toolChoice":"none"}))
        .bind(version_id)
        .execute(&storage.pool)
        .await?;
    create_once(&router, slot).await?;
    assert!(schedule_worker::tick(&storage.pool, slot).await?);
    assert!(settle_one(&storage, wake.endpoint.as_ref()).await?);
    let wire = timeout(WAIT, seen.recv())
        .await?
        .ok_or("model capture closed")?;
    assert_eq!(wire["model"], MODEL);
    assert_eq!(wire["tool_choice"], "none", "{wire}");
    assert!(wire.get("tools").is_none(), "{wire}");
    let input = wire["input"]
        .as_array()
        .ok_or("provider input is not an array")?;
    assert!(
        input.iter().any(|turn| {
            (turn["role"] == "system" || turn["role"] == "developer")
                && (turn["content"] == INSTRUCTIONS
                    || turn["content"]
                        .as_array()
                        .is_some_and(|parts| parts.iter().any(|part| part["text"] == INSTRUCTIONS)))
        }),
        "{wire}"
    );
    assert!(
        input.iter().any(|turn| {
            turn["role"] == "user"
                && (turn["content"] == PROMPT
                    || turn["content"]
                        .as_array()
                        .is_some_and(|parts| parts.iter().any(|part| part["text"] == PROMPT)))
        }),
        "{wire}"
    );
    let triggers = read_triggers(&router).await?;
    assert_eq!(triggers.len(), 1);
    assert_eq!(triggers[0]["outcome"], "succeeded");
    assert_eq!(triggers[0]["runId"], triggers[0]["id"]);
    assert_eq!(triggers[0]["scheduledFireAt"], slot);
    assert!(!schedule_worker::tick(&storage.pool, slot).await?);
    assert!(!settle_one(&storage, wake.endpoint.as_ref()).await?);
    Ok(())
}

#[tokio::test]
async fn scheduled_agent_provider_error_records_failure_without_refiring()
-> Result<(), Box<dyn Error>> {
    let (db, router) = mounted_router().await?;
    let storage = storage_at(&db.url());
    let (wake, mut seen, _server) = provider_with_status(StatusCode::BAD_REQUEST).await?;
    publish(&router, AGENT, true).await?;
    let slot = Utc::now().timestamp_millis() + 60_000;
    create_once(&router, slot).await?;
    assert!(schedule_worker::tick(&storage.pool, slot).await?);
    assert!(settle_one(&storage, wake.endpoint.as_ref()).await?);
    assert_eq!(provider_prompt(&mut seen).await?, PROMPT);
    assert!(!schedule_worker::tick(&storage.pool, slot).await?);
    assert!(!settle_one(&storage, wake.endpoint.as_ref()).await?);
    let triggers = read_triggers(&router).await?;
    assert_eq!(triggers.len(), 1);
    assert_eq!(triggers[0]["triggerKind"], "schedule-fire");
    assert_eq!(triggers[0]["scheduledFireAt"], slot);
    assert_eq!(triggers[0]["outcome"], "failed");
    assert_eq!(triggers[0]["error"], "Scheduled agent generation failed");
    assert_eq!(triggers[0]["runId"], Value::Null);
    assert!(seen.try_recv().is_err());
    Ok(())
}

#[tokio::test]
async fn scheduled_agent_worker_does_not_replay_an_abandoned_execution()
-> Result<(), Box<dyn Error>> {
    let (db, router) = mounted_router().await?;
    let storage = storage_at(&db.url());
    let (wake, mut seen, _server) = provider().await?;
    publish(&router, AGENT, true).await?;
    create_once(&router, Utc::now().timestamp_millis() + 60_000).await?;
    let (status, manual) = request(&router, Method::POST, RUN, None).await?;
    assert_eq!(status, StatusCode::OK, "{manual}");
    let claimed = take_claim(&storage.pool)
        .await?
        .ok_or("worker did not take claim")?;
    assert_eq!(manual["claimId"], claimed.id);
    assert!(take_claim(&storage.pool).await?.is_none());
    assert!(read_triggers(&router).await?.is_empty());
    sqlx::query("UPDATE public.scarlett_schedule_triggers SET actual_fire_at=actual_fire_at-130000 WHERE id=$1")
        .bind(claimed.id).execute(&storage.pool).await?;
    assert!(settle_one(&storage, wake.endpoint.as_ref()).await?);
    assert!(!settle_one(&storage, wake.endpoint.as_ref()).await?);
    let triggers = read_triggers(&router).await?;
    assert_eq!(triggers.len(), 1);
    assert_eq!(triggers[0]["id"], manual["claimId"]);
    assert_eq!(triggers[0]["outcome"], "failed");
    assert_eq!(
        triggers[0]["error"],
        "Scheduled agent worker stopped; provider outcome is unknown"
    );
    assert!(seen.try_recv().is_err());
    Ok(())
}

#[tokio::test]
async fn scheduled_agent_claims_do_not_execute_as_another_schedule_owner()
-> Result<(), Box<dyn Error>> {
    let (db, router) = mounted_router().await?;
    let storage = storage_at(&db.url());
    let (wake, mut seen, _server) = provider().await?;
    publish(&router, AGENT, true).await?;
    let slot = Utc::now().timestamp_millis() + 60_000;
    create_once(&router, slot).await?;
    db.apply(r#"
        UPDATE public.scarlett_schedules SET target=jsonb_set(target, '{nativeScheduleCaller,orgId}', '"foreign-org"')
        WHERE id='agent_nightly-check';
    "#).await?;
    for (method, path) in [
        (Method::GET, PATH),
        (Method::POST, RUN),
        (Method::POST, "/api/schedules/agent_nightly-check/pause"),
        (Method::DELETE, PATH),
    ] {
        assert_eq!(
            request(&router, method, path, None).await?.0,
            StatusCode::NOT_FOUND
        );
    }
    assert_eq!(
        request(&router, Method::GET, "/api/schedules", None)
            .await?
            .1["schedules"],
        json!([])
    );
    assert!(schedule_worker::tick(&storage.pool, slot).await?);
    assert!(settle_one(&storage, wake.endpoint.as_ref()).await?);
    let (status, hidden_triggers) = request(&router, Method::GET, TRIGGERS, None).await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{hidden_triggers}");
    assert!(seen.try_recv().is_err());
    let outcome: (String, String, String) =
        sqlx::query_as("SELECT outcome, error, trigger_kind FROM public.scarlett_schedule_triggers")
            .fetch_one(&storage.pool)
            .await?;
    assert_eq!(
        outcome,
        (
            "failed".into(),
            "Scheduled agent owner is not authorized".into(),
            "schedule-fire".into()
        )
    );
    Ok(())
}
