//! The pubsub seam. The original runs on Mastra's `PubSub`; the Rust side
//! talks to this trait so the feed, board-change and dispatch-wake rules can
//! be tested without a broker. Real backends are owned by the storage and
//! events slices.

use std::fmt;
use std::sync::mpsc::Receiver;

use crate::event::Event;

/// A publish failed. The original logs these and never raises them to the
/// request that caused the publish.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BrokerError {
    Unavailable(String),
}

impl fmt::Display for BrokerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BrokerError::Unavailable(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for BrokerError {}

/// Publish to a topic and subscribe from the latest point on. Delivery is
/// push-only: a subscriber sees only events published after it subscribed,
/// and nothing is replayed to a reconnecting subscriber.
pub trait Broker {
    fn publish(&self, topic: &str, event: Event) -> Result<(), BrokerError>;
    fn subscribe(&self, topic: &str) -> Result<Subscription, BrokerError>;
}

/// The receiving end of one subscription. Dropping it unsubscribes.
pub struct Subscription {
    receiver: Receiver<Event>,
    on_drop: Option<Box<dyn FnOnce() + Send>>,
}

impl Subscription {
    pub fn new(receiver: Receiver<Event>, on_drop: impl FnOnce() + Send + 'static) -> Self {
        Self {
            receiver,
            on_drop: Some(Box::new(on_drop)),
        }
    }

    /// The next undelivered event, if one is waiting.
    pub fn try_next(&self) -> Option<Event> {
        self.receiver.try_recv().ok()
    }

    /// Every event waiting now, in publish order.
    pub fn drain(&self) -> Vec<Event> {
        std::iter::from_fn(|| self.try_next()).collect()
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        if let Some(on_drop) = self.on_drop.take() {
            on_drop();
        }
    }
}
