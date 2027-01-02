#[path = "support/project.rs"]
mod project;
#[path = "support/schedule_fixtures.rs"]
mod schedule_fixtures;
use project::scope;
use schedule_fixtures::{setup, workflow_schedule};
use scarlett_schedules::postgres::{PostgresStore, physical_id};
use scarlett_schedules::{
    Fire, FireOutcome, PendingFire, PortError, ProjectScope, RECOVERY_LEASE_MS, Schedule,
    ScheduleStore, Status, Trigger, TriggerFilter, TriggerKind, TriggerOutcome,
};
use sqlx::PgPool;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const SLOT: i64 = 60_000;
const USER: &str = "user";

async fn insert(store: &PostgresStore, scope: &ProjectScope, id: &str, slot: i64) -> Result<Schedule, PortError> {
    let mut schedule = workflow_schedule(id, scope.project, 0);
    schedule.next_fire_at = slot;
    store.insert(scope, schedule).await
}

async fn claim(store: &PostgresStore, scope: &ProjectScope, now: i64) -> Result<PendingFire, PortError> {
    store.take_pending(scope, now, None).await?.ok_or_else(|| PortError::NotFound(format!("no pending fire at {now}")))
}

async fn finish(store: &PostgresStore, scope: &ProjectScope, trigger: &Trigger, now: i64) -> TestResult {
    let outcome = FireOutcome {
        run_id: Some(trigger.claim_id.clone()),
        outcome: TriggerOutcome::Published,
        error: None,
    };
    assert!(store.finish_pending(scope, trigger, outcome, now).await?);
    Ok(())
}

async fn history(store: &PostgresStore, scope: &ProjectScope, id: &str) -> Result<Vec<Trigger>, PortError> {
    store.list_triggers(scope, id, &TriggerFilter::default()).await
}

async fn manual(
    store: &PostgresStore,
    scope: &ProjectScope,
    schedule: &Schedule,
    claim_id: String,
) -> Result<(), PortError> {
    let fire = Fire {
        schedule_id: schedule.id.clone(),
        claim_id: claim_id.clone(),
        scheduled_fire_at: SLOT,
        trigger_kind: TriggerKind::Manual,
    };
    let trigger = Trigger {
        id: claim_id.clone(),
        claim_id,
        schedule_id: schedule.id.clone(),
        org: scope.org.clone(),
        project: scope.project,
        run_id: None,
        scheduled_fire_at: SLOT,
        actual_fire_at: SLOT,
        outcome: TriggerOutcome::Pending,
        error: None,
        trigger_kind: Some(TriggerKind::Manual),
        parent_trigger_id: None,
        metadata: None,
    };
    store.enqueue_manual(scope, schedule, &fire, &trigger, SLOT).await
}

#[sqlx::test(migrations = false)]
async fn recreated_schedule_same_slot_uses_distinct_run_identity(pool: PgPool) -> TestResult {
    let store = setup(&pool).await?;
    let scope = scope(1);
    let id = "schedule_recreated";
    insert(&store, &scope, id, SLOT).await?;
    assert_eq!(store.enqueue_due(&scope, SLOT, 10).await?, 1);
    let first = claim(&store, &scope, SLOT).await?;
    finish(&store, &scope, &first.trigger, SLOT).await?;
    assert!(store.delete(&scope, id).await?);
    insert(&store, &scope, id, SLOT).await?;
    assert_eq!(store.enqueue_due(&scope, SLOT, 10).await?, 1);
    let second = claim(&store, &scope, SLOT).await?;
    assert_eq!(first.fire.scheduled_fire_at, second.fire.scheduled_fire_at);
    assert_ne!(first.fire.claim_id, second.fire.claim_id);
    finish(&store, &scope, &second.trigger, SLOT).await?;
    let runs: Vec<String> = sqlx::query_scalar(
        "SELECT run_id FROM public.scarlett_schedule_triggers WHERE schedule_id=$1 ORDER BY run_id",
    )
    .bind(physical_id(&scope, id)).fetch_all(&pool).await?;
    assert_eq!(runs.len(), 2);
    assert!(runs.contains(&first.fire.claim_id));
    assert!(runs.contains(&second.fire.claim_id));
    let visible = history(&store, &scope, id).await?;
    assert_eq!(visible.len(), 1);
    assert_eq!(visible[0].run_id.as_deref(), Some(second.fire.claim_id.as_str()));
    Ok(())
}

