//! Behavior of the linked-repository share against a fake broker and a fake set.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use async_trait::async_trait;
use factory_reconcile::linked_repositories_changed::{
    ChangeEvent, ChangeHandler, LINKED_REPOSITORIES_CHANGED_EVENT_TYPE,
    LINKED_REPOSITORIES_CHANGED_TOPIC, LinkChange, LinkPubsub, LinkedRepositoryChanges,
    LinkedRepositorySet, Start,
};
use serde_json::{Value, json};

#[derive(Default)]
struct FakePubsub {
    published: Mutex<Vec<(String, ChangeEvent)>>,
    handler: Mutex<Option<ChangeHandler>>,
    unsubscribed: Mutex<Vec<u64>>,
    subscribe_error: Option<String>,
    publish_error: Option<String>,
    unsubscribe_error: Option<String>,
}

#[async_trait]
impl LinkPubsub for &FakePubsub {
    type Subscription = u64;

    async fn publish(&self, topic: &str, event: ChangeEvent) -> Result<(), String> {
        if let Some(error) = &self.publish_error {
            return Err(error.clone());
        }
        lock(&self.published).push((topic.to_owned(), event));
        Ok(())
    }

    async fn subscribe_latest(&self, topic: &str, handler: ChangeHandler) -> Result<u64, String> {
        if topic != LINKED_REPOSITORIES_CHANGED_TOPIC {
            return Err(format!("unexpected topic {topic}"));
        }
        if let Some(error) = &self.subscribe_error {
            return Err(error.clone());
        }
        *lock(&self.handler) = Some(handler);
        Ok(7)
    }

    async fn unsubscribe(&self, subscription: u64) -> Result<(), String> {
        lock(&self.unsubscribed).push(subscription);
        match &self.unsubscribe_error {
            Some(error) => Err(error.clone()),
            None => Ok(()),
        }
    }
}

#[derive(Default)]
struct FakeSource {
    changes: Mutex<Vec<LinkChange>>,
    shared: Mutex<Vec<bool>>,
}

impl LinkedRepositorySet for FakeSource {
    fn linked_repositories_changed(&self, change: LinkChange) {
        lock(&self.changes).push(change);
    }

