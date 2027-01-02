use scarlett_runtime::flow::{
    owner::{self, Owner, StandardPolicy},
    store::types::StepKey,
};
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

const PRICE: i64 = 19;
type Test = Result<(), Box<dyn std::error::Error>>;
type Driver = Owner<StandardPolicy>;

const ASK_AND_MODEL: &str = r#"scopes: [shared]
nodes:
  start:
    step: noop
    parallel: [ask, model]
  ask:
    step: ask
    config: {question: "go?"}
  model:
    step: model
    config: {prompt: answer}
    scope: shared
    next: verify
  verify:
    run: 'exit 0'
    scope: shared
"#;

const TWO_MODELS: &str = r#"scopes: [shared]
nodes:
  start:
    step: noop
    parallel: [first, second]
  first:
    step: model
    config: {prompt: one}
    scope: shared
    next: verify
  verify:
    run: 'exit 0'
    scope: shared
  second:
    step: model
    config: {prompt: two}
    scope: shared
"#;

async fn driver(pool: &PgPool, run: Uuid, name: &str) -> Result<(Driver, i16), sqlx::Error> {
    let shard: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(run)
        .fetch_one(pool)
        .await?;
    let mut owner = Owner::new(
        pool.to_owned(),
        name.to_owned(),
        format!("{name}-machine"),
        StandardPolicy {
            model_cost: PRICE,
            ..StandardPolicy::default()
        },
    );
    assert!(owner.claim(shard).await?);
    Ok((owner, shard))
}

async fn fund(pool: &PgPool, project: &str, ceiling: i64) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO flow.budget (project_id, ceiling, reserved) VALUES ($1, $2, 0)
         ON CONFLICT (project_id) DO UPDATE SET ceiling = EXCLUDED.ceiling",
    )
    .bind(project)
    .bind(ceiling)
    .execute(pool)
    .await?;
    Ok(())
}

async fn acquiring(pool: &PgPool, run: Uuid) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar("SELECT count(*) FROM flow.scope WHERE run_id = $1 AND state = 'acquiring'")
        .bind(run)
        .fetch_one(pool)
        .await
}

async fn unapplied(pool: &PgPool, run: Uuid) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT count(*) FROM flow.inbox WHERE run_id = $1 AND dedupe_key <> 'start' AND applied_at IS NULL",
    )
    .bind(run)
    .fetch_one(pool)
    .await
}

async fn open_ask(pool: &PgPool, run: Uuid) -> Result<StepKey, sqlx::Error> {
    let (execution, firing, attempt): (i32, i64, i32) = sqlx::query_as(
        "SELECT execution, firing, attempt FROM flow.step
         WHERE run_id = $1 AND queue = 'wait' AND state = 'queued'",
    )
    .bind(run)
    .fetch_one(pool)
    .await?;
    Ok(StepKey {
        run_id: run,
        execution,
        firing,
        attempt,
    })
}

#[tokio::test]
async fn ask_answered_before_the_workspace_arrives_commits_and_advances() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let project = format!("owner-inflight-{}", Uuid::new_v4());
    fund(pool, &project, PRICE).await?;
    let run = owner::start_yaml(pool, &project, "inflight", ASK_AND_MODEL, json!({})).await?;
    let (mut driver, _) = driver(pool, run, "inflight-a").await?;
    driver.tick().await?;
    driver.tick().await?;
    assert_eq!(acquiring(pool, run).await?, 1);
    let key = open_ask(pool, run).await?;
    assert!(owner::answer(pool, &project, key, json!("yes")).await?);
    driver.tick().await?;
    assert_eq!(unapplied(pool, run).await?, 0);
    assert_eq!(acquiring(pool, run).await?, 1);
    Ok(())
}

#[tokio::test]
async fn ask_answered_across_an_owner_takeover_commits_and_advances() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let project = format!("owner-inflight-takeover-{}", Uuid::new_v4());
    fund(pool, &project, PRICE).await?;
    let run = owner::start_yaml(pool, &project, "inflight", ASK_AND_MODEL, json!({})).await?;
    let (mut first, shard) = driver(pool, run, "inflight-takeover-a").await?;
    first.tick().await?;
    first.tick().await?;
    assert_eq!(acquiring(pool, run).await?, 1);
    let key = open_ask(pool, run).await?;
    assert!(owner::answer(pool, &project, key, json!("yes")).await?);
    super::expire(pool, shard).await?;
    let (mut second, _) = driver(pool, run, "inflight-takeover-b").await?;
    second.tick().await?;
    second.tick().await?;
    assert_eq!(unapplied(pool, run).await?, 0);
    assert_eq!(acquiring(pool, run).await?, 1);
    Ok(())
}

#[tokio::test]
async fn second_model_funded_later_in_an_acquiring_scope_does_not_conflict() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let project = format!("owner-inflight-second-{}", Uuid::new_v4());
    fund(pool, &project, PRICE).await?;
    let run = owner::start_yaml(pool, &project, "inflight", TWO_MODELS, json!({})).await?;
    let (mut driver, _) = driver(pool, run, "inflight-second").await?;
    driver.tick().await?;
    driver.tick().await?;
    assert_eq!(acquiring(pool, run).await?, 1);
    fund(pool, &project, PRICE * 2).await?;
    for firing in [1, 2] {
        let key = StepKey {
            run_id: run,
            execution: 0,
            firing,
            attempt: 1,
        };
        owner::recheck(pool, &project, key, "funded").await?;
    }
    driver.tick().await?;
    driver.tick().await?;
    assert_eq!(unapplied(pool, run).await?, 0);
    assert_eq!(acquiring(pool, run).await?, 1);
    Ok(())
}
