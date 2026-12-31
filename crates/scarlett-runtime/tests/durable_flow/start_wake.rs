use std::time::Duration;

use scarlett_runtime::flow::store::{inbox, shard};

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn start_wakes_idle_shard_and_duplicate_start_has_one_durable_message()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let project = "start-wake";
    let shard_id = shard::provision(&db.pool, 1).await?[shard::for_project(project) as usize];
    let owner = shard::claim(&db.pool, shard_id, "start-wake-test", &[1], 30_000)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("shard was not claimable".into()))?;
    let mut listener = inbox::listen(&db.pool).await?;

    let run = crate::seed_run(
        &db.pool,
        project,
        "wake-once",
        "{}",
        1,
        "{\"input\":1}",
        None,
    )
    .await?;
    let duplicate = crate::seed_run(
        &db.pool,
        project,
        "wake-once",
        "{}",
        1,
        "{\"input\":1}",
        None,
    )
    .await?;
    assert_eq!(duplicate, run);
    assert!(inbox::wait(&mut listener, Duration::from_secs(2)).await?);

    let gathered = inbox::gather(&db.pool, &owner, 100).await?;
    assert_eq!(gathered.len(), 1);
    let (gathered_run, message) = gathered
        .into_iter()
        .next()
        .ok_or_else(|| sqlx::Error::Protocol("start message was not gathered".into()))?;
    assert_eq!(gathered_run, run);
    assert_eq!(message.body, "{\"input\":1}");
    Ok(())
}
