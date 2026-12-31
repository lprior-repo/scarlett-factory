use scarlett_runtime::flow::store::{retention, workspaces};
use sqlx::PgPool;
use tokio::time::{Duration, timeout};
use uuid::Uuid;

#[tokio::test]
#[ignore]
async fn purge_honors_ninety_day_reachability_and_halted_retention() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let active_parent = run(pool, "retention-90d", "active-parent", None).await?;
    let active_child = run(pool, "retention-90d", "active-child", Some(active_parent)).await?;
    finish(pool, active_child, "success", "90 days 1 second").await?;
    assert_eq!(
        retention::purge(pool, 90 * 24 * 60 * 60 * 1000, 100).await?,
        0
    );
    assert!(
        sqlx::query("SELECT 1 FROM flow.run WHERE run_id = $1")
            .bind(active_child)
            .fetch_optional(pool)
            .await?
            .is_some()
    );
    finish(pool, active_parent, "success", "90 days 1 second").await?;
    let halted_parent = run(pool, "retention-90d", "halted-parent", None).await?;
    let halted_child = run(pool, "retention-90d", "halted-child", Some(halted_parent)).await?;
    let completed_child = run(
        pool,
        "retention-90d",
        "completed-child",
        Some(halted_parent),
    )
    .await?;
    finish(pool, halted_parent, "success", "90 days 1 second").await?;
    finish(pool, halted_child, "halted", "90 days 1 second").await?;
    finish(pool, completed_child, "success", "90 days").await?;
    let removed = retention::purge(pool, 90 * 24 * 60 * 60 * 1000, 100).await?;
    assert!(removed >= 1);
    assert!(
        sqlx::query("SELECT 1 FROM flow.run WHERE run_id = $1")
            .bind(halted_child)
            .fetch_optional(pool)
            .await?
            .is_some()
    );
    assert!(
        sqlx::query("SELECT 1 FROM flow.run WHERE run_id = $1")
            .bind(completed_child)
            .fetch_optional(pool)
            .await?
            .is_none()
    );
    Ok(())
}

