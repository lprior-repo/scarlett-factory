use crate::support::{TestResult, pool, request, scope};
use scarlett_runtime::api_runs::{Scope, link_parent, start};
use scarlett_runtime::flow::store::prune::{
    Pruned, RunCounts, StoredStatus, host_usage, project_run_counts, project_runs, prune_run,
    prune_runs,
};
use serde_json::json;
use sqlx::PgPool;
use std::time::Duration;
use uuid::Uuid;

#[path = "prune/projection_deletion.rs"]
mod projection_deletion;

const FINISH: &str =
    "UPDATE flow.run SET status = 'success', finished_at = now() WHERE run_id = $1";

async fn finished(
    pool: &PgPool,
    scope: &Scope,
    key: &str,
) -> Result<Uuid, Box<dyn std::error::Error>> {
    let run = start(pool, scope, request(key, key)).await?.id;
    sqlx::query(FINISH).bind(run).execute(pool).await?;
    Ok(run)
}

async fn stored(pool: &PgPool, run: Uuid) -> Result<(bool, bool), sqlx::Error> {
    sqlx::query_as(
        "SELECT EXISTS (SELECT 1 FROM flow.run WHERE run_id = $1),
                EXISTS (SELECT 1 FROM public.scarlett_api_runs WHERE run_id = $1)",
    )
    .bind(run)
    .fetch_one(pool)
    .await
}

#[tokio::test]
async fn every_guard_keeps_a_finished_run_and_hides_it_from_the_plan() -> TestResult {
    let pool = pool().await?;
    let scope = scope("demo")?;
    let guards = [
        (
            "running",
            "UPDATE flow.run SET status = 'running', finished_at = NULL WHERE run_id = $1",
        ),
        (
            "halted",
            "UPDATE flow.run SET status = 'halted' WHERE run_id = $1",
        ),
        (
            "linked child",
            "UPDATE public.scarlett_api_runs SET parent_run = $1 WHERE run_id = $2",
        ),
        (
            "engine child",
            "UPDATE flow.run SET parent_run = $1 WHERE run_id = $2",
        ),
        (
            "linked parent running",
            "WITH linked AS (UPDATE public.scarlett_api_runs SET parent_run = $2 WHERE run_id = $1)
             UPDATE flow.run SET status = 'running', finished_at = NULL WHERE run_id = $2",
        ),
        (
            "linked parent halted",
            "WITH linked AS (UPDATE public.scarlett_api_runs SET parent_run = $2 WHERE run_id = $1)
             UPDATE flow.run SET status = 'halted' WHERE run_id = $2",
        ),
        (
            "linked parent acquiring",
            "WITH linked AS (UPDATE public.scarlett_api_runs SET parent_run = $2 WHERE run_id = $1)
             INSERT INTO flow.scope (run_id, execution, scope, shard, queue, state)
             SELECT run_id, 0, 9, shard, 'sandbox', 'acquiring' FROM flow.run WHERE run_id = $2",
        ),
        (
            "engine parent holding",
            "WITH linked AS (UPDATE flow.run SET parent_run = $2 WHERE run_id = $1)
             INSERT INTO flow.scope (run_id, execution, scope, shard, queue, state, machine)
             SELECT run_id, 0, 9, shard, 'sandbox', 'held', 'm' FROM flow.run WHERE run_id = $2",
        ),
        (
            "linked parent releasing",
            "WITH linked AS (UPDATE public.scarlett_api_runs SET parent_run = $2 WHERE run_id = $1)
             INSERT INTO flow.scope (run_id, execution, scope, shard, queue, state, machine)
             SELECT run_id, 0, 9, shard, 'sandbox', 'releasing', 'm' FROM flow.run WHERE run_id = $2",
        ),
        (
            "linked parent sandbox left behind",
            "WITH linked AS (UPDATE public.scarlett_api_runs SET parent_run = $2 WHERE run_id = $1)
             INSERT INTO flow.scope (run_id, execution, scope, shard, queue, state, sandbox_ref)
             SELECT run_id, 0, 9, shard, 'sandbox', 'failed', 'sandbox://left' FROM flow.run WHERE run_id = $2",
        ),
        (
            "own sandbox",
            "INSERT INTO flow.scope (run_id, execution, scope, shard, queue, state, machine)
             SELECT run_id, 0, 9, shard, 'sandbox', 'held', 'm' FROM flow.run WHERE run_id = $1",
        ),
        (
            "own step",
            "INSERT INTO flow.step (run_id, execution, firing, attempt, shard, queue, repeat, body)
             SELECT run_id, 0, 99, 1, shard, 'parked', 'never', 'x'::bytea FROM flow.run WHERE run_id = $1",
        ),
        (
            "own timer",
            "INSERT INTO flow.timer (run_id, execution, firing, attempt, kind, shard, due_at)
             SELECT run_id, 0, 99, 1, 'timeout', shard, now() FROM flow.run WHERE run_id = $1",
        ),
    ];
    for (name, guard) in guards {
        let run = finished(&pool, &scope, &format!("{name} target")).await?;
        let other = finished(&pool, &scope, &format!("{name} other")).await?;
        sqlx::query(guard)
            .bind(run)
            .bind(other)
            .execute(&pool)
            .await
            .map_err(|error| format!("{name}: {error}"))?;
        let listed = project_runs(&pool, "acme", "demo").await?;
        let target = listed
            .iter()
            .find(|listed| listed.id() == run)
            .ok_or_else(|| format!("{name}: target missing from the project"))?;
        assert!(!target.may_be_deleted(), "{name} is not planned");
        assert_eq!(
            prune_run(&pool, "acme", "demo", run).await?,
            Pruned::Protected,
            "{name}"
        );
        assert_eq!(stored(&pool, run).await?, (true, true), "{name}");
    }
    Ok(())
}

