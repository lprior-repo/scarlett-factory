use scarlett_runtime::flow::store::{runs, schema, steps};

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn overdue_cancel_grace_head_does_not_hide_later_same_run_work() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    schema::install(&db.pool).await?;
    let project = "grace-queue-project";
    let run_id = runs::start(
        &db.pool,
        project,
        "grace-queue-run",
        "{\"nodes\":[]}",
        1,
        "{}",
        None,
    )
    .await?;
    let _run_lease = super::lease(&db.pool, run_id, "owner-a").await?;
    let shard: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(run_id)
        .fetch_one(&db.pool)
        .await?;

    sqlx::query(
        "INSERT INTO flow.step
         (run_id, execution, firing, attempt, shard, queue, machine, repeat, body, created_at)
         VALUES ($1, 0, 0, 0, $2, 'model', 'machine-a', 'safe', $3,
                 clock_timestamp() - interval '2 minutes')",
    )
    .bind(run_id)
    .bind(shard)
    .bind(super::pack("{\"head\":true}"))
    .execute(&db.pool)
    .await?;
    sqlx::query(
        "INSERT INTO flow.timer
         (run_id, execution, firing, attempt, kind, shard, due_at)
         VALUES ($1, 0, 0, 0, 'cancel_grace', $2,
                 clock_timestamp() - interval '1 second')",
    )
    .bind(run_id)
    .bind(shard)
    .execute(&db.pool)
    .await?;
    sqlx::query(
        "INSERT INTO flow.step
         (run_id, execution, firing, attempt, shard, queue, machine, repeat, body, created_at)
         VALUES ($1, 0, 1, 0, $2, 'model', '', 'safe', $3,
                 clock_timestamp() - interval '1 minute')",
    )
    .bind(run_id)
    .bind(shard)
    .bind(super::pack("{\"later\":true}"))
    .execute(&db.pool)
    .await?;

    let claim = steps::claim(&db.pool, "model", "machine-b", "worker-b", 60_000)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("later eligible step was not claimed".into()))?;
    assert_eq!(claim.key.run_id, run_id);
    assert_eq!(claim.key.execution, 0);
    assert_eq!(claim.key.firing, 1);
    assert_eq!(claim.key.attempt, 0);
    assert_eq!(claim.body, "{\"later\":true}");

    let rows: Vec<(i64, String, Option<String>)> = sqlx::query_as(
        "SELECT firing, state, claimed_by
         FROM flow.step
         WHERE run_id = $1
         ORDER BY firing",
    )
    .bind(run_id)
    .fetch_all(&db.pool)
    .await?;
    assert_eq!(rows[0], (0, "queued".to_owned(), None));
    assert_eq!(
        rows[1],
        (1, "running".to_owned(), Some("worker-b".to_owned()))
    );
    Ok(())
}
