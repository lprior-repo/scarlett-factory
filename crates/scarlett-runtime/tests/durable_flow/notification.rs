use std::time::{Duration, Instant};

use scarlett_runtime::flow::store::{inbox, shard};

async fn shard_owner(
    db: &super::Db,
    project: &str,
) -> Result<scarlett_runtime::flow::store::types::ShardLease, sqlx::Error> {
    let id = shard::provision(&db.pool, 1).await?[shard::for_project(project) as usize];
    shard::claim(&db.pool, id, "notification-test", &[1], 30_000)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("shard was not claimable".into()))
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn listener_subscribes_before_send_and_wakes() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let _shard = shard_owner(&db, "notification-wake").await?;
    let run = crate::seed_run(&db.pool, "notification-wake", "wake", "{}", 1, "{}", None).await?;
    let mut listener = inbox::listen(&db.pool).await?;
    assert!(inbox::send(&db.pool, run, "answer", "{}").await?);
    assert!(inbox::wait(&mut listener, Duration::from_secs(2)).await?);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn idle_wait_is_bounded() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let mut listener = inbox::listen(&db.pool).await?;
    let started = Instant::now();
    assert!(!inbox::wait(&mut listener, Duration::from_millis(50)).await?);
    assert!(started.elapsed() < Duration::from_secs(1));
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn committed_inbox_before_listener_uses_shard_polling() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let owner = shard_owner(&db, "notification-durable").await?;
    let run = crate::seed_run(
        &db.pool,
        "notification-durable",
        "durable",
        "{}",
        1,
        "{}",
        None,
    )
    .await?;
    assert!(inbox::send(&db.pool, run, "answer", "{}").await?);
    let mut listener = inbox::listen(&db.pool).await?;
    assert!(!inbox::wait(&mut listener, Duration::from_millis(50)).await?);
    let started = Instant::now();
    let gathered = inbox::gather(&db.pool, &owner, 100).await?;
    assert!(started.elapsed() < Duration::from_secs(1));
    assert!(
        gathered
            .iter()
            .any(|(id, message)| *id == run && message.body == "{}")
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn rolled_back_notification_has_no_phantom_message() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let owner = shard_owner(&db, "notification-rollback").await?;
    let run = crate::seed_run(
        &db.pool,
        "notification-rollback",
        "rollback",
        "{}",
        1,
        "{}",
        None,
    )
    .await?;
    let mut listener = inbox::listen(&db.pool).await?;
    let mut tx = db.pool.begin().await?;
    sqlx::query(
        "INSERT INTO flow.inbox (shard, run_id, dedupe_key, body) SELECT shard, run_id, $2, $3 FROM flow.run WHERE run_id = $1",
    )
    .bind(run)
    .bind("rolled-back")
    .bind(super::pack("{\"rolled_back\":true}"))
    .execute(&mut *tx)
    .await?;
    sqlx::query("SELECT pg_notify('scarlett_flow', $1)")
        .bind(run.to_string())
        .execute(&mut *tx)
        .await?;
    tx.rollback().await?;
    assert!(!inbox::wait(&mut listener, Duration::from_millis(50)).await?);
    let gathered = inbox::gather(&db.pool, &owner, 100).await?;
    assert!(
        !gathered
            .iter()
            .any(|(_, message)| message.body == "{\"rolled_back\":true}")
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn committed_notification_preserves_payload() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let owner = shard_owner(&db, "notification-payload").await?;
    let run = crate::seed_run(
        &db.pool,
        "notification-payload",
        "payload",
        "{}",
        1,
        "{}",
        None,
    )
    .await?;
    let mut listener = inbox::listen(&db.pool).await?;
    let payload = "{\"text\":\"a,b\",\"number\":1.0}";
    assert!(inbox::send(&db.pool, run, "payload", payload).await?);
    assert!(inbox::wait(&mut listener, Duration::from_secs(1)).await?);
    let gathered = inbox::gather(&db.pool, &owner, 100).await?;
    assert!(gathered.iter().any(|(_, message)| message.body == payload));
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn duplicate_message_is_ignored() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let _shard = shard_owner(&db, "notification-duplicate").await?;
    let run = crate::seed_run(
        &db.pool,
        "notification-duplicate",
        "duplicate",
        "{}",
        1,
        "{}",
        None,
    )
    .await?;
    assert!(inbox::send(&db.pool, run, "answer", "{}").await?);
    assert!(!inbox::send(&db.pool, run, "answer", "{}").await?);
    let lease = super::lease(&db.pool, run, "notification-test").await?;
    let pending = inbox::pending(&db.pool, &lease).await?;
    assert_eq!(
        pending
            .iter()
            .filter(|message| message.body == "{}")
            .count(),
        2
    );
    Ok(())
}
