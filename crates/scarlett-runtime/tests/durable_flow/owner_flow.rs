use scarlett_flow::Event;
use scarlett_flow::engine::Target;
use scarlett_runtime::flow::owner::{self, Owner, StandardPolicy};
use scarlett_runtime::flow::store::{projects, types::StepKey};
use serde_json::json;
use sqlx::{PgPool, Row};
use uuid::Uuid;

mod answer;
mod answer_deadline;
mod cancel_execution;
mod committed_reports;
mod structured_choice;

const PROJECT: &str = "owner-flow";

async fn driver(
    pool: &PgPool,
    run: Uuid,
    owner_name: &str,
) -> Result<(Owner<StandardPolicy>, i16), sqlx::Error> {
    let shard: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(run)
        .fetch_one(pool)
        .await?;
    let mut owner = Owner::new(
        pool.to_owned(),
        owner_name.to_owned(),
        format!("{owner_name}-machine"),
        StandardPolicy::default(),
    );
    assert!(owner.claim(shard).await?);
    Ok((owner, shard))
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn parallel_yaml_persists_and_replays_all_five_outputs() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let source = include_str!("../../../scarlett-flow/examples/parallel.yaml");
    let run =
        owner::start_yaml(pool, PROJECT, "diamond", source, json!({"approved": true})).await?;
    let (mut owner, _) = driver(pool, run, "diamond-owner").await?;
    for _ in 0..32 {
        owner.tick().await?;
        if projects::status(pool, PROJECT, run).await?.as_deref() == Some("success") {
            break;
        }
    }
    drop(owner);
    let report = owner::inspect(pool, PROJECT, run).await?;
    assert_eq!(report["status"], "success");
    assert_eq!(report["result"], 42);
    let outcomes = report["outcomes"]
        .as_array()
        .ok_or(sqlx::Error::RowNotFound)?;
    assert_eq!(outcomes.len(), 5);
    for (name, expected) in [
        ("seed", 20),
        ("double", 40),
        ("delta", 2),
        ("combine", 42),
        ("done", 42),
    ] {
        let outcome = outcomes
            .iter()
            .find(|item| item["node"] == name)
            .ok_or(sqlx::Error::RowNotFound)?;
        assert_eq!(outcome["output"], expected, "{name}");
    }
    Ok(())
}

