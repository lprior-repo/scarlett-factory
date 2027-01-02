use scarlett_runtime::flow::store::{
    inbox, steps, turn,
    types::{Lease, Repeat, Save},
};
use sqlx::{PgPool, Row};
use uuid::Uuid;

async fn fixture() -> Result<super::Db, sqlx::Error> {
    super::fixture().await
}

async fn run(pool: &PgPool, key: &str) -> Result<Uuid, sqlx::Error> {
    crate::seed_run(pool, "cancel-tests", key, "{\"nodes\":[]}", 1, "{}", None).await
}

async fn lease(pool: &PgPool, run_id: Uuid) -> Result<Lease, sqlx::Error> {
    super::lease(pool, run_id, "cancel-test-owner").await
}
async fn queue_step(
    pool: &PgPool,
    lease: &Lease,
    firing: i64,
    attempt: i32,
) -> Result<(), sqlx::Error> {
    let save = Save {
        records: vec![scarlett_runtime::flow::store::types::Record {
            origin: "host".to_string(),
            body: format!(
                "{{\"event\":\"step_started\",\"firing\":{firing},\"attempt\":{attempt}}}"
            ),
        }],
        steps: vec![scarlett_runtime::flow::store::types::QueuedStep {
            firing,
            attempt,
            queue: "cpu".to_string(),
            machine: "machine-a".to_string(),
            repeat: Repeat::Safe,
            body: "{\"work\":true}".to_string(),
        }],
        ..Save::default()
    };
    if !turn::save(pool, lease, &save).await? {
        return Err(sqlx::Error::RowNotFound);
    }
    Ok(())
}

async fn apply_pending(pool: &PgPool, run_id: Uuid, mut save: Save) -> Result<(), sqlx::Error> {
    let run_lease = lease(pool, run_id).await?;
    let ids = sqlx::query_scalar::<_, i64>(
        "SELECT inbox_id FROM flow.inbox WHERE run_id = $1 AND applied_at IS NULL ORDER BY inbox_id",
    )
    .bind(run_id)
    .fetch_all(pool)
    .await?;
    save.applied = ids;
    if save.records.is_empty() {
        save.records
            .push(scarlett_runtime::flow::store::types::Record {
                origin: "host".to_string(),
                body: "{\"event\":\"control\"}".to_string(),
            });
    }
    if !turn::save(pool, &run_lease, &save).await? {
        return Err(sqlx::Error::RowNotFound);
    }
    Ok(())
}

async fn outcomes(pool: &PgPool, run_id: Uuid) -> Result<Vec<(String, Vec<u8>)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT dedupe_key, body FROM flow.inbox
         WHERE run_id = $1 AND (dedupe_key LIKE 'step:%' OR dedupe_key LIKE 'control:%')
         ORDER BY dedupe_key",
    )
    .bind(run_id)
    .fetch_all(pool)
    .await
}

async fn assert_control(
    pool: &PgPool,
    run_id: Uuid,
    firing: i64,
    attempt: i32,
    class: &str,
) -> Result<(), sqlx::Error> {
    let rows = outcomes(pool, run_id).await?;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].0, format!("control:0:{firing}:{attempt}"));
    let body: serde_json::Value = serde_json::from_str(&super::unpack(&rows[0].1)).unwrap();
    assert_eq!(
        body,
        serde_json::json!({
            "execution": 0,
            "firing": firing,
            "attempt": attempt,
            "class": class,
        })
    );
    Ok(())
}

#[tokio::test]
#[ignore]
async fn queued_cancel_is_removed_and_late_completion_is_refused() -> Result<(), sqlx::Error> {
    let db = fixture().await?;
    let pool = &db.pool;
    let run_id = run(pool, "queued-cancel").await?;
    let run_lease = lease(pool, run_id).await?;
    queue_step(pool, &run_lease, 7, 0).await?;
    apply_pending(
        pool,
        run_id,
        Save {
            signals: vec![(7, 0, "cancel".to_string())],
            ..Save::default()
        },
    )
    .await?;
    let row =
        sqlx::query("SELECT state FROM flow.step WHERE run_id = $1 AND firing = 7 AND attempt = 0")
            .bind(run_id)
            .fetch_one(pool)
            .await?;
    assert_eq!(row.try_get::<String, _>("state")?, "dropped");
    assert!(
        !(steps::complete(
            pool,
            &scarlett_runtime::flow::store::types::StepClaim {
                key: scarlett_runtime::flow::store::types::StepKey {
                    run_id,
                    execution: 0,
                    firing: 7,
                    attempt: 0
                },
                claim_no: 0,
                owner: "late".to_string(),
                body: "{}".to_string(),
                repeat: Repeat::Safe,
                signal: None,
            },
            "{\"done\":true}"
        )
        .await?)
    );
    assert_control(pool, run_id, 7, 0, "cancelled").await
}

