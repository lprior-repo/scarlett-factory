use scarlett_runtime::flow::store::{
    codec, group, inbox, shard,
    types::{Lease, QueuedStep, Record, Repeat, Save, Scope, Timer},
    writer::{Receipt, Writer},
};
use sqlx::{PgPool, Row};
use uuid::Uuid;

async fn distinct_projects(_pool: &PgPool) -> Result<(String, String), sqlx::Error> {
    let first = "group-project-0".to_owned();
    let first_shard = shard::for_project(&first);
    for n in 1..10_000 {
        let second = format!("group-project-{n}");
        if shard::for_project(&second) != first_shard {
            return Ok((first, second));
        }
    }
    Err(sqlx::Error::Protocol(
        "could not find distinct shards".into(),
    ))
}

async fn start(pool: &PgPool, project: &str, key: &str) -> Result<Uuid, sqlx::Error> {
    crate::seed_run(pool, project, key, "{}", 1, "{\"input\":1}", None).await
}

async fn leased(pool: &PgPool, run_id: Uuid, owner: &str) -> Result<Lease, sqlx::Error> {
    super::lease(pool, run_id, owner).await
}

async fn pending_id(pool: &PgPool, lease: &Lease) -> Result<i64, sqlx::Error> {
    inbox::pending(pool, lease)
        .await?
        .first()
        .map(|message| message.id)
        .ok_or_else(|| sqlx::Error::Protocol("missing start inbox".into()))
}

fn rich_save(message: i64) -> Save {
    Save {
        applied: vec![message],
        records: vec![Record {
            origin: "host".into(),
            body: "{\"group\":true}".into(),
        }],
        steps: vec![QueuedStep {
            firing: 11,
            attempt: 0,
            queue: "cpu".into(),
            body: "{\"step\":1}".into(),
            machine: "machine-a".into(),
            repeat: Repeat::Safe,
        }],
        timers: vec![Timer {
            firing: 11,
            attempt: 0,
            kind: "retry".into(),
            delay_ms: 1000,
        }],
        scopes: vec![Scope {
            id: 4,
            state: "acquiring".into(),
            sandbox_ref: None,
            queue: "sandbox".into(),
            machine: None,
        }],
        reserve: 3,
        snapshot: Some(b"group-snapshot".to_vec()),
        ..Save::default()
    }
}

async fn dimensions(
    pool: &PgPool,
    run_id: Uuid,
) -> Result<(i64, i64, i64, i64, i64, i64, i64, i64), sqlx::Error> {
    let row = sqlx::query("SELECT r.next_seq, r.log_bytes, (SELECT count(*) FROM flow.record WHERE run_id = r.run_id) AS records, (SELECT count(*) FROM flow.step WHERE run_id = r.run_id) AS steps, (SELECT count(*) FROM flow.timer WHERE run_id = r.run_id) AS timers, (SELECT count(*) FROM flow.scope WHERE run_id = r.run_id) AS scopes, (SELECT count(*) FROM flow.inbox WHERE run_id = r.run_id AND applied_at IS NOT NULL) AS applied, (SELECT count(*) FROM flow.snapshot WHERE run_id = r.run_id) AS snapshots FROM flow.run r WHERE r.run_id = $1")
        .bind(run_id).fetch_one(pool).await?;
    Ok((
        row.try_get("next_seq")?,
        row.try_get("log_bytes")?,
        row.try_get("records")?,
        row.try_get("steps")?,
        row.try_get("timers")?,
        row.try_get("scopes")?,
        row.try_get("applied")?,
        row.try_get("snapshots")?,
    ))
}

