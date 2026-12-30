use std::collections::BTreeSet;

use scarlett_runtime::flow::store::{
    codec, inbox, retention, runs, shard, turn,
    types::{Record, Save},
};
use sqlx::PgPool;
use uuid::Uuid;

async fn own(pool: &PgPool, project: &str) -> Result<(i16, String), sqlx::Error> {
    let shard_id = shard::provision(pool, 1).await?[shard::for_project(project) as usize];
    let owner = format!("lineage-owner-{}", Uuid::new_v4());
    let lease = shard::claim(pool, shard_id, &owner, &[1], 30_000)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("shard unavailable".to_string()))?;
    assert_eq!(lease.shard, shard_id);
    assert_eq!(lease.owner, owner);
    Ok((shard_id, owner))
}

async fn run(
    pool: &PgPool,
    project: &str,
    key: &str,
    parent: Option<Uuid>,
) -> Result<Uuid, sqlx::Error> {
    crate::seed_run(pool, project, key, r#"{"nodes":[]}"#, 1, "{}", parent).await
}

async fn finish(pool: &PgPool, id: Uuid, status: &str) -> Result<(), sqlx::Error> {
    finish_after(pool, id, status, "2 days").await
}

async fn finish_after(pool: &PgPool, id: Uuid, status: &str, age: &str) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE flow.run SET status = $2, finished_at = now() - $3::interval WHERE run_id = $1",
    )
    .bind(id)
    .bind(status)
    .bind(age)
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
#[ignore]
async fn purge_retries_finished_lineage_until_parent_child_grandchild_are_gone()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let project = format!("lineage-chain-{}", Uuid::new_v4());
    let (_, _) = own(pool, &project).await?;
    let parent = run(pool, &project, "parent", None).await?;
    let child = run(pool, &project, "child", Some(parent)).await?;
    let grandchild = run(pool, &project, "grandchild", Some(child)).await?;
    finish(pool, grandchild, "success").await?;
    finish(pool, child, "success").await?;
    finish(pool, parent, "success").await?;

    assert_eq!(retention::purge(pool, 60 * 60 * 1000, 100).await?, 3);
    for id in [parent, child, grandchild] {
        assert!(
            sqlx::query("SELECT 1 FROM flow.run WHERE run_id = $1")
                .bind(id)
                .fetch_optional(pool)
                .await?
                .is_none()
        );
    }
    Ok(())
}

