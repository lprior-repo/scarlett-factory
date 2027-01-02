use std::sync::Arc;

use scarlett_schedules::memory::*;
use scarlett_schedules::ports::*;
use scarlett_schedules::service::ScheduleService;
use scarlett_schedules::tasks::BackgroundTaskService;
use scarlett_schedules::{
    BackgroundStatus, CreateSchedule, Schedule, ScheduleFilter, Status, TriggerFilter, TriggerOutcome, UpdateSchedule,
};

fn schedules(store: &MemoryStore, clock: i64) -> ScheduleService {
    ScheduleService::new(
        Arc::new(store.clone()),
        Arc::new(MemoryScheduler {
            store: store.clone(),
        }),
        Arc::new(AllowCatalog),
        Arc::new(NoRuns),
        Arc::new(FixedClock(clock)),
        Arc::new(SequentialIds::default()),
    )
}

#[tokio::test]
async fn foreign_project_schedule_is_not_found() {
    let store = MemoryStore::default();
    let service = schedules(&store, 1_000);
    store
        .insert(
            &scope(1),
            workflow_schedule("schedule_a", scope(1).project, 1_000),
        )
        .await
        .unwrap();
    let error = service
        .get(&principal(), &scope(2), "schedule_a")
        .await
        .unwrap_err();
    assert!(matches!(error, PortError::NotFound(_)));
    assert!(
        service
            .list(&principal(), &scope(2), &ScheduleFilter::default())
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn duplicate_caller_id_is_conflict() {
    let store = MemoryStore::default();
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
        .await
        .unwrap();
    assert_eq!(created.id, "schedule_my-check");
    let error = service
        .create(&principal(), &scope(1), request)
        .await
        .unwrap_err();
    assert!(matches!(error, PortError::Conflict(_)));
}

#[tokio::test]
async fn update_rejects_changing_cadence_kind() {
    let store = MemoryStore::default();
    let service = schedules(&store, 1_000);
    store
        .insert(
            &scope(1),
            workflow_schedule("schedule_a", scope(1).project, 1_000),
        )
        .await
        .unwrap();
    let error = service
        .update(
            &principal(),
            &scope(1),
            "schedule_a",
            UpdateSchedule {
                run_at: Some(5_000),
                ..UpdateSchedule::default()
            },
        )
        .await
        .unwrap_err();
    assert!(
        matches!(error, PortError::Invalid(message) if message.contains("`runAt` can only be set on a one-off schedule."))
    );
}

#[tokio::test]
async fn completed_schedule_reactivates_only_with_timing_change() {
    let store = MemoryStore::default();
    let service = schedules(&store, 1_000);
    let mut schedule = workflow_schedule("schedule_a", scope(1).project, 1_000);
    schedule.status = Status::Completed;
    store.insert(&scope(1), schedule).await.unwrap();
    let error = service
        .update(
            &principal(),
            &scope(1),
            "schedule_a",
            UpdateSchedule {
                status: Some(Status::Active),
                ..UpdateSchedule::default()
            },
        )
        .await
        .unwrap_err();
    assert!(
        matches!(error, PortError::Conflict(message) if message == "schedules.resume: schedule \"schedule_a\" is completed and can no longer be resumed.")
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
        .await
        .unwrap();
    assert_eq!(updated.status, Status::Active);
    assert!(updated.next_fire_at > 1_000);
}

#[tokio::test]
async fn one_tick_records_one_trigger_and_settles_once() {
    let store = MemoryStore::default();
    let service = schedules(&store, 10_000);
    let mut schedule = workflow_schedule("schedule_a", scope(1).project, 1_000);
    schedule.next_fire_at = 9_000;
    store.insert(&scope(1), schedule).await.unwrap();
    assert_eq!(service.dispatch_due(&scope(1)).await.unwrap(), 1);
    assert_eq!(service.dispatch_due(&scope(1)).await.unwrap(), 0);
    let triggers = store
        .list_triggers(&scope(1), "schedule_a", &TriggerFilter::default())
        .await
        .unwrap();
    assert_eq!(triggers.len(), 1);
    assert_eq!(triggers[0].scheduled_fire_at, 9_000);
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
        if let Some(started) = self.started.lock().unwrap().take() {
            let _ = started.send(());
        }
        self.release.notified().await;
        Ok(FireOutcome {
            run_id: Some(fire.claim_id.clone()),
            outcome: TriggerOutcome::Published,
            error: None,
        })
    }
}

#[derive(Clone)]
struct TestClock(Arc<std::sync::Mutex<i64>>);

impl Clock for TestClock {
    fn now_ms(&self) -> i64 {
        *self.0.lock().unwrap()
    }
}

#[tokio::test(start_paused = true)]
async fn slow_fire_renews_its_lease_and_settles_after_recovery_deadline() {
    let store = MemoryStore::default();
    let (started, running) = tokio::sync::oneshot::channel();
    let release = Arc::new(tokio::sync::Notify::new());
    let clock = TestClock(Arc::new(std::sync::Mutex::new(10_000)));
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
    store.insert(&scope(1), schedule).await.unwrap();
    let pending = service.claim_next(&scope(1), None).await.unwrap().unwrap();
    let fire = tokio::spawn({
        let service = Arc::clone(&service);
        let scope = scope(1);
        async move { service.execute_pending(&scope, pending).await }
    });
    running.await.unwrap();
    let step = RECOVERY_LEASE_MS / 3;
    for renewal in 1..=4_i64 {
        let now = 10_000 + renewal * step;
        *clock.0.lock().unwrap() = now;
        tokio::time::advance(std::time::Duration::from_millis(
            u64::try_from(step).unwrap(),
        ))
        .await;
        lease_reached(&store, now).await;
    }
    assert!(!fire.is_finished());
    let stolen = store.take_pending(&scope(1), 250_000, None).await.unwrap();
    assert!(stolen.is_none(), "renewed fire must not be recoverable");
    release.notify_one();
    assert!(fire.await.unwrap().unwrap());
    let triggers = store
        .list_triggers(&scope(1), "schedule_a", &TriggerFilter::default())
        .await
        .unwrap();
    assert_eq!(triggers.len(), 1);
    assert_eq!(triggers[0].outcome, TriggerOutcome::Published);
}

async fn lease_reached(store: &MemoryStore, expected: i64) {
    for _ in 0..16 {
        let triggers = store
            .list_triggers(&scope(1), "schedule_a", &TriggerFilter::default())
            .await
            .unwrap();
        if triggers
            .first()
            .is_some_and(|trigger| trigger.actual_fire_at == expected)
        {
            return;
        }
        tokio::task::yield_now().await;
    }
    panic!("running fire did not renew its lease to {expected}");
}

#[tokio::test(start_paused = true)]
async fn stolen_fire_cannot_settle_over_its_new_owner() {
    let store = MemoryStore::default();
    let (started, running) = tokio::sync::oneshot::channel();
    let release = Arc::new(tokio::sync::Notify::new());
    let clock = TestClock(Arc::new(std::sync::Mutex::new(10_000)));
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
    store.insert(&scope(1), schedule).await.unwrap();
    let pending = service.claim_next(&scope(1), None).await.unwrap().unwrap();
    let fire = tokio::spawn({
        let service = Arc::clone(&service);
        let scope = scope(1);
        async move { service.execute_pending(&scope, pending).await }
    });
    running.await.unwrap();
    let stolen_at = 10_000 + RECOVERY_LEASE_MS + 1;
    *clock.0.lock().unwrap() = stolen_at;
    let stolen = store
        .take_pending(&scope(1), stolen_at, None)
        .await
        .unwrap();
    assert!(stolen.is_some(), "expired fire should be recoverable");
    release.notify_one();
    assert!(!fire.await.unwrap().unwrap());
    let triggers = store
        .list_triggers(&scope(1), "schedule_a", &TriggerFilter::default())
        .await
        .unwrap();
    assert_eq!(triggers.len(), 1);
    assert_eq!(triggers[0].outcome, TriggerOutcome::Running);
    assert_eq!(triggers[0].actual_fire_at, stolen_at);
}

#[tokio::test]
async fn concurrent_dispatch_fires_one_occurrence_once() {
    let store = MemoryStore::default();
    let first = schedules(&store, 10_000);
    let second = schedules(&store, 10_000);
    let mut schedule = workflow_schedule("schedule_a", scope(1).project, 1_000);
    schedule.next_fire_at = 9_000;
    store.insert(&scope(1), schedule).await.unwrap();
    let project = scope(1);
    let (left, right) = tokio::join!(
        first.dispatch_due(&project),
        second.dispatch_due(&project)
    );
    assert_eq!(left.unwrap() + right.unwrap(), 1);
    assert_eq!(store.state.lock().unwrap().fires.len(), 1);
    let triggers = store
        .list_triggers(&scope(1), "schedule_a", &TriggerFilter::default())
        .await
        .unwrap();
    assert_eq!(triggers.len(), 1);
    assert_eq!(triggers[0].outcome, TriggerOutcome::Published);
}

#[tokio::test]
async fn outage_skips_missed_occurrences_and_fires_once() {
    let store = MemoryStore::default();
    let service = schedules(&store, 10_000);
    let mut schedule = workflow_schedule("schedule_a", scope(1).project, 1_000);
    schedule.next_fire_at = 1_000;
    store.insert(&scope(1), schedule).await.unwrap();
    assert_eq!(service.dispatch_due(&scope(1)).await.unwrap(), 1);
    let triggers = store
        .list_triggers(&scope(1), "schedule_a", &TriggerFilter::default())
        .await
        .unwrap();
    assert_eq!(triggers.len(), 1);
    assert_eq!(triggers[0].scheduled_fire_at, 1_000);
    let stored = scarlett_schedules::ScheduleStore::get(&store, &scope(1), "schedule_a")
        .await
        .unwrap()
        .unwrap();
    assert!(stored.next_fire_at > 10_000);
    assert_eq!(service.dispatch_due(&scope(1)).await.unwrap(), 0);
}

#[tokio::test]
async fn abandoned_occurrence_is_recovered_and_stale_worker_cannot_settle_it() {
    let store = MemoryStore::default();
    let mut schedule = workflow_schedule("schedule_a", scope(1).project, 1_000);
    schedule.next_fire_at = 9_000;
    store.insert(&scope(1), schedule).await.unwrap();
    assert_eq!(store.enqueue_due(&scope(1), 10_000, 10).await.unwrap(), 1);
    let abandoned = store
        .take_pending(&scope(1), 10_000, None)
        .await
        .unwrap()
        .unwrap();
    let recovered = store
        .take_pending(&scope(1), 10_000 + RECOVERY_LEASE_MS, None)
        .await
        .unwrap()
        .unwrap();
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
        .await
        .unwrap();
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
        .await
        .unwrap();
    assert!(settled);
    let triggers = store
        .list_triggers(&scope(1), "schedule_a", &TriggerFilter::default())
        .await
        .unwrap();
    assert_eq!(triggers.len(), 1);
    assert_eq!(triggers[0].run_id.as_deref(), Some("recovered"));
}

#[tokio::test]
async fn abandoned_agent_occurrence_is_failed_without_replay() {
    use scarlett_schedules::domain::{AgentTarget, Target};
    let store = MemoryStore::default();
    let mut schedule = workflow_schedule("agent_a", scope(1).project, 1_000);
    schedule.target = Target::Agent(AgentTarget {
        agent_id: "agent-a".into(), prompt: "hello".into(), name: None,
        thread_id: None, resource_id: None, signal_type: None, tag_name: None,
        attributes: None, if_active: None, if_idle: None, provider_options: None,
    });
    schedule.next_fire_at = 9_000;
    store.insert(&scope(1), schedule).await.unwrap();
    assert_eq!(store.enqueue_due(&scope(1), 10_000, 10).await.unwrap(), 1);
    let abandoned = store.take_pending(&scope(1), 10_000, None).await.unwrap().unwrap();
    assert!(store.take_pending(&scope(1), 10_000 + RECOVERY_LEASE_MS, None).await.unwrap().is_none());
    assert!(!store.finish_pending(&scope(1), &abandoned.trigger, FireOutcome {
        run_id: Some("late".into()), outcome: TriggerOutcome::Succeeded, error: None,
    }, 10_000 + RECOVERY_LEASE_MS).await.unwrap());
    let triggers = store.list_triggers(&scope(1), "agent_a", &TriggerFilter::default()).await.unwrap();
    assert_eq!(triggers.len(), 1);
    assert_eq!(triggers[0].outcome, TriggerOutcome::Failed);
    assert_eq!(triggers[0].error.as_deref(), Some("Scheduled agent worker stopped; provider outcome is unknown"));
    assert!(triggers[0].run_id.is_none());
}

#[tokio::test]
async fn stale_update_conflicts_and_pause_preserves_claim() {
    let store = MemoryStore::default();
    let service = schedules(&store, 1_000);
    let mut schedule = workflow_schedule("schedule_a", scope(1).project, 1_000);
    schedule.claim_id = Some("claim".to_owned());
    schedule.claimed_at = Some(900);
    store.insert(&scope(1), schedule).await.unwrap();
    let current = scarlett_schedules::ScheduleStore::get(&store, &scope(1), "schedule_a")
        .await
        .unwrap()
        .unwrap();
    let mut next = current.clone();
    next.updated_at = 2_000;
    next.metadata = Some(serde_json::json!({"revision": 1}));
    store.update(&scope(1), &current, next).await.unwrap();
    let mut stale = current.clone();
    stale.metadata = Some(serde_json::json!({"revision": 2}));
    let error = store.update(&scope(1), &current, stale).await.unwrap_err();
    assert!(matches!(error, PortError::Conflict(_)));
    let (paused, _) = service
        .pause(&principal(), &scope(1), "schedule_a")
        .await
        .unwrap();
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
        .await
        .unwrap();
    assert_eq!(patched.next_fire_at, current.next_fire_at);
    assert_eq!(patched.claim_id.as_deref(), Some("claim"));
    assert_eq!(patched.target, current.target);
}

#[tokio::test]
async fn manual_workflow_run_does_not_advance_cadence() {
    let store = MemoryStore::default();
    let service = schedules(&store, 5_000);
    let schedule = workflow_schedule("schedule_a", scope(1).project, 1_000);
    let next = schedule.next_fire_at;
    store.insert(&scope(1), schedule).await.unwrap();
    let fire = service
        .run(&principal(), &scope(1), "schedule_a")
        .await
        .unwrap();
    // claim_id is unique per manual run (project + schedule + fresh id); the exact
    // value is incidental. What matters is that it is scoped and non-empty.
    assert!(fire.claim_id.starts_with("sched_"));
    assert!(fire.claim_id.contains("schedule_a"));
    assert!(!fire.claim_id.is_empty());
    assert_eq!(
        scarlett_schedules::ScheduleStore::get(&store, &scope(1), "schedule_a")
            .await
            .unwrap()
            .unwrap()
            .next_fire_at,
        next
    );
    assert_eq!(
        store
            .list_triggers(&scope(1), "schedule_a", &TriggerFilter::default())
            .await
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test]
async fn resume_is_scoped_and_only_once() {
    let store = MemoryStore::default();
    store.state.lock().unwrap().tasks.insert(
        ("org".to_owned(), scope(1).project, "task".to_owned()),
        suspended_task("task", scope(1).project, None),
    );
    let runner = MemoryRunner::new(store.clone(), 50);
    let service = BackgroundTaskService::new(
        Arc::new(store.clone()),
        Arc::new(runner.clone()),
        Arc::new(MemoryEvents::default()),
    );
    let resumed = service
        .resume(
            &principal(),
            &scope(1),
            "task",
            serde_json::json!({"approve":true}),
            Some(2),
        )
        .await
        .unwrap();
    assert_eq!(resumed.status, BackgroundStatus::Running);
    assert_eq!(resumed.started_at, Some(50));
    assert_eq!(
        resumed.resume_data,
        Some(serde_json::json!({"approve":true}))
    );
    let publication = &runner.publications.lock().unwrap()[0];
    assert_eq!(publication["type"], "background-task-resumed");
    assert_eq!(publication["payload"]["taskId"], "task");
    assert_eq!(publication["payload"]["agentId"], resumed.agent_id);
    assert_eq!(publication["payload"]["runId"], resumed.run_id);
    assert_eq!(publication["payload"]["resourceId"], serde_json::json!(resumed.resource_id));
    assert_eq!(
        publication["payload"]["resumeData"],
        serde_json::json!({"approve":true})
    );
    assert_eq!(publication["payload"]["suspendedAt"], 2);
    let error = service
        .resume(&principal(), &scope(1), "task", serde_json::json!({}), None)
        .await
        .unwrap_err();
    assert!(
        matches!(error, PortError::Conflict(message) if message == "Background task is running, not suspended")
    );
    assert!(matches!(
        service
            .get(&principal(), &scope(2), "task")
            .await
            .unwrap_err(),
        PortError::NotFound(_)
    ));
}

#[tokio::test]
async fn stale_resume_token_does_not_mutate_task() {
    let store = MemoryStore::default();
    store.state.lock().unwrap().tasks.insert(
        ("org".to_owned(), scope(1).project, "task".to_owned()),
        suspended_task("task", scope(1).project, None),
    );
    let service = BackgroundTaskService::new(
        Arc::new(store.clone()),
        Arc::new(MemoryRunner::new(store.clone(), 50)),
        Arc::new(MemoryEvents::default()),
    );
    let error = service
        .resume(
            &principal(),
            &scope(1),
            "task",
            serde_json::json!(1),
            Some(3),
        )
        .await
        .unwrap_err();
    assert!(matches!(error, PortError::Conflict(_)));
    assert_eq!(
        scarlett_schedules::BackgroundTaskStore::get(&store, &scope(1), "task")
            .await
            .unwrap()
            .unwrap()
            .status,
        BackgroundStatus::Suspended
    );
}

#[tokio::test]
async fn stream_suppresses_snapshot_superseded_by_live_event() {
    use futures_util::StreamExt;
    let store = MemoryStore::default();
    store.state.lock().unwrap().tasks.insert(
        ("org".to_owned(), scope(1).project, "task".to_owned()),
        suspended_task("task", scope(1).project, None),
    );
    let events = MemoryEvents::default();
    let service = BackgroundTaskService::new(
        Arc::new(store.clone()),
        Arc::new(MemoryRunner::new(store, 50)),
        Arc::new(events.clone()),
    );
    let stream = service
        .stream(&principal(), &scope(1), TaskStreamFilter::default())
        .await
        .unwrap();
    tokio::pin!(stream);
    events
        .publish(
            &scope(1),
            serde_json::json!({"type":"background-task-completed","payload":{"taskId":"task"}}),
        )
        .await
        .unwrap();
    let first = stream.next().await.unwrap().unwrap();
    let encoded = format!("{first:?}");
    assert!(encoded.contains("background-task-completed"));
    assert!(!encoded.contains("background-task-suspended"));
}

#[tokio::test]
async fn unrelated_live_event_does_not_hide_snapshot() {
    use futures_util::StreamExt;
    let store = MemoryStore::default();
    store.state.lock().unwrap().tasks.insert(
        ("org".to_owned(), scope(1).project, "task".to_owned()),
        suspended_task("task", scope(1).project, None),
    );
    let events = MemoryEvents::default();
    let service = BackgroundTaskService::new(
        Arc::new(store.clone()),
        Arc::new(MemoryRunner::new(store, 50)),
        Arc::new(events.clone()),
    );
    let stream = service.stream(&principal(), &scope(1), TaskStreamFilter::default()).await.unwrap();
    tokio::pin!(stream);
    events.publish(&scope(1), serde_json::json!({"type":"background-task-completed","payload":{"taskId":"other"}})).await.unwrap();
    assert!(format!("{:?}", stream.next().await.unwrap().unwrap()).contains("background-task-completed"));
    assert!(format!("{:?}", stream.next().await.unwrap().unwrap()).contains("background-task-suspended"));
}

#[tokio::test]
async fn stream_resume_event_supersedes_suspended_snapshot() {
    use futures_util::StreamExt;
    let store = MemoryStore::default();
    store.state.lock().unwrap().tasks.insert(
        ("org".to_owned(), scope(1).project, "task".to_owned()),
        suspended_task("task", scope(1).project, None),
    );
    let events = MemoryEvents::default();
    let service = BackgroundTaskService::new(
        Arc::new(store.clone()),
        Arc::new(MemoryRunner::new(store, 50)),
        Arc::new(events.clone()),
    );
    let stream = service
        .stream(&principal(), &scope(1), TaskStreamFilter::default())
        .await
        .unwrap();
    tokio::pin!(stream);
    events
        .publish(
            &scope(1),
            serde_json::json!({"type":"background-task-resumed","payload":{"taskId":"task"}}),
        )
        .await
        .unwrap();
    let first = stream.next().await.unwrap().unwrap();
    let encoded = format!("{first:?}");
    assert!(encoded.contains("background-task-resumed"));
    events
        .publish(
            &scope(1),
            serde_json::json!({"type":"background-task-completed","payload":{"taskId":"other"}}),
        )
        .await
        .unwrap();
    let second = stream.next().await.unwrap().unwrap();
    let encoded = format!("{second:?}");
    assert!(encoded.contains("background-task-completed"));
    assert!(!encoded.contains("background-task-suspended"));
}

#[test]
fn task_event_matching_covers_payload_data_and_resources() {
    let filter = TaskStreamFilter {
        task_id: Some("task".to_owned()),
        resource_id: Some("resource".to_owned()),
        ..TaskStreamFilter::default()
    };
    assert!(task_event_matches(
        &serde_json::json!({"payload":{"taskId":"task","resourceId":"resource"}}),
        &filter
    ));
    assert!(!task_event_matches(
        &serde_json::json!({"payload":{"taskId":"task","resourceId":"other"}}),
        &filter
    ));
    assert!(!task_event_matches(
        &serde_json::json!({"payload":{"taskId":"other","resourceId":"resource"}}),
        &filter
    ));
    let all = TaskStreamFilter {
        all_resources: true,
        ..TaskStreamFilter::default()
    };
    assert!(task_event_matches(
        &serde_json::json!({"payload":{"resourceId":"other"}}),
        &all
    ));
}

#[tokio::test]
async fn stream_events_respect_scope_filters_and_closed_subscribers() {
    use futures_util::StreamExt;
    use scarlett_schedules::TaskEvents;
    let events = MemoryEvents::default();
    let filter = TaskStreamFilter {
        task_id: Some("task".to_owned()),
        ..TaskStreamFilter::default()
    };
    let mut matching = events.subscribe(&scope(1), &filter).await.unwrap();
    let mut foreign = events
        .subscribe(&scope(2), &TaskStreamFilter::default())
        .await
        .unwrap();
    drop(foreign);
    events
        .publish(
            &scope(1),
            serde_json::json!({"type":"background-task-completed","payload":{"taskId":"other"}}),
        )
        .await
        .unwrap();
    events
        .publish(
            &scope(2),
            serde_json::json!({"type":"background-task-completed","payload":{"taskId":"task"}}),
        )
        .await
        .unwrap();
    events
        .publish(
            &scope(1),
            serde_json::json!({"type":"background-task-resumed","payload":{"taskId":"task"}}),
        )
        .await
        .unwrap();
    let event = matching.recv().await.unwrap().unwrap();
    assert_eq!(event["type"], "background-task-resumed");
    assert!(matching.try_recv().is_err());
}

#[test]
fn metadata_covers_thirteen_operations() {
    assert_eq!(scarlett_schedules::metadata::ROUTES.len(), 13);
}
