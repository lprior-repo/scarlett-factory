use scarlett_runtime::flow::store::{
    machines, runs, steps, turn,
    types::{Lease, QueuedStep, Record, Repeat, Save},
};
use sqlx::{PgPool, Row, postgres::PgListener};
use std::time::Duration;
use uuid::Uuid;

async fn setup(pool: &PgPool, key: &str) -> Result<(Uuid, Lease), sqlx::Error> {
    let run_id = runs::start(
        pool,
        "machine-loss-tests",
        key,
        "{\"nodes\":[]}",
        1,
        "{}",
        None,
    )
    .await?;
    let lease = super::lease(pool, run_id, &format!("lease-{key}")).await?;
    Ok((run_id, lease))
}

async fn setup_project(
    pool: &PgPool,
    project: &str,
    key: &str,
) -> Result<(Uuid, Lease), sqlx::Error> {
    let run_id = runs::start(pool, project, key, "{\"nodes\":[]}", 1, "{}", None).await?;
    let lease = super::lease(pool, run_id, &format!("lease-{project}-{key}")).await?;
    Ok((run_id, lease))
}

async fn queue_step(
    pool: &PgPool,
    lease: &Lease,
    firing: i64,
    machine: &str,
) -> Result<(), sqlx::Error> {
    assert!(
        turn::save(
            pool,
            lease,
            &Save {
                records: vec![Record {
                    origin: "host".into(),
                    body: format!("{{\"step\":{firing}}}")
                }],
                steps: vec![QueuedStep {
                    firing,
                    attempt: 0,
                    queue: "shared-queue".into(),
                    machine: machine.into(),
                    repeat: Repeat::Safe,
                    body: "{\"work\":true}".into()
                }],
                ..Save::default()
            }
        )
        .await?
    );
    Ok(())
}