#[tokio::test]
#[ignore]
async fn purge_retains_depth_bound_live_lineage_then_retires_leaf_first() -> Result<(), sqlx::Error>
{
    let db = super::fixture().await?;
    let pool = &db.pool;
    let project = format!("lineage-depth-bound-{}", Uuid::new_v4());
    let (_, _) = own(pool, &project).await?;
    let mut lineage = Vec::with_capacity(9);
    lineage.push(run(pool, &project, "root", None).await?);
    for depth in 1..=8 {
        let parent = lineage[depth - 1];
        let key = format!("child-{depth}");
        lineage.push(run(pool, &project, &key, Some(parent)).await?);
    }
    for id in lineage.iter().take(8) {
        finish(pool, *id, "success").await?;
    }
    assert_eq!(retention::purge(pool, 60 * 60 * 1000, 100).await?, 0);
    let retained: i64 = sqlx::query_scalar("SELECT count(*) FROM flow.run WHERE run_id = ANY($1)")
        .bind(&lineage)
        .fetch_one(pool)
        .await?;
    assert_eq!(retained, 9);
    finish(pool, lineage[8], "success").await?;
    for expected_remaining in (0..=8).rev() {
        assert_eq!(retention::purge(pool, 60 * 60 * 1000, 1).await?, 1);
        let remaining: i64 =
            sqlx::query_scalar("SELECT count(*) FROM flow.run WHERE run_id = ANY($1)")
                .bind(&lineage)
                .fetch_one(pool)
                .await?;
        assert_eq!(remaining, expected_remaining);
    }
    assert_eq!(retention::purge(pool, 60 * 60 * 1000, 1).await?, 0);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn purge_protects_finished_ancestors_from_live_descendants() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let project = format!("lineage-live-{}", Uuid::new_v4());
    let (_, _) = own(pool, &project).await?;
    let parent = run(pool, &project, "parent", None).await?;
    let child = run(pool, &project, "child", Some(parent)).await?;
    let grandchild = run(pool, &project, "grandchild", Some(child)).await?;
    finish(pool, child, "success").await?;
    finish(pool, parent, "failed").await?;

    assert_eq!(retention::purge(pool, 60 * 60 * 1000, 100).await?, 0);
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM flow.run WHERE run_id = ANY($1)")
        .bind(vec![parent, child, grandchild])
        .fetch_one(pool)
        .await?;
    assert_eq!(count, 3);
    let graph_digest: Vec<u8> =
        sqlx::query_scalar("SELECT graph_digest FROM flow.run WHERE run_id = $1")
            .bind(parent)
            .fetch_one(pool)
            .await?;

    finish_after(pool, grandchild, "success", "1 minute").await?;
    assert_eq!(retention::purge(pool, 60 * 60 * 1000, 1).await?, 0);
    finish_after(pool, grandchild, "success", "2 days").await?;

    assert_eq!(retention::purge(pool, 60 * 60 * 1000, 1).await?, 1);
    assert_eq!(retention::purge(pool, 60 * 60 * 1000, 1).await?, 1);
    assert_eq!(retention::purge(pool, 60 * 60 * 1000, 1).await?, 1);
    assert_eq!(retention::purge(pool, 60 * 60 * 1000, 1).await?, 0);

    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM flow.run WHERE run_id = ANY($1)")
        .bind(vec![parent, child, grandchild])
        .fetch_one(pool)
        .await?;
    assert_eq!(count, 0);
    assert!(
        sqlx::query("SELECT 1 FROM flow.graph WHERE digest = $1")
            .bind(graph_digest)
            .fetch_optional(pool)
            .await?
            .is_none()
    );
    Ok(())
}