#[tokio::test]
async fn removal_takes_the_engine_rows_and_the_api_rows_together() -> TestResult {
    let pool = pool().await?;
    let scope = scope("demo")?;
    let parent = finished(&pool, &scope, "parent").await?;
    let mut aliased = request("child", "child");
    aliased.alias = Some("nightly".to_owned());
    let child = start(&pool, &scope, aliased).await?.id;
    sqlx::query(FINISH).bind(child).execute(&pool).await?;
    link_parent(&pool, &scope, child, parent).await?;

    assert_eq!(
        prune_run(&pool, "acme", "demo", parent).await?,
        Pruned::Protected
    );
    assert_eq!(
        prune_run(&pool, "acme", "demo", child).await?,
        Pruned::Removed
    );
    assert_eq!(stored(&pool, child).await?, (false, false));
    let leftovers: i64 = sqlx::query_scalar(
        "SELECT (SELECT count(*) FROM public.scarlett_api_run_alias WHERE run_id = $1)
              + (SELECT count(*) FROM public.scarlett_api_run_records WHERE run_id = $1)
              + (SELECT count(*) FROM flow.inbox WHERE run_id = $1)",
    )
    .bind(child)
    .fetch_one(&pool)
    .await?;
    assert_eq!(leftovers, 0);
    assert_eq!(
        prune_run(&pool, "acme", "demo", child).await?,
        Pruned::Absent
    );
    assert_eq!(
        prune_run(&pool, "acme", "demo", parent).await?,
        Pruned::Removed
    );
    Ok(())
}

#[tokio::test]
async fn batch_pruning_returns_actual_sizes_and_mixed_outcomes() -> TestResult {
    let pool = pool().await?;
    let scope = scope("demo")?;
    let removed = finished(&pool, &scope, "batch-removed").await?;
    let protected = finished(&pool, &scope, "batch-protected").await?;
    sqlx::query(
        "INSERT INTO flow.record (run_id, execution, first_seq, count, body)
         VALUES ($1, 0, 1000, 1, decode(repeat('ab', 100), 'hex'))",
    )
    .bind(removed)
    .execute(&pool)
    .await?;
    sqlx::query("UPDATE flow.run SET status = 'running', finished_at = NULL WHERE run_id = $1")
        .bind(protected)
        .execute(&pool)
        .await?;
    let listed = project_runs(&pool, "acme", "demo").await?;
    let expected_size = listed
        .iter()
        .find(|run| run.id() == removed)
        .ok_or("batch target missing")?
        .size_bytes();
    assert!(expected_size > 0);

    let missing = Uuid::new_v4();
    let results = prune_runs(&pool, "acme", "demo", &[removed, protected, missing]).await?;
    assert_eq!(results.len(), 3);
    assert_eq!(results[0].run_id, removed);
    assert_eq!(results[0].outcome, Pruned::Removed);
    assert_eq!(results[0].size_bytes, expected_size);
    assert_eq!(results[1].run_id, protected);
    assert_eq!(results[1].outcome, Pruned::Protected);
    assert_eq!(results[1].size_bytes, 0);
    assert_eq!(results[2].run_id, missing);
    assert_eq!(results[2].outcome, Pruned::Absent);
    assert_eq!(results[2].size_bytes, 0);
    assert_eq!(stored(&pool, removed).await?, (false, false));
    assert_eq!(stored(&pool, protected).await?, (true, true));
    Ok(())
}

