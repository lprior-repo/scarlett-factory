use std::sync::{Arc, atomic::{AtomicI64, AtomicU64, Ordering}};

use async_trait::async_trait;

#[path = "support/project.rs"]
mod project;
#[path = "support/schedule_fixtures.rs"]
mod schedule_fixtures;
use project::*;
use schedule_fixtures::*;
use scarlett_schedules::{postgres::PostgresStore, *};
use sqlx::PgPool;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[derive(Clone)]
struct FixedClock(i64);
impl Clock for FixedClock {
    fn now_ms(&self) -> i64 {
        self.0
    }
}

#[derive(Clone, Default)]
struct SequentialIds(Arc<AtomicU64>);
impl Ids for SequentialIds {
    fn new_id(&self, prefix: &str) -> String {
        let value = self.0.fetch_add(1, Ordering::SeqCst) + 1;
        format!("{prefix}{value}")
    }
}

#[derive(Clone, Default)]
struct AllowCatalog;
#[async_trait]
impl TargetCatalog for AllowCatalog {
    async fn require(
        &self,
        _scope: &ProjectScope,
        _principal: &Principal,
        _kind: TargetKind,
        _id: &str,
    ) -> Result<(), PortError> {
        Ok(())
    }
    async fn authorize(
        &self,
        _scope: &ProjectScope,
        _principal: &Principal,
        _kind: TargetKind,
        _id: &str,
        _access: TargetAccess,
    ) -> Result<bool, PortError> {
        Ok(true)
    }
}

#[derive(Clone, Default)]
struct NoRuns;
#[async_trait]
impl RunSummaries for NoRuns {
    async fn get(
        &self,
        _scope: &ProjectScope,
        _workflow_id: &str,
        _run_id: &str,
    ) -> Result<Option<RunSummary>, PortError> {
        Ok(None)
    }
}

struct PublishingScheduler;

#[async_trait::async_trait]
impl Scheduler for PublishingScheduler {
    async fn fire(&self, _: &ProjectScope, _: &Schedule, fire: &Fire) -> Result<FireOutcome, PortError> {
        Ok(FireOutcome {
            run_id: Some(fire.claim_id.clone()),
            outcome: TriggerOutcome::Published,
            error: None,
        })
    }
}

fn schedules(store: &PostgresStore, clock: i64) -> ScheduleService {
    ScheduleService::new(
        Arc::new(store.clone()),
        Arc::new(PublishingScheduler),
        Arc::new(AllowCatalog),
        Arc::new(NoRuns),
        Arc::new(FixedClock(clock)),
        Arc::new(SequentialIds::default()),
    )
}

#[sqlx::test(migrations = false)]
async fn foreign_project_schedule_is_not_found(pool: PgPool) -> TestResult {
    let store = setup(&pool).await?;
    let service = schedules(&store, 1_000);
    store
        .insert(
            &scope(1),
            workflow_schedule("schedule_a", scope(1).project, 1_000),
        )
        .await?;
    let result = service
        .get(&principal(), &scope(2), "schedule_a")
        .await;
    assert!(matches!(&result, Err(PortError::NotFound(_))), "{result:?}");
    assert!(
        service
            .list(&principal(), &scope(2), &ScheduleFilter::default())
            .await?
            .schedules
            .is_empty()
    );
    Ok(())
}

#[sqlx::test(migrations = false)]
async fn duplicate_caller_id_is_conflict(pool: PgPool) -> TestResult {
    let store = setup(&pool).await?;
    let service = schedules(&store, 1_000);
    let schedule = workflow_schedule("schedule_a", scope(1).project, 1_000);
    let request = CreateSchedule {
        id: Some("My Check".to_owned()),
        target: schedule.target.clone(),
        timing: schedule.timing.clone(),
        end_at: None,
        timezone: None,
        metadata: None,
    };
    let created = service
        .create(&principal(), &scope(1), request.clone())
        .await?;
    assert_eq!(created.id, "schedule_my-check");
    let result = service
        .create(&principal(), &scope(1), request)
        .await;
    assert!(matches!(&result, Err(PortError::Conflict(_))), "{result:?}");
    Ok(())
}