#[tokio::test]
#[ignore]
async fn purge_leaves_running_and_halted_lineage_rows() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let project = format!("lineage-status-{}", Uuid::new_v4());
    let (_, _) = own(pool, &project).await?;
    let running = run(pool, &project, "running", None).await?;
    let halted = run(pool, &project, "halted", Some(running)).await?;
    sqlx::query("UPDATE flow.run SET status = 'halted', finished_at = now() - interval '2 days' WHERE run_id = $1")
        .bind(halted)
        .execute(pool)
        .await?;

    assert_eq!(retention::purge(pool, 60 * 60 * 1000, 100).await?, 0);
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM flow.run WHERE project_id = $1")
        .bind(&project)
        .fetch_one(pool)
        .await?;
    assert_eq!(count, 2);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn start_rejects_cross_project_parent_and_keeps_projects_isolated() -> Result<(), sqlx::Error>
{
    let db = super::fixture().await?;
    let pool = &db.pool;
    let first = format!("lineage-project-a-{}", Uuid::new_v4());
    let second = format!("lineage-project-b-{}", Uuid::new_v4());
    let (_, _) = own(pool, &first).await?;
    let (_, _) = own(pool, &second).await?;
    let parent = run(pool, &first, "parent", None).await?;
    assert!(run(pool, &second, "child", Some(parent)).await.is_err());
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM flow.run WHERE project_id = $1")
        .bind(&second)
        .fetch_one(pool)
        .await?;
    assert_eq!(count, 0);
    let inbox_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow.inbox i JOIN flow.run r ON r.run_id = i.run_id WHERE r.project_id = $1",
    )
    .bind(&second)
    .fetch_one(pool)
    .await?;
    assert_eq!(inbox_count, 0);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn purge_protects_expired_child_while_parent_is_running() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let project = format!("lineage-expired-child-{}", Uuid::new_v4());
    let (_, _) = own(pool, &project).await?;
    let parent = run(pool, &project, "parent", None).await?;
    let child = run(pool, &project, "child", Some(parent)).await?;
    finish(pool, child, "success").await?;
    assert_eq!(retention::purge(pool, 60 * 60 * 1000, 100).await?, 0);
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM flow.run WHERE run_id = ANY($1)")
        .bind(vec![parent, child])
        .fetch_one(pool)
        .await?;
    assert_eq!(count, 2);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn repeated_start_returns_same_child_and_finished_parent_cannot_spawn()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let project = format!("lineage-repeat-{}", Uuid::new_v4());
    let (_, _) = own(pool, &project).await?;
    let parent = run(pool, &project, "parent", None).await?;
    let child = run(pool, &project, "child", Some(parent)).await?;
    assert_eq!(run(pool, &project, "child", Some(parent)).await?, child);
    finish(pool, parent, "success").await?;
    assert!(
        run(pool, &project, "new-child", Some(parent))
            .await
            .is_err()
    );
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM flow.run WHERE project_id = $1")
        .bind(&project)
        .fetch_one(pool)
        .await?;
    assert_eq!(count, 2);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn purge_removes_aged_lineage_bottom_up_after_parent_finishes() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let project = format!("lineage-bottom-up-{}", Uuid::new_v4());
    let (_, _) = own(pool, &project).await?;
    let parent = run(pool, &project, "parent", None).await?;
    let child = run(pool, &project, "child", Some(parent)).await?;
    finish(pool, child, "success").await?;
    assert_eq!(retention::purge(pool, 60 * 60 * 1000, 100).await?, 0);
    finish(pool, parent, "success").await?;
    assert_eq!(retention::purge(pool, 60 * 60 * 1000, 100).await?, 2);
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM flow.run WHERE project_id = $1")
        .bind(&project)
        .fetch_one(pool)
        .await?;
    assert_eq!(count, 0);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn duplicate_start_with_changed_parent_keeps_parent_pin_and_single_inbox()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let project = format!("lineage-duplicate-parent-{}", Uuid::new_v4());
    let (_, _) = own(pool, &project).await?;
    let parent_a = run(pool, &project, "parent-a", None).await?;
    let parent_b = run(pool, &project, "parent-b", None).await?;
    let child = run(pool, &project, "child", Some(parent_a)).await?;
    let grandchild = run(pool, &project, "grandchild", Some(child)).await?;

    assert_eq!(run(pool, &project, "child", Some(parent_a)).await?, child);
    assert!(run(pool, &project, "child", Some(parent_b)).await.is_err());
    assert!(run(pool, &project, "child", None).await.is_err());
    assert_eq!(
        run(pool, &project, "grandchild", Some(child)).await?,
        grandchild
    );
    assert!(
        run(pool, &project, "grandchild", Some(parent_b))
            .await
            .is_err()
    );
    assert!(
        run(pool, &project, "grandchild", Some(parent_a))
            .await
            .is_err()
    );

    let child_parent: Option<Uuid> =
        sqlx::query_scalar("SELECT parent_run FROM flow.run WHERE run_id = $1")
            .bind(child)
            .fetch_one(pool)
            .await?;
    assert_eq!(child_parent, Some(parent_a));
    let grandchild_parent: Option<Uuid> =
        sqlx::query_scalar("SELECT parent_run FROM flow.run WHERE run_id = $1")
            .bind(grandchild)
            .fetch_one(pool)
            .await?;
    assert_eq!(grandchild_parent, Some(child));

    let run_count: i64 = sqlx::query_scalar("SELECT count(*) FROM flow.run WHERE project_id = $1")
        .bind(&project)
        .fetch_one(pool)
        .await?;
    assert_eq!(run_count, 4);
    let inbox_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow.inbox i JOIN flow.run r ON r.run_id = i.run_id \
         WHERE r.project_id = $1 AND i.dedupe_key = 'start'",
    )
    .bind(&project)
    .fetch_one(pool)
    .await?;
    assert_eq!(inbox_count, 4);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn ninety_day_retention_cleans_expired_lineage_without_deleting_live_runs()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let project = format!("lineage-90-day-{}", Uuid::new_v4());
    let (_, _) = own(pool, &project).await?;
    let parent = run(pool, &project, "parent", None).await?;
    let child = run(pool, &project, "child", Some(parent)).await?;
    let descendant = run(pool, &project, "descendant", Some(child)).await?;
    let sibling = run(pool, &project, "sibling", None).await?;
    finish_after(pool, parent, "success", "120 days").await?;
    finish_after(pool, descendant, "success", "120 days").await?;
    finish_after(pool, sibling, "success", "120 days").await?;

    let retention_ms = 90_i64 * 24 * 60 * 60 * 1000;
    assert_eq!(retention::purge(pool, retention_ms, 100).await?, 1);
    let remaining: Vec<Uuid> =
        sqlx::query_scalar("SELECT run_id FROM flow.run WHERE project_id = $1")
            .bind(&project)
            .fetch_all(pool)
            .await?;
    assert_eq!(remaining.len(), 3);
    let remaining_set: BTreeSet<_> = remaining.iter().copied().collect();
    assert_eq!(remaining_set.len(), remaining.len());
    assert_eq!(remaining_set, BTreeSet::from([parent, child, descendant]));
    let live_status: String = sqlx::query_scalar("SELECT status FROM flow.run WHERE run_id = $1")
        .bind(child)
        .fetch_one(pool)
        .await?;
    assert_eq!(live_status, "running");

    finish_after(pool, child, "success", "120 days").await?;
    assert_eq!(retention::purge(pool, retention_ms, 100).await?, 3);
    let remaining_count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM flow.run WHERE project_id = $1")
            .bind(&project)
            .fetch_one(pool)
            .await?;
    assert_eq!(remaining_count, 0);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn turn_save_wakes_parent_once_for_each_child_terminal_status() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    for status in ["success", "failed", "cancelled"] {
        let project = format!("lineage-wake-{status}-{}", Uuid::new_v4());
        let parent = run(pool, &project, "parent", None).await?;
        let child = run(pool, &project, "child", Some(parent)).await?;
        let lease = super::lease(pool, child, "lineage-wake-owner").await?;
        let pending = inbox::pending(pool, &lease).await?;
        let start = pending
            .first()
            .ok_or_else(|| sqlx::Error::Protocol("missing child start arrival".into()))?;
        let save = Save {
            applied: vec![start.id],
            records: vec![Record {
                origin: "host".into(),
                body: format!("{{\"event\":\"finish-{status}\"}}"),
            }],
            finish: Some((status.to_owned(), "{}".into())),
            ..Save::default()
        };
        assert!(turn::save(pool, &lease, &save).await?);
        let row: Option<(String, Vec<u8>)> = sqlx::query_as(
            "SELECT dedupe_key, body FROM flow.inbox WHERE run_id = $1 AND dedupe_key LIKE 'child:%'",
        )
        .bind(parent)
        .fetch_optional(pool)
        .await?;
        let (key, body) = row.ok_or_else(|| sqlx::Error::Protocol("missing parent wake".into()))?;
        assert_eq!(key, format!("child:{child}"));
        assert_eq!(
            codec::unpack(&body)?,
            format!(
                "{{\"event\":\"child.finished\",\"run_id\":\"{child}\",\"status\":\"{status}\"}}"
            )
        );
        assert!(inbox::send(pool, parent, &key, "{}").await.is_err());
        assert_eq!(
            sqlx::query_scalar::<_, i64>(
                "SELECT count(*) FROM flow.inbox WHERE run_id = $1 AND dedupe_key = $2"
            )
            .bind(parent)
            .bind(format!("child:{child}"))
            .fetch_one(pool)
            .await?,
            1
        );
    }
    Ok(())
}

