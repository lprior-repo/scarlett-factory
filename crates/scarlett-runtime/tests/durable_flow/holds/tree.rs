use super::*;

const PARENT: &str = r#"nodes:
  review:
    step: workflow
    config:
      workflow: |
        nodes:
          inner: {step: judge, config: {prompt: one}, next: later}
          later: {step: judge, config: {prompt: two}}
"#;

const LATE_CHILD: &str = r#"nodes:
  first: {step: judge, config: {prompt: one}, next: review}
  review:
    step: workflow
    config:
      workflow: |
        nodes:
          inner: {step: noop}
"#;

async fn children(pool: &PgPool, run: Uuid) -> Result<Vec<Uuid>, sqlx::Error> {
    sqlx::query_scalar("SELECT run_id FROM flow.run WHERE parent_run = $1")
        .bind(run)
        .fetch_all(pool)
        .await
}

async fn tick_tree(pool: &PgPool, owner: &mut Owner<StandardPolicy>, run: Uuid) -> Test {
    for child in children(pool, run).await? {
        let shard: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
            .bind(child)
            .fetch_one(pool)
            .await?;
        owner.claim(shard).await?;
    }
    ticks(owner).await
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn a_pause_holds_the_whole_tree_and_a_childs_own_pause_outlives_it() -> Test {
    let db = crate::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let run = begin(pool, PARENT).await?;
    let mut driver = driver(pool, run).await?;
    ticks(&mut driver).await?;
    tick_tree(pool, &mut driver, run).await?;
    let child = *children(pool, run)
        .await?
        .first()
        .ok_or(sqlx::Error::RowNotFound)?;
    assert_eq!(attempts(pool, child).await?.len(), 1);

    hold(pool, run, HoldReason::Paused).await?;
    assert!(claim(pool).await?.is_none());
    hold(pool, child, HoldReason::Paused).await?;
    release(pool, run, HoldReason::Paused).await?;
    assert!(claim(pool).await?.is_none());
    release(pool, child, HoldReason::Paused).await?;
    let inner = taken(pool).await?;
    assert_eq!(inner.key.run_id, child);

    hold(pool, child, HoldReason::Paused).await?;
    hold(pool, run, HoldReason::Paused).await?;
    release(pool, child, HoldReason::Paused).await?;
    assert!(finish(pool, &inner, Status::Success).await?);
    tick_tree(pool, &mut driver, run).await?;
    assert_eq!(attempts(pool, child).await?.len(), 1);
    release(pool, run, HoldReason::Paused).await?;
    tick_tree(pool, &mut driver, run).await?;
    let later = taken(pool).await?;
    assert!(finish(pool, &later, Status::Success).await?);
    tick_tree(pool, &mut driver, run).await?;
    tick_tree(pool, &mut driver, run).await?;
    assert_eq!(status(pool, run).await?.as_deref(), Some("success"));
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn a_paused_run_launches_no_child() -> Test {
    let db = crate::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let run = begin(pool, LATE_CHILD).await?;
    let mut driver = driver(pool, run).await?;
    ticks(&mut driver).await?;
    let first = taken(pool).await?;
    hold(pool, run, HoldReason::Paused).await?;
    assert!(finish(pool, &first, Status::Success).await?);
    ticks(&mut driver).await?;
    assert!(children(pool, run).await?.is_empty());
    release(pool, run, HoldReason::Paused).await?;
    ticks(&mut driver).await?;
    tick_tree(pool, &mut driver, run).await?;
    tick_tree(pool, &mut driver, run).await?;
    assert_eq!(children(pool, run).await?.len(), 1);
    assert_eq!(status(pool, run).await?.as_deref(), Some("success"));
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn cancelling_a_paused_parent_cancels_its_child() -> Test {
    let db = crate::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let run = begin(pool, PARENT).await?;
    let mut driver = driver(pool, run).await?;
    ticks(&mut driver).await?;
    tick_tree(pool, &mut driver, run).await?;
    let child = *children(pool, run)
        .await?
        .first()
        .ok_or(sqlx::Error::RowNotFound)?;
    hold(pool, run, HoldReason::Paused).await?;
    assert!(owner::cancel_execution(pool, PROJECT, run, 0).await?);
    for _ in 0..4 {
        tick_tree(pool, &mut driver, run).await?;
        sqlx::query(
            "UPDATE flow.timer SET due_at = clock_timestamp()
             WHERE run_id = ANY($1) AND kind = 'cancel_grace'",
        )
        .bind([run, child])
        .execute(pool)
        .await?;
    }
    assert_eq!(status(pool, child).await?.as_deref(), Some("cancelled"));
    assert_eq!(status(pool, run).await?.as_deref(), Some("cancelled"));
    Ok(())
}
