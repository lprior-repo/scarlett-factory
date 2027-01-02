use std::sync::Arc;

#[path = "support/project.rs"]
mod project;
#[path = "support/task_fixtures.rs"]
mod task_fixtures;
use project::*;
use task_fixtures::*;
use scarlett_schedules::{BackgroundStatus, events::task_event_matches, ports::*, tasks::BackgroundTaskService};

#[tokio::test]
async fn resume_is_scoped_and_only_once() {
    let store = TaskStore::default();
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
    let store = TaskStore::default();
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
    let store = TaskStore::default();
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
    let store = TaskStore::default();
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
    let store = TaskStore::default();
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
