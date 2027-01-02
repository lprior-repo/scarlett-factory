use scarlett_flow::{Event, engine::Target};
use scarlett_runtime::flow::{
    owner::{self, Owner, StandardPolicy},
    steps::workspace::Workspaces,
    store::projects,
};
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

const PRICE: i64 = 19;
type Test = Result<(), Box<dyn std::error::Error>>;
type Driver = Owner<StandardPolicy>;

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

async fn assert_unstarted(pool: &PgPool, project: &str, run: Uuid) -> Test {
    assert_eq!(
        projects::status(pool, project, run).await?.as_deref(),
        Some("cancelled")
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM flow.step WHERE run_id = $1 AND queue = 'model'"
        )
        .bind(run)
        .fetch_one(pool)
        .await?,
        0
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM flow.model_receipt WHERE run_id = $1")
            .bind(run)
            .fetch_one(pool)
            .await?,
        0
    );
    assert_eq!(
        owner::inspect(pool, project, run).await?["cost_microusd"],
        0
    );
    let budget: (i64, i64) =
        sqlx::query_as("SELECT reserved, spent FROM flow.budget WHERE project_id = $1")
            .bind(project)
            .fetch_one(pool)
            .await?;
    assert_eq!(budget, (0, 0));
    Ok(())
}

#[tokio::test]
#[ignore]
async fn root_kill_before_first_tick_leaves_flat_model_unstarted() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let project = format!("owner-unstarted-flat-{}", Uuid::new_v4());
    sqlx::query("INSERT INTO flow.budget (project_id, ceiling, reserved) VALUES ($1, $2, 0) ON CONFLICT (project_id) DO UPDATE SET ceiling = EXCLUDED.ceiling")
        .bind(&project)
        .bind(PRICE)
        .execute(pool)
        .await?;
    let run = owner::start_yaml(
        pool,
        &project,
        "flat",
        "nodes: {answer: {step: model, config: {prompt: answer}}}",
        json!({}),
    )
    .await?;
    assert!(
        owner::control(
            pool,
            &project,
            run,
            "kill-before-first-tick",
            &Event::Kill(Target::Root)
        )
        .await?
    );
    let (mut owner, _) = driver(pool, run, "owner-unstarted-flat").await?;
    for _ in 0..4 {
        owner.tick().await?;
        if projects::status(pool, &project, run).await?.as_deref() == Some("cancelled") {
            break;
        }
    }
    assert_unstarted(pool, &project, run).await
}

#[tokio::test]
#[ignore]
async fn root_kill_before_workspace_acquire_cancels_process_and_model_without_queue_claims() -> Test
{
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let project = format!("owner-unstarted-scope-{}", Uuid::new_v4());
    sqlx::query("INSERT INTO flow.budget (project_id, ceiling, reserved) VALUES ($1, $2, 0) ON CONFLICT (project_id) DO UPDATE SET ceiling = EXCLUDED.ceiling")
        .bind(&project)
        .bind(PRICE)
        .execute(pool)
        .await?;
    let source = r#"scopes: [shared]
nodes:
  start:
    step: noop
    parallel: [process, model]
  process:
    run: 'exit 0'
    scope: shared
  model:
    step: model
    config: {prompt: answer}
    scope: shared
"#;
    let run = owner::start_yaml(pool, &project, "shared", source, json!({})).await?;
    let (mut owner, _) = driver(pool, run, "owner-unstarted-scope").await?;
    let root = tempfile::tempdir()?;
    let spaces = Workspaces::new(
        pool.to_owned(),
        "owner-unstarted-scope-machine".into(),
        "owner-unstarted-scope-spaces".into(),
        root.path().to_owned(),
        None,
    )
    .await?;
    spaces.heartbeat().await?;
    owner.tick().await?;
    owner.tick().await?;
    let acquiring: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow.scope WHERE run_id = $1 AND state = 'acquiring'",
    )
    .bind(run)
    .fetch_one(pool)
    .await?;
    assert_eq!(acquiring, 1);
    assert!(
        owner::control(
            pool,
            &project,
            run,
            "kill-before-workspace",
            &Event::Kill(Target::Root)
        )
        .await?
    );
    for _ in 0..4 {
        owner.tick().await?;
        if projects::status(pool, &project, run).await?.as_deref() == Some("cancelled") {
            break;
        }
    }
    assert!(!spaces.tick().await?);
    assert_eq!(sqlx::query_scalar::<_, i64>("SELECT count(*) FROM flow.step WHERE run_id = $1 AND queue IN ('sandbox', 'model') AND claimed_by IS NOT NULL")
        .bind(run).fetch_one(pool).await?, 0);
    assert_unstarted(pool, &project, run).await
}
