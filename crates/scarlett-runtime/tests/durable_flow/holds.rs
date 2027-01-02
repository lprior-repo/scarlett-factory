use scarlett_flow::Event;
use scarlett_flow::engine::{Outcome, Status};
use scarlett_flow::ids::FiringId;
use scarlett_runtime::flow::owner::{
    self, Discarded, HoldChange, HoldReason, Owner, StandardPolicy,
};
use scarlett_runtime::flow::store::{
    expiry, projects, steps,
    types::{StepClaim, StepKey},
};
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

mod claim_plan;
mod discard;
mod tree;

type Test = Result<(), sqlx::Error>;

const PROJECT: &str = "holds";
const TWO_JUDGES: &str = "nodes: {first: {step: judge, config: {prompt: one}, next: second}, second: {step: judge, config: {prompt: two}}}";

async fn begin(pool: &PgPool, source: &str) -> Result<Uuid, sqlx::Error> {
    owner::start_yaml(
        pool,
        PROJECT,
        &Uuid::new_v4().to_string(),
        source,
        json!({}),
    )
    .await
}

async fn driver(pool: &PgPool, run: Uuid) -> Result<Owner<StandardPolicy>, sqlx::Error> {
    let shard: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(run)
        .fetch_one(pool)
        .await?;
    let mut owner = Owner::new(
        pool.to_owned(),
        "holds-owner".into(),
        "holds-machine".into(),
        StandardPolicy::default(),
    );
    assert!(owner.claim(shard).await?);
    Ok(owner)
}

async fn ticks(owner: &mut Owner<StandardPolicy>) -> Test {
    for _ in 0..8 {
        owner.tick().await?;
    }
    Ok(())
}

async fn hold(pool: &PgPool, run: Uuid, reason: HoldReason) -> Result<HoldChange, sqlx::Error> {
    let mut tx = pool.begin().await?;
    let change = owner::hold(&mut tx, PROJECT, run, reason).await?;
    tx.commit().await?;
    Ok(change)
}

async fn release(pool: &PgPool, run: Uuid, reason: HoldReason) -> Result<HoldChange, sqlx::Error> {
    let mut tx = pool.begin().await?;
    let change = owner::release(&mut tx, PROJECT, run, reason, &scarlett_runtime::api_runs::control::Actor::System("test".into())).await?;
    tx.commit().await?;
    Ok(change)
}

async fn status(pool: &PgPool, run: Uuid) -> Result<Option<String>, sqlx::Error> {
    projects::status(pool, PROJECT, run).await
}

async fn attempts(pool: &PgPool, run: Uuid) -> Result<Vec<(i64, i32, String)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT firing, attempt, state FROM flow.step WHERE run_id = $1 ORDER BY firing, attempt",
    )
    .bind(run)
    .fetch_all(pool)
    .await
}

async fn claim(pool: &PgPool) -> Result<Option<StepClaim>, sqlx::Error> {
    steps::claim(pool, "judge", "holds-machine", "holds-worker", 30_000).await
}

async fn taken(pool: &PgPool) -> Result<StepClaim, sqlx::Error> {
    claim(pool).await?.ok_or(sqlx::Error::RowNotFound)
}

async fn finish(pool: &PgPool, claim: &StepClaim, status: Status) -> Result<bool, sqlx::Error> {
    let number = |value: i64| u32::try_from(value).map_err(|_| sqlx::Error::RowNotFound);
    let event = Event::Finished {
        firing: FiringId::new(number(claim.key.firing)?),
        attempt: number(i64::from(claim.key.attempt))?,
        outcome: Outcome::new(status, Value::Null),
    };
    let body = serde_json::to_string(&event).map_err(|_| sqlx::Error::RowNotFound)?;
    steps::complete(pool, claim, &body).await
}

