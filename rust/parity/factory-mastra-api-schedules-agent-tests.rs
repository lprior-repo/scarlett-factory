use std::{error::Error, sync::Arc, time::Duration};

use axum::{Json, Router, http::Method, routing::post};
use tokio::{sync::{mpsc, watch}, task::JoinHandle, time::timeout};

use super::*;
use super::super::{
    schedule_worker::{self, ScheduleWake},
    tests::{mounted_router, request},
};
use crate::units::factory_mastra_api_agent_controller::test_support::storage_at;

const AGENT: &str = "schedule-test-published-agent";
const MODEL: &str = "gpt-4o-mini";
const INSTRUCTIONS: &str = "Summarize the fixture evidence for the schedule owner.";
const PROMPT: &str = "Summarize the two unexpected schedule outcomes.";
const MANUAL_PROMPT: &str = "Explain what changed after the first schedule fired.";
const WAIT: Duration = Duration::from_secs(8);
const PATH: &str = "/api/schedules/agent_nightly-check";
const TRIGGERS: &str = "/api/schedules/agent_nightly-check/triggers";
const RUN: &str = "/api/schedules/agent_nightly-check/run";

struct OwnedTask<T>(JoinHandle<T>);

impl<T> Drop for OwnedTask<T> {
    fn drop(&mut self) {
        self.0.abort();
    }
}

async fn provider() -> Result<(ScheduleWake, mpsc::Receiver<Value>, OwnedTask<std::io::Result<()>>), Box<dyn Error>> {
    provider_with_status(StatusCode::OK).await
}

async fn provider_with_status(status: StatusCode) -> Result<(ScheduleWake, mpsc::Receiver<Value>, OwnedTask<std::io::Result<()>>), Box<dyn Error>> {
    let (sent, seen) = mpsc::channel(8);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let mut wake = ScheduleWake::default();
    wake.endpoint = Some(generate::ProviderEndpointOverride {
        base: format!("http://{}/v1", listener.local_addr()?),
        key: "schedule-test-key".to_owned(),
    });
    let app = Router::new().route("/v1/responses", post(move |Json(body): Json<Value>| {
        let sent = sent.clone();
        async move {
            sent.try_send(body).expect("capture provider call");
            (status, Json(json!({
                "id":"response-schedule", "status":"completed",
                "output":[{"type":"message","id":"message-schedule","role":"assistant",
                    "content":[{"type":"output_text","text":"Fixture answer."}]}],
                "usage":{"input_tokens":13,"output_tokens":3,"total_tokens":16}
            })))
        }
    }));
    let server = OwnedTask(tokio::spawn(async move { axum::serve(listener, app).await }));
    Ok((wake, seen, server))
}

async fn publish(router: &Router, id: &str, publish: bool) -> Result<(), Box<dyn Error>> {
    let (status, value) = request(router, Method::POST, "/api/stored/agents", Some(json!({
        "id":id, "name":"Scheduled analysis", "instructions":INSTRUCTIONS,
        "model":{"provider":"openai","name":MODEL}, "autoPublish":publish
    }))).await?;
    assert_eq!(status, StatusCode::OK, "{value}");
    assert_eq!(value["status"], if publish { "published" } else { "draft" });
    Ok(())
}

