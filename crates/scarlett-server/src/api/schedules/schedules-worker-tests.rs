use super::*;
use chrono::Utc;
use replay_db_rs::{ReplayDb, ToolPaths};
use sqlx::postgres::PgPoolOptions;
use std::error::Error;

const FIRST: i64 = 1_800_000_000_000;
const NEXT: i64 = FIRST + 60_000;

async fn fixture() -> Result<(ReplayDb, PgPool), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let pool = PgPoolOptions::new()
        .max_connections(4)
        .connect(&db.url())
        .await?;
    super::super::ensure_schedule_storage(&pool).await?;
    crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
    sqlx::query(
        "INSERT INTO projects (id, org_id, created_by, name) VALUES ($1::text::uuid, 'local', 'test', $1) ON CONFLICT (id) DO NOTHING",
    )
    .bind(super::super::tests::PROJECT)
    .execute(&pool)
    .await?;
    Ok((db, pool))
}

async fn schedule(
    pool: &PgPool,
    id: &str,
    mut target: serde_json::Value,
    one_shot: bool,
) -> sqlx::Result<()> {
    if target.get("type").and_then(serde_json::Value::as_str) == Some("workflow")
        && let Some(object) = target.as_object_mut()
    {
        object
            .entry("projectId")
            .or_insert_with(|| serde_json::Value::String(super::super::tests::PROJECT.to_owned()));
    }
    sqlx::query(
        r#"INSERT INTO public.scarlett_schedules
        (id, target, cron, timezone, status, next_fire_at, created_at, updated_at, run_at)
        VALUES ($1, $2, '* * * * *', 'UTC', 'active', $3, $3, $3, $4)"#,
    )
    .bind(id)
    .bind(target)
    .bind(FIRST)
    .bind(one_shot.then_some(FIRST))
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
async fn due_slot_rolls_back_on_interruption_and_is_not_replayed_after_commit()
-> Result<(), Box<dyn Error>> {
    let (db, pool) = fixture().await?;
    schedule(
        &pool,
        "recurring",
        serde_json::json!({
            "type":"workflow", "workflowId":"code-agent-output-processor",
            "inputData":{"phase":"outputStep","messages":[],"stepNumber":0}
        }),
        false,
    )
    .await?;
    let mut interrupted = pool.begin().await?;
    let interrupted_settlement = settle_one(&mut interrupted, FIRST).await?;
    assert!(interrupted_settlement);
    let other = PgPoolOptions::new()
        .max_connections(2)
        .connect(&db.url())
        .await?;
    assert!(!tokio::time::timeout(Duration::from_secs(1), tick(&other, FIRST)).await??);
    assert_eq!(visible_occurrences(&other).await?, (0, 0, 0, FIRST));
    interrupted.rollback().await?;
    pool.close().await;
    assert!(tick(&other, FIRST).await?);
    let (triggers, checkpoints, journal_entries, next_fire) = visible_occurrences(&other).await?;
    assert_eq!((triggers, checkpoints, next_fire), (1, 1, NEXT));
    assert!(journal_entries > 0);
    let (outcome, kind, slot, run_id, status, header): (
        String,
        String,
        i64,
        String,
        String,
        serde_json::Value,
    ) = sqlx::query_as(
        r#"
        SELECT t.outcome, t.trigger_kind, t.scheduled_fire_at, t.run_id, r.status, r.header
        FROM public.scarlett_schedule_triggers t
        JOIN public.scarlett_workflow_runs r ON r.run_id=t.run_id
        WHERE schedule_id='recurring'"#,
    )
    .fetch_one(&other)
    .await?;
    assert_eq!(
        (outcome.as_str(), kind.as_str(), slot, status.as_str()),
        ("succeeded", "schedule-fire", FIRST, "success")
    );
    assert_eq!(header["runId"], run_id);
    assert_eq!(header["scheduleTrigger"]["scheduleId"], "recurring");
    let project: Option<String> = sqlx::query_scalar(
        "SELECT project_id::text FROM public.scarlett_workflow_runs WHERE run_id=$1",
    )
    .bind(&run_id)
    .fetch_one(&other)
    .await?;
    assert_eq!(project.as_deref(), Some(super::super::tests::PROJECT));
    let journal: Vec<(String, Option<String>, Option<serde_json::Value>)> = sqlx::query_as(
        "SELECT kind, step_id, payload FROM public.scarlett_workflow_run_entries WHERE run_id=$1 ORDER BY seq",
    )
    .bind(&run_id)
    .fetch_all(&other)
    .await?;
    assert!(journal.iter().any(|(kind, step, payload)| {
        kind == "step"
            && step.as_deref() == Some("input")
            && payload
                .as_ref()
                .is_some_and(|input| input["stepNumber"] == 0)
    }));
    assert!(journal.iter().any(|(kind, step, _)| {
        kind == "step" && step.as_deref() == Some("processor:factory-reply-credential")
    }));
    other.close().await;
    let restarted = PgPoolOptions::new()
        .max_connections(2)
        .connect(&db.url())
        .await?;
    assert!(!tick(&restarted, FIRST).await?);
    assert!(tick(&restarted, NEXT).await?);
    let (triggers, checkpoints, journal_entries, next_fire) =
        visible_occurrences(&restarted).await?;
    assert_eq!((triggers, checkpoints, next_fire), (2, 2, NEXT + 60_000));
    assert!(journal_entries > 0);
    Ok(())
}

#[tokio::test]
async fn deleting_and_recreating_a_schedule_keeps_both_runs_at_the_same_slot()
-> Result<(), Box<dyn Error>> {
    let (_db, pool) = fixture().await?;
    let target = serde_json::json!({"type":"workflow","workflowId":"code-agent-input-processor","inputData":{"phase":"input","messages":[]}});
    schedule(&pool, "recreated", target.clone(), true).await?;
    assert!(tick(&pool, FIRST).await?);
    let previous: String = sqlx::query_scalar(
        "SELECT last_run_id FROM public.scarlett_schedules WHERE id='recreated'",
    )
    .fetch_one(&pool)
    .await?;
    let response = super::super::delete_schedule(
        &pool,
        "/api/schedules/recreated",
        &axum::http::HeaderMap::new(),
        None,
    )
    .await;
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    schedule(&pool, "recreated", target, true).await?;
    assert!(tick(&pool, FIRST).await?);
    let current: String = sqlx::query_scalar(
        "SELECT last_run_id FROM public.scarlett_schedules WHERE id='recreated'",
    )
    .fetch_one(&pool)
    .await?;
    assert_ne!(current, previous);
    let checkpoints: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.scarlett_workflow_runs WHERE run_id IN ($1, $2)",
    )
    .bind(&previous)
    .bind(&current)
    .fetch_one(&pool)
    .await?;
    assert_eq!(checkpoints, 2);
    let entries: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.scarlett_workflow_run_entries WHERE run_id IN ($1, $2)",
    )
    .bind(&previous)
    .bind(&current)
    .fetch_one(&pool)
    .await?;
    assert!(entries > 0);
    assert!(!tick(&pool, FIRST).await?);
    Ok(())
}

