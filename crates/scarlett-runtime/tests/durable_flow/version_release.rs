use scarlett_runtime::flow::store::{
    runs, shard, turn,
    types::{Record, Save},
};

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn terminal_v2_shard_stays_pinned_after_lease_expiry() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let project = "version-release";
    let slot = shard::for_project(project) as usize;
    let shard_id = shard::provision(pool, 2).await?[slot];
    let owner = shard::claim(pool, shard_id, "owner-v1-v2", &[1, 2], 30_000)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("initial owner missing".into()))?;
    let v1 = crate::seed_run(pool, project, "v1", "{}", 1, "{}", None).await?;
    let v2 = crate::seed_run(pool, project, "v2", "{}", 2, "{}", None).await?;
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
    assert!(
        shard::claim(pool, shard_id, "owner-v1", &[1], 30_000)
            .await?
            .is_none()
    );
    let v1_id = shard::provision(pool, 1).await?[slot];
    let v1_owner = shard::claim(pool, v1_id, "owner-v1", &[1], 30_000)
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
    let next = crate::seed_run(pool, project, "v2-after-release", "{}", 2, "{}", None).await?;
    let replacement = shard::claim(pool, shard_id, "owner-v2", &[2], 30_000)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("v2 owner missing".into()))?;
    assert!(runs::view(pool, &owner, next).await?.is_none());
    assert!(runs::view(pool, &v1_owner, next).await?.is_none());
    assert!(runs::view(pool, &replacement, next).await?.is_some());
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn disabled_version_reopens_without_disturbing_live_owner() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let project = "version-release-active";
    let shard_id = shard::provision(pool, 2).await?[shard::for_project(project) as usize];
    let dual = shard::claim(pool, shard_id, "owner-v1-v2", &[1, 2], 30_000)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("dual-version owner missing".into()))?;
    assert!(shard::set_accepting(pool, 2, false).await?);
    assert!(matches!(
        crate::seed_run(pool, project, "release-key", "{}", 2, "{}", None).await,
        Err(sqlx::Error::Protocol(reason)) if reason == "retired engine version"
    ));
    let rows: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow.run WHERE project_id = $1 AND start_key = $2",
    )
    .bind(project)
    .bind("release-key")
    .fetch_one(pool)
    .await?;
    assert_eq!(rows, 0);
    assert!(shard::set_accepting(pool, 2, true).await?);
    let started = crate::seed_run(pool, project, "release-key", "{}", 2, "{}", None).await?;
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

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn same_project_slot_has_independent_version_owners() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let project = "versioned-project";
    let slot = shard::for_project(project) as usize;
    let (v1, v2, again) = tokio::try_join!(
        shard::provision(pool, 1),
        shard::provision(pool, 2),
        shard::provision(pool, 2),
    )?;
    assert_eq!(v2, again);
    assert_eq!(v1.len(), 64);
    assert_eq!(v2.len(), 64);
    assert!(v1.iter().all(|id| !v2.contains(id)));
    let first = shard::claim(pool, v1[slot], "v1", &[1], 30_000)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("v1 owner missing".into()))?;
    let second = shard::claim(pool, v2[slot], "v2", &[2], 30_000)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("v2 owner missing".into()))?;
    let graph = super::pack("{}");
    let one = runs::start_compiled(pool, project, "a", "{}", &graph, 1, "{}", None).await?;
    let two = runs::start_compiled(pool, project, "b", "{}", &graph, 2, "{}", None).await?;
    let duplicate = runs::start_compiled(pool, project, "a", "{}", &graph, 1, "{}", None).await?;
    assert_eq!(one, duplicate);
    let one_live = shard::live(pool, &first).await?;
    let two_live = shard::live(pool, &second).await?;
    assert_eq!(one_live.len(), 1);
    assert_eq!(two_live.len(), 1);
    assert_eq!((one_live[0].run_id, one_live[0].version), (one, 1));
    assert_eq!((two_live[0].run_id, two_live[0].version), (two, 2));
    assert!(runs::view(pool, &first, two).await?.is_none());
    assert!(runs::view(pool, &second, one).await?.is_none());
    let json = crate::seed_run(pool, project, "json", "{}", 2, "{}", None).await?;
    assert!(runs::view(pool, &second, json).await?.is_some());
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn dedicated_shard_rejects_unsupported_engine_even_when_empty() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let project = "version-guard";
    let id = shard::provision(pool, 2).await?[shard::for_project(project) as usize];
    assert!(shard::claim(pool, id, "v1", &[1], 30_000).await?.is_none());
    let graph = super::pack("{}");
    let run = runs::start_compiled(pool, project, "run", "{}", &graph, 2, "{}", None).await?;
    assert!(shard::claim(pool, id, "v1", &[1], 30_000).await?.is_none());
    let owner = shard::claim(pool, id, "v2", &[2], 30_000)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("v2 owner missing".into()))?;
    assert!(runs::view(pool, &owner, run).await?.is_some());
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn dedicated_takeover_recovers_every_stale_local_batch() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let graph = super::pack("{}");
    let run = runs::start_compiled(pool, "takeover", "run", "{}", &graph, 3, "{}", None).await?;
    let old = super::lease(pool, run, "old").await?;
    sqlx::query(
        "INSERT INTO flow.step (run_id, execution, firing, attempt, shard, queue, repeat,
                                body, state, local_lease, claim_no, claimed_by)
         SELECT $1, 0, n, 0, $2, 'local', 'safe', $3, 'running', $4, 0, 'old'
         FROM generate_series(1, 513) AS steps(n)",
    )
    .bind(run)
    .bind(old.shard)
    .bind(&graph)
    .bind(old.lease_no)
    .execute(pool)
    .await?;
    super::expire(pool, old.shard).await?;
    let replacement = shard::claim(pool, old.shard, "new", &[3], 30_000)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("new owner missing".into()))?;
    assert_eq!(replacement.lease_no, old.lease_no + 1);
    let queued: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow.step
         WHERE run_id = $1 AND state = 'queued' AND local_lease IS NULL
           AND claimed_by IS NULL AND claim_no = 0",
    )
    .bind(run)
    .fetch_one(pool)
    .await?;
    assert_eq!(queued, 513);
    Ok(())
}
