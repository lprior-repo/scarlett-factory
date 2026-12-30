use scarlett_runtime::flow::store::{
    inbox, schema, shard, turn,
    types::{Lease, Save, ShardLease},
};
use sqlx::PgPool;
use std::sync::Arc;
use tokio::sync::Barrier;
use uuid::Uuid;

async fn setup(pool: &PgPool, key: &str) -> Result<(Uuid, Lease, ShardLease), sqlx::Error> {
    schema::install(pool).await?;
    let project = "arrival-race";
    let run = crate::seed_run(pool, project, key, "{}", 1, "{}", None).await?;
    let shard_no: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(run)
        .fetch_one(pool)
        .await?;
    let owner = format!("arrival-{key}");
    let fence = shard::claim(pool, shard_no, &owner, &[1], 30_000)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("shard was not claimed".into()))?;
    let lease = super::lease(pool, run, &owner).await?;
    Ok((run, lease, fence))
}

async fn start_message(pool: &PgPool, run: Uuid) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar("SELECT inbox_id FROM flow.inbox WHERE run_id = $1 AND applied_at IS NULL ORDER BY inbox_id LIMIT 1")
        .bind(run).fetch_one(pool).await
}

async fn pending_count(pool: &PgPool, run: Uuid) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar("SELECT count(*) FROM flow.inbox WHERE run_id = $1 AND applied_at IS NULL")
        .bind(run)
        .fetch_one(pool)
        .await
}

async fn sender_transaction(
    pool: PgPool,
    run: Uuid,
    order: i32,
    ready: Arc<Barrier>,
    release: Arc<Barrier>,
) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    let shard: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(run)
        .fetch_one(&mut *tx)
        .await?;
    ready.wait().await;
    release.wait().await;
    let body = scarlett_runtime::flow::store::codec::pack(&format!("{{\"order\":{order}}}"))
        .map_err(|error| sqlx::Error::Protocol(error.to_string().into()))?;
    sqlx::query(
        "INSERT INTO flow.inbox (run_id, shard, dedupe_key, body) VALUES ($1, $2, 'arrival', $3)",
    )
    .bind(run)
    .bind(shard)
    .bind(body)
    .execute(&mut *tx)
    .await?;
    tx.commit().await
}
async fn gathered(
    pool: &PgPool,
    fence: &ShardLease,
    run: Uuid,
) -> Result<Vec<String>, sqlx::Error> {
    Ok(inbox::gather(pool, fence, 100)
        .await?
        .into_iter()
        .filter(|(id, _)| *id == run)
        .map(|(_, message)| message.body)
        .collect())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn sender_first_reverse_commit_order_keeps_unapplied_arrival() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let (run, lease, fence) = setup(&db.pool, "sender-first").await?;
    let start = start_message(&db.pool, run).await?;
    let gate = Arc::new(Barrier::new(2));
    let release = Arc::new(Barrier::new(2));
    let sender = tokio::spawn(sender_transaction(
        db.pool.clone(),
        run,
        1,
        gate.clone(),
        release.clone(),
    ));
    gate.wait().await;
    let turn_pool = db.pool.clone();
    let turn_task = tokio::spawn(async move {
        turn::save(
            &turn_pool,
            &lease,
            &Save {
                applied: vec![start],
                records: vec![scarlett_runtime::flow::store::types::Record {
                    origin: "host".into(),
                    body: "{}".into(),
                }],
                ..Save::default()
            },
        )
        .await
    });
    let turn_result = tokio::time::timeout(std::time::Duration::from_secs(5), turn_task)
        .await
        .map_err(|_| sqlx::Error::Protocol("turn timed out".into()))?
        .map_err(|e| sqlx::Error::Protocol(e.to_string().into()))??;
    assert!(turn_result);
    release.wait().await;
    tokio::time::timeout(std::time::Duration::from_secs(5), sender)
        .await
        .map_err(|_| sqlx::Error::Protocol("sender timed out".into()))?
        .map_err(|e| sqlx::Error::Protocol(e.to_string().into()))??;
    assert!(turn_result);
    assert_eq!(pending_count(&db.pool, run).await?, 1);
    assert_eq!(
        gathered(&db.pool, &fence, run).await?,
        vec!["{\"order\":1}"]
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn turn_first_reverse_commit_order_keeps_unapplied_arrival() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let (run, lease, fence) = setup(&db.pool, "turn-first").await?;
    let start = start_message(&db.pool, run).await?;
    let gate = Arc::new(Barrier::new(2));
    let release = Arc::new(Barrier::new(2));
    let sender = tokio::spawn(sender_transaction(
        db.pool.clone(),
        run,
        2,
        gate.clone(),
        release.clone(),
    ));
    gate.wait().await;
    release.wait().await;
    tokio::time::timeout(std::time::Duration::from_secs(5), sender)
        .await
        .map_err(|_| sqlx::Error::Protocol("sender timed out".into()))?
        .map_err(|e| sqlx::Error::Protocol(e.to_string().into()))??;
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        turn::save(
            &db.pool,
            &lease,
            &Save {
                applied: vec![start],
                records: vec![scarlett_runtime::flow::store::types::Record {
                    origin: "host".into(),
                    body: "{}".into(),
                }],
                ..Save::default()
            },
        ),
    )
    .await
    .map_err(|_| sqlx::Error::Protocol("turn timed out".into()))??;
    assert_eq!(pending_count(&db.pool, run).await?, 1);
    assert_eq!(
        gathered(&db.pool, &fence, run).await?,
        vec!["{\"order\":2}"]
    );
    Ok(())
}
