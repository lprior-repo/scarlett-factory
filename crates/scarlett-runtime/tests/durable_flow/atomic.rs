use scarlett_runtime::flow::store::{
    inbox, machines, projects, steps, turn,
    types::{MAX_PAYLOAD, QueuedStep, Record, Repeat, Save, Scope, Timer},
    workspaces,
};
use sqlx::{PgPool, Row};
use uuid::Uuid;

#[tokio::test]
#[ignore]
async fn deletion_and_racing_record_write_leave_no_run_records() -> Result<(), Box<dyn std::error::Error>> {
    use scarlett_runtime::flow::store::delete::{Removal, remove_run};
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run = crate::seed_run(pool, "race-project", "race", "{}", 1, "{}", None).await?;
    let lease = super::lease(pool, run, "race-owner").await?;
    let save = Save {
        records: vec![Record { origin: "host".into(), body: "{\"value\":1}".into() }],
        ..Save::default()
    };
    let (removed, written) = tokio::join!(
        remove_run(pool, "race-project", run, true),
        turn::save(pool, &lease, &save),
    );
    assert_eq!(removed?, Removal::Removed);
    let _ = written?;
    assert_eq!(count(pool, "record", run).await?, 0);
    assert_eq!(count(pool, "inbox", run).await?, 0);
    assert!(!inbox::send(pool, run, "after-removal", "{}").await?);
    Ok(())
}

async fn count(pool: &PgPool, table: &str, run_id: Uuid) -> Result<i64, sqlx::Error> {
    let row = sqlx::query(&format!(
        "SELECT count(*) AS n FROM flow.{table} WHERE run_id = $1"
    ))
    .bind(run_id)
    .fetch_one(pool)
    .await?;
    row.try_get("n")
}