async fn create_once(router: &Router, slot: i64) -> Result<Value, Box<dyn Error>> {
    let (status, created) = request(router, Method::POST, "/api/schedules", Some(json!({
        "id":"Nightly Check", "agentId":AGENT, "prompt":PROMPT, "runAt":slot,
        "name":"Scheduled analysis", "metadata":{"source":"acceptance"}
    }))).await?;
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
    Ok(body["triggers"].as_array().ok_or("triggers are not an array")?.clone())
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
    }).await?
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
    let wire = timeout(WAIT, seen.recv()).await?.ok_or("model capture closed")?;
    assert_eq!(wire["model"], MODEL);
    let input = wire["input"].as_array().ok_or("provider input is not an array")?;
    let includes = |role: &str, expected: &str| {
        input.iter().filter(|turn| turn["role"] == role).any(|turn| {
            turn["content"] == expected || turn["content"].as_array().is_some_and(|parts| {
                parts.iter().any(|part| part["text"] == expected)
            })
        })
    };
    assert!(includes("system", INSTRUCTIONS) || includes("developer", INSTRUCTIONS), "{wire}");
    let prompt = [PROMPT, MANUAL_PROMPT].into_iter().find(|text| includes("user", text))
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
    let (status, created) = request(&router, Method::POST, "/api/schedules", Some(json!({
        "id":"Nightly Check", "agentId":AGENT, "prompt":PROMPT,
        "cron":"* * * * *", "timezone":"UTC"
    }))).await?;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let slot = created["nextFireAt"].as_i64().ok_or("recurring slot missing")?;
    assert!(!schedule_worker::tick(pool, slot - 1).await?);
    let (first, second) = tokio::join!(schedule_worker::tick(pool, slot), schedule_worker::tick(pool, slot));
    assert_ne!(first?, second?);
    let (status, after_due) = request(&router, Method::GET, PATH, None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(after_due["status"], "active");
    assert_eq!(after_due["lastFireAt"], slot);
    assert_eq!(after_due["nextFireAt"], slot + 60_000);
    assert!(read_triggers(&router).await?.is_empty());

    let (status, updated) = request(&router, Method::PATCH, PATH, Some(json!({"prompt":MANUAL_PROMPT}))).await?;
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
    let mut worker = OwnedTask(tokio::spawn(schedule_worker::run(storage_at(&db.url()), stopped, wake.clone())));
    let mut other = OwnedTask(tokio::spawn(schedule_worker::run(storage_at(&db.url()), stopped_other, wake)));
    let mut prompts = [provider_prompt(&mut seen).await?, provider_prompt(&mut seen).await?];
    prompts.sort_unstable();
    assert_eq!(prompts.each_ref().map(String::as_str), [MANUAL_PROMPT, PROMPT]);
    let triggers = wait_for_triggers(&router, 2).await?;
    stop.send_replace(true);
    stop_other.send_replace(true);
    assert_eq!(timeout(WAIT, &mut worker.0).await?? + timeout(WAIT, &mut other.0).await??, 2);
    let due = triggers.iter().find(|t| t["id"] == after_due["lastRunId"]).ok_or("due trigger missing")?;
    let manual_trigger = triggers.iter().find(|t| t["id"] == manual["claimId"]).ok_or("manual trigger missing")?;
    assert_completed(due, "schedule-fire", slot);
    assert_completed(manual_trigger, "manual", manual["scheduledFireAt"].as_i64().ok_or("manual time missing")?);
    assert!(!schedule_worker::tick(pool, slot + 59_999).await?);
    assert!(seen.try_recv().is_err());
    assert_eq!(read_triggers(&router).await?.len(), 2);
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
    db.apply("ALTER TABLE public.mastra_schedule_triggers ADD CONSTRAINT reject_claim CHECK (outcome <> 'native-agent-pending');").await?;
    assert!(matches!(schedule_worker::tick(pool, slot).await, Err(schedule_worker::TickError::Store(_))));
    assert_eq!(request(&router, Method::POST, RUN, None).await?.0, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(request(&router, Method::GET, PATH, None).await?.1, created);
    assert_eq!(sqlx::query_scalar::<_, i64>("SELECT count(*) FROM public.mastra_schedule_triggers").fetch_one(pool).await?, 0);
    db.apply("ALTER TABLE public.mastra_schedule_triggers DROP CONSTRAINT reject_claim;").await?;
    db.apply("ALTER TABLE public.mastra_schedules ADD CONSTRAINT reject_completion CHECK (status <> 'completed');").await?;
    assert!(matches!(schedule_worker::tick(pool, slot).await, Err(schedule_worker::TickError::Store(_))));
    assert_eq!(request(&router, Method::GET, PATH, None).await?.1, created);
    assert_eq!(sqlx::query_scalar::<_, i64>("SELECT count(*) FROM public.mastra_schedule_triggers").fetch_one(pool).await?, 0);
    db.apply("ALTER TABLE public.mastra_schedules DROP CONSTRAINT reject_completion;").await?;
    assert_eq!(request(&router, Method::POST, RUN, None).await?.0, StatusCode::OK);
    assert_eq!(request(&router, Method::GET, PATH, None).await?.1, created);
    assert!(schedule_worker::tick(pool, slot).await?);
    assert!(!schedule_worker::tick(pool, slot).await?);
    assert_eq!(sqlx::query_scalar::<_, i64>("SELECT count(*) FROM public.mastra_schedule_triggers WHERE outcome='native-agent-pending'").fetch_one(pool).await?, 2);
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
    let (status, result) = request(&router, Method::POST, "/api/schedules", Some(json!({
        "id":"never-written", "agentId":AGENT, "prompt":PROMPT, "runAt":slot,
        "threadId":"another-thread", "resourceId":"another-resource"
    }))).await?;
    assert_eq!(status, StatusCode::NOT_IMPLEMENTED, "{result}");
    db.apply("UPDATE public.mastra_agents SET \"authorId\"='other-owner' WHERE id='schedule-test-published-agent';").await?;
    for (agent, status) in [
        (AGENT, StatusCode::NOT_FOUND),
        ("draft-agent", StatusCode::NOT_FOUND),
        ("missing-agent", StatusCode::NOT_FOUND),
        ("code-agent", StatusCode::NOT_IMPLEMENTED),
    ] {
        let (actual, result) = request(&router, Method::POST, "/api/schedules", Some(json!({
            "id":"never-written", "agentId":agent, "prompt":PROMPT, "runAt":slot
        }))).await?;
        assert_eq!(actual, status, "{result}");
    }
    assert_eq!(request(&router, Method::GET, "/api/schedules/agent_never-written", None).await?.0, StatusCode::NOT_FOUND);
    assert_eq!(request(&router, Method::GET, PATH, None).await?.1, created);
    assert!(schedule_worker::tick(pool, slot).await?);
    assert!(settle_one(&storage, wake.endpoint.as_ref()).await?);
    assert!(!settle_one(&storage, wake.endpoint.as_ref()).await?);
    let triggers = read_triggers(&router).await?;
    assert_eq!(triggers.len(), 1);
    assert_eq!(triggers[0]["outcome"], "failed");
    assert_eq!(triggers[0]["error"], "Scheduled agent is no longer available to its owner");
    assert_eq!(triggers[0]["runId"], Value::Null);
    assert!(seen.try_recv().is_err());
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
async fn scheduled_agent_worker_does_not_replay_an_abandoned_execution() -> Result<(), Box<dyn Error>> {
    let (db, router) = mounted_router().await?;
    let storage = storage_at(&db.url());
    let (wake, mut seen, _server) = provider().await?;
    publish(&router, AGENT, true).await?;
    create_once(&router, Utc::now().timestamp_millis() + 60_000).await?;
    let (status, manual) = request(&router, Method::POST, RUN, None).await?;
    assert_eq!(status, StatusCode::OK, "{manual}");
    let claimed = take(&storage.pool).await?.ok_or("worker did not take claim")?;
    assert_eq!(manual["claimId"], claimed.id);
    assert!(take(&storage.pool).await?.is_none());
    assert!(read_triggers(&router).await?.is_empty());
    sqlx::query("UPDATE public.mastra_schedule_triggers SET actual_fire_at=actual_fire_at-130000 WHERE id=$1")
        .bind(claimed.id).execute(&storage.pool).await?;
    assert!(!settle_one(&storage, wake.endpoint.as_ref()).await?);
    let triggers = read_triggers(&router).await?;
    assert_eq!(triggers.len(), 1);
    assert_eq!(triggers[0]["id"], manual["claimId"]);
    assert_eq!(triggers[0]["outcome"], "failed");
    assert_eq!(triggers[0]["error"], "Scheduled agent worker stopped; provider outcome is unknown");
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
        UPDATE public.mastra_schedules SET target=jsonb_set(target, '{nativeScheduleCaller,orgId}', '"foreign-org"')
        WHERE id='agent_nightly-check';
    "#).await?;
    for (method, path) in [
        (Method::GET, PATH),
        (Method::POST, RUN),
        (Method::POST, "/api/schedules/agent_nightly-check/pause"),
        (Method::DELETE, PATH),
    ] {
        assert_eq!(request(&router, method, path, None).await?.0, StatusCode::NOT_FOUND);
    }
    assert_eq!(request(&router, Method::GET, "/api/schedules", None).await?.1["schedules"], json!([]));
    assert!(schedule_worker::tick(&storage.pool, slot).await?);
    assert!(settle_one(&storage, wake.endpoint.as_ref()).await?);
    assert!(read_triggers(&router).await?.is_empty());
    assert!(seen.try_recv().is_err());
    let outcome: (String, String, String) = sqlx::query_as(
        "SELECT outcome, error, trigger_kind FROM public.mastra_schedule_triggers"
    ).fetch_one(&storage.pool).await?;
    assert_eq!(outcome, ("failed".into(), "Scheduled agent owner is not authorized".into(), "schedule-fire".into()));
    Ok(())
}
