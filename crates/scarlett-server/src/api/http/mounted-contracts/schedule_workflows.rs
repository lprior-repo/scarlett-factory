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

fn processor_input(phase: &str) -> Value {
    json!({"phase":phase,"messages":[{"role":"user","content":"route-evidence"}]})
}

async fn processor_schedule(router: &Router, name: &str, workflow: &str, phase: &str, cron: bool) -> TestResult<Value> {
    let mut body = json!({"id":name, "workflowId":workflow, "inputData":processor_input(phase), "initialState":{"fixtureCounter":7}});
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
    for change in [json!({"cron":"* * * * *"}), json!({"timezone":"Invalid/Zone"})] {
        assert_eq!(send(&router, Method::PATCH, path, Some(change)).await?.0, StatusCode::BAD_REQUEST);
    }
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
    let payload = processor_input(phase);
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
async fn deleting_a_running_schedule_hides_its_history_without_interrupting_the_run() -> TestResult {
    let fx = fixture().await?;
    let router = stored_router(&fx).await?;
    let workflow = "code-agent-output-processor";
    let path = "/api/schedules/schedule_detached";
    let history = format!("{path}/triggers");
    processor_schedule(&router, "detached", workflow, "outputStep", false).await?;
    make_due(&fx, "schedule_detached", now_ms() - 1_000).await?;
    let scope = scope()?;
    let service = crate::units::schedules::schedules::service(&projects(&fx));
    let pending = service.claim_next(&scope, None).await?.ok_or("missing claimed trigger")?;
    let claim = pending.fire.claim_id.clone();
    let before = api(&router, Method::GET, &history, None).await?;
    assert_eq!(before["triggers"][0]["outcome"], "running");
    api(&router, Method::DELETE, path, None).await?;
    let (status, _) = send(&router, Method::GET, &history, None).await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    processor_schedule(&router, "detached", workflow, "outputStep", false).await?;
    assert_eq!(api(&router, Method::GET, &history, None).await?["triggers"], json!([]));
    service.execute_pending(&scope, pending).await?;
    assert_eq!(api(&router, Method::GET, &history, None).await?["triggers"], json!([]));
    let run = api(&router, Method::GET, &format!("/api/workflows/{workflow}/runs/{claim}"), None).await?;
    assert_eq!(run["status"], "success");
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
    sqlx::raw_sql("CREATE FUNCTION reject_schedule_publication() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'schedule publication interrupted'; END; $$; CREATE TRIGGER reject_schedule_publication BEFORE UPDATE OF outcome ON public.scarlett_schedule_triggers FOR EACH ROW WHEN (NEW.outcome = 'published') EXECUTE FUNCTION reject_schedule_publication();")
        .execute(&fx.pool).await?;
    assert!(service.execute_pending(&scope, pending).await.is_err());
    let journal = journal_count(&fx.pool, &run_id).await?;
    assert!(journal > 0);
    assert_eq!(api(&router, Method::GET, &format!("{path}/triggers"), None).await?["triggers"][0]["outcome"], "running");
    sqlx::query("DROP TRIGGER reject_schedule_publication ON public.scarlett_schedule_triggers").execute(&fx.pool).await?;
    age_claim(&fx, &run_id).await?;
    let worker = Worker::start(&fx, ScheduleDispatch::default());
    let rows = wait_triggers(&router, path, 1).await?;
    assert_eq!(rows[0]["runId"], run_id);
    assert_eq!(rows[0]["outcome"], "published");
    worker.stop().await?;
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

#[tokio::test]
async fn rejected_schedule_admission_leaves_no_trigger_run_or_cursor_change() -> TestResult {
    use scarlett_schedules::{ScheduleStore, postgres::PostgresStore};
    let fx = fixture().await?;
    let router = stored_router(&fx).await?;
    let workflow = "code-agent-output-processor";
    processor_schedule(&router, "admission", workflow, "outputStep", false).await?;
    let path = "/api/schedules/schedule_admission";
    let slot = now_ms() - 1_000;
    make_due(&fx, "schedule_admission", slot).await?;
    let before = api(&router, Method::GET, path, None).await?;
    let history = format!("{path}/triggers");
    let store = PostgresStore::new(fx.pool.clone());
    let scope = scope()?;
    let insert_fault = "ALTER TABLE public.scarlett_schedule_triggers ADD CONSTRAINT admission_fault CHECK (outcome <> 'pending')";
    sqlx::query(insert_fault).execute(&fx.pool).await?;
    let manual = format!("{path}/run");
    let (status, error) = send(&router, Method::POST, &manual, None).await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{error}");
    assert!(store.enqueue_due(&scope, now_ms(), 1).await.is_err());
    assert_failed_admission(&fx, &router, path, &history, &before).await?;
    sqlx::query("ALTER TABLE public.scarlett_schedule_triggers DROP CONSTRAINT admission_fault").execute(&fx.pool).await?;
    sqlx::query("ALTER TABLE public.scarlett_schedules ADD CONSTRAINT cursor_fault CHECK (status <> 'completed')").execute(&fx.pool).await?;
    assert!(store.enqueue_due(&scope, now_ms(), 1).await.is_err());
    assert_failed_admission(&fx, &router, path, &history, &before).await?;
    sqlx::query("ALTER TABLE public.scarlett_schedules DROP CONSTRAINT cursor_fault").execute(&fx.pool).await?;
    let worker = Worker::start(&fx, ScheduleDispatch::default());
    let rows = wait_triggers(&router, path, 1).await?;
    let run = rows[0]["runId"].as_str().ok_or("pending occurrence was not retried")?;
    assert_eq!(rows[0]["outcome"], "published");
    assert_eq!(rows[0]["scheduledFireAt"], slot);
    assert_eq!(api(&router, Method::GET, path, None).await?["status"], "completed");
    assert!(journal_count(&fx.pool, run).await? > 0);
    worker.stop().await
}

async fn assert_failed_admission(fx: &Fixture, router: &Router, path: &str, history: &str, before: &Value) -> TestResult {
    assert_eq!(&api(router, Method::GET, path, None).await?, before);
    assert_eq!(api(router, Method::GET, history, None).await?["triggers"], json!([]));
    let counts: (i64, i64) = sqlx::query_as("SELECT (SELECT count(*) FROM public.scarlett_workflow_runs), (SELECT count(*) FROM public.scarlett_workflow_run_entries)")
        .fetch_one(&fx.pool).await?;
    assert_eq!(counts, (0, 0));
    Ok(())
}

#[tokio::test]
async fn mounted_schedule_lifecycle_concurrent_manual_runs_and_locked_reads() -> TestResult {
    let fx = fixture().await?;
    let router = stored_router(&fx).await?;
    let workflow = "code-agent-input-processor";
    let created = processor_schedule(&router, "locked", workflow, "input", false).await?;
    let path = "/api/schedules/schedule_locked";
    let paused = api(&router, Method::POST, &format!("{path}/pause"), None).await?;
    assert_eq!(paused["status"], "paused");
    assert_eq!(api(&router, Method::GET, path, None).await?, paused);
    let resumed = api(&router, Method::POST, &format!("{path}/resume"), None).await?;
    assert_eq!(resumed["status"], "active");
    assert_eq!(resumed["nextFireAt"], created["nextFireAt"]);
    let run = format!("{path}/run");
    let claims = futures_util::future::join_all((0..8).map(|_| api(&router, Method::POST, &run, None))).await
        .into_iter().collect::<TestResult<Vec<_>>>()?;
    let mut locked = fx.pool.begin().await?;
    sqlx::query("SELECT id FROM public.scarlett_schedules WHERE id=$1 FOR UPDATE")
        .bind(physical_id(&scope()?, "schedule_locked")).fetch_one(&mut *locked).await?;
    let triggers = format!("{path}/triggers");
    let (list, detail, history) = timeout(Duration::from_secs(3), async {
        tokio::try_join!(api(&router, Method::GET, "/api/schedules", None), api(&router, Method::GET, path, None), api(&router, Method::GET, &triggers, None))
    }).await??;
    locked.rollback().await?;
    assert_eq!(detail, resumed);
    assert_eq!(list["schedules"], json!([detail]));
    assert_manual_runs(&fx, &router, &claims, &history, workflow).await?;
    assert_eq!(api(&router, Method::DELETE, path, None).await?["message"], "Schedule deleted");
    for (method, destination, body) in [
        (Method::GET, path.to_owned(), None), (Method::GET, triggers, None),
        (Method::PATCH, path.to_owned(), Some(json!({"metadata":{"not":"restored"}}))),
        (Method::POST, format!("{path}/pause"), None), (Method::POST, format!("{path}/resume"), None),
        (Method::POST, run, None), (Method::DELETE, path.to_owned(), None),
    ] {
        assert_eq!(send(&router, method, &destination, body).await?.0, StatusCode::NOT_FOUND, "{destination}");
    }
    Ok(())
}

async fn assert_manual_runs(fx: &Fixture, router: &Router, claims: &[Value], history: &Value, workflow: &str) -> TestResult {
    let rows = history["triggers"].as_array().ok_or("missing trigger history")?;
    assert_eq!(rows.len(), claims.len());
    for claim in claims {
        let id = claim["claimId"].as_str().ok_or("claim ID missing")?;
        let mut matching = rows.iter().filter(|row| row["runId"] == id);
        let trigger = matching.next().ok_or("claim trigger missing")?;
        assert!(matching.next().is_none(), "duplicate trigger for {id}");
        assert_eq!(trigger["scheduledFireAt"], claim["scheduledFireAt"]);
        assert_eq!(trigger["triggerKind"], "manual");
        assert_eq!(trigger["outcome"], "published");
        let run = api(router, Method::GET, &format!("/api/workflows/{workflow}/runs/{id}"), None).await?;
        assert_eq!(run["status"], "success");
        assert_eq!(run["steps"]["processor:task-state"]["status"], "success");
        assert!(journal_count(&fx.pool, id).await? > 0);
    }
    let distinct = claims.iter().map(|claim| claim["claimId"].as_str()).collect::<std::collections::HashSet<_>>();
    assert_eq!(distinct.len(), claims.len());
    Ok(())
}

#[tokio::test]
async fn worker_isolates_expired_corrupt_and_unavailable_workflow_schedules() -> TestResult {
    let fx = fixture().await?;
    let router = stored_router(&fx).await?;
    let workflow = "code-agent-output-processor";
    let slot = now_ms() - 120_000;
    for name in ["expired", "malformed", "unknown", "invalid", "good"] {
        processor_schedule(&router, name, workflow, "outputStep", true).await?;
        make_due(&fx, &format!("schedule_{name}"), slot).await?;
    }
    let scope = scope()?;
    sqlx::query("UPDATE public.scarlett_schedules SET end_at=$2 WHERE id=$1")
        .bind(physical_id(&scope, "schedule_expired")).bind(slot - 1).execute(&fx.pool).await?;
    sqlx::query("UPDATE public.scarlett_schedules SET cron='invalid' WHERE id=$1")
        .bind(physical_id(&scope, "schedule_malformed")).execute(&fx.pool).await?;
    for (name, field, value) in [("unknown", "workflowId", json!("unregistered-workflow")), ("invalid", "inputData", json!({"phase":"outputStep"}))] {
        sqlx::query("UPDATE public.scarlett_schedules SET target=jsonb_set(target, ARRAY[$2::text], $3) WHERE id=$1")
            .bind(physical_id(&scope, &format!("schedule_{name}"))).bind(field).bind(value).execute(&fx.pool).await?;
    }
    let worker = Worker::start(&fx, ScheduleDispatch::default());
    let good = wait_triggers(&router, "/api/schedules/schedule_good", 1).await?;
    assert_eq!(good[0]["outcome"], "published");
    let malformed = wait_triggers(&router, "/api/schedules/schedule_malformed", 1).await?;
    assert_eq!(malformed[0]["outcome"], "failed");
    assert_eq!(malformed[0]["runId"], Value::Null);
    let invalid = wait_triggers(&router, "/api/schedules/schedule_invalid", 1).await?;
    let bad_run = invalid[0]["runId"].as_str().ok_or("processor error lacks a run")?;
    assert_eq!(invalid[0]["outcome"], "failed");
    assert_eq!(api(&router, Method::GET, &format!("/api/workflows/{workflow}/runs/{bad_run}"), None).await?["status"], "failed");
    let expired = api(&router, Method::GET, "/api/schedules/schedule_expired", None).await?;
    assert_eq!(expired["status"], "completed");
    assert!(expired.get("lastFireAt").is_none());
    assert_eq!(api(&router, Method::GET, "/api/schedules/schedule_expired/triggers", None).await?["triggers"], json!([]));
    let bad_cursor = api(&router, Method::GET, "/api/schedules/schedule_malformed", None).await?;
    assert_eq!(bad_cursor["status"], "completed");
    assert_eq!(bad_cursor["lastFireAt"], slot);
    let unknown: (String, Option<String>) = sqlx::query_as("SELECT outcome,run_id FROM public.scarlett_schedule_triggers WHERE project_id=$1 AND schedule_id=$2")
        .bind(scope.project).bind(physical_id(&scope, "schedule_unknown")).fetch_one(&fx.pool).await?;
    assert_eq!(unknown, ("failed".to_owned(), None));
    worker.stop().await
}