#[sqlx::test(migrations = false)]
async fn update_rejects_changing_cadence_kind(pool: PgPool) -> TestResult {
    let store = setup(&pool).await?;
    let service = schedules(&store, 1_000);
    store
        .insert(
            &scope(1),
            workflow_schedule("schedule_a", scope(1).project, 1_000),
        )
        .await?;
    let result = service
        .update(
            &principal(),
            &scope(1),
            "schedule_a",
            UpdateSchedule {
                run_at: Some(5_000),
                ..UpdateSchedule::default()
            },
        )
        .await;
    assert!(
        matches!(&result, Err(PortError::Invalid(message)) if message.contains("`runAt` can only be set on a one-off schedule.")), "{result:?}"
    );
    Ok(())
}

#[sqlx::test(migrations = false)]
async fn completed_schedule_reactivates_only_with_timing_change(pool: PgPool) -> TestResult {
    let store = setup(&pool).await?;
    let service = schedules(&store, 1_000);
    let mut schedule = workflow_schedule("schedule_a", scope(1).project, 1_000);
    schedule.status = Status::Completed;
    store.insert(&scope(1), schedule).await?;
    let result = service
        .update(
            &principal(),
            &scope(1),
            "schedule_a",
            UpdateSchedule {
                status: Some(Status::Active),
                ..UpdateSchedule::default()
            },
        )
        .await;
    assert!(
        matches!(&result, Err(PortError::Conflict(message)) if message == "schedules.resume: schedule \"schedule_a\" is completed and can no longer be resumed."), "{result:?}"
    );
    let updated = service
        .update(
            &principal(),
            &scope(1),
            "schedule_a",
            UpdateSchedule {
                cron: Some("0 10 * * *".to_owned()),
                ..UpdateSchedule::default()
            },
        )
        .await?;
    assert_eq!(updated.status, Status::Active);
    assert!(updated.next_fire_at > 1_000);
    Ok(())
}

#[sqlx::test(migrations = false)]
async fn one_tick_records_one_trigger_and_settles_once(pool: PgPool) -> TestResult {
    let store = setup(&pool).await?;
    let service = schedules(&store, 10_000);
    let mut schedule = workflow_schedule("schedule_a", scope(1).project, 1_000);
    schedule.next_fire_at = 9_000;
    store.insert(&scope(1), schedule).await?;
    assert_eq!(service.dispatch_due(&scope(1)).await?, 1);
    assert_eq!(service.dispatch_due(&scope(1)).await?, 0);
    let triggers = store
        .list_triggers(&scope(1), "schedule_a", &TriggerFilter::default())
        .await?;
    assert_eq!(triggers.len(), 1);
    assert_eq!(triggers[0].scheduled_fire_at, 9_000);
    Ok(())
}

struct SlowScheduler {
    started: std::sync::Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
    release: Arc<tokio::sync::Notify>,
}

#[async_trait::async_trait]
impl Scheduler for SlowScheduler {
    async fn fire(
        &self,
        _scope: &ProjectScope,
        _schedule: &Schedule,
        fire: &Fire,
    ) -> Result<FireOutcome, PortError> {
        let started = self.started.lock().map_err(|err| PortError::Conflict(err.to_string()))?
            .take().ok_or_else(|| PortError::Conflict("fire started twice".into()))?;
        started.send(()).map_err(|()| PortError::Conflict("start receiver dropped".into()))?;
        self.release.notified().await;
        Ok(FireOutcome {
            run_id: Some(fire.claim_id.clone()),
            outcome: TriggerOutcome::Published,
            error: None,
        })
    }
}

#[derive(Clone)]
struct TestClock(Arc<AtomicI64>);

impl Clock for TestClock {
    fn now_ms(&self) -> i64 {
        self.0.load(Ordering::SeqCst)
    }
}

