use scarlett_runtime::flow::store::{
    history, turn,
    types::{Record, Save},
};
use sqlx::Row;

fn record_save(body: &str, finish: Option<(&str, &str)>) -> Save {
    Save {
        records: vec![Record {
            origin: "host".into(),
            body: body.into(),
        }],
        finish: finish.map(|(status, result)| (status.into(), result.into())),
        reserve: 0,
        snapshot: None,
        ..Save::default()
    }
}

#[tokio::test]
#[ignore]
async fn run_completes_on_a_new_lease_after_takeover() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = crate::seed_run(
        pool,
        "takeover-completion",
        "takeover",
        "{}",
        1,
        "{\"input\":1}",
        None,
    )
    .await?;
    let first = super::lease(pool, run_id, "takeover-first").await?;
    assert!(turn::save(pool, &first, &record_save("{\"step\":1}", None)).await?);
    super::expire(pool, first.shard).await?;
    let stale = turn::save(
        pool,
        &first,
        &record_save("{\"stale\":true}", Some(("success", "{\"stale\":true}"))),
    )
    .await;
    assert!(!matches!(stale, Ok(true)));
    let status: String = sqlx::query_scalar("SELECT status FROM flow.run WHERE run_id = $1")
        .bind(run_id)
        .fetch_one(pool)
        .await?;
    assert_eq!(status, "running");
    let second = super::lease(pool, run_id, "takeover-second").await?;
    let (_, records) = history::load(pool, &second).await?;
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].body, "{\"step\":1}");
    assert!(
        turn::save(
            pool,
            &second,
            &record_save("{\"step\":2}", Some(("success", "{\"ok\":true}"))),
        )
        .await?
    );
    let row = sqlx::query("SELECT status, finished_at IS NOT NULL AS done FROM flow.run WHERE run_id = $1")
        .bind(run_id)
        .fetch_one(pool)
        .await?;
    assert_eq!(row.try_get::<String, _>("status")?, "success");
    assert!(row.try_get::<bool, _>("done")?);
    Ok(())
}
