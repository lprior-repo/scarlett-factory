use scarlett_runtime::flow::store::{
    runs, shard, turn,
    types::{Record, Save},
};
use sqlx::Row;

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn terminal_v2_releases_shard_to_v1_owner_and_blocks_v2_admission() -> Result<(), sqlx::Error>
{
    let db = super::fixture().await?;
    let pool = &db.pool;
    let project = "version-release";
    let shard_id = shard::for_project(project);
    let owner = shard::claim(pool, shard_id, "owner-v1-v2", &[1, 2], 30_000)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("initial owner missing".into()))?;
    let v1 = runs::start(pool, project, "v1", "{}", 1, "{}", None).await?;
    let v2 = runs::start(pool, project, "v2", "{}", 2, "{}", None).await?;
    let v2_lease = runs::view(pool, &owner, v2)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("v2 lease missing".into()))?;
    let start_id: i64 = sqlx::query_scalar(
        "SELECT inbox_id FROM flow.inbox WHERE run_id = $1 AND dedupe_key = 'start'",
    )
    .bind(v2)
    .fetch_one(pool)
    .await?;
    assert!(
        turn::save(
            pool,
            &v2_lease,
            &Save {
                applied: vec![start_id],
                records: vec![Record {
                    origin: "engine".into(),
                    body: r#"{"event":"run_finished","status":"success"}"#.into(),
                }],
                finish: Some(("success".into(), "{}".into())),
                ..Save::default()
            },
        )
        .await?
    );
    super::expire(pool, shard_id).await?;
    let v1_owner = shard::claim(pool, shard_id, "owner-v1", &[1], 30_000)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("v1 owner missing".into()))?;
    let live = shard::live(pool, &v1_owner).await?;
    assert_eq!(live.len(), 1);
    assert_eq!(live[0].run_id, v1);
    assert_eq!(live[0].version, 1);
    let status: String = sqlx::query_scalar("SELECT status FROM flow.run WHERE run_id = $1")
        .bind(v2)
        .fetch_one(pool)
        .await?;
    assert_eq!(status, "success");
    let admission = runs::start(pool, project, "v2-after-release", "{}", 2, "{}", None).await;
    assert!(admission.is_err());
    let owner_row = sqlx::query("SELECT versions FROM flow.shard WHERE shard = $1")
        .bind(shard_id)
        .fetch_one(pool)
        .await?;
    let versions: Vec<i32> = owner_row.try_get("versions")?;
    assert_eq!(versions, vec![1]);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn unsupported_version_while_lease_active_starts_after_dual_version_takeover()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let project = "version-release-active";
    let shard_id = shard::for_project(project);
    let active = shard::claim(pool, shard_id, "owner-v1", &[1], 30_000)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("v1 owner missing".into()))?;
    let rejected = runs::start(pool, project, "release-key", "{}", 2, "{}", None).await;
    assert!(rejected.is_err());
    let rows: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow.run WHERE project_id = $1 AND start_key = $2",
    )
    .bind(project)
    .bind("release-key")
    .fetch_one(pool)
    .await?;
    assert_eq!(rows, 0);

    super::expire(pool, active.shard).await?;
    let dual = shard::claim(pool, shard_id, "owner-v1-v2", &[1, 2], 30_000)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("dual-version owner missing".into()))?;
    let started = runs::start(pool, project, "release-key", "{}", 2, "{}", None).await?;
    let viewed = runs::view(pool, &dual, started)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("started run missing from owner".into()))?;
    assert_eq!(viewed.version, 2);
    let rows: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow.run WHERE project_id = $1 AND start_key = $2",
    )
    .bind(project)
    .bind("release-key")
    .fetch_one(pool)
    .await?;
    assert_eq!(rows, 1);
    Ok(())
}
