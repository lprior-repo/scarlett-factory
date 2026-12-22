use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use async_trait::async_trait;
use serde_json::{Value, json};

pub const LINKED_REPOSITORIES_CHANGED_TOPIC: &str = "factory.linked-repositories";
pub const LINKED_REPOSITORIES_CHANGED_EVENT_TYPE: &str = "factory.linked-repositories.changed";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkChange {
    pub integration_id: String,
    pub local: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ChangeEvent {
    pub event_type: String,
    pub run_id: String,
    pub data: Value,
}

pub type ChangeHandler = Arc<dyn Fn(&ChangeEvent) + Send + Sync>;

#[async_trait]
pub trait LinkPubsub: Send + Sync {
    type Subscription: Send;

    async fn publish(&self, topic: &str, event: ChangeEvent) -> Result<(), String>;
    async fn subscribe_latest(
        &self,
        topic: &str,
        handler: ChangeHandler,
    ) -> Result<Self::Subscription, String>;
    async fn unsubscribe(&self, subscription: Self::Subscription) -> Result<(), String>;
}

pub trait LinkedRepositorySet: Send + Sync {
    fn linked_repositories_changed(&self, change: LinkChange);
    fn set_linked_repository_changes_shared(&self, shared: bool);
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Start {
    Shared,
    PublishOnly { error: String },
}

pub fn remote_change(origin: &str, event: &ChangeEvent) -> Option<LinkChange> {
    if event.run_id == origin {
        return None;
    }
    let integration_id = event.data.get("integrationId")?.as_str()?;
    Some(LinkChange {
        integration_id: integration_id.to_owned(),
        local: false,
    })
}

pub struct LinkedRepositoryChanges<P: LinkPubsub, S: LinkedRepositorySet> {
    origin: String,
    pubsub: P,
    source: Arc<S>,
    stopped: AtomicBool,
    subscription: Mutex<Option<P::Subscription>>,
}

impl<P: LinkPubsub, S: LinkedRepositorySet + Send + Sync + 'static> LinkedRepositoryChanges<P, S> {
    pub fn new(origin: &str, pubsub: P, source: Arc<S>) -> Self {
        Self {
            origin: origin.to_owned(),
            pubsub,
            source,
            stopped: AtomicBool::new(false),
            subscription: Mutex::new(None),
        }
    }

    pub async fn start(&self) -> Start {
        let origin = self.origin.clone();
        let source = Arc::clone(&self.source);
        let handler: ChangeHandler = Arc::new(move |event| {
            if let Some(change) = remote_change(&origin, event) {
                source.linked_repositories_changed(change);
            }
        });
        match self
            .pubsub
            .subscribe_latest(LINKED_REPOSITORIES_CHANGED_TOPIC, handler)
            .await
        {
            Ok(subscription) => {
                *lock(&self.subscription) = Some(subscription);
                self.source.set_linked_repository_changes_shared(true);
                Start::Shared
            }
            Err(error) => Start::PublishOnly { error },
        }
    }

    pub async fn announce_local(&self, change: &LinkChange) -> Result<(), String> {
        if !change.local || self.stopped.load(Ordering::SeqCst) {
            return Ok(());
        }
        let event = ChangeEvent {
            event_type: LINKED_REPOSITORIES_CHANGED_EVENT_TYPE.to_owned(),
            run_id: self.origin.clone(),
            data: json!({ "integrationId": change.integration_id }),
        };
        self.pubsub
            .publish(LINKED_REPOSITORIES_CHANGED_TOPIC, event)
            .await
    }

    pub async fn stop(&self) -> Result<(), String> {
        self.stopped.store(true, Ordering::SeqCst);
        let Some(subscription) = lock(&self.subscription).take() else {
            return Ok(());
        };
        self.source.set_linked_repository_changes_shared(false);
        self.pubsub.unsubscribe(subscription).await
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