#[tokio::test]
#[ignore]
async fn stale_and_invalid_projects_reject_without_cross_dimension_visibility()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let (project_a, project_b) = distinct_projects(pool).await?;
    sqlx::query(
        "INSERT INTO flow.budget (project_id, ceiling, reserved) VALUES ($1, 10, 0), ($2, 10, 0) ON CONFLICT (project_id) DO UPDATE SET ceiling = EXCLUDED.ceiling",
    )
    .bind(&project_a)
    .bind(&project_b)
    .execute(pool)
    .await?;
    let run_a = start(pool, &project_a, "stale").await?;
    let run_b = start(pool, &project_b, "invalid").await?;
    let lease_a = leased(pool, run_a, "group-a").await?;
    let lease_b = leased(pool, run_b, "group-b").await?;
    let baseline_a = dimensions(pool, run_a).await?;
    let baseline_b = dimensions(pool, run_b).await?;
    let message_a = pending_id(pool, &lease_a).await?;
    let mut stale = lease_a;
    stale.lease_no += 1;
    let message_b = pending_id(pool, &lease_b).await?;
    let invalid = Save {
        applied: vec![message_b],
        records: vec![Record {
            origin: "invalid-origin".into(),
            body: "{}".into(),
        }],
        ..Save::default()
    };
    let result = group::commit(
        pool,
        &[(&stale, &rich_save(message_a)), (&lease_b, &invalid)],
    )
    .await?;
    assert!(result.stale.contains(&run_a));
    assert!(result.halted.contains(&run_b));
    assert_eq!(dimensions(pool, run_a).await?, baseline_a);
    assert_eq!(dimensions(pool, run_b).await?, baseline_b);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT reserved FROM flow.budget WHERE project_id = $1")
            .bind(&project_a)
            .fetch_one(pool)
            .await?,
        0
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT reserved FROM flow.budget WHERE project_id = $1")
            .bind(&project_b)
            .fetch_one(pool)
            .await?,
        0
    );
    assert_eq!(inbox::pending(pool, &stale).await?.len(), 1);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn mixed_projects_commit_exactly_once_across_all_dimensions() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let (project_a, project_b) = distinct_projects(pool).await?;
    sqlx::query(
        "INSERT INTO flow.budget (project_id, ceiling, reserved) VALUES ($1, 10, 0), ($2, 10, 0) ON CONFLICT (project_id) DO UPDATE SET ceiling = EXCLUDED.ceiling",
    )
    .bind(&project_a)
    .bind(&project_b)
    .execute(pool)
    .await?;
    let run_a = start(pool, &project_a, "positive-a").await?;
    let run_b = start(pool, &project_b, "positive-b").await?;
    let lease_a = leased(pool, run_a, "group-positive-a").await?;
    let lease_b = leased(pool, run_b, "group-positive-b").await?;
    let save_a = rich_save(pending_id(pool, &lease_a).await?);
    let save_b = rich_save(pending_id(pool, &lease_b).await?);
    let frame_a = codec::encode(&save_a.records)?.len() as i64;
    let frame_b = codec::encode(&save_b.records)?.len() as i64;
    let result = group::commit(pool, &[(&lease_a, &save_a), (&lease_b, &save_b)]).await?;
    assert_eq!(result.saved.len(), 2);
    assert_ne!(result.saved[0], result.saved[1]);
    assert!(result.saved.contains(&run_a));
    assert!(result.saved.contains(&run_b));
    for (run, project, lease) in [(run_a, &project_a, &lease_a), (run_b, &project_b, &lease_b)] {
        let dimensions = dimensions(pool, run).await?;
        assert_eq!(dimensions.0, lease.next_seq + 1);
        assert_eq!(dimensions.1, if run == run_a { frame_a } else { frame_b });
        assert_eq!(dimensions.2, 1);
        assert_eq!(dimensions.3, 1);
        assert_eq!(dimensions.4, 1);
        assert_eq!(dimensions.5, 1);
        assert_eq!(dimensions.6, 1);
        assert_eq!(dimensions.7, 0);
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT reserved FROM flow.budget WHERE project_id = $1")
                .bind(project)
                .fetch_one(pool)
                .await?,
            3
        );
        assert_eq!(inbox::pending(pool, lease).await?.len(), 0);
    }
    let commits: i64 = sqlx::query_scalar(
        "SELECT count(DISTINCT xmin::text) FROM flow.record WHERE run_id = ANY($1::uuid[])",
    )
    .bind(vec![run_a, run_b])
    .fetch_one(pool)
    .await?;
    assert_eq!(commits, 1);
    let total: i64 =
        sqlx::query_scalar("SELECT count(*) FROM flow.record WHERE run_id = ANY($1::uuid[])")
            .bind(vec![run_a, run_b])
            .fetch_one(pool)
            .await?;
    assert_eq!(total, 2);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn five_hundred_twelve_runs_commit_once_across_two_live_shards() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let (project_a, project_b) = distinct_projects(pool).await?;
    sqlx::query("INSERT INTO flow.budget (project_id, ceiling, reserved) VALUES ($1, 10000, 0), ($2, 10000, 0) ON CONFLICT (project_id) DO UPDATE SET ceiling = EXCLUDED.ceiling").bind(&project_a).bind(&project_b).execute(pool).await?;
    let seed_a = start(pool, &project_a, "bulk-0").await?;
    let seed_b = start(pool, &project_b, "bulk-0").await?;
    let lease_a = leased(pool, seed_a, "bulk-owner-a").await?;
    let lease_b = leased(pool, seed_b, "bulk-owner-b").await?;
    let mut projects = Vec::with_capacity(510);
    let mut keys = Vec::with_capacity(510);
    for index in 1..256 {
        projects.push(project_a.clone());
        keys.push(format!("bulk-{index}"));
    }
    for index in 1..256 {
        projects.push(project_b.clone());
        keys.push(format!("bulk-{index}"));
    }
    let ids: Vec<Uuid> = (0..510).map(|_| Uuid::new_v4()).collect();
    sqlx::query("INSERT INTO flow.run (run_id, shard, project_id, start_key, graph_digest, engine_version) SELECT v.run_id, v.shard, v.project_id, v.start_key, r.graph_digest, 1 FROM UNNEST(CAST($1 AS uuid[]), CAST($2 AS smallint[]), CAST($3 AS text[]), CAST($4 AS text[])) AS v(run_id, shard, project_id, start_key) JOIN flow.run r ON r.run_id = $5").bind(&ids).bind(&[lease_a.shard; 255].into_iter().chain([lease_b.shard; 255]).collect::<Vec<_>>()).bind(&projects).bind(&keys).bind(seed_a).execute(pool).await?;
    let body = codec::pack("{\"input\":1}")?;
    sqlx::query("INSERT INTO flow.inbox (shard, run_id, dedupe_key, body) SELECT r.shard, r.run_id, 'start', $2 FROM flow.run r WHERE r.run_id = ANY($1::uuid[])").bind(&ids).bind(body).execute(pool).await?;
    let mut run_ids = vec![seed_a, seed_b];
    run_ids.extend(ids);
    let mut leases = Vec::with_capacity(512);
    let mut saves = Vec::with_capacity(512);
    for run_id in &run_ids {
        let template =
            if sqlx::query_scalar::<_, i16>("SELECT shard FROM flow.run WHERE run_id = $1")
                .bind(run_id)
                .fetch_one(pool)
                .await?
                == lease_a.shard
            {
                &lease_a
            } else {
                &lease_b
            };
        leases.push(Lease {
            shard: template.shard,
            run_id: *run_id,
            execution: 0,
            next_seq: 0,
            lease_no: template.lease_no,
            owner: template.owner.clone(),
            digest: template.digest.clone(),
            version: 1,
        });
    }
    for lease in &leases {
        saves.push(rich_save(pending_id(pool, lease).await?));
    }
    let refs: Vec<(&Lease, &Save)> = leases.iter().zip(&saves).collect();
    let result = group::commit(pool, &refs).await?;
    let mut expected = run_ids;
    expected.sort_unstable();
    let mut actual = result.saved.clone();
    actual.sort_unstable();
    assert_eq!(actual, expected);
    assert_eq!(result.commits, 1);
    for lease in &leases {
        let values = dimensions(pool, lease.run_id).await?;
        assert_eq!(values.0, 1);
        assert_eq!(values.6, 1);
        assert_eq!(inbox::pending(pool, lease).await?.len(), 0);
    }
    let commits: i64 = sqlx::query_scalar(
        "SELECT count(DISTINCT xmin::text) FROM flow.record WHERE run_id = ANY($1::uuid[])",
    )
    .bind(&expected)
    .fetch_one(pool)
    .await?;
    assert_eq!(commits, 1);
    let oversized: Vec<(&Lease, &Save)> = refs
        .iter()
        .copied()
        .chain(std::iter::once(refs[0]))
        .collect();
    let error = group::commit(pool, &oversized)
        .await
        .expect_err("513 runs must be refused");
    assert!(matches!(error, sqlx::Error::Protocol(message) if message == "invalid group size"));
    Ok(())
}

