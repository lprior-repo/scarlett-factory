//! Port of `@mastra/factory` `dist/linked-repositories-changed.js`: shares linked-repository
//! changes between replicas over one pubsub topic.
//!
//! A change made on this replica is published with this replica's origin id. An event that carries
//! another origin is applied to the local source set as a remote change. Events with this origin are
//! ignored, so a replica never applies its own echo. Publishing is fire-and-forget in the JavaScript;
//! [`LinkedRepositoryChanges::announce_local`] returns the publish error and leaves the decision to
//! log it, which is the caller's job.
//!
//! If subscribing fails, the replica keeps publishing its own changes and the set is not marked
//! shared, so readers keep re-reading it.
//!
//! The JavaScript registers and removes a listener on the source control storage. Here the caller
//! wires that listener to `announce_local`. The `withAck` wrapper that acks every delivery is a broker
//! concern and is not modelled: the handler here returns nothing and cannot fail.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use async_trait::async_trait;
use serde_json::{Value, json};

/// The one topic every integration shares.
pub const LINKED_REPOSITORIES_CHANGED_TOPIC: &str = "factory.linked-repositories";
/// The `type` field of a published change.
pub const LINKED_REPOSITORIES_CHANGED_EVENT_TYPE: &str = "factory.linked-repositories.changed";

/// A change to one integration's linked repositories. `local` is false for a change another replica
/// announced.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkChange {
    pub integration_id: String,
    pub local: bool,
}

/// One pubsub event on the topic. `data` is the JSON payload, `Value::Null` when absent.
#[derive(Clone, Debug, PartialEq)]
pub struct ChangeEvent {
    pub event_type: String,
    pub run_id: String,
    pub data: Value,
}

/// Called for each event delivered on the subscribed topic.
pub type ChangeHandler = Arc<dyn Fn(&ChangeEvent) + Send + Sync>;

/// The pubsub broker. A subscription starts from the latest event, as the JavaScript passes
/// `startFrom: "latest"`.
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

/// The local linked-repository set: it runs its listeners on a change and records whether other
/// replicas' changes reach it.
pub trait LinkedRepositorySet: Send + Sync {
    fn linked_repositories_changed(&self, change: LinkChange);
    fn set_linked_repository_changes_shared(&self, shared: bool);
}

/// Whether the subscription came up.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Start {
    /// Remote changes reach this replica, and the set is marked shared.
    Shared,
    /// The subscription failed. This replica only publishes its own changes.
    PublishOnly { error: String },
}

/// The change this event carries for this replica, or `None` when it is this replica's own echo or
/// carries no string `integrationId`.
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

/// Shares this replica's linked-repository changes and applies other replicas' changes to `source`.
pub struct LinkedRepositoryChanges<P: LinkPubsub, S: LinkedRepositorySet> {
    origin: String,
    pubsub: P,
    source: Arc<S>,
    stopped: AtomicBool,
    subscription: Mutex<Option<P::Subscription>>,
}

impl<P: LinkPubsub, S: LinkedRepositorySet + Send + Sync + 'static> LinkedRepositoryChanges<P, S> {
    /// `origin` identifies this replica. The JavaScript generates it with `randomUUID()`.
    pub fn new(origin: &str, pubsub: P, source: Arc<S>) -> Self {
        Self {
            origin: origin.to_owned(),
            pubsub,
            source,
            stopped: AtomicBool::new(false),
            subscription: Mutex::new(None),
        }
    }

    /// Subscribes to the topic. On success the set is marked shared; on failure it is not.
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

    /// Publishes a change made on this replica. A remote change, or any change after `stop`, is not
    /// published.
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

    /// Stops publishing and, if subscribed, unmarks the set as shared before unsubscribing. An
    /// unsubscribe error is returned.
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
