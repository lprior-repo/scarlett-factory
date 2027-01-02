use scarlett_flow::{Event, engine::{Outcome, Status, Target}};
use scarlett_runtime::flow::owner::{self, Owner, StandardPolicy};
use scarlett_runtime::flow::store::{expiry, projects, steps, types::StepKey};
use scarlett_runtime::flow::steps::results;
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

const PROJECT: &str = "journal-disconnect";
type Driver = Owner<StandardPolicy>;
type Test = Result<(), sqlx::Error>;

async fn driver(pool: &PgPool, run: Uuid, name: &str) -> Result<Driver, sqlx::Error> {
    let shard = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id=$1")
        .bind(run)
        .fetch_one(pool)
        .await?;
    let mut driver = Owner::new(
        pool.clone(),
        name.into(),
        "station".into(),
        StandardPolicy { model_cost: 7, approve_publish: false },
    );
    assert!(driver.claim(shard).await?);
    Ok(driver)
}

async fn disconnect_at_commit(pool: &PgPool, mut writer: Driver) -> Test {
    sqlx::raw_sql(
        "CREATE SEQUENCE flow.disconnect_count;
         CREATE FUNCTION flow.disconnect_writer() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN
             PERFORM nextval('flow.disconnect_count');
             PERFORM pg_terminate_backend(pg_backend_pid());
             RETURN NEW;
         END; $$;
         CREATE CONSTRAINT TRIGGER disconnect_writer AFTER INSERT ON flow.record
         DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION flow.disconnect_writer();",
    )
    .execute(pool)
    .await?;
    let error = writer.tick().await.expect_err("journal commit must be interrupted");
    drop(writer);
    let fired: bool = sqlx::query_scalar("SELECT is_called FROM flow.disconnect_count")
        .fetch_one(pool)
        .await?;
    assert!(fired, "writer failed before the commit boundary: {error}");
    sqlx::query("DROP TRIGGER disconnect_writer ON flow.record")
        .execute(pool)
        .await?;
    Ok(())
}

