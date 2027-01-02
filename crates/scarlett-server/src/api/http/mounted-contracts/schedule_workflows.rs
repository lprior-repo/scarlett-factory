use super::*;
use crate::units::{ScheduleDispatch, run_schedules_contract};
use scarlett_schedules::{ProjectScope, postgres::physical_id};
use tokio::{sync::watch, task::JoinHandle};

pub(super) fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

pub(super) fn scope() -> TestResult<ProjectScope> {
    Ok(ProjectScope { org: "local".to_owned(), project: uuid::Uuid::parse_str(V1_PROJECT)? })
}

pub(super) fn projects(fx: &Fixture) -> crate::units::ProjectReads {
    let mut projects = crate::units::agent_controller::test_support::storage_at(&fx.url);
    projects.pool = fx.pool.clone();
    projects
}

pub(super) struct Worker(watch::Sender<bool>, JoinHandle<u64>);

impl Worker {
    pub(super) fn start(fx: &Fixture, dispatch: ScheduleDispatch) -> Self {
        let (stop, stopped) = watch::channel(false);
        Self(stop, tokio::spawn(run_schedules_contract(projects(fx), stopped, dispatch)))
    }

    pub(super) async fn stop(mut self) -> TestResult {
        self.0.send_replace(true);
        timeout(Duration::from_secs(5), &mut self.1).await??;
        Ok(())
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.1.abort();
    }
}

pub(super) async fn api(router: &Router, method: Method, path: &str, body: Option<Value>) -> TestResult<Value> {
    let (status, result) = send(router, method, path, body).await?;
    assert_eq!(status, StatusCode::OK, "{path}: {result}");
    Ok(result)
}