#[tokio::test]
#[ignore]
async fn sparse_writer_submit_commits_while_sender_stays_open_and_shutdown_drains()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let project = "sparse-writer";
    sqlx::query("INSERT INTO flow.budget (project_id, ceiling, reserved) VALUES ($1, 10, 0) ON CONFLICT (project_id) DO UPDATE SET ceiling = EXCLUDED.ceiling")
        .bind(project)
        .execute(pool)
        .await?;
    let run_id = start(pool, project, "single").await?;
    let lease = leased(pool, run_id, "sparse-writer-owner").await?;
    let save = rich_save(pending_id(pool, &lease).await?);
    let frame_bytes = codec::encode(&save.records)?.len() as i64;
    let (writer, handle) = Writer::spawn(pool.clone(), 8);
    let receipt = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        writer.submit(lease, save),
    )
    .await
    .map_err(|_| sqlx::Error::Protocol("sparse writer timed out".into()))??;
    assert_eq!(receipt, Receipt::Saved);
    assert_eq!(writer.counters().counts(), (1, 1, 0));
    let persisted = dimensions(pool, run_id).await?;
    assert_eq!(persisted.0, 1);
    assert_eq!(persisted.1, frame_bytes);
    assert_eq!(persisted.2, 1);
    assert_eq!(persisted.3, 1);
    assert_eq!(persisted.4, 1);
    assert_eq!(persisted.5, 1);
    assert_eq!(persisted.6, 1);
    drop(writer);
    handle
        .await
        .map_err(|error| sqlx::Error::Protocol(format!("writer join failed: {error}")))?;
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT reserved FROM flow.budget WHERE project_id = $1")
            .bind(project)
            .fetch_one(pool)
            .await?,
        3
    );
    Ok(())
}