async fn wait_key(pool: &PgPool, run: Uuid) -> Result<StepKey, sqlx::Error> {
    let row = sqlx::query("SELECT execution, firing, attempt FROM flow.step WHERE run_id = $1 AND queue = 'wait' AND state = 'queued' ORDER BY firing LIMIT 1").bind(run).fetch_one(pool).await?;
    Ok(StepKey {
        run_id: run,
        execution: row.try_get("execution")?,
        firing: row.try_get("firing")?,
        attempt: row.try_get("attempt")?,
    })
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn noop_ask_noop_survives_owner_takeover_and_answer_is_single_use() -> Result<(), sqlx::Error>
{
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let project = format!("{PROJECT}-{}", Uuid::new_v4());
    let key = "bounded";
    let source = "nodes: {first: {step: noop, next: ask}, ask: {step: ask, config: {question: Ready}, next: last}, last: {step: noop}}\n";
    let run = owner::start_yaml(pool, &project, key, source, json!({"approved": true})).await?;
    assert_eq!(
        owner::start_yaml(pool, &project, key, source, json!({"approved": true})).await?,
        run
    );
    assert!(
        owner::start_yaml(pool, &project, key, source, json!({}))
            .await
            .is_err()
    );
    let (mut first, shard) = driver(pool, run, "owner-flow-a").await?;
    for _ in 0..8 {
        first.tick().await?;
        if sqlx::query_scalar::<_, i64>("SELECT count(*) FROM flow.step WHERE run_id = $1 AND queue = 'wait' AND state = 'queued'").bind(run).fetch_one(pool).await? > 0 { break; }
    }
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM flow.step WHERE run_id = $1 AND firing = 1"
        )
        .bind(run)
        .fetch_one(pool)
        .await?,
        1
    );
    let answer_key = wait_key(pool, run).await?;
    assert!(!owner::answer(pool, &format!("{project}-wrong"), answer_key, json!("yes")).await?);
    super::expire(pool, shard).await?;
    let (mut second, _) = driver(pool, run, "owner-flow-b").await?;
    assert!(owner::answer(pool, &project, answer_key, json!("yes")).await?);
    assert!(!owner::answer(pool, &project, answer_key, json!("again")).await?);
    for _ in 0..16 {
        second.tick().await?;
        if projects::status(pool, &project, run).await?.as_deref() == Some("success") {
            break;
        }
    }
    assert_eq!(
        projects::status(pool, &project, run).await?.as_deref(),
        Some("success")
    );
    let completed: Vec<(i64, i32, String)> = sqlx::query_as(
        "SELECT firing, attempt, state FROM flow.step WHERE run_id = $1 ORDER BY firing",
    )
    .bind(run)
    .fetch_all(pool)
    .await?;
    assert_eq!(
        completed,
        vec![
            (1, 1, "done".into()),
            (2, 1, "done".into()),
            (3, 1, "done".into())
        ]
    );
    let report = owner::inspect(pool, &project, run).await?;
    assert_eq!(report["status"], "success");
    assert!(
        report["timeline"]
            .as_array()
            .is_some_and(|timeline| !timeline.is_empty())
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn cancel_is_deduplicated_and_model_reservation_survives_takeover() -> Result<(), sqlx::Error>
{
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let project = format!("{PROJECT}-cancel-{}", Uuid::new_v4());
    let run = owner::start_yaml(
        pool,
        &project,
        "cancel",
        "nodes: {wait: {step: ask, config: {question: Ready}}}\n",
        json!({}),
    )
    .await?;
    let (mut owner, shard) = driver(pool, run, "owner-flow-cancel").await?;
    owner.tick().await?;
    let cancel = Event::Cancel(Target::Root);
    assert!(owner::control(pool, &project, run, "cancel-once", &cancel).await?);
    assert!(!owner::control(pool, &project, run, "cancel-once", &cancel).await?);
    super::expire(pool, shard).await?;
    let (mut replacement, _) = driver(pool, run, "owner-flow-cancel-b").await?;
    replacement.tick().await?;
    replacement.tick().await?;
    assert_eq!(
        projects::status(pool, &project, run).await?.as_deref(),
        Some("cancelled")
    );
    assert_eq!(sqlx::query_scalar::<_, i64>("SELECT count(*) FROM flow.inbox WHERE run_id = $1 AND dedupe_key = 'external:control:0:cancel-once'").bind(run).fetch_one(pool).await?, 1);
    assert!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM flow.record WHERE run_id = $1")
            .bind(run)
            .fetch_one(pool)
            .await?
            > 0
    );

    super::expire(pool, shard).await?;
    let paid_project = format!("{PROJECT}-paid-{}", Uuid::new_v4());
    sqlx::query("INSERT INTO flow.budget (project_id, ceiling, reserved) VALUES ($1, 7, 0) ON CONFLICT (project_id) DO UPDATE SET ceiling = EXCLUDED.ceiling")
        .bind(&paid_project)
        .execute(pool)
        .await?;
    let paid_run = owner::start_yaml(
        pool,
        &paid_project,
        "model",
        "nodes: {score: {step: model, config: {prompt: score}}}\n",
        json!({}),
    )
    .await?;
    let shard: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(paid_run)
        .fetch_one(pool)
        .await?;
    let mut paid_owner = Owner::new(
        pool.clone(),
        "owner-flow-paid-a".into(),
        "owner-flow-paid-machine".into(),
        StandardPolicy {
            model_cost: 7,
            approve_publish: false,
        },
    );
    assert!(paid_owner.claim(shard).await?);
    paid_owner.tick().await?;
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT reserved FROM flow.budget WHERE project_id = $1")
            .bind(&paid_project)
            .fetch_one(pool)
            .await?,
        7
    );
    super::expire(pool, shard).await?;
    let mut paid_replacement = Owner::new(
        pool.clone(),
        "owner-flow-paid-b".into(),
        "owner-flow-paid-machine-b".into(),
        StandardPolicy {
            model_cost: 7,
            approve_publish: false,
        },
    );
    assert!(paid_replacement.claim(shard).await?);
    paid_replacement.tick().await?;
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT reserved FROM flow.budget WHERE project_id = $1")
            .bind(&paid_project)
            .fetch_one(pool)
            .await?,
        7
    );
    Ok(())
}