#[tokio::test]
#[ignore]
async fn failed_turn_leaves_records_and_effects_invisible() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = crate::seed_run(pool, "atomic", "failed", "{}", 1, "{\"input\":1}", None).await?;
    assert!(
        scarlett_runtime::flow::store::inbox::send(pool, run_id, "buffered", "{\"buffered\":true}")
            .await?
    );
    let lease = super::lease(pool, run_id, "atomic-failure").await?;
    sqlx::query("INSERT INTO flow.budget (project_id, ceiling, reserved) VALUES ($1, 0, 0) ON CONFLICT (project_id) DO UPDATE SET ceiling = EXCLUDED.ceiling")
        .bind("atomic")
        .execute(pool)
        .await?;
    let pending = scarlett_runtime::flow::store::inbox::pending(pool, &lease).await?;
    let save = Save {
        applied: pending.iter().map(|message| message.id).collect(),
        records: vec![Record {
            origin: "host".into(),
            body: "{\"event\":1}".into(),
        }],
        steps: vec![
            QueuedStep {
                firing: 7,
                attempt: 0,
                queue: "cpu".into(),
                body: "{}".into(),
                machine: "machine-a".into(),
                repeat: Repeat::Safe,
            },
            QueuedStep {
                firing: 8,
                attempt: 0,
                queue: "cpu".into(),
                body: "{}".into(),
                machine: "machine-a".into(),
                repeat: Repeat::Safe,
            },
        ],
        local: Vec::new(),
        timers: vec![scarlett_runtime::flow::store::types::Timer {
            firing: 7,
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
        reserve: 1,
        snapshot: None,
        ..Save::default()
    };
    assert!(turn::save(pool, &lease, &save).await.is_err());
    assert_eq!(count(pool, "record", run_id).await?, 0);
    assert_eq!(count(pool, "step", run_id).await?, 0);
    assert_eq!(count(pool, "scope", run_id).await?, 0);
    assert_eq!(count(pool, "timer", run_id).await?, 0);
    let waiting = scarlett_runtime::flow::store::inbox::pending(pool, &lease).await?;
    assert_eq!(waiting.len(), 2);
    sqlx::query("UPDATE flow.budget SET ceiling = 1 WHERE project_id = $1")
        .bind("atomic")
        .execute(pool)
        .await?;
    let retry = Save {
        applied: waiting.iter().map(|message| message.id).collect(),
        records: vec![Record {
            origin: "host".into(),
            body: "{\"event\":1}".into(),
        }],
        steps: vec![QueuedStep {
            firing: 7,
            attempt: 0,
            queue: "cpu".into(),
            body: "{}".into(),
            machine: "machine-a".into(),
            repeat: Repeat::Safe,
        }],
        local: vec![(7, 0)],
        timers: vec![scarlett_runtime::flow::store::types::Timer {
            firing: 7,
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
        reserve: 1,
        snapshot: None,
        ..Save::default()
    };
    assert!(turn::save(pool, &lease, &retry).await?);
    assert_eq!(count(pool, "record", run_id).await?, 1);
    assert_eq!(count(pool, "step", run_id).await?, 1);
    assert_eq!(count(pool, "scope", run_id).await?, 1);
    assert!(
        scarlett_runtime::flow::store::inbox::pending(pool, &lease)
            .await?
            .is_empty()
    );
    Ok(())
}

#[tokio::test]
#[ignore]
async fn duplicate_save_after_lost_ack_has_one_effect() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id =
        crate::seed_run(pool, "atomic", "duplicate", "{}", 1, "{\"input\":1}", None).await?;
    let lease = super::lease(pool, run_id, "atomic-duplicate").await?;
    let pending = scarlett_runtime::flow::store::inbox::pending(pool, &lease).await?;
    let message = pending
        .first()
        .ok_or_else(|| sqlx::Error::Protocol("missing start".into()))?;
    let save = Save {
        applied: vec![message.id],
        records: vec![Record {
            origin: "host".into(),
            body: "{\"event\":1}".into(),
        }],
        local: Vec::new(),
        reserve: 0,
        snapshot: None,
        ..Save::default()
    };
    assert!(turn::save(pool, &lease, &save).await?);
    assert!(!turn::save(pool, &lease, &save).await?);
    assert_eq!(count(pool, "record", run_id).await?, 1);
    let row = sqlx::query(
        "SELECT count(*) AS n FROM flow.inbox WHERE run_id = $1 AND applied_at IS NOT NULL",
    )
    .bind(run_id)
    .fetch_one(pool)
    .await?;
    assert_eq!(row.try_get::<i64, _>("n")?, 1);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn out_of_order_applied_ids_are_rejected_without_visibility() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = crate::seed_run(pool, "atomic", "order", "{}", 1, "{\"input\":1}", None).await?;
    assert!(
        scarlett_runtime::flow::store::inbox::send(pool, run_id, "answer-1", "{\"n\":1}").await?
    );
    let lease = super::lease(pool, run_id, "atomic-order").await?;
    let pending = scarlett_runtime::flow::store::inbox::pending(pool, &lease).await?;
    assert!(pending.len() >= 2);
    let save = Save {
        applied: vec![pending[1].id, pending[0].id],
        records: vec![Record {
            origin: "host".into(),
            body: "{\"event\":1}".into(),
        }],
        reserve: 0,
        snapshot: None,
        ..Save::default()
    };
    assert!(turn::save(pool, &lease, &save).await.is_err());
    assert_eq!(count(pool, "record", run_id).await?, 0);
    let waiting = scarlett_runtime::flow::store::inbox::pending(pool, &lease).await?;
    assert_eq!(waiting.len(), 2);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn foreign_inbox_row_rolls_back_boundary_and_retries_own_row_once() -> Result<(), sqlx::Error>
{
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = crate::seed_run(
        pool,
        "atomic-boundary",
        "original",
        "{}",
        1,
        "{\"input\":1}",
        None,
    )
    .await?;
    let lease = super::lease(pool, run_id, "atomic-boundary-a").await?;
    let first = scarlett_runtime::flow::store::inbox::pending(pool, &lease).await?;
    let start = first
        .first()
        .ok_or_else(|| sqlx::Error::Protocol("missing start".into()))?;
    let initial = Save {
        applied: vec![start.id],
        records: vec![Record {
            origin: "host".into(),
            body: "{\"event\":\"original\"}".into(),
        }],
        reserve: 0,
        snapshot: None,
        ..Save::default()
    };
    assert!(turn::save(pool, &lease, &initial).await?);
    assert_eq!(count(pool, "record", run_id).await?, 1);
    let lease = super::lease(pool, run_id, "atomic-boundary-a").await?;

    assert!(
        scarlett_runtime::flow::store::inbox::send(pool, run_id, "own", "{\"own\":true}").await?
    );
    let other_run = crate::seed_run(
        pool,
        "atomic-boundary",
        "other",
        "{}",
        1,
        "{\"input\":2}",
        None,
    )
    .await?;
    let other_lease = super::lease(pool, other_run, "atomic-boundary-a").await?;
    let own_pending = scarlett_runtime::flow::store::inbox::pending(pool, &lease).await?;
    let foreign_pending = scarlett_runtime::flow::store::inbox::pending(pool, &other_lease).await?;
    let own = own_pending
        .first()
        .ok_or_else(|| sqlx::Error::Protocol("missing own row".into()))?;
    let foreign = foreign_pending
        .first()
        .ok_or_else(|| sqlx::Error::Protocol("missing foreign row".into()))?;
    let broken = Save {
        applied: vec![own.id, foreign.id],
        records: vec![Record {
            origin: "host".into(),
            body: "{\"event\":\"leaked\"}".into(),
        }],
        steps: vec![QueuedStep {
            firing: 11,
            attempt: 0,
            queue: "cpu".into(),
            body: "{}".into(),
            machine: "machine-a".into(),
            repeat: Repeat::Safe,
        }],
        timers: vec![scarlett_runtime::flow::store::types::Timer {
            firing: 11,
            attempt: 0,
            kind: "retry".into(),
            delay_ms: 1000,
        }],
        scopes: vec![Scope {
            id: 11,
            state: "acquiring".into(),
            sandbox_ref: None,
            queue: "sandbox".into(),
            machine: None,
        }],
        reserve: 0,
        snapshot: None,
        ..Save::default()
    };
    assert!(turn::save(pool, &lease, &broken).await.is_err());
    assert_eq!(count(pool, "record", run_id).await?, 1);
    assert_eq!(count(pool, "step", run_id).await?, 0);
    assert_eq!(count(pool, "timer", run_id).await?, 0);
    assert_eq!(count(pool, "scope", run_id).await?, 0);
    assert_eq!(
        scarlett_runtime::flow::store::inbox::pending(pool, &lease)
            .await?
            .len(),
        1
    );
    assert_eq!(
        scarlett_runtime::flow::store::inbox::pending(pool, &other_lease)
            .await?
            .len(),
        1
    );

    let retry = Save {
        applied: vec![own.id],
        records: vec![Record {
            origin: "host".into(),
            body: "{\"event\":\"accepted\"}".into(),
        }],
        steps: vec![QueuedStep {
            firing: 12,
            attempt: 0,
            queue: "cpu".into(),
            body: "{}".into(),
            machine: "machine-a".into(),
            repeat: Repeat::Safe,
        }],
        reserve: 0,
        snapshot: None,
        ..Save::default()
    };
    assert!(turn::save(pool, &lease, &retry).await?);
    assert!(!turn::save(pool, &lease, &retry).await?);
    assert_eq!(count(pool, "record", run_id).await?, 2);
    assert_eq!(count(pool, "step", run_id).await?, 1);
    assert_eq!(
        scarlett_runtime::flow::store::inbox::pending(pool, &lease)
            .await?
            .len(),
        0
    );
    assert_eq!(
        scarlett_runtime::flow::store::inbox::pending(pool, &other_lease)
            .await?
            .len(),
        1
    );
    Ok(())
}

fn restart_save(applied: Vec<i64>, body: &str) -> Save {
    Save {
        applied,
        records: vec![Record {
            origin: "engine".into(),
            body: r#"{"event":"restart"}"#.into(),
        }],
        restart: Some(body.into()),
        ..Save::default()
    }
}

fn pinned_step(firing: i64, queue: &str, machine: &str) -> QueuedStep {
    QueuedStep {
        firing,
        attempt: 0,
        queue: queue.into(),
        body: "{}".into(),
        machine: machine.into(),
        repeat: Repeat::Safe,
    }
}

#[tokio::test]
#[ignore]
async fn restart_retires_work_and_preserves_the_sealed_execution() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run = crate::seed_run(pool, "atomic", "restart", "{}", 1, "{}", None).await?;
    let first = super::lease(pool, run, "restart-owner").await?;
    let initial = Save {
        applied: vec![inbox::pending(pool, &first).await?[0].id],
        records: vec![Record {
            origin: "host".into(),
            body: r#"{"event":"initial"}"#.into(),
        }],
        steps: vec![
            pinned_step(7, "cpu", "machine-a"),
            pinned_step(8, "cpu", "machine-a"),
            pinned_step(9, "wait", ""),
        ],
        local: vec![(8, 0)],
        timers: vec![Timer {
            firing: 7,
            attempt: 0,
            kind: "timeout".into(),
            delay_ms: 60_000,
        }],
        scopes: [4, 5]
            .into_iter()
            .map(|id| Scope {
                id,
                state: "acquiring".into(),
                sandbox_ref: None,
                queue: "sandbox".into(),
                machine: None,
            })
            .collect(),
        ..Save::default()
    };
    assert!(turn::save(pool, &first, &initial).await?);
    let remote = steps::claim(pool, "cpu", "machine-a", "remote", 30_000)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    let held = workspaces::claim(pool, "sandbox", "machine-a", "worker", 30_000)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    assert!(workspaces::complete(pool, &held, Some("box-a")).await?);
    let acquiring = workspaces::claim(pool, "sandbox", "machine-a", "worker", 30_000)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;

    let lease = super::lease(pool, run, &first.owner).await?;
    let pending = inbox::pending(pool, &lease).await?;
    assert_eq!(pending.len(), 1);
    let body = r#"{"input":"next","target":4}"#;
    let mut restart = restart_save(vec![pending[0].id], body);
    restart.signals.push((9, 0, "cancel".into()));
    restart.records.extend((2..500).map(|n| Record {
        origin: "engine".into(),
        body: n.to_string(),
    }));
    restart.snapshot = Some(vec![3, 1, 4]);
    restart.reserve = 1;
    sqlx::query("INSERT INTO flow.budget (project_id, ceiling) VALUES ('atomic', 0) ON CONFLICT (project_id) DO UPDATE SET ceiling = EXCLUDED.ceiling")
        .execute(pool)
        .await?;
    assert!(matches!(
        turn::save(pool, &lease, &restart).await,
        Err(sqlx::Error::Protocol(message)) if message == "budget_conflict"
    ));
    assert_eq!(super::lease(pool, run, &first.owner).await?, lease);
    assert_eq!(inbox::pending(pool, &lease).await?, pending);
    assert_eq!(count(pool, "inbox", run).await?, 2);
    assert_eq!(count(pool, "record", run).await?, 1);
    assert_eq!(count(pool, "snapshot", run).await?, 0);
    assert_eq!(count(pool, "timer", run).await?, 1);
    assert_eq!(
        steps::renew(pool, &remote, 30_000).await?.as_deref(),
        Some("")
    );
    assert!(workspaces::renew(pool, &acquiring, 30_000).await?);

    sqlx::query("UPDATE flow.budget SET ceiling = 1 WHERE project_id = 'atomic'")
        .execute(pool)
        .await?;
    assert!(turn::save(pool, &lease, &restart).await?);
    assert!(!turn::save(pool, &lease, &restart).await?);
    assert!(!turn::save(pool, &first, &initial).await?);
    assert!(!steps::complete(pool, &remote, "{}").await?);
    assert!(!workspaces::complete(pool, &acquiring, Some("late")).await?);
    let retired = sqlx::query_scalar::<_, i64>(
        "SELECT count(*) FROM flow.step
         WHERE run_id = $1 AND execution = 0 AND state = 'dropped'
           AND claimed_by IS NULL AND claim_until IS NULL
           AND signal IS NULL AND local_lease IS NULL",
    )
    .bind(run)
    .fetch_one(pool)
    .await?;
    assert_eq!(retired, 3);
    assert_eq!(count(pool, "timer", run).await?, 0);
    let scopes = sqlx::query_as::<_, (i32, String, Option<String>)>(
        "SELECT scope, state, sandbox_ref FROM flow.scope
         WHERE run_id = $1 AND execution = 0 AND claimed_by IS NULL AND claim_until IS NULL
         ORDER BY scope",
    )
    .bind(run)
    .fetch_all(pool)
    .await?;
    assert_eq!(
        scopes,
        vec![
            (held.scope, "releasing".into(), Some("box-a".into())),
            (acquiring.scope, "released".into(), None),
        ]
    );
    let old = projects::records(pool, "atomic", run, 0, -1, 2).await?;
    assert_eq!(old.len(), 2);
    assert_eq!(old[0], initial.records[0]);
    assert_eq!(old[1], restart.records[0]);
    let snapshot = sqlx::query_as::<_, (i64, bool, Vec<u8>)>(
        "SELECT next_seq, log_bytes = (
             SELECT sum(octet_length(body)) FROM flow.record WHERE run_id = $1 AND execution = 0
         ), state FROM flow.snapshot WHERE run_id = $1 AND execution = 0",
    )
    .bind(run)
    .fetch_one(pool)
    .await?;
    assert_eq!(snapshot, (500, true, vec![3, 1, 4]));

    let next = super::lease(pool, run, &first.owner).await?;
    assert_eq!((next.execution, next.next_seq), (1, 0));
    let bytes = sqlx::query_scalar::<_, i64>(
        "SELECT log_bytes FROM flow.run WHERE run_id = $1 AND result IS NULL AND finished_at IS NULL",
    )
    .bind(run)
    .fetch_one(pool)
    .await?;
    assert_eq!(bytes, 0);
    assert!(
        projects::records(pool, "atomic", run, 1, -1, 1)
            .await?
            .is_empty()
    );
    let start = inbox::pending(pool, &next).await?;
    assert_eq!(start.len(), 1);
    assert_eq!(start[0].body, body);
    let key =
        sqlx::query_scalar::<_, String>("SELECT dedupe_key FROM flow.inbox WHERE inbox_id = $1")
            .bind(start[0].id)
            .fetch_one(pool)
            .await?;
    assert_eq!(key, "restart:1");
    let resumed = Save {
        applied: vec![start[0].id],
        records: vec![Record {
            origin: "host".into(),
            body: body.into(),
        }],
        steps: vec![pinned_step(7, "cpu", "machine-a")],
        ..Save::default()
    };
    assert!(turn::save(pool, &next, &resumed).await?);
    assert_eq!(
        projects::records(pool, "atomic", run, 1, -1, 1).await?,
        resumed.records
    );
    let new_claim = steps::claim(pool, "cpu", "machine-a", "remote", 30_000)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    assert_eq!(new_claim.key.execution, 1);
    assert!(!steps::complete(pool, &remote, "{}").await?);
    assert!(steps::complete(pool, &new_claim, "{}").await?);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn restart_cannot_skip_a_cancel_arriving_after_the_inbox_read() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run = crate::seed_run(pool, "atomic", "cancel-restart", "{}", 1, "{}", None).await?;
    let lease = super::lease(pool, run, "cancel-restart-owner").await?;
    let start = inbox::pending(pool, &lease).await?;
    let restart = restart_save(vec![start[0].id], "{}");
    assert!(inbox::send(pool, run, "cancel-1", r#"{"event":"cancel"}"#).await?);
    assert!(matches!(
        turn::save(pool, &lease, &restart).await,
        Err(sqlx::Error::Protocol(message)) if message == "terminal save has unapplied inbox messages"
    ));
    assert_eq!(count(pool, "record", run).await?, 0);
    let pending = inbox::pending(pool, &lease).await?;
    assert_eq!(pending.len(), 2);
    assert_eq!(pending[0], start[0]);
    assert_eq!(pending[1].body, r#"{"event":"cancel"}"#);
    let cancelled = Save {
        applied: pending.iter().map(|message| message.id).collect(),
        records: vec![Record {
            origin: "host".into(),
            body: pending[1].body.clone(),
        }],
        finish: Some(("cancelled".into(), "{}".into())),
        ..Save::default()
    };
    assert!(turn::save(pool, &lease, &cancelled).await?);
    assert_eq!(
        projects::status(pool, "atomic", run).await?.as_deref(),
        Some("cancelled")
    );
    assert_eq!(count(pool, "inbox", run).await?, 2);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn restart_key_collision_rolls_back_the_entire_batch() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let left = crate::seed_run(pool, "atomic", "left", "{}", 1, "{}", None).await?;
    let right = crate::seed_run(pool, "atomic", "right", "{}", 1, "{}", None).await?;
    let a = super::lease(pool, left, "restart-batch").await?;
    let b = super::lease(pool, right, "restart-batch").await?;
    sqlx::query(
        "INSERT INTO flow.inbox (shard, run_id, dedupe_key, body)
         VALUES ($1, $2, 'restart:1', $3)",
    )
    .bind(b.shard)
    .bind(right)
    .bind(super::pack(r#"{"old":true}"#))
    .execute(pool)
    .await?;
    let before_a = inbox::pending(pool, &a).await?;
    let before_b = inbox::pending(pool, &b).await?;
    let save_a = restart_save(before_a.iter().map(|m| m.id).collect(), "{}");
    let save_b = restart_save(before_b.iter().map(|m| m.id).collect(), "{}");
    assert!(matches!(
        turn::save_batch(pool, &[(&a, &save_a), (&b, &save_b)]).await,
        Err(sqlx::Error::Protocol(message)) if message == "inbox dedupe collision"
    ));
    assert_eq!(inbox::pending(pool, &a).await?, before_a);
    assert_eq!(inbox::pending(pool, &b).await?, before_b);
    assert_eq!(count(pool, "record", left).await?, 0);
    assert_eq!(count(pool, "record", right).await?, 0);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn restart_rejects_invalid_input_and_stops_at_execution_31() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run = crate::seed_run(pool, "atomic", "bounded-restart", "{}", 1, "{}", None).await?;
    let lease = super::lease(pool, run, "bounded-owner").await?;
    let start = inbox::pending(pool, &lease).await?;
    let mut save = restart_save(vec![start[0].id], "{");
    assert!(turn::save(pool, &lease, &save).await.is_err());
    save.restart = Some(format!("\"{}\"", "a".repeat(MAX_PAYLOAD - 1)));
    assert!(turn::save(pool, &lease, &save).await.is_err());
    save.restart = Some("{}".into());
    save.finish = Some(("success".into(), "{}".into()));
    assert!(turn::save(pool, &lease, &save).await.is_err());
    save.finish = None;
    save.steps.push(pinned_step(1, "cpu", ""));
    assert!(turn::save(pool, &lease, &save).await.is_err());
    assert_eq!(inbox::pending(pool, &lease).await?, start);
    assert_eq!(count(pool, "record", run).await?, 0);

    for execution in 0..32 {
        let current = super::lease(pool, run, &lease.owner).await?;
        assert_eq!((current.execution, current.next_seq), (execution, 0));
        let pending = inbox::pending(pool, &current).await?;
        assert_eq!(pending.len(), 1);
        let restart = restart_save(vec![pending[0].id], "{}");
        if execution < 31 {
            assert!(turn::save(pool, &current, &restart).await?);
        } else {
            assert!(matches!(
                turn::save(pool, &current, &restart).await,
                Err(sqlx::Error::Protocol(message)) if message == "execution limit exceeded"
            ));
            assert_eq!(inbox::pending(pool, &current).await?, pending);
        }
    }
    assert_eq!(count(pool, "record", run).await?, 31);
    assert_eq!(count(pool, "inbox", run).await?, 32);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn lost_machine_fences_pinned_dispatch_until_heartbeat() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run = crate::seed_run(pool, "atomic", "pinned", "{}", 1, "{}", None).await?;
    let lease = super::lease(pool, run, "pinned-owner").await?;
    let pending = inbox::pending(pool, &lease).await?;
    sqlx::query(
        "INSERT INTO flow.machine (machine, lost_at)
         VALUES ('a', NULL), ('b', clock_timestamp())",
    )
    .execute(pool)
    .await?;
    let save = Save {
        applied: vec![pending[0].id],
        records: vec![Record {
            origin: "host".into(),
            body: "{}".into(),
        }],
        steps: vec![
            pinned_step(1, "cpu", "b"),
            pinned_step(2, "cpu", "a"),
            pinned_step(3, "cpu", "legacy"),
        ],
        ..Save::default()
    };
    assert!(!turn::save(pool, &lease, &save).await?);
    assert_eq!(inbox::pending(pool, &lease).await?, pending);
    assert_eq!(count(pool, "record", run).await?, 0);
    assert_eq!(count(pool, "step", run).await?, 0);
    assert!(machines::heartbeat(pool, "b").await?);
    assert!(turn::save(pool, &lease, &save).await?);
    assert_eq!(count(pool, "step", run).await?, 3);
    Ok(())
}
