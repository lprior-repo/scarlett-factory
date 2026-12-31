use scarlett_runtime::flow::store::{
    machines, shard, steps, turn,
    types::{Lease, QueuedStep, Record, Repeat, Save},
};
use sqlx::{PgPool, Row, postgres::PgListener};
use std::time::Duration;
use uuid::Uuid;

async fn setup(pool: &PgPool, key: &str) -> Result<(Uuid, Lease), sqlx::Error> {
    let run_id = crate::seed_run(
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
    let run_id = crate::seed_run(pool, project, key, "{\"nodes\":[]}", 1, "{}", None).await?;
    let lease = super::lease(pool, run_id, "machine-loss-owner").await?;
    Ok((run_id, lease))
}

async fn message(pool: &PgPool, run_id: Uuid, key: &str) -> Result<serde_json::Value, sqlx::Error> {
    let body: Vec<u8> =
        sqlx::query_scalar("SELECT body FROM flow.inbox WHERE run_id = $1 AND dedupe_key = $2")
            .bind(run_id)
            .bind(key)
            .fetch_one(pool)
            .await?;
    Ok(serde_json::from_str(&super::unpack(&body)).expect("valid inbox message"))
}

async fn silence(pool: &PgPool, machine: &str, minutes: i32) -> Result<(), sqlx::Error> {
    assert!(!machines::heartbeat(pool, machine).await?);
    sqlx::query(
        "UPDATE flow.machine SET seen_at = clock_timestamp() - make_interval(mins => $2)
         WHERE machine = $1",
    )
    .bind(machine)
    .bind(minutes)
    .execute(pool)
    .await?;
    Ok(())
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
    assert_eq!(
        message(&db.pool, run_id, "scope:0:21:1:lost").await?,
        serde_json::json!({
            "state": "failed", "scope": 21, "execution": 0, "instance": 1,
            "machine": "dead-machine", "sandbox_ref": null, "class": "workspace_lost"
        })
    );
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
    for key in ["scope:0:41:1:lost", "step:0:42:0"] {
        assert_eq!(
            message(&db.pool, run_id, key).await?["class"],
            "workspace_lost"
        );
    }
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

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn lost_machine_settles_multiple_projects_without_touching_other_stations()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let dead_project = "machine-loss-project-a";
    let (dead_run, dead_lease) = setup_project(&db.pool, dead_project, "dead-1").await?;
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
    let dead_slot = shard::for_project(dead_project);
    let project = (1..10_000)
        .map(|n| format!("machine-loss-project-b-{n}"))
        .find(|p| shard::for_project(p) == dead_slot)
        .expect("second project on the same shard");
    let (live_run, live_lease) = setup_project(&db.pool, &project, "live-1").await?;
    assert_eq!(live_lease.shard, dead_lease.shard);
    queue_step(&db.pool, &live_lease, 33, "live-machine").await?;
    for firing in 34..=39 {
        let refreshed = super::lease(&db.pool, live_run, &live_lease.owner).await?;
        queue_step(&db.pool, &refreshed, firing, "dead-machine").await?;
    }
    assert_eq!(machines::lost(&db.pool, "dead-machine", 5).await?, 5);
    assert_eq!(machines::lost(&db.pool, "dead-machine", 20).await?, 7);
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
    assert_eq!(
        message(&db.pool, run_id, "scope:0:22:1:lost").await?,
        serde_json::json!({
            "state": "failed", "scope": 22, "execution": 0, "instance": 1,
            "machine": "dead-machine", "sandbox_ref": "sandbox://retained",
            "class": "workspace_lost"
        })
    );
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
async fn lost_machine_releases_terminal_scope_idempotently() -> Result<(), sqlx::Error> {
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
    let row = sqlx::query(
        "SELECT state, machine, sandbox_ref FROM flow.scope
         WHERE run_id = $1 AND execution = 0 AND scope = 23",
    )
    .bind(run_id)
    .fetch_one(&db.pool)
    .await?;
    assert_eq!(row.try_get::<String, _>("state")?, "released");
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
async fn heartbeat_recovers_lost_machine_and_reports_recovery_once() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    silence(pool, "heartbeat-machine", 11).await?;
    assert_eq!(machines::sweep(pool, 1).await?, 1);
    assert_eq!(machines::sweep(pool, 1).await?, 0);
    let (a, b) = tokio::try_join!(
        machines::heartbeat(pool, "heartbeat-machine"),
        machines::heartbeat(pool, "heartbeat-machine"),
    )?;
    assert_ne!(a, b);
    assert!(!machines::heartbeat(pool, "heartbeat-machine").await?);
    let live: bool = sqlx::query_scalar(
        "SELECT lost_at IS NULL AND seen_at > clock_timestamp() - interval '10 minutes'
         FROM flow.machine WHERE machine = 'heartbeat-machine'",
    )
    .fetch_one(pool)
    .await?;
    assert!(live);
    assert_eq!(machines::sweep(pool, 1).await?, 0);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn sweep_bounds_machines_not_jobs_and_clears_only_control_timers() -> Result<(), sqlx::Error>
{
    let db = super::fixture().await?;
    let pool = &db.pool;
    let (run_id, lease) = setup(pool, "sweep-machines").await?;
    for (firing, machine) in [(71, "oldest"), (72, "oldest"), (73, "next"), (74, "live")] {
        let current = super::lease(pool, run_id, &lease.owner).await?;
        queue_step(pool, &current, firing, machine).await?;
    }
    let running = steps::claim(pool, "shared-queue", "oldest", "worker", 30_000)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    sqlx::query(
        "INSERT INTO flow.timer (run_id, execution, firing, attempt, kind, shard, due_at)
         SELECT run_id, execution, firing, attempt, kind, shard, clock_timestamp() + interval '1 hour'
         FROM flow.step CROSS JOIN unnest(ARRAY['timeout','cancel_grace','retry']) AS k(kind)
         WHERE run_id = $1",
    )
    .bind(run_id)
    .execute(pool)
    .await?;
    silence(pool, "oldest", 12).await?;
    silence(pool, "next", 10).await?;
    silence(pool, "live", 9).await?;

    assert_eq!(machines::sweep(pool, 0).await?, 0);
    assert_eq!(machines::sweep(pool, 1).await?, 1);
    assert!(machines::heartbeat(pool, "oldest").await?);
    assert!(!steps::complete(pool, &running, "{}").await?);
    for firing in 71..=72 {
        assert_eq!(
            message(pool, run_id, &format!("step:0:{firing}:0")).await?,
            serde_json::json!({
                "class": "workspace_lost", "execution": 0, "firing": firing, "attempt": 0
            })
        );
    }
    let timers: Vec<(i64, Vec<String>)> = sqlx::query_as(
        "SELECT firing, array_agg(kind ORDER BY kind) FROM flow.timer
         WHERE run_id = $1 GROUP BY firing ORDER BY firing",
    )
    .bind(run_id)
    .fetch_all(pool)
    .await?;
    assert_eq!(
        timers,
        vec![
            (71, vec!["retry".into()]),
            (72, vec!["retry".into()]),
            (
                73,
                vec!["cancel_grace".into(), "retry".into(), "timeout".into()]
            ),
            (
                74,
                vec!["cancel_grace".into(), "retry".into(), "timeout".into()]
            ),
        ]
    );
    assert_eq!(machines::sweep(pool, 10).await?, 1);
    assert_eq!(machines::sweep(pool, 10).await?, 0);
    let queued: Vec<i64> =
        sqlx::query_scalar("SELECT firing FROM flow.step WHERE run_id = $1 AND state <> 'done'")
            .bind(run_id)
            .fetch_all(pool)
            .await?;
    assert_eq!(queued, [74]);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn sweep_rolls_back_machine_and_jobs_on_inbox_conflict() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let (run_id, lease) = setup(pool, "sweep-rollback").await?;
    queue_step(pool, &lease, 81, "stale").await?;
    silence(pool, "stale", 11).await?;
    sqlx::query(
        "INSERT INTO flow.inbox (run_id, shard, dedupe_key, body)
         VALUES ($1, $2, 'step:0:81:0', $3)",
    )
    .bind(run_id)
    .bind(lease.shard)
    .bind(super::pack("{}"))
    .execute(pool)
    .await?;
    assert!(matches!(
        machines::sweep(pool, 1).await,
        Err(sqlx::Error::Protocol(_))
    ));
    let unchanged: bool = sqlx::query_scalar(
        "SELECT m.lost_at IS NULL AND s.state = 'queued' AND s.claim_no = 0
         FROM flow.machine m JOIN flow.step s USING (machine) WHERE s.run_id = $1",
    )
    .bind(run_id)
    .fetch_one(pool)
    .await?;
    assert!(unchanged);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn sweep_distinguishes_scope_visits_and_releases_without_failure() -> Result<(), sqlx::Error>
{
    let db = super::fixture().await?;
    let pool = &db.pool;
    let (run_id, lease) = setup(pool, "sweep-visits").await?;
    sqlx::query(
        "INSERT INTO flow.scope
            (run_id, execution, scope, instance, shard, queue, state, machine, sandbox_ref, claim_no)
         VALUES ($1, 0, 31, 1, $2, 'scope', 'releasing', 'first', 'sandbox://old', 1),
                ($1, 0, 31, 2, $2, 'scope', 'held', 'second', 'sandbox://new', 1)",
    )
    .bind(run_id)
    .bind(lease.shard)
    .execute(pool)
    .await?;
    silence(pool, "first", 11).await?;
    assert_eq!(machines::sweep(pool, 1).await?, 1);
    let visits: Vec<(i32, String, Option<String>)> = sqlx::query_as(
        "SELECT instance, state, sandbox_ref FROM flow.scope WHERE run_id = $1 ORDER BY instance",
    )
    .bind(run_id)
    .fetch_all(pool)
    .await?;
    assert_eq!(
        visits,
        vec![
            (1, "released".into(), None),
            (2, "held".into(), Some("sandbox://new".into())),
        ]
    );
    silence(pool, "second", 11).await?;
    assert_eq!(machines::sweep(pool, 1).await?, 1);
    assert_eq!(machines::sweep(pool, 1).await?, 0);
    let keys: Vec<String> = sqlx::query_scalar(
        "SELECT dedupe_key FROM flow.inbox WHERE run_id = $1 AND dedupe_key LIKE 'scope:%'",
    )
    .bind(run_id)
    .fetch_all(pool)
    .await?;
    assert_eq!(keys, ["scope:0:31:2:lost"]);
    assert_eq!(
        message(pool, run_id, &keys[0]).await?,
        serde_json::json!({
            "state": "failed", "scope": 31, "execution": 0, "instance": 2,
            "machine": "second", "sandbox_ref": "sandbox://new", "class": "workspace_lost"
        })
    );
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
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            assert!(!lost.is_finished(), "loss skipped a locked scope");
            let waiting: bool = sqlx::query_scalar(
                "SELECT EXISTS (
                     SELECT 1 FROM pg_stat_activity
                     WHERE datname = current_database() AND $1 = ANY(pg_blocking_pids(pid))
                 )",
            )
            .bind(blocker_pid)
            .fetch_one(&db.pool)
            .await?;
            if waiting {
                return Ok::<_, sqlx::Error>(());
            }
        }
    })
    .await
    .map_err(|_| sqlx::Error::Protocol("loss did not block on scope lock".into()))??;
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
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow.inbox WHERE run_id = $1 AND dedupe_key LIKE 'scope:%'",
    )
    .bind(run_id)
    .fetch_one(&db.pool)
    .await?;
    assert_eq!(
        message(&db.pool, run_id, "scope:0:24:1:lost").await?["class"],
        "workspace_lost"
    );
    assert_eq!(count, 1);
    Ok(())
}