#[tokio::test]
#[ignore]
async fn queued_cancel_preserves_an_existing_completion() -> Result<(), sqlx::Error> {
    let db = fixture().await?;
    let pool = &db.pool;
    let run_id = run(pool, "queued-completion-cancel").await?;
    let run_lease = lease(pool, run_id).await?;
    queue_step(pool, &run_lease, 17, 0).await?;
    let body = scarlett_runtime::flow::store::codec::pack("{\"class\":\"success\"}")?;
    sqlx::query("INSERT INTO flow.inbox (run_id, shard, dedupe_key, body) SELECT run_id, shard, 'step:0:17:0', $2 FROM flow.run WHERE run_id = $1")
        .bind(run_id).bind(&body).execute(pool).await?;
    apply_pending(pool, run_id, Save {
        signals: vec![(17, 0, "cancel".into())],
        ..Save::default()
    }).await?;
    let state: String = sqlx::query_scalar("SELECT state FROM flow.step WHERE run_id = $1 AND execution = 0 AND firing = 17 AND attempt = 0")
        .bind(run_id).fetch_one(pool).await?;
    assert_eq!(state, "dropped");
    assert_eq!(outcomes(pool, run_id).await?, vec![("step:0:17:0".into(), body)]);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn queued_kill_emits_one_receipt_and_retires_its_timers() -> Result<(), sqlx::Error> {
    let db = fixture().await?;
    let pool = &db.pool;
    let run_id = run(pool, "queued-kill").await?;
    let run_lease = lease(pool, run_id).await?;
    queue_step(pool, &run_lease, 16, 2).await?;
    apply_pending(
        pool,
        run_id,
        Save {
            signals: vec![(16, 2, "kill".into())],
            timers: ["timeout", "cancel_grace"]
                .into_iter()
                .map(|kind| scarlett_runtime::flow::store::types::Timer {
                    firing: 16,
                    attempt: 2,
                    kind: kind.into(),
                    delay_ms: 60_000,
                })
                .collect(),
            ..Save::default()
        },
    )
    .await?;
    assert_control(pool, run_id, 16, 2, "killed").await?;
    let row: (String, String, i64) = sqlx::query_as(
        "SELECT state, signal, (SELECT count(*) FROM flow.timer WHERE run_id = $1)
         FROM flow.step WHERE run_id = $1 AND execution = 0 AND firing = 16 AND attempt = 2",
    )
    .bind(run_id)
    .fetch_one(pool)
    .await?;
    assert_eq!(row, ("dropped".to_owned(), "kill".to_owned(), 0));
    Ok(())
}

#[tokio::test]
#[ignore]
async fn conflicting_receipt_rolls_back_the_entire_cancellation_turn() -> Result<(), sqlx::Error> {
    let db = fixture().await?;
    let pool = &db.pool;
    let run_id = run(pool, "control-conflict").await?;
    let current = lease(pool, run_id).await?;
    queue_step(pool, &current, 17, 0).await?;
    let current = lease(pool, run_id).await?;
    queue_step(pool, &current, 18, 0).await?;
    let reserved = super::pack(r#"{"reserved":true}"#);
    sqlx::query(
        "INSERT INTO flow.inbox (shard, run_id, dedupe_key, body)
         SELECT shard, run_id, 'control:0:18:0', $2 FROM flow.run WHERE run_id = $1",
    )
    .bind(run_id)
    .bind(&reserved)
    .execute(pool)
    .await?;
    let before = lease(pool, run_id).await?;
    let result = apply_pending(
        pool,
        run_id,
        Save {
            signals: vec![(17, 0, "cancel".into()), (18, 0, "kill".into())],
            ..Save::default()
        },
    )
    .await;
    assert!(result.is_err());
    assert_eq!(lease(pool, run_id).await?.next_seq, before.next_seq);
    let queued: Vec<i64> = sqlx::query_scalar(
        "SELECT firing FROM flow.step
         WHERE run_id = $1 AND state = 'queued' AND signal IS NULL ORDER BY firing",
    )
    .bind(run_id)
    .fetch_all(pool)
    .await?;
    assert_eq!(queued, [17, 18]);
    assert_eq!(
        outcomes(pool, run_id).await?,
        [("control:0:18:0".to_owned(), reserved)]
    );
    Ok(())
}

#[tokio::test]
#[ignore]
async fn running_cancel_signal_is_seen_by_renew() -> Result<(), sqlx::Error> {
    let db = fixture().await?;
    let pool = &db.pool;
    let run_id = run(pool, "running-cancel").await?;
    let run_lease = lease(pool, run_id).await?;
    queue_step(pool, &run_lease, 8, 0).await?;
    let claim = steps::claim(pool, "cpu", "machine-a", "step-worker", 30_000)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    assert_eq!(claim.key.run_id, run_id);
    apply_pending(
        pool,
        run_id,
        Save {
            signals: vec![(8, 0, "cancel".to_string())],
            ..Save::default()
        },
    )
    .await?;
    assert_eq!(
        steps::renew(pool, &claim, 30_000).await?,
        Some("cancel".to_string())
    );
    assert!(outcomes(pool, run_id).await?.is_empty());
    Ok(())
}

#[tokio::test]
#[ignore]
async fn cancel_grace_upgrades_to_kill() -> Result<(), sqlx::Error> {
    let db = fixture().await?;
    let pool = &db.pool;
    let run_id = run(pool, "cancel-grace").await?;
    let run_lease = lease(pool, run_id).await?;
    queue_step(pool, &run_lease, 9, 0).await?;
    let claim = steps::claim(pool, "cpu", "machine-a", "step-worker", 30_000)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    let _ = claim;
    assert!(inbox::send(pool, run_id, "cancel:grace", "{\"kind\":\"cancel\"}").await?);
    apply_pending(
        pool,
        run_id,
        Save {
            signals: vec![(9, 0, "cancel".to_string())],
            timers: vec![scarlett_runtime::flow::store::types::Timer {
                firing: 9,
                attempt: 0,
                kind: "cancel_grace".to_string(),
                delay_ms: 0,
            }],
            ..Save::default()
        },
    )
    .await?;
    apply_pending(
        pool,
        run_id,
        Save {
            fired: vec![(9, 0, "cancel_grace".to_string())],
            ..Save::default()
        },
    )
    .await?;
    let row = sqlx::query(
        "SELECT signal FROM flow.step WHERE run_id = $1 AND firing = 9 AND attempt = 0",
    )
    .bind(run_id)
    .fetch_one(pool)
    .await?;
    assert_eq!(
        row.try_get::<Option<String>, _>("signal")?.as_deref(),
        Some("kill")
    );
    let state = sqlx::query_scalar::<_, String>(
        "SELECT state FROM flow.step WHERE run_id = $1 AND firing = 9 AND attempt = 0",
    )
    .bind(run_id)
    .fetch_one(pool)
    .await?;
    assert_eq!(state, "dropped");
    assert_eq!(steps::renew(pool, &claim, 30_000).await?, None);
    assert!(outcomes(pool, run_id).await?.is_empty());
    Ok(())
}

#[tokio::test]
#[ignore]
async fn direct_kill_dominates_cancel() -> Result<(), sqlx::Error> {
    let db = fixture().await?;
    let pool = &db.pool;
    let run_id = run(pool, "kill-dominates").await?;
    let run_lease = lease(pool, run_id).await?;
    queue_step(pool, &run_lease, 10, 0).await?;
    let claim = steps::claim(pool, "cpu", "machine-a", "step-worker", 30_000)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    apply_pending(
        pool,
        run_id,
        Save {
            signals: vec![(10, 0, "kill".to_string())],
            ..Save::default()
        },
    )
    .await?;
    apply_pending(
        pool,
        run_id,
        Save {
            signals: vec![(10, 0, "kill".to_string())],
            ..Save::default()
        },
    )
    .await?;
    apply_pending(
        pool,
        run_id,
        Save {
            signals: vec![(10, 0, "cancel".to_string())],
            ..Save::default()
        },
    )
    .await?;
    assert_eq!(
        steps::renew(pool, &claim, 30_000).await?,
        Some("kill".to_string())
    );
    let signal = sqlx::query_scalar::<_, Option<String>>(
        "SELECT signal FROM flow.step WHERE run_id = $1 AND firing = 10 AND attempt = 0",
    )
    .bind(run_id)
    .fetch_one(pool)
    .await?;
    assert_eq!(signal.as_deref(), Some("kill"));
    assert!(outcomes(pool, run_id).await?.is_empty());
    Ok(())
}

#[tokio::test]
#[ignore]
async fn terminal_run_clears_outstanding_steps() -> Result<(), sqlx::Error> {
    let db = fixture().await?;
    let pool = &db.pool;
    let run_id = run(pool, "terminal-clears").await?;
    let run_lease = lease(pool, run_id).await?;
    queue_step(pool, &run_lease, 11, 0).await?;
    apply_pending(
        pool,
        run_id,
        Save {
            finish: Some(("cancelled".to_string(), "{}".to_string())),
            ..Save::default()
        },
    )
    .await?;
    let row = sqlx::query("SELECT count(*) AS count FROM flow.step WHERE run_id = $1 AND state IN ('queued', 'running')")
        .bind(run_id)
        .fetch_one(pool)
        .await?;
    assert_eq!(row.try_get::<i64, _>("count")?, 0);
    let status = sqlx::query_scalar::<_, String>("SELECT status FROM flow.run WHERE run_id = $1")
        .bind(run_id)
        .fetch_one(pool)
        .await?;
    assert_eq!(status, "cancelled");
    let timers = sqlx::query_scalar::<_, i64>("SELECT count(*) FROM flow.timer WHERE run_id = $1")
        .bind(run_id)
        .fetch_one(pool)
        .await?;
    assert_eq!(timers, 0);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn completed_step_after_cancel_is_refused() -> Result<(), sqlx::Error> {
    let db = fixture().await?;
    let pool = &db.pool;
    let run_id = run(pool, "late-completed").await?;
    let run_lease = lease(pool, run_id).await?;
    queue_step(pool, &run_lease, 12, 0).await?;
    let claim = steps::claim(pool, "cpu", "machine-a", "step-worker", 30_000)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    apply_pending(
        pool,
        run_id,
        Save {
            signals: vec![(12, 0, "cancel".to_string())],
            ..Save::default()
        },
    )
    .await?;
    assert!(!(steps::complete(pool, &claim, "{\"late\":true}").await?));
    Ok(())
}

#[tokio::test]
#[ignore]
async fn cancel_turns_are_monotonic_and_wrong_attempt_cannot_resurrect_step()
-> Result<(), sqlx::Error> {
    let db = fixture().await?;
    let pool = &db.pool;
    let run_id = run(pool, "cancel-turns").await?;
    let run_lease = lease(pool, run_id).await?;
    queue_step(pool, &run_lease, 13, 0).await?;
    apply_pending(
        pool,
        run_id,
        Save {
            signals: vec![(13, 0, "cancel".to_string())],
            ..Save::default()
        },
    )
    .await?;
    apply_pending(
        pool,
        run_id,
        Save {
            signals: vec![(13, 0, "cancel".to_string())],
            ..Save::default()
        },
    )
    .await?;
    apply_pending(
        pool,
        run_id,
        Save {
            signals: vec![(13, 0, "kill".to_string())],
            ..Save::default()
        },
    )
    .await?;
    let row = sqlx::query(
        "SELECT state, signal FROM flow.step WHERE run_id = $1 AND firing = 13 AND attempt = 0",
    )
    .bind(run_id)
    .fetch_one(pool)
    .await?;
    assert_eq!(row.try_get::<String, _>("state")?, "dropped");
    assert_eq!(
        row.try_get::<Option<String>, _>("signal")?.as_deref(),
        Some("kill")
    );
    let wrong = scarlett_runtime::flow::store::types::StepClaim {
        key: scarlett_runtime::flow::store::types::StepKey {
            run_id,
            execution: 0,
            firing: 13,
            attempt: 1,
        },
        claim_no: 1,
        owner: "step-worker".to_string(),
        body: "{}".to_string(),
        repeat: Repeat::Safe,
        signal: None,
    };
    assert!(!(steps::complete(pool, &wrong, "{\"resurrect\":true}").await?));
    let remaining = sqlx::query_scalar::<_, i64>("SELECT count(*) FROM flow.step WHERE run_id = $1 AND firing = 13 AND state IN ('queued', 'running')")
        .bind(run_id)
        .fetch_one(pool)
        .await?;
    assert_eq!(remaining, 0);
    assert_control(pool, run_id, 13, 0, "cancelled").await
}

#[tokio::test]
#[ignore]
async fn running_cancel_acknowledges_once_and_emits_cancelled_result() -> Result<(), sqlx::Error> {
    let db = fixture().await?;
    let pool = &db.pool;
    let run_id = run(pool, "cancel-ack").await?;
    let run_lease = lease(pool, run_id).await?;
    queue_step(pool, &run_lease, 14, 0).await?;
    let claim = steps::claim(pool, "cpu", "machine-a", "step-worker", 30_000)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    apply_pending(
        pool,
        run_id,
        Save {
            signals: vec![(14, 0, "cancel".to_string())],
            ..Save::default()
        },
    )
    .await?;
    assert!(!(steps::complete(pool, &claim, "{\"late\":true}").await?));
    assert!(steps::acknowledge_cancel(pool, &claim).await?);
    assert!(!(steps::acknowledge_cancel(pool, &claim).await?));
    let message = sqlx::query("SELECT body FROM flow.inbox WHERE run_id = $1 AND dedupe_key = $2")
        .bind(run_id)
        .bind("step:0:14:0")
        .fetch_one(pool)
        .await?;
    let body: Vec<u8> = message.try_get("body")?;
    let body = scarlett_runtime::flow::store::codec::unpack(&body)?;
    assert!(body.contains("cancelled"));
    assert!(body.contains("14"));
    assert_eq!(outcomes(pool, run_id).await?.len(), 1);
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM flow.timer WHERE run_id = $1 AND firing = 14 AND attempt = 0"
        )
        .bind(run_id)
        .fetch_one(pool)
        .await?,
        0
    );
    assert!(
        steps::claim(pool, "cpu", "machine-a", "step-worker", 30_000)
            .await?
            .is_none()
    );
    Ok(())
}

#[tokio::test]
#[ignore]
async fn killed_running_step_rejects_cancel_acknowledgement() -> Result<(), sqlx::Error> {
    let db = fixture().await?;
    let pool = &db.pool;
    let run_id = run(pool, "kill-ack").await?;
    let run_lease = lease(pool, run_id).await?;
    queue_step(pool, &run_lease, 15, 0).await?;
    let claim = steps::claim(pool, "cpu", "machine-a", "step-worker", 30_000)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    apply_pending(
        pool,
        run_id,
        Save {
            signals: vec![(15, 0, "kill".to_string())],
            ..Save::default()
        },
    )
    .await?;
    assert!(!(steps::acknowledge_cancel(pool, &claim).await?));
    assert!(steps::acknowledge_kill(pool, &claim).await?);
    assert!(!(steps::acknowledge_kill(pool, &claim).await?));
    assert!(!(steps::complete(pool, &claim, "{\"late\":true}").await?));
    let message = sqlx::query("SELECT body FROM flow.inbox WHERE run_id = $1 AND dedupe_key = $2")
        .bind(run_id)
        .bind("step:0:15:0")
        .fetch_one(pool)
        .await?;
    let body: Vec<u8> = message.try_get("body")?;
    let body = scarlett_runtime::flow::store::codec::unpack(&body)?;
    assert!(body.contains("killed"));
    assert!(body.contains("15"));
    assert_eq!(outcomes(pool, run_id).await?.len(), 1);
    Ok(())
}