async fn finish(pool: &PgPool, run: Uuid, expected: &str) -> Test {
    let mut successor = driver(pool, run, "successor").await?;
    for _ in 0..24 {
        successor.tick().await?;
        if projects::status(pool, PROJECT, run).await?.as_deref() == Some(expected) {
            break;
        }
    }
    let report = owner::inspect(pool, PROJECT, run).await?;
    assert_eq!(report["status"], expected, "{report}");
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn provider_failure_disconnect_and_owner_loss_preserve_retry() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    sqlx::query("INSERT INTO flow.budget (project_id, ceiling, reserved) VALUES ($1, 14, 0)")
        .bind(PROJECT).execute(pool).await?;
    let source = "nodes: {work: {step: model, config: {prompt: go}, retry: {attempts: 2, delay: 1ms, factor: 1}}}";
    let run = owner::start_yaml(pool, PROJECT, "combined-faults", source, json!({})).await?;
    let mut first = driver(pool, run, "first").await?;
    first.tick().await?;
    let abandoned = steps::claim(pool, "model", "station", "lost-worker", 30_000).await?
        .ok_or_else(|| sqlx::Error::Protocol("model step not queued".into()))?;
    sqlx::query("UPDATE flow.step SET claim_until=clock_timestamp()-interval '1 second' WHERE run_id=$1 AND execution=$2 AND firing=$3 AND attempt=$4")
        .bind(run).bind(abandoned.key.execution).bind(abandoned.key.firing).bind(abandoned.key.attempt)
        .execute(pool).await?;
    let late = results::finish(abandoned.key, Outcome::new(Status::Success, json!("stale")))?;
    assert!(!steps::complete(pool, &abandoned, &late).await?);
    expiry::sweep(pool, 10).await?;
    let claim = steps::claim(pool, "model", "station", "worker", 30_000).await?
        .ok_or_else(|| sqlx::Error::Protocol("expired work not recovered".into()))?;
    assert_eq!(claim.claim_no, abandoned.claim_no + 1);
    assert!(!steps::complete(pool, &abandoned, &late).await?);
    let mut failure = Outcome::new(Status::Failure, json!(null));
    failure.class = Some("model_failed".into());
    failure.message = Some("Model service unavailable".into());
    let result = results::finish(claim.key, failure)?;
    assert!(steps::complete(pool, &claim, &result).await?);
    assert!(!steps::complete(pool, &claim, &result).await?);
    disconnect_at_commit(pool, first).await?;
    let mut successor = driver(pool, run, "successor").await?;
    let mut completed = 0;
    for _ in 0..200 {
        successor.tick().await?;
        sqlx::query("UPDATE flow.timer SET due_at=clock_timestamp()-interval '1 second' WHERE run_id=$1 AND kind='retry' AND EXISTS (SELECT 1 FROM flow.run WHERE run_id=$1 AND project_id=$2)")
            .bind(run).bind(PROJECT).execute(pool).await?;
        while let Some(next) = steps::claim(pool, "model", "station", "worker", 30_000).await? {
            completed += 1;
            assert_eq!(next.key.run_id, run);
            assert_eq!(next.key.attempt, 2);
            let result = results::finish(next.key, Outcome::new(Status::Success, json!("recovered")))?;
            assert!(steps::complete(pool, &next, &result).await?);
            assert!(!steps::complete(pool, &next, &result).await?);
        }
        if projects::status(pool, PROJECT, run).await?.as_deref() == Some("success") { break; }
    }
    let report = owner::inspect(pool, PROJECT, run).await?;
    assert_eq!(report["status"], "success", "{report}");
    assert_eq!(report["outcomes"][0]["attempts"], 2);
    assert_eq!(report["outcomes"][0]["output"], "recovered");
    assert_eq!(completed, 1);
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM flow.step s JOIN flow.run r ON r.run_id=s.run_id WHERE r.project_id=$1 AND s.run_id=$2")
        .bind(PROJECT).bind(run).fetch_one(pool).await?;
    assert_eq!(count, 2);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn terminal_run_refuses_late_worker_completion() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    sqlx::query("INSERT INTO flow.budget (project_id, ceiling, reserved) VALUES ($1, 7, 0)")
        .bind(PROJECT).execute(pool).await?;
    let source = "nodes: {work: {step: model, config: {prompt: go}}}";
    let run = owner::start_yaml(pool, PROJECT, "terminal-fence", source, json!({})).await?;
    let mut scheduler = driver(pool, run, "owner").await?;
    scheduler.tick().await?;
    let claim = steps::claim(pool, "model", "station", "worker", 30_000).await?
        .ok_or_else(|| sqlx::Error::Protocol("model step not queued".into()))?;
    sqlx::query("UPDATE flow.run SET status='cancelled' WHERE project_id=$1 AND run_id=$2")
        .bind(PROJECT).bind(run).execute(pool).await?;
    let result = results::finish(claim.key, Outcome::new(Status::Success, json!("late")))?;
    assert!(!steps::complete(pool, &claim, &result).await?);
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM flow.inbox i JOIN flow.run r ON r.run_id=i.run_id WHERE r.project_id=$1 AND r.run_id=$2 AND i.dedupe_key LIKE 'step:%'")
        .bind(PROJECT).bind(run).fetch_one(pool).await?;
    assert_eq!(count, 0);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn disconnected_paid_admission_leaves_one_dispatch_and_one_reservation_on_recovery() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    sqlx::query("INSERT INTO flow.budget (project_id, ceiling, reserved) VALUES ($1, 7, 0)")
        .bind(PROJECT)
        .execute(pool)
        .await?;
    let source = "nodes: {score: {step: model, config: {prompt: score}}}\n";
    let run = owner::start_yaml(pool, PROJECT, "paid", source, json!({})).await?;
    disconnect_at_commit(pool, driver(pool, run, "first").await?).await?;
    let balance = "SELECT reserved, (SELECT count(*) FROM flow.step WHERE run_id=$2)
                   FROM flow.budget WHERE project_id=$1";
    let mut successor = driver(pool, run, "replacement").await?;
    for turn in 0..=2 {
        if turn > 0 {
            successor.tick().await?;
        }
        let expected = if turn == 0 { (0, 0) } else { (7, 1) };
        let actual: (i64, i64) = sqlx::query_as(balance)
            .bind(PROJECT)
            .bind(run)
            .fetch_one(pool)
            .await?;
        assert_eq!(actual, expected);
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn disconnected_child_turn_preserves_accepted_approval_and_parent_result() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let source = r#"finish: review
nodes:
  review:
    step: workflow
    config:
      workflow: |
        finish: approve
        nodes:
          approve: {step: ask, config: {question: 'Ship it?'}}
"#;
    let run = owner::start_yaml(pool, PROJECT, "parent", source, json!({})).await?;
    let mut first = driver(pool, run, "first").await?;
    for _ in 0..6 {
        first.tick().await?;
    }
    let children = "SELECT run_id FROM flow.run WHERE parent_run=$1";
    let child: Uuid = sqlx::query_scalar(children).bind(run).fetch_one(pool).await?;
    let key = StepKey { run_id: child, execution: 0, firing: 1, attempt: 1 };
    assert!(owner::answer(pool, PROJECT, key, json!("approved")).await?);
    disconnect_at_commit(pool, first).await?;
    assert!(!owner::answer(pool, PROJECT, key, json!("denied")).await?);
    finish(pool, run, "success").await?;
    let recovered: Vec<Uuid> = sqlx::query_scalar(children).bind(run).fetch_all(pool).await?;
    assert_eq!(recovered, [child]);
    let child_report = owner::inspect(pool, PROJECT, child).await?;
    assert_eq!(child_report["result"], "approved", "{child_report}");
    let parent = owner::inspect(pool, PROJECT, run).await?;
    assert_eq!(parent["result"]["run_id"], json!(child), "{parent}");
    assert_eq!(parent["result"]["result"], "approved", "{parent}");
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn budget_waiting_child_survives_owner_takeover() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let source = r#"finish: review
nodes:
  review:
    step: workflow
    config:
      workflow: |
        finish: approve
        nodes:
          approve: {step: ask, config: {question: 'Ready?'}}
"#;
    let run = owner::start_yaml(pool, PROJECT, "waiting-child", source, json!({})).await?;
    let mut first = driver(pool, run, "first").await?;
    for _ in 0..6 {
        first.tick().await?;
    }
    let children = "SELECT run_id FROM flow.run WHERE project_id=$1 AND parent_run=$2";
    let child: Uuid = sqlx::query_scalar(children).bind(PROJECT).bind(run).fetch_one(pool).await?;
    let shard: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE project_id=$1 AND run_id=$2")
        .bind(PROJECT).bind(run).fetch_one(pool).await?;
    sqlx::query("UPDATE flow.run SET status='waiting-budget', budget_needed_microusd=1 WHERE project_id=$1 AND run_id=$2")
        .bind(PROJECT).bind(child).execute(pool).await?;
    drop(first);
    super::expire(pool, shard).await?;
    let mut successor = driver(pool, run, "successor").await?;
    for _ in 0..4 {
        successor.tick().await?;
    }
    assert_eq!(projects::status(pool, PROJECT, run).await?.as_deref(), Some("running"));
    let recovered: Vec<Uuid> = sqlx::query_scalar(children).bind(PROJECT).bind(run).fetch_all(pool).await?;
    assert_eq!(recovered, [child]);
    sqlx::query("UPDATE flow.run SET status='running', budget_needed_microusd=0 WHERE project_id=$1 AND run_id=$2")
        .bind(PROJECT).bind(child).execute(pool).await?;
    let key = StepKey { run_id: child, execution: 0, firing: 1, attempt: 1 };
    assert!(owner::answer(pool, PROJECT, key, json!("approved")).await?);
    for _ in 0..24 {
        successor.tick().await?;
        if projects::status(pool, PROJECT, run).await?.as_deref() == Some("success") {
            break;
        }
    }
    let parent = owner::inspect(pool, PROJECT, run).await?;
    assert_eq!(parent["status"], "success", "{parent}");
    assert_eq!(parent["result"]["run_id"], json!(child));
    assert_eq!(parent["result"]["result"], "approved");
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn disconnected_retry_turn_keeps_the_due_timer_and_fences_the_old_answer() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let source = "nodes:\n  confirm:\n    step: ask\n    config: {question: Ready}\n    budget: {timeout: 5m}\n    retry: {attempts: 2, initial: 1m, max: 2m, jitter: true}\n";
    let run = owner::start_yaml(pool, PROJECT, "retry", source, json!({})).await?;
    let mut first = driver(pool, run, "first").await?;
    for kind in ["timeout", "retry"] {
        first.tick().await?;
        let changed = sqlx::query("UPDATE flow.timer SET due_at=now()-interval '1 second' WHERE run_id=$1 AND kind=$2")
            .bind(run).bind(kind).execute(pool).await?;
        assert_eq!(changed.rows_affected(), 1);
    }
    disconnect_at_commit(pool, first).await?;
    let mut successor = driver(pool, run, "successor").await?;
    successor.tick().await?;
    let key = StepKey { run_id: run, execution: 0, firing: 1, attempt: 2 };
    assert!(!owner::answer(pool, PROJECT, StepKey { attempt: 1, ..key }, json!("old")).await?);
    assert!(owner::answer(pool, PROJECT, key, json!("new")).await?);
    for _ in 0..4 {
        successor.tick().await?;
    }
    let report = owner::inspect(pool, PROJECT, run).await?;
    assert_eq!(report["status"], "success", "{report}");
    assert_eq!(report["outcomes"][0]["attempts"], 2);
    assert_eq!(report["outcomes"][0]["output"], "new");
    let timers: i64 = sqlx::query_scalar("SELECT count(*) FROM flow.timer WHERE run_id=$1")
        .bind(run).fetch_one(pool).await?;
    assert_eq!(timers, 0);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn disconnected_cancel_turn_cannot_reopen_the_wait_or_dispatch_its_successor() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let source = "nodes: {review: {step: ask, config: {question: Ready}, next: ship}, ship: {step: noop}}\n";
    let run = owner::start_yaml(pool, PROJECT, "cancel", source, json!({})).await?;
    let mut first = driver(pool, run, "first").await?;
    first.tick().await?;
    let cancel = Event::Cancel(Target::Root);
    assert!(owner::control(pool, PROJECT, run, "stop", &cancel).await?);
    disconnect_at_commit(pool, first).await?;
    assert!(!owner::control(pool, PROJECT, run, "stop", &cancel).await?);
    finish(pool, run, "cancelled").await?;
    let key = StepKey { run_id: run, execution: 0, firing: 1, attempt: 1 };
    assert!(!owner::answer(pool, PROJECT, key, json!("late")).await?);
    let firings: Vec<i64> = sqlx::query_scalar("SELECT firing FROM flow.step WHERE run_id=$1")
        .bind(run).fetch_all(pool).await?;
    assert_eq!(firings, [1]);
    Ok(())
}
