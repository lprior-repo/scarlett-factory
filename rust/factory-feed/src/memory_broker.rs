use std::collections::HashMap;
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};

use crate::broker::{Broker, BrokerError, Subscription};
use crate::event::Event;

#[derive(Default)]
struct State {
    next_id: u64,
    publish_failure: Option<String>,
    subscribers: HashMap<String, Vec<(u64, Sender<Event>)>>,
}

#[derive(Clone, Default)]
pub struct MemoryBroker {
    state: Arc<Mutex<State>>,
}

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

impl MemoryBroker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_publish_failure(&self, reason: Option<&str>) {
        lock(&self.state).publish_failure = reason.map(str::to_owned);
    }

    pub fn subscriber_count(&self, topic: &str) -> usize {
        lock(&self.state).subscribers.get(topic).map_or(0, Vec::len)
    }
}

impl Broker for MemoryBroker {
    fn publish(&self, topic: &str, event: Event) -> Result<(), BrokerError> {
        let state = lock(&self.state);
        if let Some(reason) = &state.publish_failure {
            return Err(BrokerError::Unavailable(reason.clone()));
        }
        if let Some(subscribers) = state.subscribers.get(topic) {
            for (_, sender) in subscribers {
                let _ = sender.send(event.clone());
            }
        }
        Ok(())
    }

    fn subscribe(&self, topic: &str) -> Result<Subscription, BrokerError> {
        let (sender, receiver) = channel();
        let id = {
            let mut state = lock(&self.state);
            let id = state.next_id;
            state.next_id += 1;
            state
                .subscribers
                .entry(topic.to_owned())
                .or_default()
                .push((id, sender));
            id
        };
        let state: Weak<Mutex<State>> = Arc::downgrade(&self.state);
        let topic = topic.to_owned();
        Ok(Subscription::new(receiver, move || {
            let Some(state) = state.upgrade() else {
                return;
            };
            let mut state = lock(&state);
            if let Some(subscribers) = state.subscribers.get_mut(&topic) {
                subscribers.retain(|(subscriber, _)| *subscriber != id);
                if subscribers.is_empty() {
                    state.subscribers.remove(&topic);
                }
            }
        }))
    }
}