#[tokio::test]
async fn retained_start_inbox_and_result_are_included_in_reclaimed_bytes() -> TestResult {
    let pool = pool().await?;
    let scope = scope("demo")?;
    let mut start_request = request("retained-input", "retained-input");
    start_request.context = json!({"padding": "x".repeat(16 * 1024)});
    let run = start(&pool, &scope, start_request).await?.id;
    sqlx::query(FINISH).bind(run).execute(&pool).await?;
    sqlx::query("UPDATE flow.inbox SET applied_at = now() WHERE run_id = $1")
        .bind(run)
        .execute(&pool)
        .await?;
    let result = vec![0x5au8; 8 * 1024];
    sqlx::query("UPDATE flow.run SET result = $2 WHERE run_id = $1")
        .bind(run)
        .bind(&result)
        .execute(&pool)
        .await?;
    let (logical_bytes, stored_bytes, result_bytes): (i32, i32, i32) = sqlx::query_as(
        "SELECT octet_length(i.body), pg_column_size(i.body), pg_column_size(r.result)
         FROM flow.inbox i JOIN flow.run r USING (run_id)
         WHERE i.run_id = $1 AND i.dedupe_key = 'start'",
    )
    .bind(run)
    .fetch_one(&pool)
    .await?;
    let other_payload_rows: i64 = sqlx::query_scalar(
        "SELECT (SELECT count(*) FROM flow.record WHERE run_id = $1)
              + (SELECT count(*) FROM flow.step WHERE run_id = $1)
              + (SELECT count(*) FROM flow.snapshot WHERE run_id = $1)",
    )
    .bind(run)
    .fetch_one(&pool)
    .await?;
    assert_eq!(other_payload_rows, 0);
    assert!(logical_bytes >= 16 * 1024);
    assert!(stored_bytes > 0 && result_bytes > 0);

    let planned = project_runs(&pool, "acme", "demo").await?;
    let planned = planned
        .iter()
        .find(|candidate| candidate.id() == run)
        .ok_or("retained-input run missing")?;
    let minimum_bytes = u64::try_from(stored_bytes)? + u64::try_from(result_bytes)?;
    let accounted: i32 = sqlx::query_scalar(
        "SELECT pg_column_size(r) + pg_column_size(i) + pg_column_size(m)
         FROM flow.run r JOIN flow.inbox i USING (run_id)
         JOIN public.scarlett_api_runs m USING (run_id)
         WHERE r.run_id = $1 AND i.dedupe_key = 'start'",
    )
    .bind(run)
    .fetch_one(&pool)
    .await?;
    assert_eq!(planned.size_bytes(), u64::try_from(accounted)?);
    assert!(planned.size_bytes() >= minimum_bytes);
    let pruned = prune_runs(&pool, "acme", "demo", &[run]).await?;
    assert_eq!(pruned.len(), 1);
    assert_eq!(pruned[0].outcome, Pruned::Removed);
    assert_eq!(pruned[0].size_bytes, planned.size_bytes());
    assert!(pruned[0].size_bytes >= minimum_bytes);
    Ok(())
}

