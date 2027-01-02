use std::sync::Arc;

use scarlett_ma18_schedules::CreateSchedule;
use scarlett_ma18_schedules::memory::*;
use scarlett_ma18_schedules::ports::*;
use scarlett_ma18_schedules::service::ScheduleService;
use scarlett_ma18_schedules::tasks::BackgroundTaskService;
use scarlett_ma18_schedules::{
    BackgroundStatus, ScheduleFilter, Status, TriggerFilter, UpdateSchedule,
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
        scarlett_ma18_schedules::ScheduleStore::get(&store, &scope(1), "schedule_a")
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
    assert_eq!(publication["payload"]["resourceId"], resumed.resource_id);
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
        scarlett_ma18_schedules::BackgroundTaskStore::get(&store, &scope(1), "task")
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
    use scarlett_ma18_schedules::TaskEvents;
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
    assert_eq!(scarlett_ma18_schedules::metadata::ROUTES.len(), 13);
}