#[tokio::test]
async fn expired_slots_do_not_fire_and_invalid_stored_cron_cannot_repeat()
-> Result<(), Box<dyn Error>> {
    let (_db, pool) = fixture().await?;
    let target = serde_json::json!({"type":"workflow","workflowId":"code-agent-input-processor","inputData":{"phase":"input","messages":[]}});
    schedule(&pool, "expired", target.clone(), false).await?;
    schedule(&pool, "malformed", target, false).await?;
    sqlx::query("UPDATE public.scarlett_schedules SET end_at=$1 WHERE id='expired'")
        .bind(FIRST - 1)
        .execute(&pool)
        .await?;
    sqlx::query("UPDATE public.scarlett_schedules SET cron='invalid' WHERE id='malformed'")
        .execute(&pool)
        .await?;
    assert!(tick(&pool, FIRST).await?);
    assert!(tick(&pool, FIRST).await?);
    assert!(!tick(&pool, NEXT).await?);
    let cursors: Vec<(String, String, Option<i64>)> =
        sqlx::query_as("SELECT id,status,last_fire_at FROM public.scarlett_schedules ORDER BY id")
            .fetch_all(&pool)
            .await?;
    assert_eq!(
        cursors,
        [
            ("expired".to_owned(), "completed".to_owned(), None),
            ("malformed".to_owned(), "completed".to_owned(), Some(FIRST))
        ]
    );
    let triggers: Vec<String> =
        sqlx::query_scalar("SELECT schedule_id FROM public.scarlett_schedule_triggers")
            .fetch_all(&pool)
            .await?;
    assert_eq!(triggers, ["malformed"]);
    Ok(())
}
async fn visible_occurrences(pool: &PgPool) -> sqlx::Result<(i64, i64, i64, i64)> {
    sqlx::query_as(
        r#"SELECT (SELECT count(*) FROM public.scarlett_schedule_triggers),
        (SELECT count(*) FROM public.scarlett_workflow_runs),
        (SELECT count(*) FROM public.scarlett_workflow_run_entries), next_fire_at
        FROM public.scarlett_schedules WHERE id='recurring'"#,
    )
    .fetch_one(pool)
    .await
}

