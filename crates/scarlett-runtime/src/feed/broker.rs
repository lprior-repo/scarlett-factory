use std::fmt;
use std::sync::mpsc::Receiver;

use crate::feed::event::Event;

pub(super) const EVENT_CAPACITY: usize = 1024;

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

pub trait Broker: Send + Sync {
    fn publish(&self, topic: &str, event: Event) -> Result<(), BrokerError>;
    fn subscribe(&self, topic: &str) -> Result<Subscription, BrokerError>;
}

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

    pub fn try_next(&self) -> Option<Event> {
        self.receiver.try_recv().ok()
    }

    pub fn drain(&self) -> Vec<Event> {
        self.receiver.try_iter().take(EVENT_CAPACITY).collect()
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        if let Some(on_drop) = self.on_drop.take() {
            on_drop();
        }
    }
}