#[tokio::test]
#[ignore]
async fn rolled_back_finish_with_unapplied_child_inbox_does_not_wake_parent()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let project = format!("lineage-wake-rollback-{}", Uuid::new_v4());

    let parent = run(pool, &project, "parent", None).await?;
    let child = run(pool, &project, "child", Some(parent)).await?;
    assert!(inbox::send(pool, child, "answer", "{\"value\":1}").await?);
    let lease = super::lease(pool, child, "lineage-wake-rollback-owner").await?;
    let pending = inbox::pending(pool, &lease).await?;
    let start = pending
        .first()
        .ok_or_else(|| sqlx::Error::Protocol("missing child start arrival".into()))?;
    let save = Save {
        applied: vec![start.id],
        records: vec![Record {
            origin: "host".into(),
            body: "{\"event\":\"rollback\"}".into(),
        }],
        finish: Some(("success".into(), "{}".into())),
        ..Save::default()
    };
    assert!(turn::save(pool, &lease, &save).await.is_err());
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM flow.inbox WHERE run_id = $1 AND dedupe_key LIKE 'child:%'"
        )
        .bind(parent)
        .fetch_one(pool)
        .await?,
        0
    );
    Ok(())
}

#[tokio::test]
#[ignore]
async fn concurrent_cross_parent_terminal_saves_wake_each_parent_once() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let project = format!("lineage-cross-parent-race-{}", Uuid::new_v4());
    let owner = String::from("cross-parent");
    let parent_p = run(pool, &project, "p", None).await?;
    let parent_q = run(pool, &project, "q", None).await?;
    let child_p = run(pool, &project, "child-p", Some(parent_p)).await?;
    let child_q = run(pool, &project, "child-q", Some(parent_q)).await?;
    let shard_id: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(parent_p)
        .fetch_one(pool)
        .await?;
    let shard_lease = shard::claim(pool, shard_id, &owner, &[1], 30_000)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("shard unavailable".into()))?;
    let lease_p = runs::view(pool, &shard_lease, parent_p)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("missing p lease".into()))?;
    let lease_q = runs::view(pool, &shard_lease, parent_q)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("missing q lease".into()))?;
    let lease_child_p = runs::view(pool, &shard_lease, child_p)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("missing child p lease".into()))?;
    let lease_child_q = runs::view(pool, &shard_lease, child_q)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("missing child q lease".into()))?;
    let starts = |id: Uuid| async move {
        sqlx::query_scalar::<_, i64>(
            "SELECT inbox_id FROM flow.inbox WHERE run_id = $1 AND dedupe_key = 'start'",
        )
        .bind(id)
        .fetch_one(pool)
        .await
    };
    let p_start = starts(parent_p).await?;
    let q_start = starts(parent_q).await?;
    let cp_start = starts(child_p).await?;
    let cq_start = starts(child_q).await?;
    let parent_save = |id| Save {
        applied: vec![id],
        records: vec![Record {
            origin: "host".into(),
            body: "{}".into(),
        }],
        ..Save::default()
    };
    let terminal_save = |id| Save {
        applied: vec![id],
        records: vec![Record {
            origin: "host".into(),
            body: "{}".into(),
        }],
        finish: Some(("success".into(), "{}".into())),
        ..Save::default()
    };
    let a = parent_save(p_start);
    let b = parent_save(q_start);
    let ca = terminal_save(cp_start);
    let cb = terminal_save(cq_start);
    let gate = tokio::sync::Barrier::new(2);
    let (ra, rb) = tokio::join!(
        async {
            gate.wait().await;
            turn::save_batch(pool, &[(&lease_p, &a), (&lease_child_q, &cb)]).await
        },
        async {
            gate.wait().await;
            turn::save_batch(pool, &[(&lease_q, &b), (&lease_child_p, &ca)]).await
        }
    );
    assert!(ra?);
    assert!(rb?);
    for (parent, child) in [(parent_p, child_p), (parent_q, child_q)] {
        assert_eq!(
            sqlx::query_scalar::<_, i64>(
                "SELECT count(*) FROM flow.inbox WHERE run_id = $1 AND dedupe_key = $2"
            )
            .bind(parent)
            .bind(format!("child:{child}"))
            .fetch_one(pool)
            .await?,
            1
        );
    }
    Ok(())
}
