use scarlett_runtime::flow::store::{retention, schema, shard, steps, workspaces};
use sqlx::PgPool;
use uuid::Uuid;

async fn before_cutover(pool: &PgPool) -> Result<(), sqlx::Error> {
    sqlx::raw_sql(
        "ALTER TABLE flow.run DROP CONSTRAINT run_shard_version_fk,
             ADD CONSTRAINT run_shard_fkey FOREIGN KEY (shard) REFERENCES flow.shard;
         ALTER TABLE flow.shard ALTER COLUMN slot DROP NOT NULL,
             ALTER COLUMN engine_version DROP NOT NULL,
             ADD COLUMN versions integer[] NOT NULL DEFAULT '{}';
         UPDATE flow.shard SET slot=NULL,engine_version=NULL;
         ALTER TABLE flow.shard ADD CONSTRAINT shard_placement CHECK (
            (shard < 64 AND slot IS NULL AND engine_version IS NULL)
            OR (shard >= 64 AND slot IS NOT NULL AND engine_version IS NOT NULL)
         );",
    )
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn upgrading_refuses_live_unpinned_work_without_mutating_history() -> Result<(), sqlx::Error>
{
    let db = super::fixture().await?;
    let pool = &db.pool;
    let id = crate::seed_run(pool, "pending", "in-flight", "{}", 1, "{}", None).await?;
    let old = crate::seed_run(pool, "pending", "finished", "{}", 1, "{}", None).await?;
    sqlx::query(
        "UPDATE flow.run SET status='success',finished_at=now()-interval '91 days' WHERE run_id=$1",
    )
    .bind(old)
    .execute(pool)
    .await?;
    sqlx::query(
        "INSERT INTO flow.step (run_id,execution,firing,attempt,shard,queue,repeat,body)
        SELECT run_id,0,1,1,shard,'cpu','safe',$2 FROM flow.run WHERE run_id=$1",
    )
    .bind(id)
    .bind(super::pack("{}"))
    .execute(pool)
    .await?;
    sqlx::query(
        "INSERT INTO flow.scope (run_id,execution,scope,shard,queue)
        SELECT run_id,0,1,shard,'sandbox' FROM flow.run WHERE run_id=$1",
    )
    .bind(id)
    .execute(pool)
    .await?;
    before_cutover(pool).await?;
    let error = schema::install(pool).await.expect_err("unsettled run");
    assert!(error.to_string().contains("Drain unpinned workflow runs"));
    let row: (String, Option<i32>, Vec<i32>, Vec<u8>) = sqlx::query_as(
        "SELECT r.status, s.engine_version, s.versions, i.body
         FROM flow.run r JOIN flow.shard s USING (shard)
         JOIN flow.inbox i USING (run_id,shard) WHERE r.run_id=$1 AND i.applied_at IS NULL",
    )
    .bind(id)
    .fetch_one(pool)
    .await?;
    assert_eq!(row, ("running".into(), None, Vec::new(), super::pack("{}")));
    assert!(
        steps::claim(pool, "cpu", "local", "worker", 30_000)
            .await?
            .is_none()
    );
    assert!(
        workspaces::claim(pool, "sandbox", "local", "worker", 30_000)
            .await?
            .is_none()
    );
    assert_eq!(retention::purge_expired(pool, 10).await?, 0);
    sqlx::raw_sql(
        "UPDATE flow.run SET status='success',finished_at=now() WHERE status='running';
         UPDATE flow.step SET state='done';
         UPDATE flow.scope SET state='releasing',machine='local',sandbox_ref='old-visit';",
    )
    .execute(pool)
    .await?;
    let error = schema::install(pool)
        .await
        .expect_err("unfinished workspace");
    assert!(
        error
            .to_string()
            .contains("Drain unpinned steps and workspaces")
    );
    assert!(
        workspaces::claim(pool, "sandbox", "local", "worker", 30_000)
            .await?
            .is_none()
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn an_empty_upgrade_cannot_revalidate_a_previous_owners_lease() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let id = shard::provision(pool, 1).await?[0];
    let stale = shard::claim(pool, id, "same-owner", &[1], 30_000)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    before_cutover(pool).await?;
    schema::install(pool).await?;
    let next_id = shard::provision(pool, 1).await?[0];
    let next = shard::claim(pool, next_id, "same-owner", &[1], 30_000)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    assert!(!shard::renew(pool, &stale, 30_000).await?);
    assert!(shard::renew(pool, &next, 30_000).await?);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn historical_nonpositive_versions_stay_readable_but_cannot_run() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let id = crate::seed_run(pool, "archive", "finished", "{}", 1, "{}", None).await?;
    before_cutover(pool).await?;
    sqlx::query(
        "UPDATE flow.run SET status='success',finished_at=now(),engine_version=0 WHERE run_id=$1",
    )
    .bind(id)
    .execute(pool)
    .await?;
    schema::install(pool).await?;
    let (placement, accepting, status): (i16, bool, String) = sqlx::query_as(
        "SELECT shard,accepting,status FROM flow.run JOIN flow.shard USING (shard,engine_version)
         WHERE run_id=$1 AND engine_version=0",
    )
    .bind(id)
    .fetch_one(pool)
    .await?;
    assert!(!accepting);
    assert_eq!(status, "success");
    assert!(
        shard::claim(pool, placement, "old", &[0], 30_000)
            .await?
            .is_none()
    );
    assert!(!shard::set_accepting(pool, 0, true).await?);
    assert!(
        crate::seed_run(pool, "archive", "next", "{}", 0, "{}", None)
            .await
            .is_err()
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn terminal_records_and_children_move_together_without_reopening_a_version()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let mut runs = Vec::new();
    for project in ["completed", "halted"] {
        let id = crate::seed_run(pool, project, "same-key", "{}", 1, "{}", None).await?;
        runs.push(id);
    }
    sqlx::raw_sql(
        "UPDATE flow.run SET status='success', finished_at=now(), next_seq=1;
         INSERT INTO flow.record (run_id,execution,first_seq,count,body)
            SELECT run_id,0,0,1,'record'::bytea FROM flow.run;
         INSERT INTO flow.scope (run_id,execution,scope,instance,shard,queue,state)
            SELECT run_id,0,3,2,shard,'sandbox','released' FROM flow.run;
         INSERT INTO flow.step (run_id,execution,firing,attempt,shard,queue,repeat,body,state)
            SELECT run_id,0,1,1,shard,'cpu','never','saved'::bytea,'done' FROM flow.run;
         INSERT INTO flow.timer (run_id,execution,firing,attempt,kind,shard,due_at)
            SELECT run_id,0,1,1,'timeout',shard,now() FROM flow.run;
         UPDATE flow.inbox SET applied_at=now()",
    )
    .execute(pool)
    .await?;
    before_cutover(pool).await?;
    sqlx::query("UPDATE flow.run SET engine_version=8,status='halted' WHERE run_id=$1")
        .bind(runs[1])
        .execute(pool)
        .await?;
    let existing = shard::provision(pool, 1).await?;
    assert!(shard::set_accepting(pool, 1, false).await?);
    schema::install(pool).await?;
    schema::install(pool).await?;
    let moved: Vec<(Uuid, String, i32, i16, i16, bool)> = sqlx::query_as(
        "SELECT r.run_id,r.status,s.engine_version,s.shard,s.slot,s.accepting
         FROM flow.run r JOIN flow.shard s USING (shard,engine_version)
         JOIN flow.record l USING (run_id) JOIN flow.step w USING (run_id,shard)
         JOIN flow.inbox i USING (run_id,shard) JOIN flow.scope c USING (run_id,shard)
         JOIN flow.timer t USING (run_id,shard)
         WHERE l.body='record'::bytea AND w.body='saved'::bytea AND w.state='done'
           AND i.applied_at IS NOT NULL AND c.instance=2 AND r.next_seq=1 ORDER BY r.engine_version",
    )
    .fetch_all(pool)
    .await?;
    let new = shard::provision(pool, 8).await?;
    let a = shard::for_project("completed");
    let b = shard::for_project("halted");
    assert_eq!(
        moved,
        [
            (runs[0], "success".into(), 1, existing[a as usize], a, false),
            (runs[1], "halted".into(), 8, new[b as usize], b, true),
        ]
    );
    assert_eq!(
        crate::seed_run(pool, "completed", "same-key", "{}", 1, "{}", None).await?,
        runs[0]
    );
    let total: i64 = sqlx::query_scalar("SELECT count(*) FROM flow.shard")
        .fetch_one(pool)
        .await?;
    assert_eq!(total, 128);
    let cross_version = sqlx::query("UPDATE flow.run SET engine_version=8 WHERE run_id=$1")
        .bind(runs[0])
        .execute(pool)
        .await
        .expect_err("cross-version move");
    assert_eq!(
        cross_version
            .as_database_error()
            .and_then(|err| err.constraint()),
        Some("run_shard_version_fk")
    );
    Ok(())
}