#[sqlx::test(migrations = false)]
async fn corrupt_cron_records_failure_without_rolling_back_healthy_due_rows(pool: PgPool) -> TestResult {
    let store = setup(&pool).await?;
    let scope = scope(1);
    let bad = "schedule_bad_cron";
    let good = "schedule_good";
    insert(&store, &scope, bad, SLOT - 1).await?;
    insert(&store, &scope, good, SLOT).await?;
    sqlx::query("UPDATE public.scarlett_schedules SET cron='invalid' WHERE id=$1")
        .bind(physical_id(&scope, bad)).execute(&pool).await?;
    assert_eq!(store.enqueue_due(&scope, SLOT, 10).await?, 1);
    let schedule = store.get(&scope, bad).await?.ok_or("missing schedule")?;
    assert_eq!(schedule.status, Status::Completed);
    assert_eq!(schedule.last_fire_at, Some(SLOT - 1));
    let triggers = history(&store, &scope, bad).await?;
    assert_eq!(triggers.len(), 1);
    assert_eq!(triggers[0].outcome, TriggerOutcome::Failed);
    assert!(triggers[0].error.as_deref().ok_or("missing trigger failure detail")?.contains("Invalid stored recurrence"));
    assert_eq!(claim(&store, &scope, SLOT).await?.fire.schedule_id, good);
    assert_eq!(store.enqueue_due(&scope, SLOT, 10).await?, 0);
    Ok(())
}

#[sqlx::test(migrations = false)]
async fn expired_schedule_does_not_fire_overdue_slot(pool: PgPool) -> TestResult {
    let store = setup(&pool).await?;
    let scope = scope(1);
    let expired = "schedule_expired";
    let boundary = "schedule_boundary";
    for (id, slot, end) in [(expired, SLOT - 2, SLOT - 1), (boundary, SLOT, SLOT)] {
        let mut schedule = workflow_schedule(id, scope.project, 0);
        schedule.next_fire_at = slot;
        schedule.end_at = Some(end);
        store.insert(&scope, schedule).await?;
    }
    assert_eq!(store.enqueue_due(&scope, SLOT, 10).await?, 1);
    let schedule = store.get(&scope, expired).await?.ok_or("missing schedule")?;
    assert_eq!(schedule.status, Status::Completed);
    assert_eq!(schedule.last_fire_at, None);
    assert!(history(&store, &scope, expired).await?.is_empty());
    assert_eq!(claim(&store, &scope, SLOT).await?.fire.schedule_id, boundary);
    Ok(())
}

#[sqlx::test(migrations = false)]
async fn delete_cancels_pending_but_running_can_settle_after_recreation(pool: PgPool) -> TestResult {
    let store = setup(&pool).await?;
    let scope = scope(1);
    let id = "schedule_deleted";
    insert(&store, &scope, id, SLOT).await?;
    store.enqueue_due(&scope, SLOT, 10).await?;
    let running = claim(&store, &scope, SLOT).await?;
    let current = store.get(&scope, id).await?.ok_or("missing schedule")?;
    manual(&store, &scope, &current, "never-dispatch".to_owned()).await?;
    assert!(store.delete(&scope, id).await?);
    let visible = history(&store, &scope, id).await?;
    assert_eq!(visible, vec![running.trigger.clone()]);
    assert!(matches!(store.list_triggers_for_schedule(&scope, &current, &TriggerFilter::default()).await, Err(PortError::NotFound(_))));
    let replacement = insert(&store, &scope, id, SLOT + 60_000).await?;
    assert!(matches!(store.list_triggers_for_schedule(&scope, &current, &TriggerFilter::default()).await, Err(PortError::NotFound(_))));
    let renewed = store.renew_pending(&scope, &running.trigger, SLOT + 1).await?.ok_or("missing renewed trigger")?;
    assert!(store.take_pending(&scope, SLOT + RECOVERY_LEASE_MS, None).await?.is_none());
    finish(&store, &scope, &renewed, SLOT + RECOVERY_LEASE_MS).await?;
    let settled: (String, String) = sqlx::query_as(
        "SELECT run_id,outcome FROM public.scarlett_schedule_triggers WHERE id=$1",
    )
    .bind(physical_id(&scope, &running.trigger.id)).fetch_one(&pool).await?;
    assert_eq!(settled, (running.fire.claim_id, "published".to_owned()));
    assert!(history(&store, &scope, id).await?.is_empty());
    assert_eq!(store.get(&scope, id).await?, Some(replacement));
    Ok(())
}