async fn records(pool: &PgPool, run: Uuid) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar("SELECT next_seq FROM flow.run WHERE run_id = $1")
        .bind(run)
        .fetch_one(pool)
        .await
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn an_unstarted_run_waits_until_its_last_hold_is_released() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let run = begin(pool, "nodes: {only: {step: noop}}").await?;
    assert_eq!(
        hold(pool, run, HoldReason::Submitted).await?,
        HoldChange::Changed
    );
    assert_eq!(
        hold(pool, run, HoldReason::Approval).await?,
        HoldChange::Changed
    );
    assert_eq!(
        hold(pool, run, HoldReason::Approval).await?,
        HoldChange::Unchanged
    );
    let mut driver = driver(pool, run).await?;
    ticks(&mut driver).await?;
    assert_eq!(records(pool, run).await?, 0);

    assert_eq!(
        release(pool, run, HoldReason::Paused).await?,
        HoldChange::Unchanged
    );
    assert_eq!(
        release(pool, run, HoldReason::Submitted).await?,
        HoldChange::Changed
    );
    ticks(&mut driver).await?;
    assert_eq!(records(pool, run).await?, 0);
    assert_eq!(
        owner::holds(pool, PROJECT, run).await?,
        [HoldReason::Approval]
    );

    assert_eq!(
        release(pool, run, HoldReason::Approval).await?,
        HoldChange::Changed
    );
    assert_eq!(
        release(pool, run, HoldReason::Approval).await?,
        HoldChange::Unchanged
    );
    ticks(&mut driver).await?;
    assert_eq!(status(pool, run).await?.as_deref(), Some("success"));
    assert_eq!(
        hold(pool, run, HoldReason::Paused).await?,
        HoldChange::Ended
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn rolled_back_release_leaves_no_audit_and_report_is_scoped() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let run = begin(pool, TWO_JUDGES).await?;
    hold(pool, run, HoldReason::Paused).await?;
    let actor = scarlett_runtime::api_runs::control::Actor::User("operator".into());
    let mut tx = pool.begin().await?;
    assert_eq!(owner::release(&mut tx, PROJECT, run, HoldReason::Paused, &actor).await?, HoldChange::Changed);
    tx.rollback().await?;
    let report = owner::inspect(pool, PROJECT, run).await?;
    assert_eq!(report["human_intervention_count"], 0);
    assert_eq!(report["work_provenance"], "no_recorded_human_intervention");
    assert_eq!(owner::holds(pool, PROJECT, run).await?, [HoldReason::Paused]);
    assert!(matches!(owner::inspect(pool, "other", run).await, Err(sqlx::Error::RowNotFound)));
    let mut tx = pool.begin().await?;
    assert_eq!(owner::release(&mut tx, PROJECT, run, HoldReason::Paused, &actor).await?, HoldChange::Changed);
    tx.commit().await?;
    let report = owner::inspect(pool, PROJECT, run).await?;
    assert_eq!(report["human_intervention_count"], 1);
    assert_eq!(report["work_provenance"], "human_assisted");
    sqlx::query("UPDATE flow.run SET intervention_audit_enabled = false WHERE project_id = $1 AND run_id = $2")
        .bind(PROJECT).bind(run).execute(pool).await?;
    let report = owner::inspect(pool, PROJECT, run).await?;
    assert!(report["human_intervention_count"].is_null());
    assert_eq!(report["work_provenance"], "unknown");
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn another_project_cannot_see_or_change_a_hold() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let run = begin(pool, TWO_JUDGES).await?;
    hold(pool, run, HoldReason::Paused).await?;
    let mut tx = pool.begin().await?;
    assert_eq!(
        owner::release(&mut tx, "other", run, HoldReason::Paused, &scarlett_runtime::api_runs::control::Actor::System("test".into())).await?,
        HoldChange::Missing
    );
    assert_eq!(
        owner::hold(&mut tx, "other", run, HoldReason::Approval).await?,
        HoldChange::Missing
    );
    assert_eq!(
        owner::discard(&mut tx, "other", run, None).await?,
        Discarded::Missing
    );
    tx.commit().await?;
    assert!(owner::holds(pool, "other", run).await?.is_empty());
    assert_eq!(
        owner::holds(pool, PROJECT, run).await?,
        [HoldReason::Paused]
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn a_pause_lets_running_work_finish_and_holds_the_next_attempt() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let run = begin(pool, TWO_JUDGES).await?;
    let mut driver = driver(pool, run).await?;
    ticks(&mut driver).await?;
    let first = taken(pool).await?;
    hold(pool, run, HoldReason::Paused).await?;
    assert!(finish(pool, &first, Status::Success).await?);
    ticks(&mut driver).await?;
    assert_eq!(attempts(pool, run).await?, [(1, 1, "done".to_owned())]);
    assert!(records(pool, run).await? > 0);

    let shard: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(run)
        .fetch_one(pool)
        .await?;
    super::expire(pool, shard).await?;
    drop(driver);
    let mut next = self::driver(pool, run).await?;
    ticks(&mut next).await?;
    assert_eq!(attempts(pool, run).await?.len(), 1);

    release(pool, run, HoldReason::Paused).await?;
    ticks(&mut next).await?;
    let second = taken(pool).await?;
    assert_eq!(second.key.firing, 2);
    assert!(finish(pool, &second, Status::Success).await?);
    ticks(&mut next).await?;
    assert_eq!(status(pool, run).await?.as_deref(), Some("success"));
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn a_release_computed_against_an_older_turn_is_not_lost() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let run = begin(pool, TWO_JUDGES).await?;
    let mut driver = driver(pool, run).await?;
    hold(pool, run, HoldReason::Paused).await?;
    release(pool, run, HoldReason::Paused).await?;
    hold(pool, run, HoldReason::Paused).await?;
    release(pool, run, HoldReason::Paused).await?;
    ticks(&mut driver).await?;
    assert_eq!(attempts(pool, run).await?, [(1, 1, "queued".to_owned())]);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn a_held_run_gives_no_queued_or_reclaimed_step_to_a_worker() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let run = begin(pool, TWO_JUDGES).await?;
    let mut driver = driver(pool, run).await?;
    ticks(&mut driver).await?;
    hold(pool, run, HoldReason::Paused).await?;
    assert!(claim(pool).await?.is_none());
    release(pool, run, HoldReason::Paused).await?;
    let lost = taken(pool).await?;
    hold(pool, run, HoldReason::Paused).await?;
    sqlx::query("UPDATE flow.step SET claim_until = clock_timestamp() - interval '1 second' WHERE run_id = $1")
        .bind(run)
        .execute(pool)
        .await?;
    assert_eq!(expiry::sweep(pool, 10).await?, 1);
    assert_eq!(attempts(pool, run).await?, [(1, 1, "queued".to_owned())]);
    assert!(claim(pool).await?.is_none());
    assert!(!finish(pool, &lost, Status::Success).await?);
    release(pool, run, HoldReason::Paused).await?;
    assert_eq!(taken(pool).await?.claim_no, lost.claim_no + 1);
    Ok(())
}

async fn due(pool: &PgPool, key: StepKey, kind: &str) -> Test {
    let changed = sqlx::query(
        "UPDATE flow.timer SET due_at = clock_timestamp()
         WHERE run_id = $1 AND firing = $2 AND attempt = $3 AND kind = $4",
    )
    .bind(key.run_id)
    .bind(key.firing)
    .bind(key.attempt)
    .bind(kind)
    .execute(pool)
    .await?
    .rows_affected();
    assert_eq!(changed, 1);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn deadlines_of_running_steps_fire_while_held_and_their_retry_waits() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let source = "nodes:\n  check:\n    step: judge\n    config: {prompt: one}\n    budget: {timeout: 5m}\n    retry: {attempts: 2, initial: 1m, max: 2m}\n";
    let run = begin(pool, source).await?;
    let mut driver = driver(pool, run).await?;
    ticks(&mut driver).await?;
    let first = taken(pool).await?;
    hold(pool, run, HoldReason::Paused).await?;
    due(pool, first.key, "timeout").await?;
    ticks(&mut driver).await?;
    assert!(!finish(pool, &first, Status::Success).await?);
    due(pool, first.key, "retry").await?;
    ticks(&mut driver).await?;
    assert_eq!(attempts(pool, run).await?.len(), 1);
    assert_eq!(status(pool, run).await?.as_deref(), Some("running"));
    release(pool, run, HoldReason::Paused).await?;
    ticks(&mut driver).await?;
    assert_eq!(taken(pool).await?.key.attempt, 2);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn time_spent_held_in_the_queue_is_not_charged_to_the_step() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let source =
        "nodes:\n  check:\n    step: judge\n    config: {prompt: one}\n    budget: {timeout: 5m}\n";
    let run = begin(pool, source).await?;
    let mut driver = driver(pool, run).await?;
    ticks(&mut driver).await?;
    hold(pool, run, HoldReason::Paused).await?;
    for statement in [
        "UPDATE flow.step SET created_at = created_at - interval '1 hour' WHERE run_id = $1",
        "UPDATE flow.hold SET since = since - interval '1 hour' WHERE run_id = $1",
        "UPDATE flow.timer SET due_at = due_at - interval '1 hour' WHERE run_id = $1",
    ] {
        sqlx::query(statement).bind(run).execute(pool).await?;
    }
    ticks(&mut driver).await?;
    assert_eq!(attempts(pool, run).await?, [(1, 1, "queued".to_owned())]);
    release(pool, run, HoldReason::Paused).await?;
    let left: f64 = sqlx::query_scalar(
        "SELECT extract(epoch FROM due_at - clock_timestamp())::float8 FROM flow.timer
         WHERE run_id = $1 AND kind = 'timeout'",
    )
    .bind(run)
    .fetch_one(pool)
    .await?;
    assert!((240.0..=300.0).contains(&left), "{left}");
    ticks(&mut driver).await?;
    assert_eq!(taken(pool).await?.key.run_id, run);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn a_paused_run_is_cancelled_even_behind_a_step_result() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let source = "nodes: {left: {step: judge, config: {prompt: one}, next: after}, right: {step: judge, config: {prompt: two}}, after: {step: judge, config: {prompt: three}}}";
    let run = begin(pool, source).await?;
    let mut driver = driver(pool, run).await?;
    ticks(&mut driver).await?;
    let left = taken(pool).await?;
    let right = taken(pool).await?;
    hold(pool, run, HoldReason::Paused).await?;
    assert!(finish(pool, &left, Status::Success).await?);
    assert!(owner::cancel_execution(pool, PROJECT, run, 0).await?);
    ticks(&mut driver).await?;
    assert_eq!(
        steps::renew(pool, &right, 30_000).await?.as_deref(),
        Some("cancel")
    );
    due(pool, right.key, "cancel_grace").await?;
    ticks(&mut driver).await?;
    assert_eq!(status(pool, run).await?.as_deref(), Some("cancelled"));
    Ok(())
}
