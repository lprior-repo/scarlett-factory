use crate::support::{pool, request, scope, TestResult};
use scarlett_runtime::api_runs::{control::Actor, stages, start};
use scarlett_runtime::flow::owner::{HoldReason, Owner, StandardPolicy, release};
use serde_json::Value;

#[tokio::test]
#[ignore = "requires SCARLETT_PG_TEST_URL"]
async fn startup_pass_projects_unsignalled_run_once() -> TestResult {
    let pool = pool().await?;
    let scope = scope("startup-view")?;
    let run = start(&pool, &scope, request("startup-view", "Startup view")).await?.id;
    let mut tx = pool.begin().await?;
    release(
        &mut tx,
        scope.project(),
        run,
        HoldReason::Submitted,
        &Actor::User("user-1".to_owned()),
    )
    .await?;
    tx.commit().await?;
    let shard: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE project_id = $1 AND run_id = $2")
        .bind(scope.project()).bind(run).fetch_one(&pool).await?;
    let mut owner = Owner::new(pool.clone(), "startup-owner".into(), "startup-machine".into(), StandardPolicy::default());
    assert!(owner.claim(shard).await?);
    for _ in 0..8 { owner.tick().await?; }
    let rebuilt = stages::load(&pool, &scope, run).await?.ok_or("missing run")?;
    assert!(!rebuilt.projection.stages.is_empty());
    let first = stages::catchup::pass(&pool, None).await?;
    assert_eq!((first.scanned, first.projected), (1, 1));
    let stored: Value = sqlx::query_scalar("SELECT stages FROM public.scarlett_run_stage_views WHERE org = $1 AND project_id = $2 AND run_id = $3")
        .bind(scope.org()).bind(scope.project()).bind(run).fetch_one(&pool).await?;
    assert_eq!(stored, serde_json::to_value(&rebuilt.projection.stages)?);
    let second = stages::catchup::pass(&pool, None).await?;
    assert_eq!((second.scanned, second.projected), (1, 0));
    Ok(())
}