#[sqlx::test(migrations = false)]
async fn owner_capacity_serializes_manual_and_due_admission_across_projects(pool: PgPool) -> TestResult {
    let store = setup(&pool).await?;
    let a = scope(1);
    let b = scope(2);
    let manual_schedule = insert(&store, &a, "schedule_manual", SLOT + 60_000).await?;
    let due_schedule = insert(&store, &b, "schedule_due", SLOT).await?;
    for number in 0..31 {
        manual(&store, &a, &manual_schedule, format!("manual-{number}")).await?;
    }
    let running = claim(&store, &a, SLOT).await?;
    let (manual_result, due_result) = tokio::join!(
        manual(&store, &a, &manual_schedule, "manual-contender".to_owned()),
        store.enqueue_due(&b, SLOT, 10),
    );
    let due = due_result?;
    assert!(matches!((&manual_result, due), (Ok(()), 0) | (Err(PortError::Capacity(_)), 1)));
    let outstanding: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.scarlett_schedule_triggers
         WHERE org_id=$1 AND owner_user_id=$2 AND outcome IN ('pending','running')",
    )
    .bind(&a.org).bind(USER).fetch_one(&pool).await?;
    assert_eq!(outstanding, 32);
    let due_history = history(&store, &b, &due_schedule.id).await?;
    assert_eq!(due_history.len(), 1);
    assert_eq!(due_history[0].outcome, if due == 0 { TriggerOutcome::Failed } else { TriggerOutcome::Pending });
    finish(&store, &a, &running.trigger, SLOT + 1).await?;
    manual(&store, &a, &manual_schedule, "manual-released".to_owned()).await?;
    Ok(())
}

#[sqlx::test(migrations = false)]
async fn corrupt_target_and_failed_claim_do_not_starve_next_trigger(pool: PgPool) -> TestResult {
    let store = setup(&pool).await?;
    let scope = scope(1);
    let corrupt = "schedule_bad_target";
    let rejected = "schedule_claim_failure";
    let healthy = "schedule_healthy";
    for (id, slot) in [(corrupt, SLOT), (rejected, SLOT + 1), (healthy, SLOT + 2)] {
        insert(&store, &scope, id, slot).await?;
        assert_eq!(store.enqueue_due(&scope, slot, 10).await?, 1);
    }
    sqlx::query("UPDATE public.scarlett_schedules SET target=$2 WHERE id=$1")
        .bind(physical_id(&scope, corrupt)).bind(serde_json::json!({"type":"unsupported"})).execute(&pool).await?;
    sqlx::query(
        "ALTER TABLE public.scarlett_schedule_triggers ADD CHECK
         (outcome <> 'running' OR schedule_id NOT LIKE '%:schedule_claim_failure') NOT VALID",
    ).execute(&pool).await?;
    let pending = claim(&store, &scope, SLOT + 2).await?;
    assert_eq!(pending.fire.schedule_id, healthy);
    finish(&store, &scope, &pending.trigger, SLOT + 2).await?;
    let corrupt_history = history(&store, &scope, corrupt).await?;
    assert_eq!(corrupt_history[0].outcome, TriggerOutcome::Failed);
    assert!(corrupt_history[0].error.as_deref().ok_or("missing trigger failure detail")?.contains("unknown schedule target type"));
    assert_eq!(history(&store, &scope, rejected).await?[0].outcome, TriggerOutcome::Pending);
    assert_eq!(history(&store, &scope, healthy).await?[0].outcome, TriggerOutcome::Published);
    Ok(())
}
