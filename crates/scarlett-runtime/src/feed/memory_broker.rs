use std::collections::HashMap;
use std::sync::mpsc::{SyncSender, TrySendError, sync_channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};

use crate::feed::broker::{Broker, BrokerError, EVENT_CAPACITY, Subscription};
use crate::feed::event::Event;

#[derive(Default)]
struct State {
    next_id: u64,
    publish_failure: Option<String>,
    subscribers: HashMap<String, Vec<(u64, SyncSender<Event>)>>,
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
        let mut full = false;
        if let Some(subscribers) = state.subscribers.get(topic) {
            for (_, sender) in subscribers {
                // A slow subscriber must not block the dispatcher or other readers.
                full |= matches!(sender.try_send(event.clone()), Err(TrySendError::Full(_)));
            }
        }
        if full {
            return Err(BrokerError::Unavailable("subscriber queue full".into()));
        }
        Ok(())
    }

    fn subscribe(&self, topic: &str) -> Result<Subscription, BrokerError> {
        let (sender, receiver) = sync_channel(EVENT_CAPACITY);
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

#[cfg(test)]
mod tests {
    use super::*;

    fn event(id: usize) -> Event {
        Event {
            event_type: "test".into(),
            run_id: None,
            data: Some(serde_json::json!(id)),
        }
    }

    #[test]
    fn full_subscriber_queue_recovers_after_drain() {
        let broker = MemoryBroker::new();
        let subscriber = broker.subscribe("topic").unwrap();

        for id in 0..EVENT_CAPACITY {
            broker.publish("topic", event(id)).unwrap();
        }
        assert_eq!(
            broker.publish("topic", event(EVENT_CAPACITY)),
            Err(BrokerError::Unavailable("subscriber queue full".into()))
        );

        let queued = subscriber.drain();
        assert_eq!(queued.len(), EVENT_CAPACITY);
        assert_eq!(queued.first(), Some(&event(0)));
        assert_eq!(queued.last(), Some(&event(EVENT_CAPACITY - 1)));

        let recovered = event(EVENT_CAPACITY + 1);
        broker.publish("topic", recovered.clone()).unwrap();
        assert_eq!(subscriber.try_next(), Some(recovered));
        assert_eq!(subscriber.try_next(), None);
    }
}