    fn set_linked_repository_changes_shared(&self, shared: bool) {
        lock(&self.shared).push(shared);
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn local(integration_id: &str) -> LinkChange {
    LinkChange {
        integration_id: integration_id.to_owned(),
        local: true,
    }
}

fn remote_event(run_id: &str, data: Value) -> ChangeEvent {
    ChangeEvent {
        event_type: LINKED_REPOSITORIES_CHANGED_EVENT_TYPE.to_owned(),
        run_id: run_id.to_owned(),
        data,
    }
}

fn deliver(pubsub: &FakePubsub, event: &ChangeEvent) -> Result<(), String> {
    let handler = lock(&pubsub.handler)
        .clone()
        .ok_or_else(|| "no subscription".to_owned())?;
    handler(event);
    Ok(())
}

#[tokio::test]
async fn local_change_is_published_with_this_replicas_origin() -> Result<(), String> {
    let pubsub = FakePubsub::default();
    let source = Arc::new(FakeSource::default());
    let share = LinkedRepositoryChanges::new("replica-a", &pubsub, Arc::clone(&source));
    share.announce_local(&local("jira")).await?;
    assert_eq!(
        lock(&pubsub.published).clone(),
        vec![(
            LINKED_REPOSITORIES_CHANGED_TOPIC.to_owned(),
            ChangeEvent {
                event_type: "factory.linked-repositories.changed".to_owned(),
                run_id: "replica-a".to_owned(),
                data: json!({ "integrationId": "jira" }),
            },
        )]
    );
    Ok(())
}

#[tokio::test]
async fn remote_announcement_is_not_published_again() -> Result<(), String> {
    let pubsub = FakePubsub::default();
    let source = Arc::new(FakeSource::default());
    let share = LinkedRepositoryChanges::new("replica-a", &pubsub, Arc::clone(&source));
    share
        .announce_local(&LinkChange {
            integration_id: "jira".to_owned(),
            local: false,
        })
        .await?;
    assert!(lock(&pubsub.published).is_empty());
    Ok(())
}

#[tokio::test]
async fn event_from_another_replica_reaches_the_source_as_remote() -> Result<(), String> {
    let pubsub = FakePubsub::default();
    let source = Arc::new(FakeSource::default());
    let share = LinkedRepositoryChanges::new("replica-a", &pubsub, Arc::clone(&source));
    assert_eq!(share.start().await, Start::Shared);
    deliver(
        &pubsub,
        &remote_event("replica-b", json!({ "integrationId": "github" })),
    )?;
    assert_eq!(
        lock(&source.changes).clone(),
        vec![LinkChange {
            integration_id: "github".to_owned(),
            local: false,
        }]
    );
    Ok(())
}

#[tokio::test]
async fn own_echo_and_payloads_without_a_string_id_are_ignored() -> Result<(), String> {
    let pubsub = FakePubsub::default();
    let source = Arc::new(FakeSource::default());
    let share = LinkedRepositoryChanges::new("replica-a", &pubsub, Arc::clone(&source));
    share.start().await;
    deliver(
        &pubsub,
        &remote_event("replica-a", json!({ "integrationId": "jira" })),
    )?;
    deliver(
        &pubsub,
        &remote_event("replica-b", json!({ "integrationId": 7 })),
    )?;
    deliver(&pubsub, &remote_event("replica-b", Value::Null))?;
    assert!(lock(&source.changes).is_empty());
    Ok(())
}

#[tokio::test]
async fn start_marks_shared_and_stop_unmarks_before_unsubscribing() -> Result<(), String> {
    let pubsub = FakePubsub::default();
    let source = Arc::new(FakeSource::default());
    let share = LinkedRepositoryChanges::new("replica-a", &pubsub, Arc::clone(&source));
    assert_eq!(share.start().await, Start::Shared);
    share.stop().await?;
    assert_eq!(lock(&source.shared).clone(), vec![true, false]);
    assert_eq!(lock(&pubsub.unsubscribed).clone(), vec![7]);
    share.announce_local(&local("jira")).await?;
    assert!(lock(&pubsub.published).is_empty());
    Ok(())
}

#[tokio::test]
async fn subscribe_failure_keeps_publishing_but_never_marks_shared() -> Result<(), String> {
    let pubsub = FakePubsub {
        subscribe_error: Some("broker down".to_owned()),
        ..FakePubsub::default()
    };
    let source = Arc::new(FakeSource::default());
    let share = LinkedRepositoryChanges::new("replica-a", &pubsub, Arc::clone(&source));
    assert_eq!(
        share.start().await,
        Start::PublishOnly {
            error: "broker down".to_owned(),
        }
    );
    share.announce_local(&local("jira")).await?;
    assert_eq!(lock(&pubsub.published).len(), 1);
    share.stop().await?;
    assert!(lock(&source.shared).is_empty());
    assert!(lock(&pubsub.unsubscribed).is_empty());
    Ok(())
}

#[tokio::test]
async fn unsubscribe_error_is_returned_from_stop() -> Result<(), String> {
    let pubsub = FakePubsub {
        unsubscribe_error: Some("unsubscribe failed".to_owned()),
        ..FakePubsub::default()
    };
    let source = Arc::new(FakeSource::default());
    let share = LinkedRepositoryChanges::new("replica-a", &pubsub, Arc::clone(&source));
    share.start().await;
    assert_eq!(share.stop().await, Err("unsubscribe failed".to_owned()));
    assert_eq!(lock(&source.shared).clone(), vec![true, false]);
    Ok(())
}

#[tokio::test]
async fn publish_error_is_returned_to_the_caller() -> Result<(), String> {
    let pubsub = FakePubsub {
        publish_error: Some("publish failed".to_owned()),
        ..FakePubsub::default()
    };
    let source = Arc::new(FakeSource::default());
    let share = LinkedRepositoryChanges::new("replica-a", &pubsub, Arc::clone(&source));
    assert_eq!(
        share.announce_local(&local("jira")).await,
        Err("publish failed".to_owned())
    );
    Ok(())
}