#[tokio::test]
async fn unsupported_target_is_recorded_without_a_run_and_does_not_block_next_schedule()
-> Result<(), Box<dyn Error>> {
    let (_db, pool) = fixture().await?;
    schedule(
        &pool,
        "bad",
        serde_json::json!({
            "type":"workflow", "workflowId":"unregistered-fixture", "inputData":{"mustNotEcho":true}
        }),
        true,
    )
    .await?;
    schedule(&pool, "good", serde_json::json!({
        "type":"workflow", "workflowId":"code-agent-output-processor", "inputData":{"phase":"outputStep","messages":[]}
    }), true).await?;
    schedule(
        &pool,
        "__scarlett_notification_dispatch",
        serde_json::json!({
            "type":"workflow", "workflowId":"__scarlett_notification_dispatcher"
        }),
        true,
    )
    .await?;
    sqlx::query("UPDATE public.scarlett_schedules SET last_run_id='previous-run' WHERE id='bad'")
        .execute(&pool)
        .await?;
    assert!(tick(&pool, FIRST).await?);
    assert!(tick(&pool, FIRST).await?);
    assert!(!tick(&pool, FIRST).await?);
    let triggers: Vec<(String, String, Option<String>, Option<String>)> = sqlx::query_as(
        "SELECT schedule_id, outcome, run_id, error FROM public.scarlett_schedule_triggers ORDER BY schedule_id"
    ).fetch_all(&pool).await?;
    assert_eq!(triggers.len(), 2);
    let last_run: Option<String> =
        sqlx::query_scalar("SELECT last_run_id FROM public.scarlett_schedules WHERE id='bad'")
            .fetch_one(&pool)
            .await?;
    assert_eq!(last_run.as_deref(), Some("previous-run"));
    let bad = triggers.first().ok_or("failed trigger missing")?;
    assert_eq!(
        (bad.0.as_str(), bad.1.as_str(), bad.2.as_deref()),
        ("bad", "failed", None)
    );
    assert!(
        bad.3
            .as_deref()
            .is_some_and(|message| message.contains("unregistered-fixture"))
    );
    let good = triggers.get(1).ok_or("successful trigger missing")?;
    assert_eq!((good.0.as_str(), good.1.as_str()), ("good", "succeeded"));
    let saved_run: Option<String> =
        sqlx::query_scalar("SELECT last_run_id FROM public.scarlett_schedules WHERE id='good'")
            .fetch_one(&pool)
            .await?;
    assert!(saved_run.is_some());
    assert_eq!(good.2, saved_run);
    let states: Vec<(String, String, Option<i64>)> = sqlx::query_as(
        "SELECT id, status, last_fire_at FROM public.scarlett_schedules ORDER BY id",
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        states,
        vec![
            (
                "__scarlett_notification_dispatch".to_owned(),
                "active".to_owned(),
                None
            ),
            ("bad".to_owned(), "completed".to_owned(), Some(FIRST)),
            ("good".to_owned(), "completed".to_owned(), Some(FIRST)),
        ]
    );
    Ok(())
}