async fn run(
    pool: &PgPool,
    project: &str,
    key: &str,
    parent: Option<Uuid>,
) -> Result<Uuid, sqlx::Error> {
    Ok(crate::seed_run(pool, project, key, r#"{"nodes":[]}"#, 1, "{}", parent).await?)
}

async fn run_graph(
    pool: &PgPool,
    project: &str,
    key: &str,
    graph: &str,
) -> Result<Uuid, sqlx::Error> {
    Ok(crate::seed_run(pool, project, key, graph, 1, "{}", None).await?)
}

async fn finish(pool: &PgPool, id: Uuid, status: &str, age: &str) -> Result<(), sqlx::Error> {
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
async fn purge_removes_old_terminal_runs_but_keeps_running_halted_and_recent()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let old_success = run(pool, "retention-terminal", "old-success", None).await?;
    let old_failed = run(pool, "retention-terminal", "old-failed", None).await?;
    let old_cancelled = run(pool, "retention-terminal", "old-cancelled", None).await?;
    let running = run(pool, "retention-terminal", "running", None).await?;
    let halted = run(pool, "retention-terminal", "halted", None).await?;
    let recent = run(pool, "retention-terminal", "recent", None).await?;
    finish(pool, old_success, "success", "2 days").await?;
    finish(pool, old_failed, "failed", "2 days").await?;
    finish(pool, old_cancelled, "cancelled", "2 days").await?;
    finish(pool, halted, "halted", "2 days").await?;
    finish(pool, recent, "success", "1 minute").await?;
    let removed = retention::purge(pool, 60 * 60 * 1000, 100).await?;
    assert_eq!(removed, 3);
    let rows: Vec<(Uuid, String)> = sqlx::query_as("SELECT run_id, status FROM flow.run WHERE project_id = 'retention-terminal' ORDER BY status")
        .fetch_all(pool)
        .await?;
    assert_eq!(rows.len(), 3);
    assert!(
        rows.iter()
            .any(|(id, status)| *id == running && status == "running")
    );
    assert!(
        rows.iter()
            .any(|(id, status)| *id == halted && status == "halted")
    );
    assert!(
        rows.iter()
            .any(|(id, status)| *id == recent && status == "success")
    );
    Ok(())
}

#[tokio::test]
#[ignore]
async fn purge_keeps_old_parent_with_live_child_and_removes_child_afterward()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let parent = run(pool, "retention-child", "parent", None).await?;
    let child = run(pool, "retention-child", "child", Some(parent)).await?;
    finish(pool, parent, "success", "2 days").await?;
    let first = retention::purge(pool, 60 * 60 * 1000, 100).await?;
    assert_eq!(first, 0);
    finish(pool, child, "success", "2 days").await?;
    let second = retention::purge(pool, 60 * 60 * 1000, 100).await?;
    assert_eq!(second, 2);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn purge_cleans_orphaned_graphs_but_preserves_graph_shared_by_live_run()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let old = run_graph(pool, "retention-graph", "old", r#"{"nodes":["old"]}"#).await?;
    finish(pool, old, "success", "2 days").await?;
    let shared_a = run_graph(
        pool,
        "retention-graph",
        "shared-a",
        r#"{"nodes":["shared"]}"#,
    )
    .await?;
    let shared_b = run_graph(
        pool,
        "retention-graph",
        "shared-b",
        r#"{"nodes":["shared"]}"#,
    )
    .await?;
    let old_digest: Vec<u8> =
        sqlx::query_scalar("SELECT graph_digest FROM flow.run WHERE run_id = $1")
            .bind(old)
            .fetch_one(pool)
            .await?;
    let shared_digest: Vec<u8> =
        sqlx::query_scalar("SELECT graph_digest FROM flow.run WHERE run_id = $1")
            .bind(shared_a)
            .fetch_one(pool)
            .await?;
    let removed = retention::purge(pool, 60 * 60 * 1000, 100).await?;
    assert_eq!(removed, 1);
    assert!(
        sqlx::query("SELECT 1 FROM flow.graph WHERE digest = $1")
            .bind(old_digest)
            .fetch_optional(pool)
            .await?
            .is_none()
    );
    assert!(
        sqlx::query("SELECT 1 FROM flow.graph WHERE digest = $1")
            .bind(shared_digest)
            .fetch_optional(pool)
            .await?
            .is_some()
    );
    sqlx::query("UPDATE flow.run SET status = 'success', finished_at = now() - interval '2 days' WHERE run_id IN ($1, $2)")
        .bind(shared_a)
        .bind(shared_b)
        .execute(pool)
        .await?;
    assert_eq!(retention::purge(pool, 60 * 60 * 1000, 100).await?, 2);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn metrics_count_ready_halted_and_oldest_queue_age_without_sleeping()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let ready = run(pool, "retention-metrics", "ready", None).await?;
    let halted = run(pool, "retention-metrics", "halted", None).await?;
    finish(pool, halted, "halted", "2 days").await?;
    let shard: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(ready)
        .fetch_one(pool)
        .await?;
    sqlx::query("INSERT INTO flow.step (run_id, execution, firing, attempt, shard, queue, machine, repeat, body, created_at) VALUES ($1, 0, 1, 0, $2, 'model', 'worker-a', 'safe', $3, now() - interval '9 seconds'), ($1, 0, 2, 0, $2, 'model', 'worker-a', 'safe', $3, now() - interval '3 seconds'), ($1, 0, 3, 0, $2, 'cpu', 'worker-a', 'safe', $3, now() - interval '5 seconds')")
        .bind(ready)
        .bind(shard)
        .bind(Vec::<u8>::from(b"{}"))
        .execute(pool)
        .await?;
    let metrics = retention::metrics(pool).await?;
    assert_eq!(metrics.ready, 2);
    assert_eq!(metrics.halted, 1);
    assert!(
        metrics
            .queue_age_ms
            .get("model")
            .copied()
            .unwrap_or_default()
            >= 9_000
    );
    assert!(metrics.queue_age_ms.get("cpu").copied().unwrap_or_default() >= 5_000);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn purge_keeps_run_with_workspace_pending_release() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let id = run(pool, "retention-workspace", "pending-release", None).await?;
    finish(pool, id, "success", "2 days").await?;
    let shard: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(id)
        .fetch_one(pool)
        .await?;
    sqlx::query("INSERT INTO flow.scope (run_id, execution, scope, shard, queue, state, machine, sandbox_ref) VALUES ($1, 0, 1, $2, 'sandbox', 'releasing', 'worker-a', 'sandbox-1')")
        .bind(id)
        .bind(shard)
        .execute(pool)
        .await?;
    assert_eq!(retention::purge(pool, 60 * 60 * 1000, 100).await?, 0);
    sqlx::query("DELETE FROM flow.scope WHERE run_id = $1")
        .bind(id)
        .execute(pool)
        .await?;
    assert_eq!(retention::purge(pool, 60 * 60 * 1000, 100).await?, 1);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn purge_protects_active_release_scope_until_matching_worker_finishes()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let id = run_graph(
        pool,
        "retention-active-release",
        "terminal-release",
        r#"{"nodes":["release"]}"#,
    )
    .await?;
    finish(pool, id, "success", "2 days").await?;
    let shard: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(id)
        .fetch_one(pool)
        .await?;
    let digest: Vec<u8> = sqlx::query_scalar("SELECT graph_digest FROM flow.run WHERE run_id = $1")
        .bind(id)
        .fetch_one(pool)
        .await?;
    sqlx::query("INSERT INTO flow.scope (run_id, execution, scope, shard, queue, state, machine, sandbox_ref) VALUES ($1, 0, 1, $2, 'sandbox', 'releasing', 'machine-a', 'sandbox://bound')").bind(id).bind(shard).execute(pool).await?;
    assert_eq!(retention::purge(pool, 60 * 60 * 1000, 100).await?, 0);
    assert!(
        workspaces::claim(pool, "sandbox", "machine-b", "worker-b", 30_000)
            .await?
            .is_none()
    );
    let release = workspaces::claim(pool, "sandbox", "machine-a", "worker-a", 30_000)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    assert_eq!(release.sandbox_ref.as_deref(), Some("sandbox://bound"));
    assert!(workspaces::complete(pool, &release, None).await?);
    assert_eq!(retention::purge(pool, 60 * 60 * 1000, 100).await?, 1);
    assert!(
        sqlx::query("SELECT 1 FROM flow.run WHERE run_id = $1")
            .bind(id)
            .fetch_optional(pool)
            .await?
            .is_none()
    );
    assert!(
        sqlx::query("SELECT 1 FROM flow.scope WHERE run_id = $1")
            .bind(id)
            .fetch_optional(pool)
            .await?
            .is_none()
    );
    assert!(
        sqlx::query("SELECT 1 FROM flow.graph WHERE digest = $1")
            .bind(digest)
            .fetch_optional(pool)
            .await?
            .is_none()
    );
    Ok(())
}

#[tokio::test]
#[ignore]
async fn purge_skips_locked_orphan_graph_and_removes_it_after_release() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let held = run_graph(
        pool,
        "retention-graph-lock",
        "held",
        r#"{"nodes":["held"]}"#,
    )
    .await?;
    let unrelated = run_graph(
        pool,
        "retention-graph-lock",
        "unrelated",
        r#"{"nodes":["unrelated"]}"#,
    )
    .await?;
    let referenced = run_graph(
        pool,
        "retention-graph-lock",
        "referenced",
        r#"{"nodes":["referenced"]}"#,
    )
    .await?;
    finish(pool, held, "success", "2 days").await?;
    finish(pool, unrelated, "success", "2 days").await?;
    let held_digest: Vec<u8> =
        sqlx::query_scalar("SELECT graph_digest FROM flow.run WHERE run_id = $1")
            .bind(held)
            .fetch_one(pool)
            .await?;
    let unrelated_digest: Vec<u8> =
        sqlx::query_scalar("SELECT graph_digest FROM flow.run WHERE run_id = $1")
            .bind(unrelated)
            .fetch_one(pool)
            .await?;
    let referenced_digest: Vec<u8> =
        sqlx::query_scalar("SELECT graph_digest FROM flow.run WHERE run_id = $1")
            .bind(referenced)
            .fetch_one(pool)
            .await?;
    sqlx::query("DELETE FROM flow.run WHERE run_id IN ($1, $2)")
        .bind(held)
        .bind(unrelated)
        .execute(pool)
        .await?;
    let mut holder = pool.begin().await?;
    sqlx::query("SELECT digest FROM flow.graph WHERE digest = $1 FOR KEY SHARE")
        .bind(&held_digest)
        .fetch_one(&mut *holder)
        .await?;
    let removed = timeout(
        Duration::from_secs(2),
        retention::purge(pool, 60 * 60 * 1000, 100),
    )
    .await
    .expect("purge must stay bounded")?;
    assert_eq!(removed, 0);
    assert!(
        sqlx::query("SELECT 1 FROM flow.graph WHERE digest = $1")
            .bind(&held_digest)
            .fetch_optional(pool)
            .await?
            .is_some()
    );
    assert!(
        sqlx::query("SELECT 1 FROM flow.graph WHERE digest = $1")
            .bind(&unrelated_digest)
            .fetch_optional(pool)
            .await?
            .is_none()
    );
    assert!(
        sqlx::query("SELECT 1 FROM flow.graph WHERE digest = $1")
            .bind(&referenced_digest)
            .fetch_optional(pool)
            .await?
            .is_some()
    );
    holder.commit().await?;
    assert_eq!(retention::purge(pool, 60 * 60 * 1000, 100).await?, 0);
    assert!(
        sqlx::query("SELECT 1 FROM flow.graph WHERE digest = $1")
            .bind(&held_digest)
            .fetch_optional(pool)
            .await?
            .is_none()
    );
    assert!(
        sqlx::query("SELECT 1 FROM flow.graph WHERE digest = $1")
            .bind(&referenced_digest)
            .fetch_optional(pool)
            .await?
            .is_some()
    );
    Ok(())
}

#[tokio::test]
#[ignore]
async fn purge_protects_expired_child_until_halted_parent_is_resolved() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let parent = run(pool, "retention-halted-parent", "parent", None).await?;
    let child = run(pool, "retention-halted-parent", "child", Some(parent)).await?;
    finish(pool, parent, "halted", "2 days").await?;
    finish(pool, child, "success", "2 days").await?;

    assert_eq!(retention::purge(pool, 60 * 60 * 1000, 100).await?, 0);
    assert!(
        sqlx::query("SELECT 1 FROM flow.run WHERE run_id = $1")
            .bind(child)
            .fetch_optional(pool)
            .await?
            .is_some()
    );

    finish(pool, parent, "success", "2 days").await?;
    assert_eq!(retention::purge(pool, 60 * 60 * 1000, 100).await?, 2);
    assert!(
        sqlx::query("SELECT 1 FROM flow.run WHERE run_id = $1")
            .bind(parent)
            .fetch_optional(pool)
            .await?
            .is_none()
    );
    assert!(
        sqlx::query("SELECT 1 FROM flow.run WHERE run_id = $1")
            .bind(child)
            .fetch_optional(pool)
            .await?
            .is_none()
    );
    Ok(())
}

