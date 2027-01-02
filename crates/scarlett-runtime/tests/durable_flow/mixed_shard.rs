use scarlett_runtime::flow::store::{
    group, inbox, turn,
    types::{Lease, Record, Save},
};
use sqlx::{PgPool, Row};
use uuid::Uuid;

async fn pending_count(pool: &PgPool, run: Uuid) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar("SELECT count(*) FROM flow.inbox WHERE run_id = $1 AND applied_at IS NULL")
        .bind(run)
        .fetch_one(pool)
        .await
}
async fn start(pool: &PgPool, project: &str, key: &str) -> Result<Uuid, sqlx::Error> {
    crate::seed_run(pool, project, key, "{}", 1, "{\"input\":1}", None).await
}

async fn distinct_projects() -> Result<(String, String), sqlx::Error> {
    let first = "mixed-shard-independent-0".to_owned();
    let first_shard = scarlett_runtime::flow::store::shard::for_project(&first);
    for n in 1..10_000 {
        let second = format!("mixed-shard-independent-{n}");
        if scarlett_runtime::flow::store::shard::for_project(&second) != first_shard {
            return Ok((first, second));
        }
    }
    Err(sqlx::Error::Protocol(
        "could not find distinct shards".into(),
    ))
}

async fn pending_id(pool: &PgPool, lease: &Lease) -> Result<i64, sqlx::Error> {
    inbox::pending(pool, lease)
        .await?
        .first()
        .map(|message| message.id)
        .ok_or_else(|| sqlx::Error::Protocol("missing start inbox".into()))
}

async fn dimensions(
    pool: &PgPool,
    run: Uuid,
    project: &str,
) -> Result<(i64, i64, i64), sqlx::Error> {
    let row = sqlx::query(
        "SELECT (SELECT count(*) FROM flow.record WHERE run_id = $1) AS records,
                (SELECT count(*) FROM flow.inbox WHERE run_id = $1 AND applied_at IS NOT NULL) AS applied,
                reserved FROM flow.budget WHERE project_id = $2",
    )
    .bind(run)
    .bind(project)
    .fetch_one(pool)
    .await?;
    Ok((
        row.try_get("records")?,
        row.try_get("applied")?,
        row.try_get("reserved")?,
    ))
}

fn save(message: i64, body: &str) -> Save {
    Save {
        applied: vec![message],
        records: vec![Record {
            origin: "host".into(),
            body: body.into(),
        }],
        reserve: 3,
        ..Save::default()
    }
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn malformed_local_dispatch_is_halted_without_affecting_healthy_run()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let (bad_project, good_project) = distinct_projects().await?;
    sqlx::query(
        "INSERT INTO flow.budget (project_id, ceiling, reserved) VALUES ($1, 10, 0), ($2, 10, 0) ON CONFLICT (project_id) DO UPDATE SET ceiling = EXCLUDED.ceiling",
    )
    .bind(&bad_project)
    .bind(&good_project)
    .execute(pool)
    .await?;
    let bad_run = start(pool, &bad_project, "malformed").await?;
    let good_run = start(pool, &good_project, "healthy").await?;
    let bad_lease = super::lease(pool, bad_run, "mixed-bad").await?;
    let good_lease = super::lease(pool, good_run, "mixed-good").await?;
    let bad_message = pending_id(pool, &bad_lease).await?;
    let good_message = pending_id(pool, &good_lease).await?;
    let malformed = Save {
        applied: vec![bad_message],
        local: vec![(999_999, 0)],
        ..Save::default()
    };
    let healthy = save(good_message, "{\"healthy\":true}");
    let result = group::commit(pool, &[(&bad_lease, &malformed), (&good_lease, &healthy)]).await?;
    assert_eq!(result.saved, vec![good_run]);
    assert_eq!(result.halted, vec![bad_run]);
    assert!(result.stale.is_empty());
    assert!(result.refresh.is_empty());
    assert_eq!(result.saved.len() + result.halted.len(), 2);
    let statuses: Vec<(Uuid, String)> =
        sqlx::query_as("SELECT run_id, status FROM flow.run WHERE run_id IN ($1, $2)")
            .bind(bad_run)
            .bind(good_run)
            .fetch_all(pool)
            .await?;
    assert!(
        statuses
            .iter()
            .any(|(run, status)| *run == bad_run && status == "halted")
    );
    assert!(
        statuses
            .iter()
            .any(|(run, status)| *run == good_run && status == "running")
    );
    let leases: i64 = sqlx::query_scalar("SELECT count(*) FROM flow.shard WHERE shard = ANY($1::smallint[]) AND lease_owner IN ($2, $3) AND lease_until > clock_timestamp()")
        .bind(vec![bad_lease.shard, good_lease.shard]).bind(&bad_lease.owner).bind(&good_lease.owner).fetch_one(pool).await?;
    assert_eq!(leases, 2);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn mixed_shard_batch_rolls_back_both_orders_and_group_isolates_expired_lease()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let project = "mixed-shard-project";
    sqlx::query("INSERT INTO flow.budget (project_id, ceiling, reserved) VALUES ($1, 10, 0) ON CONFLICT (project_id) DO UPDATE SET ceiling = EXCLUDED.ceiling")
        .bind(project)
        .execute(pool)
        .await?;

    let stale_run = start(pool, project, "stale").await?;
    let valid_run = start(pool, project, "valid").await?;
    let stale_lease = super::lease(pool, stale_run, "mixed-old-owner").await?;
    let stale_message = pending_id(pool, &stale_lease).await?;
    super::expire(pool, stale_lease.shard).await?;
    let valid_lease = super::lease(pool, valid_run, "mixed-new-owner").await?;
    assert_eq!(stale_lease.shard, valid_lease.shard);
    assert_eq!(valid_lease.lease_no, stale_lease.lease_no + 1);
    let valid_message = pending_id(pool, &valid_lease).await?;
    let stale_save = save(stale_message, "{\"stale\":true}");
    let valid_save = save(valid_message, "{\"valid\":true}");

    let baseline_stale = dimensions(pool, stale_run, project).await?;
    let baseline_valid = dimensions(pool, valid_run, project).await?;
    for batch in [
        vec![(&stale_lease, &stale_save), (&valid_lease, &valid_save)],
        vec![(&valid_lease, &valid_save), (&stale_lease, &stale_save)],
    ] {
        assert!(!turn::save_batch(pool, &batch).await?);
        assert_eq!(dimensions(pool, stale_run, project).await?, baseline_stale);
        assert_eq!(dimensions(pool, valid_run, project).await?, baseline_valid);
    }

    let result = group::commit(
        pool,
        &[(&stale_lease, &stale_save), (&valid_lease, &valid_save)],
    )
    .await?;
    assert!(result.stale.contains(&stale_run));
    assert!(result.saved.contains(&valid_run));
    assert!(result.halted.is_empty());
    assert_eq!(dimensions(pool, stale_run, project).await?, (0, 0, 3));
    assert_eq!(dimensions(pool, valid_run, project).await?, (1, 1, 3));
    assert_eq!(pending_count(pool, stale_run).await?, 1);
    assert_eq!(pending_count(pool, valid_run).await?, 0);
    Ok(())
}