#[tokio::test]
async fn another_organization_or_project_never_sees_or_removes_a_run() -> TestResult {
    let pool = pool().await?;
    let ours = finished(&pool, &scope("demo")?, "ours").await?;
    let same_name = Scope::new("rival", "demo")?;
    let theirs = finished(&pool, &same_name, "theirs").await?;

    for (org, project) in [("rival", "demo"), ("acme", "other")] {
        assert_eq!(prune_run(&pool, org, project, ours).await?, Pruned::Absent);
    }
    assert_eq!(stored(&pool, ours).await?, (true, true));
    let listed = project_runs(&pool, "acme", "demo").await?;
    assert_eq!(
        listed.iter().map(|run| run.id()).collect::<Vec<_>>(),
        [ours]
    );
    let listed = project_runs(&pool, "rival", "demo").await?;
    assert_eq!(
        listed.iter().map(|run| run.id()).collect::<Vec<_>>(),
        [theirs]
    );
    assert!(project_runs(&pool, "acme", "other").await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn a_parent_acquiring_a_sandbox_during_the_prune_keeps_its_child() -> TestResult {
    let pool = pool().await?;
    let scope = scope("demo")?;
    let parent = finished(&pool, &scope, "parent").await?;
    let child = finished(&pool, &scope, "child").await?;
    link_parent(&pool, &scope, child, parent).await?;
    let planned = project_runs(&pool, "acme", "demo").await?;
    assert!(
        planned
            .iter()
            .any(|run| run.id() == child && run.may_be_deleted())
    );

    let mut acquiring = pool.begin().await?;
    sqlx::query(
        "INSERT INTO flow.scope (run_id, execution, scope, shard, queue, state)
         SELECT run_id, 0, 9, shard, 'sandbox', 'acquiring' FROM flow.run WHERE run_id = $1",
    )
    .bind(parent)
    .execute(&mut *acquiring)
    .await?;
    let racing = pool.clone();
    let prune = tokio::spawn(async move { prune_run(&racing, "acme", "demo", child).await });
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let blocked: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM pg_stat_activity
                 WHERE datname = current_database() AND wait_event_type = 'Lock')",
            )
            .fetch_one(&pool)
            .await?;
            if blocked {
                return Ok::<_, sqlx::Error>(());
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await??;
    acquiring.commit().await?;

    assert_eq!(prune.await??, Pruned::Protected);
    assert_eq!(stored(&pool, child).await?, (true, true));
    Ok(())
}

#[tokio::test]
async fn project_rows_accept_null_labels_and_can_prune_the_run() -> TestResult {
    let pool = pool().await?;
    let scope = scope("demo")?;
    let run = finished(&pool, &scope, "null-labels").await?;
    sqlx::query("ALTER TABLE public.scarlett_api_runs ALTER COLUMN labels DROP NOT NULL")
        .execute(&pool)
        .await?;
    sqlx::query("UPDATE public.scarlett_api_runs SET labels = NULL WHERE run_id = $1")
        .bind(run)
        .execute(&pool)
        .await?;

    let listed = project_runs(&pool, "acme", "demo").await?;
    let listed = listed
        .iter()
        .find(|candidate| candidate.id() == run)
        .ok_or("run with NULL labels missing from the project")?;
    assert!(listed.labels().is_empty());
    assert!(listed.may_be_deleted());
    assert_eq!(
        prune_run(&pool, "acme", "demo", run).await?,
        Pruned::Removed
    );
    assert_eq!(stored(&pool, run).await?, (false, false));
    Ok(())
}

#[tokio::test]
async fn project_rows_report_orphans_labels_sizes_and_unstarted_runs() -> TestResult {
    let pool = pool().await?;
    let scope = scope("demo")?;
    let running = start(&pool, &scope, request("running", "running"))
        .await?
        .id;
    let orphan = finished(&pool, &scope, "orphan").await?;
    sqlx::query("DELETE FROM public.scarlett_api_runs WHERE run_id = $1")
        .bind(orphan)
        .execute(&pool)
        .await?;
    let unstarted = finished(&pool, &scope, "unstarted").await?;
    sqlx::query("ALTER TABLE public.scarlett_api_runs DROP CONSTRAINT scarlett_api_runs_flow_run_fk")
        .execute(&pool)
        .await?;
    sqlx::query("DELETE FROM flow.run WHERE run_id = $1")
        .bind(unstarted)
        .execute(&pool)
        .await?;
    sqlx::query(
        "INSERT INTO flow.record (run_id, execution, first_seq, count, body)
         VALUES ($1, 0, 1000, 1, decode(repeat('ab', 100), 'hex'))",
    )
    .bind(orphan)
    .execute(&pool)
    .await?;

    assert_eq!(
        project_run_counts(&pool, "acme", "demo").await?,
        RunCounts {
            total: 3,
            running: 1
        }
    );
    let listed = project_runs(&pool, "acme", "demo").await?;
    let find = |id| {
        listed
            .iter()
            .find(|run| run.id() == id)
            .ok_or("run missing from the project")
    };
    let running = find(running)?;
    assert_eq!(running.status(), StoredStatus::Running);
    assert_eq!(running.labels()["env"], "test");
    assert!(!running.is_orphan());
    let orphan = find(orphan)?;
    assert!(orphan.is_orphan());
    assert!(orphan.size_bytes() >= 100);
    assert!(orphan.may_be_deleted());
    let unstarted = find(unstarted)?;
    assert_eq!(unstarted.status(), StoredStatus::Submitted);
    assert!(!unstarted.may_be_deleted());

    let usage = host_usage(&pool).await?;
    assert_eq!(
        u64::try_from(usage.finished_run_bytes)?,
        orphan.size_bytes()
    );
    assert!(usage.database_bytes > usage.finished_run_bytes);
    Ok(())
}
