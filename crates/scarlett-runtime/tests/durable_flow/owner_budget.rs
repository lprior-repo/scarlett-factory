use scarlett_runtime::flow::owner::{self, Owner, StandardPolicy};
use scarlett_runtime::flow::store::types::StepKey;
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

const MODEL_COST: i64 = 7;

type Test = Result<(), sqlx::Error>;

async fn driver(
    pool: &PgPool,
    run: Uuid,
    name: &str,
) -> Result<(Owner<StandardPolicy>, i16), sqlx::Error> {
    let shard: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(run)
        .fetch_one(pool)
        .await?;
    let mut owner = Owner::new(
        pool.to_owned(),
        name.to_owned(),
        format!("{name}-machine"),
        StandardPolicy {
            model_cost: MODEL_COST,
            approve_publish: false,
        },
    );
    assert!(owner.claim(shard).await?);
    Ok((owner, shard))
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn rechecking_a_wait_does_not_grant_funds_or_dispatch_an_attempt_twice() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let project = "review-money";
    let run = owner::start_yaml(
        pool,
        project,
        "first",
        "nodes: {agent: {step: model, config: {prompt: score}}}",
        json!({}),
    )
    .await?;
    sqlx::query("UPDATE flow.budget SET ceiling = 0 WHERE project_id = $1")
        .bind(project)
        .execute(pool)
        .await?;
    let (mut first, shard) = driver(pool, run, "before").await?;
    first.tick().await?;
    let key = StepKey {
        run_id: run,
        execution: 0,
        firing: 1,
        attempt: 1,
    };
    assert!(!owner::recheck(pool, "other", key, "wrong").await?);
    assert!(
        !owner::recheck(
            pool,
            project,
            StepKey {
                execution: 1,
                ..key
            },
            "wrong"
        )
        .await?
    );
    assert!(!owner::recheck(pool, project, StepKey { attempt: 2, ..key }, "wrong").await?);
    assert!(owner::recheck(pool, project, key, "out").await?);
    first.tick().await?;
    assert_eq!(
        owner::inspect(pool, project, run).await?["active"][0]["phase"],
        "admission"
    );
    sqlx::query("INSERT INTO flow.budget(project_id,ceiling) VALUES ($1,$2) ON CONFLICT (project_id) DO UPDATE SET ceiling = EXCLUDED.ceiling")
        .bind(project)
        .bind(2 * MODEL_COST)
        .execute(pool)
        .await?;
    assert!(!owner::recheck(pool, project, key, "out").await?);
    assert!(owner::recheck(pool, project, key, "funded").await?);
    assert!(owner::recheck(pool, project, key, "parallel").await?);
    super::expire(pool, shard).await?;
    let (mut second, _) = driver(pool, run, "after").await?;
    second.tick().await?;
    assert!(!owner::recheck(pool, project, key, "late").await?);
    let result: (i64,i64,i64) = sqlx::query_as(
        "SELECT reserved, (SELECT count(*) FROM flow.step WHERE run_id=$2 AND queue='model' AND state='queued'),
                (SELECT count(*) FROM flow.inbox WHERE run_id=$2 AND applied_at IS NULL)
         FROM flow.budget WHERE project_id=$1")
        .bind(project).bind(run).fetch_one(pool).await?;
    assert_eq!(result, (MODEL_COST, 1, 0));
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn stopped_admissions_cannot_be_revived_by_a_queued_review() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let project = "withdrawn";
    let run = owner::start_yaml(
        pool,
        project,
        "stop",
        "nodes: {agent: {step: model, config: {prompt: review}}}",
        json!({}),
    )
    .await?;
    sqlx::query("UPDATE flow.budget SET ceiling = 0 WHERE project_id = $1")
        .bind(project)
        .execute(pool)
        .await?;
    let (mut owner, _) = driver(pool, run, "stop").await?;
    owner.tick().await?;
    let key = StepKey {
        run_id: run,
        execution: 0,
        firing: 1,
        attempt: 1,
    };
    assert!(owner::recheck(pool, project, key, "funded").await?);
    sqlx::query("INSERT INTO flow.budget(project_id,ceiling) VALUES ($1,$2) ON CONFLICT (project_id) DO UPDATE SET ceiling = EXCLUDED.ceiling")
        .bind(project)
        .bind(MODEL_COST)
        .execute(pool)
        .await?;
    let stop = scarlett_flow::Event::Cancel(scarlett_flow::engine::Target::Root);
    assert!(owner::control(pool, project, run, "cancel", &stop).await?);
    owner.tick().await?;
    let result: (String, i64, i64) = sqlx::query_as(
        "SELECT r.status, b.reserved + b.spent, (SELECT count(*) FROM flow.step WHERE run_id=$1)
         FROM flow.run r JOIN flow.budget b USING (project_id) WHERE run_id=$1",
    )
    .bind(run)
    .fetch_one(pool)
    .await?;
    assert_eq!(result, ("cancelled".to_owned(), 0, 0));
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn concurrent_model_admissions_share_one_project_budget_across_takeover() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let project = format!("owner-budget-{}", Uuid::new_v4());
    sqlx::query("INSERT INTO flow.budget (project_id, ceiling, reserved) VALUES ($1, $2, 0) ON CONFLICT (project_id) DO UPDATE SET ceiling = EXCLUDED.ceiling")
        .bind(&project)
        .bind(MODEL_COST)
        .execute(pool)
        .await?;
    let source = "nodes: {score: {step: model, config: {prompt: score}}}";
    let first_run = owner::start_yaml(pool, &project, "first", source, json!({})).await?;
    let second_run = owner::start_yaml(pool, &project, "second", source, json!({})).await?;
    let (mut first, shard) = driver(pool, first_run, "owner-budget-a").await?;
    first.tick().await?;
    let winner: Uuid = sqlx::query_scalar("SELECT run_id FROM flow.step WHERE queue='model'")
        .fetch_one(pool)
        .await?;
    assert!(winner == first_run || winner == second_run);
    let (first_run, second_run) = if winner == first_run {
        (first_run, second_run)
    } else {
        (second_run, first_run)
    };

    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT reserved FROM flow.budget WHERE project_id = $1")
            .bind(&project)
            .fetch_one(pool)
            .await?,
        MODEL_COST
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM flow.step WHERE run_id = $1")
            .bind(first_run)
            .fetch_one(pool)
            .await?,
        1
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM flow.step WHERE run_id = $1")
            .bind(second_run)
            .fetch_one(pool)
            .await?,
        0
    );

    super::expire(pool, shard).await?;
    let (mut second, _) = driver(pool, second_run, "owner-budget-b").await?;
    second.tick().await?;
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT reserved FROM flow.budget WHERE project_id = $1")
            .bind(&project)
            .fetch_one(pool)
            .await?,
        MODEL_COST
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM flow.step WHERE run_id = $1")
            .bind(second_run)
            .fetch_one(pool)
            .await?,
        0
    );
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT status FROM flow.run WHERE run_id = $1")
            .bind(second_run)
            .fetch_one(pool)
            .await?,
        "running"
    );
    Ok(())
}
