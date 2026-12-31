use scarlett_runtime::flow::store::{
    codec, inbox, runs, shard, turn,
    types::{Record, Save, ShardLease},
};
use sqlx::PgPool;
use uuid::Uuid;

async fn start_project(
    pool: &PgPool,
    project: &str,
    key: &str,
) -> Result<(Uuid, scarlett_runtime::flow::store::types::Lease), sqlx::Error> {
    let run = crate::seed_run(pool, project, key, "{}", 1, "{}", None).await?;
    let lease = super::lease(pool, run, "unapplied-gap-owner").await?;
    Ok((run, lease))
}

async fn start(
    pool: &PgPool,
    key: &str,
) -> Result<(Uuid, scarlett_runtime::flow::store::types::Lease), sqlx::Error> {
    start_project(pool, "unapplied-gap", key).await
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn delayed_unapplied_row_survives_many_gather_and_apply_batches() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let (delayed_run, delayed_lease) = start(&db.pool, "delayed-run").await?;
    let (active_run, active_lease) = start(&db.pool, "active-run").await?;
    assert_eq!(delayed_lease.shard, active_lease.shard);
    let mut delayed = db.pool.begin().await?;
    let shard: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(delayed_run)
        .fetch_one(&mut *delayed)
        .await?;
    let delayed_id: i64 = sqlx::query_scalar("INSERT INTO flow.inbox (run_id, shard, dedupe_key, body) VALUES ($1, $2, 'delayed', $3) RETURNING inbox_id").bind(delayed_run).bind(shard).bind(codec::pack("{\"kind\":\"delayed\"}").map_err(|e| sqlx::Error::Protocol(e.to_string().into()))?).fetch_one(&mut *delayed).await?;
    for index in 0..125 {
        assert!(
            inbox::send(
                &db.pool,
                active_run,
                &format!("later-{index:03}"),
                &format!("{{\"index\":{index}}}")
            )
            .await?
        );
    }
    let owner = ShardLease {
        shard: active_lease.shard,
        lease_no: active_lease.lease_no,
        owner: active_lease.owner.clone(),
    };
    let mut active_lease = active_lease;
    let mut applied = Vec::new();
    loop {
        let ids: Vec<i64> = inbox::gather(&db.pool, &owner, 20)
            .await?
            .into_iter()
            .filter(|(run, _)| *run == active_run)
            .map(|(_, message)| message.id)
            .collect();
        if ids.is_empty() {
            break;
        }
        let records = ids
            .iter()
            .map(|id| Record {
                origin: "host".into(),
                body: format!("{{\"inbox_id\":{id}}}"),
            })
            .collect();
        assert!(
            turn::save(
                &db.pool,
                &active_lease,
                &Save {
                    applied: ids.clone(),
                    records,
                    ..Save::default()
                }
            )
            .await?
        );
        applied.extend(ids);
        active_lease = runs::view(&db.pool, &owner, active_run)
            .await?
            .ok_or_else(|| sqlx::Error::Protocol("active run lease disappeared".into()))?;
    }
    assert_eq!(applied.len(), 126);
    delayed.commit().await?;
    let gathered = inbox::gather(&db.pool, &owner, 20).await?;
    assert!(
        gathered
            .iter()
            .any(|(run, message)| *run == delayed_run && message.id == delayed_id)
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn delayed_commit_gap_across_projects_keeps_exact_visible_order() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let first_project = "unapplied-gap-first";
    let first_slot = shard::for_project(first_project);
    let second_project = (0..10_000)
        .map(|index| format!("unapplied-gap-second-{index}"))
        .find(|project| shard::for_project(project) == first_slot)
        .ok_or_else(|| sqlx::Error::Protocol("could not find same-shard project".into()))?;
    let (first_run, first_lease) = start_project(&db.pool, first_project, "first").await?;
    let (second_run, second_lease) = start_project(&db.pool, &second_project, "second").await?;
    assert_eq!(first_lease.shard, second_lease.shard);
    let mut delayed = db.pool.begin().await?;
    let delayed_id: i64 = sqlx::query_scalar(
        "INSERT INTO flow.inbox (run_id, shard, dedupe_key, body)
         VALUES ($1, $2, 'gap', $3) RETURNING inbox_id",
    )
    .bind(first_run)
    .bind(first_lease.shard)
    .bind(codec::pack("{\"producer\":\"delayed\"}")?)
    .fetch_one(&mut *delayed)
    .await?;
    for index in 0..3 {
        assert!(
            inbox::send(
                &db.pool,
                second_run,
                &format!("second-{index}"),
                "{\"producer\":\"second\"}"
            )
            .await?
        );
    }
    let owner = ShardLease {
        shard: first_lease.shard,
        lease_no: first_lease.lease_no,
        owner: first_lease.owner.clone(),
    };
    let visible = inbox::gather(&db.pool, &owner, 100).await?;
    assert_eq!(visible.iter().filter(|(_, m)| m.body != "{}").count(), 3);
    delayed.commit().await?;
    let visible = inbox::gather(&db.pool, &owner, 100).await?;
    let rows: Vec<_> = visible
        .into_iter()
        .filter(|(_, m)| m.body != "{}")
        .collect();
    assert_eq!(rows.len(), 4);
    assert_eq!(rows[0].1.id, delayed_id);
    Ok(())
}
