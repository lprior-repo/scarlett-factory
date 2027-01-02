use super::schedule_workflows::{Worker, age_claim, api, make_due, now_ms, projects, scope, wait_triggers};
use super::*;
use crate::units::{ScheduleDispatch, agent_generate::ProviderEndpointOverride};
use axum::Json;
use tokio::{sync::mpsc, task::JoinHandle};

const AGENT: &str = "schedule-fixture-agent";
const MODEL: &str = "gpt-4o-mini";
const INSTRUCTIONS: &str = "Summarize the schedule fixture.";
const DUE_PROMPT: &str = "Read the original scheduled prompt.";
const MANUAL_PROMPT: &str = "Read the manually updated prompt.";
const PATH: &str = "/api/schedules/agent_mounted-agent";
const RUN: &str = "/api/schedules/agent_mounted-agent/run";
const TRIGGERS: &str = "/api/schedules/agent_mounted-agent/triggers";
const SCHEDULE_OWNER: &str = "credentialed-schedule-owner";
const OWNER_IDENTITY: &str = "a7100000-0000-4000-8000-000000000011";

struct Provider {
    server: JoinHandle<std::io::Result<()>>,
    send_failed: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl Provider {
    fn assert_drained(&self, seen: &mut mpsc::Receiver<String>) {
        assert_eq!(seen.try_recv(), Err(mpsc::error::TryRecvError::Empty));
        assert!(!self.send_failed.load(std::sync::atomic::Ordering::Relaxed), "schedule fixture could not capture a provider request");
    }
}

impl Drop for Provider {
    fn drop(&mut self) {
        self.server.abort();
    }
}

async fn provider(status: StatusCode, allow_manual: bool) -> TestResult<(ScheduleDispatch, mpsc::Receiver<String>, Provider)> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let mut dispatch = ScheduleDispatch::default();
    dispatch.endpoint = Some(ProviderEndpointOverride {
        base: format!("http://{}/v1", listener.local_addr()?), key: "schedule-fixture".to_owned(),
    });
    let (tx, rx) = mpsc::channel(4);
    let send_failed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let failure = send_failed.clone();
    let app = Router::new().route("/v1/responses", axum::routing::post(move |Json(wire): Json<Value>| {
        let tx = tx.clone();
        let failure = failure.clone();
        async move {
            let Some(prompt) = expected_prompt(&wire, allow_manual) else {
                return (StatusCode::UNPROCESSABLE_ENTITY, Json(json!({"error":{"message":"unexpected schedule request"}})));
            };
            if let Err(error) = tx.try_send(prompt.to_owned()) {
                failure.store(true, std::sync::atomic::Ordering::Relaxed);
                return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error":{"message":error.to_string()}})));
            }
            if status != StatusCode::OK {
                return (status, Json(json!({"error":{"message":"scheduled provider refused"}})));
            }
            (status, Json(json!({
                "id":"response-schedule", "status":"completed",
                "output":[{"type":"message","id":"message-schedule","role":"assistant",
                    "content":[{"type":"output_text","text":"Fixture answer."}]}],
                "usage":{"input_tokens":13,"output_tokens":3,"total_tokens":16}
            })))
        }
    }));
    let provider = Provider {
        server: tokio::spawn(async move { axum::serve(listener, app).await }),
        send_failed,
    };
    Ok((dispatch, rx, provider))
}

fn expected_prompt(wire: &Value, allow_manual: bool) -> Option<&'static str> {
    let input = wire["input"].as_array()?;
    let users = input.iter().filter(|turn| turn["role"] == "user");
    if wire["model"] != MODEL || wire["tool_choice"] != "none" || wire.get("tools").is_some()
        || users.clone().count() != 1
        || !input.iter().any(|turn| matches!(turn["role"].as_str(), Some("system" | "developer")) && has_text(turn, INSTRUCTIONS)) {
        return None;
    }
    [DUE_PROMPT, MANUAL_PROMPT].into_iter().find(|prompt| {
        (*prompt != MANUAL_PROMPT || allow_manual) && users.clone().any(|turn| has_text(turn, prompt))
    })
}

