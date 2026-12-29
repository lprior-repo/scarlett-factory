use scarlett_runtime::flow::store::{
    runs, turn,
    types::{QueuedStep, Record, Repeat, Save, Scope},
};
use sqlx::{PgPool, Row};
use uuid::Uuid;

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
    let run_id = runs::start(pool, "atomic", "failed", "{}", 1, "{\"input\":1}", None).await?;
    assert!(
        scarlett_runtime::flow::store::inbox::send(pool, run_id, "buffered", "{\"buffered\":true}")
            .await?
    );
    let lease = super::lease(pool, run_id, "atomic-failure").await?;
    sqlx::query("INSERT INTO flow.budget (project_id, ceiling, reserved) VALUES ($1, 0, 0)")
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
    let run_id = runs::start(pool, "atomic", "duplicate", "{}", 1, "{\"input\":1}", None).await?;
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
    let run_id = runs::start(pool, "atomic", "order", "{}", 1, "{\"input\":1}", None).await?;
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
async fn foreign_inbox_row_rolls_back_boundary_and_retries_own_row_once() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = runs::start(pool, "atomic-boundary", "original", "{}", 1, "{\"input\":1}", None).await?;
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
        scarlett_runtime::flow::store::inbox::send(pool, run_id, "own", "{\"own\":true}")
            .await?
    );
    let other_run = runs::start(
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
    assert_eq!(scarlett_runtime::flow::store::inbox::pending(pool, &lease).await?.len(), 1);
    assert_eq!(scarlett_runtime::flow::store::inbox::pending(pool, &other_lease).await?.len(), 1);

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
    assert_eq!(scarlett_runtime::flow::store::inbox::pending(pool, &lease).await?.len(), 0);
    assert_eq!(scarlett_runtime::flow::store::inbox::pending(pool, &other_lease).await?.len(), 1);
    Ok(())
}