#[tokio::test]
async fn earliest_checkpoint_constraint_violation_is_isolated_and_later_schedules_fire()
-> Result<(), Box<dyn Error>> {
    let (_db, pool) = fixture().await?;
    sqlx::query(
        "ALTER TABLE public.scarlett_workflow_runs ADD CONSTRAINT reject_output_checkpoint CHECK (workflow_name <> 'code-agent-output-processor')",
    )
    .execute(&pool)
    .await?;
    schedule(
        &pool,
        "bad",
        serde_json::json!({
            "type":"workflow", "workflowId":"code-agent-output-processor",
            "inputData":{"phase":"outputStep","messages":[]}
        }),
        false,
    )
    .await?;
    schedule(
        &pool,
        "good",
        serde_json::json!({
            "type":"workflow", "workflowId":"code-agent-input-processor",
            "inputData":{"phase":"input","messages":[]}
        }),
        true,
    )
    .await?;
    assert!(tick(&pool, FIRST).await?);
    assert!(tick(&pool, FIRST).await?);
    assert!(!tick(&pool, FIRST).await?);
    let checkpoints: Vec<String> =
        sqlx::query_scalar("SELECT workflow_name FROM public.scarlett_workflow_runs")
            .fetch_all(&pool)
            .await?;
    assert_eq!(checkpoints, ["code-agent-input-processor"]);
    let triggers: Vec<(String, String, Option<String>, Option<String>)> = sqlx::query_as(
        "SELECT schedule_id, outcome, run_id, error FROM public.scarlett_schedule_triggers ORDER BY schedule_id",
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(triggers.len(), 2);
    let bad = triggers.first().ok_or("failed trigger missing")?;
    assert_eq!(
        (bad.0.as_str(), bad.1.as_str(), bad.2.as_deref()),
        ("bad", "failed", None)
    );
    let bad_error = bad.3.as_deref().ok_or("failed trigger error missing")?;
    assert_eq!(
        bad_error,
        super::super::schedule_run::SNAPSHOT_CONSTRAINT_ERROR
    );
    for leaked in [
        "reject_output_checkpoint",
        "23514",
        "scarlett_workflow_runs",
        "workflow_name",
    ] {
        assert!(
            !bad_error.contains(leaked),
            "trigger error leaked database detail {leaked}: {bad_error}"
        );
    }
    let good = triggers.get(1).ok_or("successful trigger missing")?;
    assert_eq!((good.0.as_str(), good.1.as_str()), ("good", "succeeded"));
    assert!(good.2.is_some());
    let cursors: Vec<(String, String, Option<i64>, Option<i64>)> = sqlx::query_as(
        "SELECT id, status, last_fire_at, next_fire_at FROM public.scarlett_schedules ORDER BY id",
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        cursors,
        [
            (
                "bad".to_owned(),
                "active".to_owned(),
                Some(FIRST),
                Some(NEXT)
            ),
            (
                "good".to_owned(),
                "completed".to_owned(),
                Some(FIRST),
                Some(FIRST)
            ),
        ]
    );
    Ok(())
}

#[tokio::test]
async fn trigger_table_failure_rolls_back_cursor_and_checkpoint_and_stays_retryable()
-> Result<(), Box<dyn Error>> {
    let (_db, pool) = fixture().await?;
    schedule(
        &pool,
        "only",
        serde_json::json!({
            "type":"workflow", "workflowId":"code-agent-output-processor",
            "inputData":{"phase":"outputStep","messages":[]}
        }),
        false,
    )
    .await?;
    sqlx::query(
        "ALTER TABLE public.scarlett_schedule_triggers ADD CONSTRAINT trigger_error_not_null CHECK (error IS NOT NULL)",
    )
    .execute(&pool)
    .await?;
    assert!(tick(&pool, FIRST).await.is_err());
    let cursor: (String, Option<i64>, i64) = sqlx::query_as(
        "SELECT status, last_fire_at, next_fire_at FROM public.scarlett_schedules WHERE id='only'",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(cursor, ("active".to_owned(), None, FIRST));
    assert_eq!(checkpoint_count(&pool).await?, 0);
    assert_eq!(journal_count(&pool).await?, 0);
    sqlx::query(
        "ALTER TABLE public.scarlett_schedule_triggers DROP CONSTRAINT trigger_error_not_null",
    )
    .execute(&pool)
    .await?;
    assert!(tick(&pool, FIRST).await?);
    let triggers: Vec<(String, String)> =
        sqlx::query_as("SELECT schedule_id, outcome FROM public.scarlett_schedule_triggers")
            .fetch_all(&pool)
            .await?;
    assert_eq!(triggers, [("only".to_owned(), "succeeded".to_owned())]);
    assert_eq!(checkpoint_count(&pool).await?, 1);
    assert!(journal_count(&pool).await? > 0);
    let fired: Option<i64> =
        sqlx::query_scalar("SELECT last_fire_at FROM public.scarlett_schedules WHERE id='only'")
            .fetch_one(&pool)
            .await?;
    assert_eq!(fired, Some(FIRST));
    Ok(())
}

async fn pump_state(pool: &PgPool) -> sqlx::Result<(i64, String, Option<i64>, i64)> {
    sqlx::query_as(
        r#"SELECT (SELECT count(*) FROM public.scarlett_schedule_triggers),
                  s.status, s.last_fire_at, s.next_fire_at
           FROM public.scarlett_schedules s WHERE s.id = 'only'"#,
    )
    .fetch_one(pool)
    .await
}

async fn pump_is_blocked(pool: &PgPool, blocker_pid: i32) -> sqlx::Result<bool> {
    let blocked: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_stat_activity
         WHERE datname = current_database() AND pg_blocking_pids(pid) @> ARRAY[$1]::int[]",
    )
    .bind(blocker_pid)
    .fetch_one(pool)
    .await?;
    Ok(blocked > 0)
}

async fn wait_for_pump_block(pool: &PgPool, blocker_pid: i32, want: bool, bound: Duration) -> bool {
    let deadline = tokio::time::Instant::now() + bound;
    loop {
        if pump_is_blocked(pool, blocker_pid)
            .await
            .is_ok_and(|blocked| blocked == want)
        {
            return true;
        }
        if tokio::time::Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

#[tokio::test]
async fn external_table_lock_during_pump_rolls_back_and_retries_exactly_once()
-> Result<(), Box<dyn Error>> {
    let (db, pool) = fixture().await?;
    schedule(
        &pool,
        "only",
        serde_json::json!({
            "type":"workflow", "workflowId":"code-agent-output-processor",
            "inputData":{"phase":"outputStep","messages":[]}
        }),
        true,
    )
    .await?;
    let slot = Utc::now().timestamp_millis() - 60_000;
    sqlx::query("UPDATE public.scarlett_schedules SET next_fire_at=$1, run_at=$1 WHERE id='only'")
        .bind(slot)
        .execute(&pool)
        .await?;

    let blocker = PgPoolOptions::new()
        .max_connections(1)
        .connect(&db.url())
        .await?;
    let mut blocker_txn = blocker.begin().await?;
    sqlx::query("LOCK TABLE public.scarlett_workflow_run_entries IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *blocker_txn)
        .await?;
    let blocker_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *blocker_txn)
        .await?;

    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let wake = ScheduleWake::default();
    let worker = tokio::spawn(super::run_due(
        pool.clone(),
        shutdown_rx,
        wake.agent,
        wake.due,
    ));

    // Synchronize on actual PG lock state, not sleeps: the pump backend must be
    // observably blocked by the blocker before any assertion is made.
    assert!(
        wait_for_pump_block(&pool, blocker_pid, true, Duration::from_secs(10)).await,
        "pump backend never blocked by the external table lock"
    );
    assert!(
        wait_for_pump_block(&pool, blocker_pid, false, Duration::from_secs(8)).await,
        "blocked statement did not time out while the external lock was still held"
    );
    assert_eq!(
        pump_state(&pool).await?,
        (0, "active".to_owned(), None, slot)
    );
    let checkpoints: i64 = sqlx::query_scalar("SELECT count(*) FROM public.scarlett_workflow_runs")
        .fetch_one(&mut *blocker_txn)
        .await?;
    assert_eq!(checkpoints, 0);
    let entries: i64 =
        sqlx::query_scalar("SELECT count(*) FROM public.scarlett_workflow_run_entries")
            .fetch_one(&mut *blocker_txn)
            .await?;
    assert_eq!(entries, 0);
    blocker_txn.commit().await?;

    let fire_deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    let mut state = pump_state(&pool).await?;
    while state.0 == 0 {
        if tokio::time::Instant::now() >= fire_deadline {
            return Err("schedule never fired after lock release".into());
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
        state = pump_state(&pool).await?;
    }
    assert_eq!(state, (1, "completed".to_owned(), Some(slot), slot));

    let last_run: String =
        sqlx::query_scalar("SELECT last_run_id FROM public.scarlett_schedules WHERE id='only'")
            .fetch_one(&pool)
            .await?;
    let triggers: Vec<(String, String, i64, String)> = sqlx::query_as(
        "SELECT schedule_id, outcome, scheduled_fire_at, run_id FROM public.scarlett_schedule_triggers",
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        triggers,
        vec![(
            "only".to_owned(),
            "succeeded".to_owned(),
            slot,
            last_run.clone()
        )],
        "timed-out attempt must not produce a second trigger for the same slot"
    );
    let checkpoint_run: String =
        sqlx::query_scalar("SELECT run_id FROM public.scarlett_workflow_runs")
            .fetch_one(&pool)
            .await?;
    assert_eq!(checkpoint_run, last_run);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM public.scarlett_workflow_runs")
            .fetch_one(&pool)
            .await?,
        1
    );
    assert!(journal_count(&pool).await? > 0);

    shutdown_tx.send_replace(true);
    let settled = tokio::time::timeout(Duration::from_secs(10), worker)
        .await
        .map_err(|_| "schedule worker did not drain")??;
    assert!(settled >= 1);

    blocker.close().await;
    pool.close().await;
    Ok(())
}

async fn cursor_of(pool: &PgPool, id: &str) -> sqlx::Result<(String, Option<i64>, i64)> {
    sqlx::query_as(
        "SELECT status, last_fire_at, next_fire_at FROM public.scarlett_schedules WHERE id=$1",
    )
    .bind(id)
    .fetch_one(pool)
    .await
}

async fn checkpoint_count(pool: &PgPool) -> sqlx::Result<i64> {
    sqlx::query_scalar("SELECT count(*) FROM public.scarlett_workflow_runs")
        .fetch_one(pool)
        .await
}

async fn trigger_count(pool: &PgPool) -> sqlx::Result<i64> {
    sqlx::query_scalar("SELECT count(*) FROM public.scarlett_schedule_triggers")
        .fetch_one(pool)
        .await
}

async fn wait_for_commit_backend(pool: &PgPool) -> Option<i32> {
    tokio::time::timeout(Duration::from_secs(10), async {
        let mut ticks = tokio::time::interval(Duration::from_millis(25));
        loop {
            ticks.tick().await;
            let pid = sqlx::query_scalar::<_, i32>(
                "SELECT pid FROM pg_stat_activity
                 WHERE datname = current_database() AND state = 'active' AND query ILIKE 'COMMIT%'
                 LIMIT 1",
            )
            .fetch_optional(pool)
            .await
            .expect("read schedule commit probe");
            if let Some(pid) = pid {
                return pid;
            }
        }
    })
    .await
    .ok()
}

async fn journal_count(pool: &PgPool) -> sqlx::Result<i64> {
    sqlx::query_scalar("SELECT count(*) FROM public.scarlett_workflow_run_entries")
        .fetch_one(pool)
        .await
}

// A deferred constraint is evaluated at COMMIT, so the pre-commit statements all
// succeed and PostgreSQL rejects the commit itself. That rejection is proven
// nothing-applied (server said no), never indeterminate, and the atomic cursor
// fence keeps the retry exact.
#[tokio::test]
async fn deferred_constraint_rejection_at_commit_is_proven_not_applied_and_replays_exactly_once()
-> Result<(), Box<dyn Error>> {
    let (_db, pool) = fixture().await?;
    schedule(
        &pool,
        "late",
        serde_json::json!({
            "type":"workflow", "workflowId":"code-agent-input-processor",
            "inputData":{"phase":"input","messages":[]}
        }),
        false,
    )
    .await?;
    sqlx::query(
        "CREATE OR REPLACE FUNCTION scarlett_late_reject_gate() RETURNS trigger
         LANGUAGE plpgsql AS $$
         BEGIN
             RAISE EXCEPTION 'commit-time constraint rejection';
         END;
         $$",
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        "CREATE CONSTRAINT TRIGGER late_commit_reject
         AFTER INSERT ON public.scarlett_workflow_run_entries
         DEFERRABLE INITIALLY DEFERRED
         FOR EACH ROW
         EXECUTE FUNCTION scarlett_late_reject_gate()",
    )
    .execute(&pool)
    .await?;

    let error = tick(&pool, FIRST)
        .await
        .expect_err("deferred constraint must reject COMMIT");
    assert!(
        matches!(error, TickError::CommitRejected(_)),
        "commit-time constraint rejection must be reported as proven rejection, got {error:?}"
    );
    assert_eq!(
        cursor_of(&pool, "late").await?,
        ("active".to_owned(), None, FIRST)
    );
    assert_eq!(checkpoint_count(&pool).await?, 0);
    assert_eq!(journal_count(&pool).await?, 0);
    assert_eq!(trigger_count(&pool).await?, 0);

    sqlx::query("DROP TRIGGER late_commit_reject ON public.scarlett_workflow_run_entries")
        .execute(&pool)
        .await?;
    assert!(tick(&pool, FIRST).await?);
    assert_eq!(checkpoint_count(&pool).await?, 1);
    assert!(journal_count(&pool).await? > 0);
    assert_eq!(trigger_count(&pool).await?, 1);
    assert_eq!(
        cursor_of(&pool, "late").await?,
        ("active".to_owned(), Some(FIRST), NEXT)
    );
    Ok(())
}

#[tokio::test]
async fn late_commit_is_indeterminate_and_does_not_replay() -> Result<(), Box<dyn Error>> {
    let (_db, pool) = fixture().await?;
    schedule(
        &pool,
        "lost",
        serde_json::json!({
            "type":"workflow", "workflowId":"code-agent-input-processor",
            "inputData":{"phase":"input","messages":[]}
        }),
        false,
    )
    .await?;
    sqlx::query(
        "CREATE OR REPLACE FUNCTION scarlett_slow_commit_gate() RETURNS trigger
         LANGUAGE plpgsql AS $$
         BEGIN
             PERFORM pg_sleep(3);
             RETURN NULL;
         END;
         $$",
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        "CREATE CONSTRAINT TRIGGER slow_commit
         AFTER INSERT ON public.scarlett_workflow_runs
         DEFERRABLE INITIALLY DEFERRED
         FOR EACH ROW
         EXECUTE FUNCTION scarlett_slow_commit_gate()",
    )
    .execute(&pool)
    .await?;

    let pool_for_tick = pool.clone();
    let tick_task = tokio::spawn(async move { tick(&pool_for_tick, FIRST).await });
    assert!(
        wait_for_commit_backend(&pool).await.is_some(),
        "pump did not enter COMMIT"
    );
    let error = tokio::time::timeout(Duration::from_secs(5), tick_task)
        .await
        .map_err(|_| "tick did not report its commit deadline")??
        .expect_err("slow COMMIT must exceed the client deadline");
    assert!(
        matches!(error, TickError::CommitIndeterminate { .. }),
        "a lost acknowledgement does not prove the outcome: {error:?}"
    );
    assert!(
        wait_for_commit_backend(&pool).await.is_some(),
        "the commit should still be active after the client deadline"
    );
    assert!(!tick(&pool, FIRST).await?);
    tokio::time::timeout(
        Duration::from_secs(5),
        sqlx::query("SELECT id FROM public.scarlett_schedules WHERE id='lost' FOR UPDATE")
            .execute(&pool),
    )
    .await??;
    assert_eq!(checkpoint_count(&pool).await?, 1);
    assert!(journal_count(&pool).await? > 0);
    assert_eq!(trigger_count(&pool).await?, 1);
    assert_eq!(
        cursor_of(&pool, "lost").await?,
        ("active".to_owned(), Some(FIRST), NEXT)
    );
    assert!(!tick(&pool, FIRST).await?);
    Ok(())
}