#[tokio::test]
#[ignore]
async fn purge_protects_expired_child_until_parent_workspace_is_cleaned() -> Result<(), sqlx::Error>
{
    let db = super::fixture().await?;
    let pool = &db.pool;
    let parent = run(pool, "retention-held-workspace", "parent", None).await?;
    let child = run(pool, "retention-held-workspace", "child", Some(parent)).await?;
    finish(pool, parent, "success", "2 days").await?;
    finish(pool, child, "success", "2 days").await?;
    let shard: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(parent)
        .fetch_one(pool)
        .await?;
    sqlx::query("INSERT INTO flow.scope (run_id, execution, scope, shard, queue, state, machine, sandbox_ref) VALUES ($1, 0, 1, $2, 'sandbox', 'held', 'machine-a', 'sandbox://held')")
        .bind(parent)
        .bind(shard)
        .execute(pool)
        .await?;

    assert_eq!(retention::purge(pool, 60 * 60 * 1000, 100).await?, 0);
    assert!(
        sqlx::query("SELECT 1 FROM flow.run WHERE run_id = $1")
            .bind(child)
            .fetch_optional(pool)
            .await?
            .is_some()
    );

    sqlx::query("UPDATE flow.scope SET state = 'releasing' WHERE run_id = $1 AND scope = 1")
        .bind(parent)
        .execute(pool)
        .await?;
    let release = workspaces::claim(pool, "sandbox", "machine-a", "worker-a", 30_000)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    assert!(workspaces::complete(pool, &release, None).await?);
    assert_eq!(retention::purge(pool, 60 * 60 * 1000, 100).await?, 2);
    assert!(
        sqlx::query("SELECT 1 FROM flow.run WHERE run_id = $1")
            .bind(parent)
            .fetch_optional(pool)
            .await?
            .is_none()
    );
    assert!(
        sqlx::query("SELECT 1 FROM flow.run WHERE run_id = $1")
            .bind(child)
            .fetch_optional(pool)
            .await?
            .is_none()
    );
    Ok(())
}
