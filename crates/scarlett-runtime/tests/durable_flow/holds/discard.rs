use super::*;

async fn drop_run(
    pool: &PgPool,
    run: Uuid,
    under: Option<HoldReason>,
) -> Result<Discarded, sqlx::Error> {
    let mut tx = pool.begin().await?;
    let result = owner::discard(&mut tx, PROJECT, run, under).await?;
    tx.commit().await?;
    Ok(result)
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn a_discarded_run_never_starts_and_cannot_be_approved() -> Test {
    let db = crate::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let run = begin(pool, TWO_JUDGES).await?;
    hold(pool, run, HoldReason::Approval).await?;
    let mut driver = driver(pool, run).await?;
    ticks(&mut driver).await?;
    assert_eq!(drop_run(pool, run, None).await?, Discarded::Discarded);
    assert_eq!(drop_run(pool, run, None).await?, Discarded::Ended);
    assert_eq!(
        release(pool, run, HoldReason::Approval).await?,
        HoldChange::Ended
    );
    ticks(&mut driver).await?;
    assert_eq!(records(pool, run).await?, 0);
    assert!(attempts(pool, run).await?.is_empty());
    assert_eq!(status(pool, run).await?.as_deref(), Some("cancelled"));
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn a_run_that_has_begun_cannot_be_discarded() -> Test {
    let db = crate::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let run = begin(pool, TWO_JUDGES).await?;
    let mut driver = driver(pool, run).await?;
    ticks(&mut driver).await?;
    hold(pool, run, HoldReason::Paused).await?;
    assert_eq!(drop_run(pool, run, None).await?, Discarded::Started);
    assert_eq!(status(pool, run).await?.as_deref(), Some("running"));
    assert_eq!(attempts(pool, run).await?.len(), 1);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn discard_and_approve_race_with_exactly_one_winner_in_both_orders() -> Test {
    let db = crate::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let approval = Some(HoldReason::Approval);

    let run = begin(pool, TWO_JUDGES).await?;
    hold(pool, run, HoldReason::Approval).await?;
    let mut winner = pool.begin().await?;
    assert_eq!(
        owner::discard(&mut winner, PROJECT, run, approval).await?,
        Discarded::Discarded
    );
    let racing = pool.to_owned();
    let loser = tokio::spawn(async move { release(&racing, run, HoldReason::Approval).await });
    blocked(pool).await?;
    winner.commit().await?;
    assert_eq!(joined(loser).await?, HoldChange::Ended);
    assert_eq!(status(pool, run).await?.as_deref(), Some("cancelled"));

    let run = begin(pool, TWO_JUDGES).await?;
    hold(pool, run, HoldReason::Approval).await?;
    let mut winner = pool.begin().await?;
    assert_eq!(
        owner::release(&mut winner, PROJECT, run, HoldReason::Approval, &scarlett_runtime::api_runs::control::Actor::System("test".into())).await?,
        HoldChange::Changed
    );
    let racing = pool.to_owned();
    let loser = tokio::spawn(async move { drop_run(&racing, run, approval).await });
    blocked(pool).await?;
    winner.commit().await?;
    assert_eq!(joined(loser).await?, Discarded::Released);
    let mut driver = driver(pool, run).await?;
    ticks(&mut driver).await?;
    assert_eq!(attempts(pool, run).await?, [(1, 1, "queued".to_owned())]);
    Ok(())
}

async fn joined<T>(
    task: tokio::task::JoinHandle<Result<T, sqlx::Error>>,
) -> Result<T, sqlx::Error> {
    task.await.map_err(|_| sqlx::Error::WorkerCrashed)?
}

async fn blocked(pool: &PgPool) -> Test {
    for _ in 0..500 {
        let waiting: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM pg_stat_activity
             WHERE datname = current_database() AND wait_event_type = 'Lock')",
        )
        .fetch_one(pool)
        .await?;
        if waiting {
            return Ok(());
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    Err(sqlx::Error::PoolTimedOut)
}