async fn queue_scope(pool: &PgPool, lease: &Lease, scope: i32) -> Result<(), sqlx::Error> {
    if !turn::save(
        pool,
        lease,
        &Save {
            records: vec![Record {
                origin: "host".into(),
                body: "{\"scope\":true}".into(),
            }],
            scopes: vec![scarlett_runtime::flow::store::types::Scope {
                id: scope,
                queue: "workspace-queue".to_string(),
                state: "acquiring".to_string(),
                machine: None,
                sandbox_ref: None,
            }],
            ..Save::default()
        },
    )
    .await?
    {
        return Err(sqlx::Error::Protocol("scope was not queued".into()));
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn lost_machine_notifies_after_commit_with_run_id_and_durable_loss() -> Result<(), sqlx::Error>
{
    let db = super::fixture().await?;
    let mut listener = PgListener::connect_with(&db.pool).await?;
    listener.listen("scarlett_flow").await?;
    let (run_id, lease) = setup(&db.pool, "machine-loss-committed-notification").await?;
    let startup = tokio::time::timeout(Duration::from_secs(2), listener.recv())
        .await
        .map_err(|_| sqlx::Error::Protocol("startup notification timed out".into()))??;
    assert_ne!(startup.payload(), run_id.to_string());
    queue_step(&db.pool, &lease, 51, "dead-machine").await?;
    assert_eq!(machines::lost(&db.pool, "dead-machine", 1).await?, 1);
    let notification = tokio::time::timeout(Duration::from_secs(2), listener.recv())
        .await
        .map_err(|_| sqlx::Error::Protocol("loss notification timed out".into()))??;
    assert_eq!(notification.payload(), run_id.to_string());
    let row = sqlx::query(
        "SELECT dedupe_key, body FROM flow.inbox WHERE run_id = $1 AND dedupe_key = 'step:0:51:0'",
    )
    .bind(run_id)
    .fetch_one(&db.pool)
    .await?;
    assert_eq!(row.try_get::<String, _>("dedupe_key")?, "step:0:51:0");
    assert_eq!(
        super::unpack(&row.try_get::<Vec<u8>, _>("body")?),
        "{\"class\":\"workspace_lost\",\"execution\":0,\"firing\":51,\"attempt\":0}"
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn lost_machine_fences_acquiring_scope_and_marks_failed() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let (run_id, lease) = setup(&db.pool, "acquiring-scope-loss").await?;
    queue_scope(&db.pool, &lease, 21).await?;
    let old = scarlett_runtime::flow::store::workspaces::claim(
        &db.pool,
        "workspace-queue",
        "dead-machine",
        "old-owner",
        30_000,
    )
    .await?
    .ok_or(sqlx::Error::RowNotFound)?;

    assert_eq!(machines::lost(&db.pool, "dead-machine", 10).await?, 1);
    assert!(!scarlett_runtime::flow::store::workspaces::renew(&db.pool, &old, 30_000).await?);
    let replacement = scarlett_runtime::flow::store::workspaces::claim(
        &db.pool,
        "workspace-queue",
        "live-machine",
        "new-owner",
        30_000,
    )
    .await?;
    assert!(replacement.is_none());
    let row = sqlx::query(
        "SELECT state, machine, claimed_by, sandbox_ref FROM flow.scope WHERE run_id = $1 AND execution = 0 AND scope = 21",
    )
    .bind(run_id)
    .fetch_one(&db.pool)
    .await?;
    assert_eq!(row.try_get::<String, _>("state")?, "failed");
    assert_eq!(row.try_get::<Option<String>, _>("machine")?, None);
    assert_eq!(row.try_get::<Option<String>, _>("sandbox_ref")?, None);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn lost_machine_wait_remains_answerable_while_sibling_fails() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let (run_id, lease) = setup_project(&db.pool, "machine-loss-wait", "wait-1").await?;
    assert!(
        turn::save(
            &db.pool,
            &lease,
            &Save {
                records: vec![Record {
                    origin: "host".into(),
                    body: "{\"wait\":true}".into()
                }],
                steps: vec![
                    QueuedStep {
                        firing: 41,
                        attempt: 0,
                        queue: "wait".into(),
                        machine: "dead-machine".into(),
                        repeat: Repeat::Safe,
                        body: "{\"wait\":true}".into()
                    },
                    QueuedStep {
                        firing: 42,
                        attempt: 0,
                        queue: "shared-queue".into(),
                        machine: "dead-machine".into(),
                        repeat: Repeat::Safe,
                        body: "{\"work\":true}".into()
                    },
                ],
                ..Save::default()
            }
        )
        .await?
    );
    let scope_lease = super::lease(&db.pool, run_id, &lease.owner).await?;
    queue_scope(&db.pool, &scope_lease, 41).await?;
    let workspace = scarlett_runtime::flow::store::workspaces::claim(
        &db.pool,
        "workspace-queue",
        "dead-machine",
        "wait-owner",
        30_000,
    )
    .await?
    .ok_or(sqlx::Error::RowNotFound)?;
    assert!(
        scarlett_runtime::flow::store::workspaces::complete(
            &db.pool,
            &workspace,
            Some("sandbox://wait")
        )
        .await?
    );
    let wait_key = scarlett_runtime::flow::store::types::StepKey {
        run_id,
        execution: 0,
        firing: 41,
        attempt: 0,
    };
    assert_eq!(machines::lost(&db.pool, "dead-machine", 10).await?, 2);
    let scope_row = sqlx::query("SELECT state, machine, sandbox_ref FROM flow.scope WHERE run_id = $1 AND execution = 0 AND scope = 41").bind(run_id).fetch_one(&db.pool).await?;
    assert_eq!(scope_row.try_get::<String, _>("state")?, "failed");
    assert_eq!(scope_row.try_get::<Option<String>, _>("machine")?, None);
    assert_eq!(scope_row.try_get::<Option<String>, _>("sandbox_ref")?, None);
    let scope_loss: i64 = sqlx::query_scalar("SELECT count(*) FROM flow.inbox WHERE run_id = $1 AND dedupe_key LIKE 'scope:%' AND body LIKE $2").bind(run_id).bind(b"%workspace_lost%".to_vec()).fetch_one(&db.pool).await?;
    assert_eq!(scope_loss, 1);
    let worker_loss: i64 = sqlx::query_scalar("SELECT count(*) FROM flow.inbox WHERE run_id = $1 AND dedupe_key LIKE 'step:%' AND body LIKE $2").bind(run_id).bind(b"%workspace_lost%".to_vec()).fetch_one(&db.pool).await?;
    assert_eq!(worker_loss, 1);
    assert!(
        scarlett_runtime::flow::store::waits::answer(
            &db.pool,
            "machine-loss-wait",
            wait_key,
            "{\"answer\":true}"
        )
        .await?
    );
    assert!(
        !scarlett_runtime::flow::store::waits::answer(
            &db.pool,
            "machine-loss-wait",
            wait_key,
            "{\"answer\":true}"
        )
        .await?
    );
    let rows = sqlx::query("SELECT firing, state FROM flow.step WHERE run_id = $1 ORDER BY firing")
        .bind(run_id)
        .fetch_all(&db.pool)
        .await?;
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].try_get::<String, _>("state")?, "done");
    assert_eq!(rows[1].try_get::<String, _>("state")?, "done");
    Ok(())
}
async fn lost_machine_settles_multiple_jobs_without_touching_other_project_or_station()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let (dead_run, dead_lease) =
        setup_project(&db.pool, "machine-loss-project-a", "dead-1").await?;
    queue_step(&db.pool, &dead_lease, 31, "dead-machine").await?;
    let dead_refreshed = super::lease(&db.pool, dead_run, &dead_lease.owner).await?;
    queue_step(&db.pool, &dead_refreshed, 32, "dead-machine").await?;
    for firing in 33..=36 {
        let refreshed = super::lease(&db.pool, dead_run, &dead_lease.owner).await?;
        queue_step(&db.pool, &refreshed, firing, "dead-machine").await?;
    }
    let running = steps::claim(
        &db.pool,
        "shared-queue",
        "dead-machine",
        "dead-owner",
        30_000,
    )
    .await?
    .ok_or(sqlx::Error::RowNotFound)?;
    let (live_run, live_lease) =
        setup_project(&db.pool, "machine-loss-project-b", "live-1").await?;
    let shard: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(dead_run)
        .fetch_one(&db.pool)
        .await?;
    assert_eq!(
        sqlx::query_scalar::<_, i16>("SELECT shard FROM flow.run WHERE run_id = $1")
            .bind(live_run)
            .fetch_one(&db.pool)
            .await?,
        shard
    );
    queue_step(&db.pool, &live_lease, 33, "live-machine").await?;
    for firing in 34..=39 {
        let refreshed = super::lease(&db.pool, live_run, &live_lease.owner).await?;
        queue_step(&db.pool, &refreshed, firing, "dead-machine").await?;
    }
    assert_eq!(machines::lost(&db.pool, "dead-machine", 20).await?, 12);
    assert_eq!(machines::lost(&db.pool, "dead-machine", 10).await?, 0);
    assert!(!steps::complete(&db.pool, &running, "{}").await?);
    let states: Vec<(i64, String, String)> = sqlx::query_as(
        "SELECT firing, state, machine FROM flow.step WHERE run_id = $1 ORDER BY firing",
    )
    .bind(dead_run)
    .fetch_all(&db.pool)
    .await?;
    assert_eq!(states.len(), 6);
    assert!(
        states
            .iter()
            .all(|(_, state, machine)| state == "done" && machine == "dead-machine")
    );
    let live_states: Vec<(i64, String, String)> = sqlx::query_as(
        "SELECT firing, state, machine FROM flow.step WHERE run_id = $1 ORDER BY firing",
    )
    .bind(live_run)
    .fetch_all(&db.pool)
    .await?;
    assert_eq!(live_states.len(), 7);
    assert_eq!(live_states[0], (33, "queued".into(), "live-machine".into()));
    assert!(
        live_states[1..]
            .iter()
            .all(|(_, state, machine)| state == "done" && machine == "dead-machine")
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn lost_machine_marks_held_workspace_failed() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let (run_id, lease) = setup(&db.pool, "held-scope-loss").await?;
    queue_scope(&db.pool, &lease, 22).await?;
    let claim = scarlett_runtime::flow::store::workspaces::claim(
        &db.pool,
        "workspace-queue",
        "dead-machine",
        "old-owner",
        30_000,
    )
    .await?
    .ok_or(sqlx::Error::RowNotFound)?;
    assert!(
        scarlett_runtime::flow::store::workspaces::complete(
            &db.pool,
            &claim,
            Some("sandbox://retained"),
        )
        .await?
    );
    let acquired: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow.inbox WHERE run_id = $1 AND dedupe_key = 'scope:0:22:1'",
    )
    .bind(run_id)
    .fetch_one(&db.pool)
    .await?;
    assert_eq!(acquired, 1);

    assert_eq!(machines::lost(&db.pool, "dead-machine", 10).await?, 1);
    let notifications =
        sqlx::query("SELECT dedupe_key, body FROM flow.inbox WHERE run_id = $1 ORDER BY inbox_id")
            .bind(run_id)
            .fetch_all(&db.pool)
            .await?;
    assert!(notifications.len() >= 2);
    let loss = notifications.iter().find_map(|row| {
        let body: Vec<u8> = row.try_get("body").ok()?;
        let body = super::unpack(&body);
        body.contains("workspace_lost").then_some(body)
    });
    assert!(loss.is_some());
    let row = sqlx::query(
        "SELECT state, machine, sandbox_ref FROM flow.scope WHERE run_id = $1 AND execution = 0 AND scope = 22",
    )
    .bind(run_id)
    .fetch_one(&db.pool)
    .await?;
    assert_eq!(row.try_get::<String, _>("state")?, "failed");
    assert_eq!(row.try_get::<Option<String>, _>("machine")?, None);
    assert_eq!(row.try_get::<Option<String>, _>("sandbox_ref")?, None);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn lost_machine_marks_releasing_scope_failed_idempotently() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let (run_id, lease) = setup(&db.pool, "releasing-scope-loss").await?;
    queue_scope(&db.pool, &lease, 23).await?;
    let claim = scarlett_runtime::flow::store::workspaces::claim(
        &db.pool,
        "workspace-queue",
        "dead-machine",
        "old-owner",
        30_000,
    )
    .await?
    .ok_or(sqlx::Error::RowNotFound)?;
    assert!(
        scarlett_runtime::flow::store::workspaces::complete(
            &db.pool,
            &claim,
            Some("sandbox://releasing")
        )
        .await?
    );
    let terminal_lease = super::lease(&db.pool, run_id, "lease-releasing-scope-loss").await?;
    let pending = scarlett_runtime::flow::store::inbox::pending(&db.pool, &terminal_lease).await?;
    let applied: Vec<i64> = pending.into_iter().map(|message| message.id).collect();
    assert!(!applied.is_empty());
    assert!(
        turn::save(
            &db.pool,
            &terminal_lease,
            &Save {
                applied,
                records: vec![Record {
                    origin: "host".into(),
                    body: "{\"finish\":true}".into()
                }],
                finish: Some(("success".to_string(), "{}".to_string())),
                ..Save::default()
            }
        )
        .await?
    );
    let state: String = sqlx::query_scalar(
        "SELECT state FROM flow.scope WHERE run_id = $1 AND execution = 0 AND scope = 23",
    )
    .bind(run_id)
    .fetch_one(&db.pool)
    .await?;
    assert_eq!(state, "releasing");
    assert_eq!(machines::lost(&db.pool, "dead-machine", 10).await?, 1);
    assert_eq!(machines::lost(&db.pool, "dead-machine", 10).await?, 0);
    let row = sqlx::query("SELECT state, machine, sandbox_ref FROM flow.scope WHERE run_id = $1 AND execution = 0 AND scope = 23").bind(run_id).fetch_one(&db.pool).await?;
    assert_eq!(row.try_get::<String, _>("state")?, "failed");
    assert_eq!(row.try_get::<Option<String>, _>("machine")?, None);
    assert_eq!(row.try_get::<Option<String>, _>("sandbox_ref")?, None);
    let pending: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow.inbox WHERE run_id = $1 AND applied_at IS NULL",
    )
    .bind(run_id)
    .fetch_one(&db.pool)
    .await?;
    assert_eq!(pending, 0);
    assert!(!scarlett_runtime::flow::store::workspaces::complete(&db.pool, &claim, None).await?);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn lost_declaration_waits_for_locked_scope_and_settles_once() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let (run_id, lease) = setup(&db.pool, "locked-loss-race").await?;
    queue_scope(&db.pool, &lease, 24).await?;
    let old = scarlett_runtime::flow::store::workspaces::claim(
        &db.pool,
        "workspace-queue",
        "dead-machine",
        "old-owner",
        30_000,
    )
    .await?
    .ok_or(sqlx::Error::RowNotFound)?;
    let mut lock = db.pool.begin().await?;
    sqlx::query("SELECT 1 FROM flow.scope WHERE run_id = $1 AND execution = 0 AND scope = 24 FOR NO KEY UPDATE").bind(run_id).fetch_one(&mut *lock).await?;
    let blocker_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *lock)
        .await?;
    let pool = db.pool.clone();
    let lost = tokio::spawn(async move { machines::lost(&pool, "dead-machine", 10).await });
    let blocked = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if lost.is_finished() { return Err(sqlx::Error::Protocol("lost completed before scope lock released".into())); }
            let waiting: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM pg_stat_activity activity JOIN pg_database database ON database.oid = activity.datid WHERE database.datname = current_database() AND $1 = ANY(pg_blocking_pids(activity.pid)) AND activity.wait_event_type = 'Lock')").bind(blocker_pid).fetch_one(&db.pool).await?;
            if waiting { return Ok(()); }
            tokio::task::yield_now().await;
        }
    }).await.map_err(|_| sqlx::Error::Protocol("lost did not block on scope lock".into()))??;
    let _ = blocked;
    lock.commit().await?;
    assert_eq!(
        lost.await
            .map_err(|error| sqlx::Error::Protocol(error.to_string().into()))??,
        1
    );
    assert!(!scarlett_runtime::flow::store::workspaces::complete(&db.pool, &old, None).await?);
    let row = sqlx::query(
        "SELECT state FROM flow.scope WHERE run_id = $1 AND execution = 0 AND scope = 24",
    )
    .bind(run_id)
    .fetch_one(&db.pool)
    .await?;
    assert_eq!(row.try_get::<String, _>("state")?, "failed");
    let count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM flow.inbox WHERE run_id = $1 AND body LIKE $2")
            .bind(run_id)
            .bind(b"%workspace_lost%".to_vec())
            .fetch_one(&db.pool)
            .await?;
    assert_eq!(count, 1);
    Ok(())
}