#[sqlx::test(migrations = false)]
async fn slow_fire_renews_its_lease_and_settles_after_recovery_deadline(pool: PgPool) -> TestResult {
    let store = setup(&pool).await?;
    let (started, running) = tokio::sync::oneshot::channel();
    let release = Arc::new(tokio::sync::Notify::new());
    let clock = TestClock(Arc::new(AtomicI64::new(10_000)));
    let service = Arc::new(ScheduleService::new(
        Arc::new(store.clone()),
        Arc::new(SlowScheduler {
            started: std::sync::Mutex::new(Some(started)),
            release: Arc::clone(&release),
        }),
        Arc::new(AllowCatalog),
        Arc::new(NoRuns),
        Arc::new(clock.clone()),
        Arc::new(SequentialIds::default()),
    ));
    let mut schedule = workflow_schedule("schedule_a", scope(1).project, 1_000);
    schedule.next_fire_at = 9_000;
    store.insert(&scope(1), schedule).await?;
    let pending = service.claim_next(&scope(1), None).await?.ok_or("expected pending fire")?;
    let fire = tokio::spawn({
        let service = Arc::clone(&service);
        let scope = scope(1);
        async move { service.execute_pending(&scope, pending).await }
    });
    tokio::time::timeout(std::time::Duration::from_secs(2), running).await??;
    let step = RECOVERY_LEASE_MS / 3;
    for renewal in 1..=4_i64 {
        let now = 10_000 + renewal * step;
        clock.0.store(now, Ordering::SeqCst);
        tokio::time::pause();
        tokio::time::advance(std::time::Duration::from_millis(u64::try_from(step)?)).await;
        tokio::time::resume();
        lease_reached(&store, now).await?;
    }
    assert!(!fire.is_finished());
    let renewed = 10_000 + 4 * step;
    let stolen = store.take_pending(&scope(1), renewed + RECOVERY_LEASE_MS - 1, None).await?;
    assert!(stolen.is_none(), "renewed fire must not be recoverable");
    release.notify_one();
    assert!(fire.await??);
    let triggers = store
        .list_triggers(&scope(1), "schedule_a", &TriggerFilter::default())
        .await?;
    assert_eq!(triggers.len(), 1);
    assert_eq!(triggers[0].outcome, TriggerOutcome::Published);
    Ok(())
}