fn has_text(turn: &Value, expected: &str) -> bool {
    turn["content"] == expected || turn["content"].as_array().is_some_and(|parts| parts.iter().any(|part| part["text"] == expected))
}

async fn publish(fx: &Fixture, router: &Router, id: &str, published: bool) -> TestResult {
    let value = api(router, Method::POST, "/api/stored/agents", Some(json!({
        "id":id, "name":"Mounted scheduled agent", "instructions":INSTRUCTIONS,
        "model":{"provider":"openai","name":MODEL}, "autoPublish":published
    }))).await?;
    assert_eq!(value["status"], if published { "published" } else { "draft" });
    if published {
        assert_eq!(sqlx::query(r#"UPDATE public.scarlett_agent_versions v SET "defaultOptions"=$2 FROM public.scarlett_agents a WHERE a.id=$1 AND v.id=a."activeVersionId" AND v.org_id=a.org_id AND v.project_id=a.project_id"#)
            .bind(id).bind(json!({"toolChoice":"none"})).execute(&fx.pool).await?.rows_affected(), 1);
    }
    Ok(())
}

async fn create(router: &Router, cron: bool) -> TestResult<Value> {
    let mut body = json!({"id":" Mounted Agent ","agentId":AGENT,"prompt":DUE_PROMPT,"name":"Mounted schedule","metadata":{"source":"mounted"}});
    if cron {
        body["cron"] = json!("* * * * *");
        body["timezone"] = json!("UTC");
    } else {
        body["runAt"] = json!(now_ms() + 600_000);
    }
    let value = api(router, Method::POST, "/api/schedules", Some(body)).await?;
    assert_eq!(value["id"], "agent_mounted-agent");
    assert_eq!(value["agentId"], AGENT);
    assert_eq!(value["prompt"], DUE_PROMPT);
    assert_eq!(value["metadata"], json!({"source":"mounted"}));
    assert!(value.get("nativeScheduleCaller").is_none());
    Ok(value)
}

async fn seen_prompt(seen: &mut mpsc::Receiver<String>) -> TestResult<String> {
    Ok(timeout(Duration::from_secs(5), seen.recv()).await?.ok_or("provider capture closed")?)
}

#[tokio::test]
async fn scheduled_agent_due_and_manual_use_native_defaults_and_fire_once_across_workers() -> TestResult {
    let fx = fixture().await?;
    let (dispatch, mut seen, provider) = provider(StatusCode::OK, true).await?;
    let router = stored_router(&fx).await?.layer(axum::Extension(dispatch.clone()));
    publish(&fx, &router, AGENT, true).await?;
    let created = create(&router, true).await?;
    assert!(created["nextFireAt"].as_i64().is_some_and(|time| time > now_ms()));
    let slot = now_ms() - 1000;
    make_due(&fx, "agent_mounted-agent", slot).await?;
    use scarlett_schedules::ScheduleStore;
    let store = scarlett_schedules::postgres::PostgresStore::new(fx.pool.clone());
    let scope = scope()?;
    assert_eq!(store.enqueue_due(&scope, now_ms(), 1).await?, 1);
    let before = api(&router, Method::GET, TRIGGERS, None).await?;
    assert_eq!(before["triggers"][0]["outcome"], "pending");
    let claim_id = before["triggers"][0]["id"].as_str().ok_or("pending claim id missing")?;
    let first = Worker::start(&fx, dispatch.clone());
    let second = Worker::start(&fx, dispatch);
    assert_eq!(seen_prompt(&mut seen).await?, DUE_PROMPT);
    let due = wait_triggers(&router, PATH, 1).await?;
    assert_eq!(due[0]["outcome"], "succeeded");
    assert_eq!(due[0]["runId"], claim_id);
    assert_eq!(due[0]["id"], claim_id);
    assert_eq!(due[0]["triggerKind"], "schedule-fire");
    assert_eq!(due[0]["scheduledFireAt"], slot);
    first.stop().await?;
    second.stop().await?;
    let updated = api(&router, Method::PATCH, PATH, Some(json!({"prompt":MANUAL_PROMPT}))).await?;
    let manual = api(&router, Method::POST, RUN, None).await?;
    assert_eq!(seen_prompt(&mut seen).await?, MANUAL_PROMPT);
    assert_ne!(manual["claimId"], due[0]["runId"]);
    assert_eq!(manual["scheduleId"], "agent_mounted-agent");
    let after = api(&router, Method::GET, PATH, None).await?;
    assert_eq!(after["nextFireAt"], updated["nextFireAt"]);
    assert_eq!(after["lastFireAt"], slot);
    let triggers = wait_triggers(&router, PATH, 2).await?;
    let manual_row = triggers.iter().find(|row| row["triggerKind"] == "manual").ok_or("manual trigger missing")?;
    assert_eq!(manual_row["runId"], manual["claimId"]);
    assert_eq!(manual_row["scheduledFireAt"], manual["scheduledFireAt"]);
    assert_eq!(manual_row["outcome"], "succeeded");
    provider.assert_drained(&mut seen);
    Ok(())
}

#[tokio::test]
async fn scheduled_agent_prompt_validation_counts_utf8_bytes_on_create_and_patch() -> TestResult {
    let fx = fixture().await?;
    let router = stored_router(&fx).await?;
    publish(&fx, &router, AGENT, true).await?;
    let max = "é".repeat(8192);
    let oversized = format!("{max}x");
    let body = json!({"id":" Mounted Agent ","agentId":AGENT,"prompt":oversized,"runAt":now_ms()+60_000});
    let (status, error) = send(&router, Method::POST, "/api/schedules", Some(body)).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(error["issues"][0]["field"], "prompt");
    assert_eq!(send(&router, Method::GET, PATH, None).await?.0, StatusCode::NOT_FOUND);
    create(&router, false).await?;
    let accepted = api(&router, Method::PATCH, PATH, Some(json!({"prompt":max}))).await?;
    assert_eq!(accepted["prompt"], max);
    let (status, error) = send(&router, Method::PATCH, PATH, Some(json!({"prompt":oversized}))).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(error["issues"][0]["field"], "prompt");
    assert_eq!(api(&router, Method::GET, PATH, None).await?, accepted);
    Ok(())
}

#[tokio::test]
async fn scheduled_agent_rejects_unsupported_defaults_before_admission() -> TestResult {
    let fx = fixture().await?;
    let (dispatch, mut seen, provider) = provider(StatusCode::OK, false).await?;
    let router = stored_router(&fx).await?.layer(axum::Extension(dispatch));
    publish(&fx, &router, AGENT, true).await?;
    let valid = json!({"toolChoice":"none"});
    let invalid = json!({"toolChoice":"none","maxSteps":1});
    let body = json!({"id":" Mounted Agent ","agentId":AGENT,"prompt":DUE_PROMPT,"runAt":now_ms()+60_000});
    set_agent_defaults(&fx, &invalid).await?;
    let (status, error) = send(&router, Method::POST, "/api/schedules", Some(body)).await?;
    assert_eq!(status, StatusCode::NOT_IMPLEMENTED);
    assert_eq!(error["error"], "Unsupported native generation option: defaultOptions");
    assert_eq!(send(&router, Method::GET, PATH, None).await?.0, StatusCode::NOT_FOUND);
    set_agent_defaults(&fx, &valid).await?;
    let schedule = create(&router, false).await?;
    set_agent_defaults(&fx, &invalid).await?;
    assert_eq!(send(&router, Method::POST, RUN, None).await?, (status, error));
    assert_eq!(api(&router, Method::GET, TRIGGERS, None).await?["triggers"], json!([]));
    assert_eq!(api(&router, Method::GET, PATH, None).await?, schedule);
    provider.assert_drained(&mut seen);
    set_agent_defaults(&fx, &valid).await?;
    let manual = api(&router, Method::POST, RUN, None).await?;
    assert_eq!(seen_prompt(&mut seen).await?, DUE_PROMPT);
    let rows = wait_triggers(&router, PATH, 1).await?;
    assert_eq!(rows[0]["outcome"], "succeeded");
    assert_eq!(rows[0]["runId"], manual["claimId"]);
    Ok(())
}

async fn set_agent_defaults(fx: &Fixture, options: &Value) -> TestResult {
    let updated = sqlx::query(r#"UPDATE public.scarlett_agent_versions v SET "defaultOptions"=$2 FROM public.scarlett_agents a WHERE a.id=$1 AND v.id=a."activeVersionId" AND v.org_id=a.org_id AND v.project_id=a.project_id"#)
        .bind(AGENT).bind(options).execute(&fx.pool).await?;
    assert_eq!(updated.rows_affected(), 1);
    Ok(())
}

#[tokio::test]
async fn scheduled_agent_provider_failure_is_durable_and_not_replayed() -> TestResult {
    let fx = fixture().await?;
    let (dispatch, mut seen, provider) = provider(StatusCode::BAD_REQUEST, false).await?;
    let router = stored_router(&fx).await?;
    publish(&fx, &router, AGENT, true).await?;
    create(&router, false).await?;
    let slot = now_ms() - 1000;
    make_due(&fx, "agent_mounted-agent", slot).await?;
    let worker = Worker::start(&fx, dispatch);
    assert_eq!(seen_prompt(&mut seen).await?, DUE_PROMPT);
    let rows = wait_triggers(&router, PATH, 1).await?;
    assert_eq!(rows[0]["scheduledFireAt"], slot);
    assert_eq!(rows[0]["triggerKind"], "schedule-fire");
    assert_eq!(rows[0]["outcome"], "failed");
    assert_eq!(rows[0]["runId"], Value::Null);
    assert!(rows[0]["error"].is_string());
    worker.stop().await?;
    provider.assert_drained(&mut seen);
    Ok(())
}

#[tokio::test]
async fn worker_fails_abandoned_agent_claim_without_replay_and_dispatches_pending_work() -> TestResult {
    let fx = fixture().await?;
    let (dispatch, mut seen, provider) = provider(StatusCode::OK, false).await?;
    let router = stored_router(&fx).await?;
    publish(&fx, &router, AGENT, true).await?;
    create(&router, false).await?;
    make_due(&fx, "agent_mounted-agent", now_ms() - 1000).await?;
    let service = crate::units::schedules::schedules::service(&projects(&fx));
    let claim = service.claim_next(&scope()?, None).await?.ok_or("abandoned claim missing")?;
    age_claim(&fx, &claim.fire.claim_id).await?;
    let body = json!({"id":"next","agentId":AGENT,"prompt":DUE_PROMPT,"runAt":now_ms()+60_000});
    api(&router, Method::POST, "/api/schedules", Some(body)).await?;
    make_due(&fx, "agent_next", now_ms() - 1000).await?;
    let worker = Worker::start(&fx, dispatch);
    let failed = wait_triggers(&router, PATH, 1).await?;
    assert_eq!(failed[0]["id"], claim.trigger.id);
    assert_eq!(failed[0]["outcome"], "failed");
    assert_eq!(failed[0]["runId"], Value::Null);
    assert_eq!(failed[0]["error"], "Scheduled agent worker stopped; provider outcome is unknown");
    let next = wait_triggers(&router, "/api/schedules/agent_next", 1).await?;
    assert_eq!(next[0]["outcome"], "succeeded");
    assert_eq!(seen_prompt(&mut seen).await?, DUE_PROMPT);
    worker.stop().await?;
    provider.assert_drained(&mut seen);
    Ok(())
}

#[tokio::test]
async fn scheduled_agent_becomes_private_before_dispatch_and_no_provider_is_called() -> TestResult {
    let fx = fixture().await?;
    let (dispatch, mut seen, provider) = provider(StatusCode::OK, false).await?;
    let router = stored_router(&fx).await?;
    publish(&fx, &router, AGENT, true).await?;
    publish(&fx, &router, "draft-agent", false).await?;
    create(&router, false).await?;
    let slot = now_ms() - 1000;
    make_due(&fx, "agent_mounted-agent", slot).await?;
    sqlx::query(r#"UPDATE public.scarlett_agents SET visibility='private', "authorId"='another-owner' WHERE id=$1"#)
        .bind(AGENT).execute(&fx.pool).await?;
    for id in [AGENT, "draft-agent", "missing-agent"] {
        let body = json!({"id":"never-written","agentId":id,"prompt":DUE_PROMPT,"runAt":now_ms()+60_000});
        let (status, value) = send(&router, Method::POST, "/api/schedules", Some(body)).await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{id}: {value}");
    }
    assert_eq!(send(&router, Method::GET, "/api/schedules/agent_never-written", None).await?.0, StatusCode::NOT_FOUND);
    let worker = Worker::start(&fx, dispatch);
    assert_failed_slot(&fx, slot, "Scheduled agent is no longer available to its owner").await?;
    assert_eq!(send(&router, Method::GET, TRIGGERS, None).await?.0, StatusCode::NOT_FOUND);
    worker.stop().await?;
    provider.assert_drained(&mut seen);
    Ok(())
}

#[tokio::test]
async fn worker_does_not_dispatch_as_local_after_persisted_owner_loses_project_access() -> TestResult {
    let fx = fixture().await?;
    let (dispatch, mut seen, provider) = provider(StatusCode::OK, false).await?;
    let local = stored_router(&fx).await?;
    publish(&fx, &local, AGENT, true).await?;
    let project = scope()?.project;
    sqlx::query("UPDATE public.scarlett_agents SET visibility='public' WHERE id=$1 AND project_id=$2")
        .bind(AGENT).bind(project).execute(&fx.pool).await?;
    let owner_id = seed_mcp_identity_credential(&fx, OWNER_IDENTITY, V1_PROJECT, Some(project)).await?;
    sqlx::query("UPDATE scarlett_api_credentials SET user_id=$2 WHERE id=$1")
        .bind(owner_id).bind(SCHEDULE_OWNER).execute(&fx.pool).await?;
    seed_mcp_credential(&fx, V1_PROJECT, Some(project)).await?;
    let owner = with_mcp_credential(local.clone(), OWNER_IDENTITY)?;
    create(&owner, false).await?;
    let id = scarlett_schedules::postgres::physical_id(&scope()?, "agent_mounted-agent");
    let persisted: String = sqlx::query_scalar("SELECT owner_user_id FROM public.scarlett_schedules WHERE id=$1")
        .bind(id).fetch_one(&fx.pool).await?;
    assert_eq!(persisted, SCHEDULE_OWNER);
    let slot = now_ms() - 1000;
    make_due(&fx, "agent_mounted-agent", slot).await?;
    sqlx::query("UPDATE scarlett_api_credentials SET revoked_at=now() WHERE id=$1")
        .bind(owner_id).execute(&fx.pool).await?;
    let worker = Worker::start(&fx, dispatch);
    assert_failed_slot(&fx, slot, "Scheduled owner no longer has access to the project").await?;
    worker.stop().await?;
    provider.assert_drained(&mut seen);
    Ok(())
}

async fn assert_failed_slot(fx: &Fixture, slot: i64, expected: &str) -> TestResult {
    let project = scope()?.project;
    let (outcome, run, error): (String, Option<String>, Option<String>) = timeout(Duration::from_secs(7), async {
        loop {
            let settled = sqlx::query_as("SELECT outcome,run_id,error FROM public.scarlett_schedule_triggers WHERE project_id=$1 AND scheduled_fire_at=$2 AND outcome NOT IN ('pending','running')")
                .bind(project).bind(slot).fetch_optional(&fx.pool).await?;
            if let Some(row) = settled { return Ok::<_, Box<dyn std::error::Error>>(row); }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }).await??;
    assert_eq!(outcome, "failed");
    assert_eq!(run, None);
    assert_eq!(error.as_deref(), Some(expected));
    Ok(())
}