pub(super) async fn wait_triggers(router: &Router, path: &str, expected: usize) -> TestResult<Vec<Value>> {
    let path = format!("{path}/triggers");
    timeout(Duration::from_secs(7), async {
        loop {
            let body = api(router, Method::GET, &path, None).await?;
            let rows = body["triggers"].as_array().ok_or("trigger array absent")?;
            if rows.len() >= expected && rows.iter().all(|row| !matches!(row["outcome"].as_str(), Some("pending" | "running"))) {
                assert_eq!(rows.len(), expected, "{body}");
                return Ok(rows.clone());
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }).await?
}

pub(super) async fn make_due(fx: &Fixture, id: &str, slot: i64) -> TestResult {
    let count = sqlx::query("UPDATE public.scarlett_schedules SET next_fire_at=$2, run_at=CASE WHEN run_at IS NOT NULL THEN $2 END WHERE id=$1")
        .bind(physical_id(&scope()?, id)).bind(slot).execute(&fx.pool).await?.rows_affected();
    assert_eq!(count, 1);
    Ok(())
}

async fn processor_schedule(router: &Router, name: &str, workflow: &str, phase: &str, cron: bool) -> TestResult<Value> {
    let mut body = json!({"id":name, "workflowId":workflow, "inputData":{"phase":phase,"messages":[]}, "initialState":{"fixtureCounter":7}});
    if cron {
        body["cron"] = json!("* * * * *");
        body["timezone"] = json!("UTC");
    } else {
        body["runAt"] = json!(now_ms() + 60_000);
    }
    api(router, Method::POST, "/api/schedules", Some(body)).await
}

#[tokio::test]
async fn mounted_workflow_schedule_rejects_invalid_or_unknown_targets_without_persisting() -> TestResult {
    let fx = fixture().await?;
    let router = stored_router(&fx).await?;
    let now = now_ms();
    let base = json!({"id":"invalid-schedule","workflowId":"code-agent-input-processor","runAt":now + 60_000});
    for (field, value, wanted) in [
        ("runAt", json!(now - 60_000), StatusCode::BAD_REQUEST),
        ("cron", json!("* * * * *"), StatusCode::BAD_REQUEST),
        ("timezone", json!("Invalid/Zone"), StatusCode::BAD_REQUEST),
        ("id", json!("!@#$"), StatusCode::BAD_REQUEST),
        ("unexpected", json!(true), StatusCode::BAD_REQUEST),
        ("agentId", Value::Null, StatusCode::BAD_REQUEST),
        ("workflowId", json!("unknown-scheduled-workflow"), StatusCode::NOT_FOUND),
    ] {
        let mut body = base.clone();
        body[field] = value;
        let (status, error) = send(&router, Method::POST, "/api/schedules", Some(body)).await?;
        assert_eq!(status, wanted, "{field}: {error}");
        assert!(error["error"].is_string(), "{field}: {error}");
    }
    assert_eq!(api(&router, Method::GET, "/api/schedules", None).await?["schedules"], json!([]));
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM public.scarlett_schedules WHERE project_id=$1").bind(scope()?.project).fetch_one(&fx.pool).await?;
    assert_eq!(count, 0);
    Ok(())
}

#[tokio::test]
async fn metadata_update_preserves_timing_and_rejected_cadence_change_is_not_persisted() -> TestResult {
    let fx = fixture().await?;
    let router = stored_router(&fx).await?;
    let created = processor_schedule(&router, "patched", "code-agent-input-processor", "input", false).await?;
    let path = "/api/schedules/schedule_patched";
    let updated = api(&router, Method::PATCH, path, Some(json!({"metadata":{"source":"patched"}}))).await?;
    assert_eq!(updated["metadata"], json!({"source":"patched"}));
    assert_eq!(updated["nextFireAt"], created["runAt"]);
    assert!(updated.get("requestContext").is_none());
    assert_eq!(send(&router, Method::PATCH, path, Some(json!({"cron":"* * * * *"}))).await?.0, StatusCode::BAD_REQUEST);
    assert_eq!(api(&router, Method::GET, path, None).await?, updated);
    assert_eq!(api(&router, Method::GET, &format!("{path}/triggers"), None).await?["triggers"], json!([]));
    Ok(())
}

#[tokio::test]
async fn scoped_worker_publishes_native_input_and_output_processor_snapshots() -> TestResult {
    let fx = fixture().await?;
    let router = stored_router(&fx).await?;
    let start = now_ms();
    let slot = start - 240_000;
    let cases = [("input-tick", "code-agent-input-processor", "input", 9), ("output-tick", "code-agent-output-processor", "outputStep", 2)];
    for (id, workflow, phase, _) in cases {
        let created = processor_schedule(&router, id, workflow, phase, true).await?;
        assert!(created["nextFireAt"].as_i64().is_some_and(|next| next > start));
        make_due(&fx, &format!("schedule_{id}"), slot).await?;
    }
    let worker = Worker::start(&fx, ScheduleDispatch::default());
    for (id, workflow, phase, count) in cases {
        let id = format!("schedule_{id}");
        let path = format!("/api/schedules/{id}");
        let rows = wait_triggers(&router, &path, 1).await?;
        assert_eq!(rows[0]["outcome"], "published");
        assert_eq!(rows[0]["triggerKind"], "schedule-fire");
        assert_eq!(rows[0]["scheduledFireAt"], slot);
        let run_id = rows[0]["runId"].as_str().ok_or("publication has no run")?;
        assert_processor_snapshot(&router, workflow, run_id, &id, phase, slot, count).await?;
        let schedule = api(&router, Method::GET, &path, None).await?;
        assert_eq!(schedule["lastFireAt"], slot);
        assert_eq!(schedule["lastRunId"], run_id);
        assert_eq!(schedule["status"], "active");
        assert!(schedule["nextFireAt"].as_i64().is_some_and(|next| next > start && next % 60_000 == 0));
    }
    worker.stop().await
}

async fn assert_processor_snapshot(router: &Router, workflow: &str, run_id: &str, id: &str, phase: &str, slot: i64, count: usize) -> TestResult {
    let runs = format!("/api/workflows/{workflow}/runs");
    let run = api(router, Method::GET, &format!("{runs}/{run_id}"), None).await?;
    assert_eq!(run["runId"], run_id);
    assert_eq!(run["status"], "success");
    let payload = json!({"phase":phase,"messages":[]});
    assert_eq!(run["payload"], payload);
    assert_eq!(run["initialState"], json!({"fixtureCounter":7}));
    let steps = run["steps"].as_object().ok_or("processor steps absent")?;
    assert_eq!(steps.len(), count);
    assert!(steps.values().all(|step| step["status"] == "success" && step["output"]["messageList"].is_object()));
    let list = api(router, Method::GET, &runs, None).await?;
    let snapshots = list["runs"].as_array().ok_or("run snapshots absent")?;
    assert_eq!(snapshots.len(), 1);
    let snapshot = &snapshots[0]["snapshot"];
    assert_eq!(snapshot["runId"], run_id);
    assert_eq!(snapshot["scheduleTrigger"], json!({"scheduleId":id,"scheduledFireAt":slot,"triggerKind":"schedule-fire"}));
    assert_eq!(snapshot["context"]["input"], payload);
    Ok(())
}

#[tokio::test]
async fn recreating_a_schedule_at_the_consumed_slot_preserves_both_workflow_runs() -> TestResult {
    let fx = fixture().await?;
    let router = stored_router(&fx).await?;
    let path = "/api/schedules/schedule_reused-slot";
    let workflow = "code-agent-output-processor";
    let slot = now_ms() - 1000;
    let mut ids = Vec::with_capacity(2);
    for _ in 0..2 {
        processor_schedule(&router, "reused-slot", workflow, "outputStep", false).await?;
        make_due(&fx, "schedule_reused-slot", slot).await?;
        let worker = Worker::start(&fx, ScheduleDispatch::default());
        let rows = wait_triggers(&router, path, 1).await?;
        assert_eq!(rows[0]["scheduledFireAt"], slot);
        assert_eq!(rows[0]["outcome"], "published");
        ids.push(rows[0]["runId"].as_str().ok_or("missing run id")?.to_owned());
        worker.stop().await?;
        api(&router, Method::DELETE, path, None).await?;
    }
    assert_ne!(ids[0], ids[1]);
    for id in ids {
        let run = api(&router, Method::GET, &format!("/api/workflows/{workflow}/runs/{id}"), None).await?;
        assert_eq!(run["status"], "success");
    }
    Ok(())
}

#[tokio::test]
async fn worker_restart_recovers_workflow_run_without_replaying_a_committed_effect() -> TestResult {
    let fx = fixture().await?;
    let router = stored_router(&fx).await?;
    let workflow = "code-agent-output-processor";
    processor_schedule(&router, "restart", workflow, "outputStep", false).await?;
    let slot = now_ms() - 1000;
    make_due(&fx, "schedule_restart", slot).await?;
    let scope = scope()?;
    let storage = projects(&fx);
    let service = crate::units::schedules::schedules::service(&storage);
    let pending = service.claim_next(&scope, None).await?.ok_or("first worker did not claim")?;
    let run_id = pending.fire.claim_id.clone();
    let path = "/api/schedules/schedule_restart";
    let before = api(&router, Method::GET, &format!("{path}/triggers"), None).await?;
    assert_eq!(before["triggers"][0]["outcome"], "running");
    age_claim(&fx, &run_id).await?;
    let worker = Worker::start(&fx, ScheduleDispatch::default());
    let rows = wait_triggers(&router, path, 1).await?;
    assert_eq!(rows[0]["runId"], run_id);
    assert_eq!(rows[0]["outcome"], "published");
    worker.stop().await?;
    let journal = journal_count(&fx.pool, &run_id).await?;
    assert!(journal > 0);
    age_claim(&fx, &run_id).await?;
    assert_eq!(service.dispatch_due(&scope).await?, 0);
    assert_eq!(journal_count(&fx.pool, &run_id).await?, journal);
    assert_eq!(api(&router, Method::GET, &format!("/api/workflows/{workflow}/runs/{run_id}"), None).await?["status"], "success");
    Ok(())
}

pub(super) async fn age_claim(fx: &Fixture, claim: &str) -> TestResult {
    let result = sqlx::query("UPDATE public.scarlett_schedule_triggers SET actual_fire_at=$2 WHERE claim_id=$1 AND project_id=$3")
        .bind(claim).bind(now_ms() - 240_000).bind(scope()?.project).execute(&fx.pool).await?;
    assert_eq!(result.rows_affected(), 1);
    Ok(())
}

async fn journal_count(pool: &sqlx::PgPool, run: &str) -> TestResult<i64> {
    Ok(sqlx::query_scalar("SELECT count(*) FROM public.scarlett_workflow_run_entries WHERE run_id=$1").bind(run).fetch_one(pool).await?)
}