async fn lease_reached(store: &PostgresStore, expected: i64) -> TestResult {
    for _ in 0..200 {
        let triggers = store
            .list_triggers(&scope(1), "schedule_a", &TriggerFilter::default())
            .await?;
        if triggers
            .first()
            .is_some_and(|trigger| trigger.actual_fire_at == expected)
        {
            return Ok(());
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    Err(format!("running fire did not renew its lease to {expected}").into())
}

#[sqlx::test(migrations = false)]
async fn stolen_fire_cannot_settle_over_its_new_owner(pool: PgPool) -> TestResult {
    let store = setup(&pool).await?;
    let (started, running) = tokio::sync::oneshot::channel();
    let release = Arc::new(tokio::sync::Notify::new());
    let clock = TestClock(Arc::new(AtomicI64::new(10_000)));
    let service = Arc::new(ScheduleService::new(
        Arc::new(store.clone()),
        Arc::new(SlowScheduler {
            started: std::sync::Mutex::new(Some(started)),
            release: Arc::clone(&release),
        }),
        Arc::new(AllowCatalog),
        Arc::new(NoRuns),
        Arc::new(clock.clone()),
        Arc::new(SequentialIds::default()),
    ));
    let mut schedule = workflow_schedule("schedule_a", scope(1).project, 1_000);
    schedule.next_fire_at = 9_000;
    store.insert(&scope(1), schedule).await?;
    let pending = service.claim_next(&scope(1), None).await?.ok_or("expected pending fire")?;
    let fire = tokio::spawn({
        let service = Arc::clone(&service);
        let scope = scope(1);
        async move { service.execute_pending(&scope, pending).await }
    });
    tokio::time::timeout(std::time::Duration::from_secs(2), running).await??;
    let stolen_at = 10_000 + RECOVERY_LEASE_MS + 1;
    clock.0.store(stolen_at, Ordering::SeqCst);
    let stolen = store
        .take_pending(&scope(1), stolen_at, None)
        .await?;
    assert!(stolen.is_some(), "expired fire should be recoverable");
    release.notify_one();
    assert!(!fire.await??);
    let triggers = store
        .list_triggers(&scope(1), "schedule_a", &TriggerFilter::default())
        .await?;
    assert_eq!(triggers.len(), 1);
    assert_eq!(triggers[0].outcome, TriggerOutcome::Running);
    assert_eq!(triggers[0].actual_fire_at, stolen_at);
    Ok(())
}

#[sqlx::test(migrations = false)]
async fn concurrent_dispatch_fires_one_occurrence_once(pool: PgPool) -> TestResult {
    let store = setup(&pool).await?;
    let first = schedules(&store, 10_000);
    let second = schedules(&store, 10_000);
    let mut schedule = workflow_schedule("schedule_a", scope(1).project, 1_000);
    schedule.next_fire_at = 9_000;
    store.insert(&scope(1), schedule).await?;
    let project = scope(1);
    let (left, right) = tokio::join!(
        first.dispatch_due(&project),
        second.dispatch_due(&project)
    );
    assert_eq!(left? + right?, 1);
    let triggers = store
        .list_triggers(&scope(1), "schedule_a", &TriggerFilter::default())
        .await?;
    assert_eq!(triggers.len(), 1);
    assert_eq!(triggers[0].outcome, TriggerOutcome::Published);
    Ok(())
}

#[sqlx::test(migrations = false)]
async fn outage_skips_missed_occurrences_and_fires_once(pool: PgPool) -> TestResult {
    let store = setup(&pool).await?;
    let service = schedules(&store, 10_000);
    let mut schedule = workflow_schedule("schedule_a", scope(1).project, 1_000);
    schedule.next_fire_at = 1_000;
    store.insert(&scope(1), schedule).await?;
    assert_eq!(service.dispatch_due(&scope(1)).await?, 1);
    let triggers = store
        .list_triggers(&scope(1), "schedule_a", &TriggerFilter::default())
        .await?;
    assert_eq!(triggers.len(), 1);
    assert_eq!(triggers[0].scheduled_fire_at, 1_000);
    let stored = scarlett_schedules::ScheduleStore::get(&store, &scope(1), "schedule_a")
        .await?
        .ok_or("missing schedule_a")?;
    assert!(stored.next_fire_at > 10_000);
    assert_eq!(service.dispatch_due(&scope(1)).await?, 0);
    Ok(())
}

#[sqlx::test(migrations = false)]
async fn abandoned_occurrence_is_recovered_and_stale_worker_cannot_settle_it(pool: PgPool) -> TestResult {
    let store = setup(&pool).await?;
    let mut schedule = workflow_schedule("schedule_a", scope(1).project, 1_000);
    schedule.next_fire_at = 9_000;
    store.insert(&scope(1), schedule).await?;
    assert_eq!(store.enqueue_due(&scope(1), 10_000, 10).await?, 1);
    let abandoned = store
        .take_pending(&scope(1), 10_000, None)
        .await?
        .ok_or("expected pending fire")?;
    let recovered = store
        .take_pending(&scope(1), 10_000 + RECOVERY_LEASE_MS, None)
        .await?
        .ok_or("expected pending fire")?;
    assert_eq!(abandoned.fire.claim_id, recovered.fire.claim_id);
    let stale = store
        .finish_pending(
            &scope(1),
            &abandoned.trigger,
            FireOutcome {
                run_id: Some("stale".to_owned()),
                outcome: TriggerOutcome::Published,
                error: None,
            },
            10_000 + RECOVERY_LEASE_MS,
        )
        .await?;
    assert!(!stale);
    let settled = store
        .finish_pending(
            &scope(1),
            &recovered.trigger,
            FireOutcome {
                run_id: Some("recovered".to_owned()),
                outcome: TriggerOutcome::Published,
                error: None,
            },
            10_000 + RECOVERY_LEASE_MS,
        )
        .await?;
    assert!(settled);
    let triggers = store
        .list_triggers(&scope(1), "schedule_a", &TriggerFilter::default())
        .await?;
    assert_eq!(triggers.len(), 1);
    assert_eq!(triggers[0].run_id.as_deref(), Some("recovered"));
    Ok(())
}

#[sqlx::test(migrations = false)]
async fn abandoned_agent_occurrence_is_failed_without_replay(pool: PgPool) -> TestResult {
    use scarlett_schedules::domain::{AgentTarget, Target};
    let store = setup(&pool).await?;
    let mut schedule = workflow_schedule("agent_a", scope(1).project, 1_000);
    schedule.target = Target::Agent(AgentTarget {
        agent_id: "agent-a".into(), prompt: "hello".into(), name: None,
        thread_id: None, resource_id: None, signal_type: None, tag_name: None,
        attributes: None, if_active: None, if_idle: None, provider_options: None,
    });
    schedule.next_fire_at = 9_000;
    store.insert(&scope(1), schedule).await?;
    assert_eq!(store.enqueue_due(&scope(1), 10_000, 10).await?, 1);
    let abandoned = store.take_pending(&scope(1), 10_000, None).await?.ok_or("expected pending fire")?;
    assert!(store.take_pending(&scope(1), 10_000 + RECOVERY_LEASE_MS, None).await?.is_none());
    assert!(!store.finish_pending(&scope(1), &abandoned.trigger, FireOutcome {
        run_id: Some("late".into()), outcome: TriggerOutcome::Succeeded, error: None,
    }, 10_000 + RECOVERY_LEASE_MS).await?);
    let triggers = store.list_triggers(&scope(1), "agent_a", &TriggerFilter::default()).await?;
    assert_eq!(triggers.len(), 1);
    assert_eq!(triggers[0].outcome, TriggerOutcome::Failed);
    assert_eq!(triggers[0].error.as_deref(), Some("Scheduled agent worker stopped; provider outcome is unknown"));
    assert!(triggers[0].run_id.is_none());
    Ok(())
}

#[sqlx::test(migrations = false)]
async fn stale_update_conflicts_and_pause_preserves_claim(pool: PgPool) -> TestResult {
    let store = setup(&pool).await?;
    let service = schedules(&store, 1_000);
    let mut schedule = workflow_schedule("schedule_a", scope(1).project, 1_000);
    schedule.claim_id = Some("claim".to_owned());
    schedule.claimed_at = Some(900);
    store.insert(&scope(1), schedule).await?;
    let current = scarlett_schedules::ScheduleStore::get(&store, &scope(1), "schedule_a")
        .await?
        .ok_or("missing schedule_a")?;
    let mut next = current.clone();
    next.updated_at = 2_000;
    next.metadata = Some(serde_json::json!({"revision": 1}));
    store.update(&scope(1), &current, next).await?;
    let mut stale = current.clone();
    stale.metadata = Some(serde_json::json!({"revision": 2}));
    let result = store.update(&scope(1), &current, stale).await;
    assert!(matches!(&result, Err(PortError::Conflict(_))), "{result:?}");
    let (paused, _) = service
        .pause(&principal(), &scope(1), "schedule_a")
        .await?;
    assert_eq!(paused.status, Status::Paused);
    assert_eq!(paused.claim_id.as_deref(), Some("claim"));
    assert_eq!(paused.claimed_at, Some(900));
    let patched = service
        .update(
            &principal(),
            &scope(1),
            "schedule_a",
            UpdateSchedule {
                metadata: Some(serde_json::json!({"revision": 3})),
                ..UpdateSchedule::default()
            },
        )
        .await?;
    assert_eq!(patched.next_fire_at, current.next_fire_at);
    assert_eq!(patched.claim_id.as_deref(), Some("claim"));
    assert_eq!(patched.target, current.target);
    Ok(())
}

#[sqlx::test(migrations = false)]
async fn manual_workflow_run_does_not_advance_cadence(pool: PgPool) -> TestResult {
    let store = setup(&pool).await?;
    let service = schedules(&store, 5_000);
    let schedule = workflow_schedule("schedule_a", scope(1).project, 1_000);
    let next = schedule.next_fire_at;
    store.insert(&scope(1), schedule).await?;
    let fire = service
        .run(&principal(), &scope(1), "schedule_a")
        .await?;
    assert_eq!(
        scarlett_schedules::ScheduleStore::get(&store, &scope(1), "schedule_a")
            .await?
            .ok_or("missing schedule_a")?
            .next_fire_at,
        next
    );
    let triggers = store.list_triggers(&scope(1), "schedule_a", &TriggerFilter::default()).await?;
    assert_eq!(triggers.len(), 1);
    assert_eq!(triggers[0].claim_id, fire.claim_id);
    assert_eq!(triggers[0].trigger_kind, Some(TriggerKind::Manual));
    assert_eq!(triggers[0].outcome, TriggerOutcome::Published);
    Ok(())
}
