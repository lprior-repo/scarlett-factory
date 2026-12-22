use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SubscriptionId(u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Delivery {
    pub delivered: usize,
    pub failed: usize,
}

type Subscriber<T> = Arc<dyn Fn(&T) -> Result<(), String> + Send + Sync>;

struct State<T> {
    next_id: u64,
    topics: HashMap<String, Vec<(SubscriptionId, Subscriber<T>)>>,
}

pub struct Fanout<T> {
    state: Mutex<State<T>>,
}

impl<T> Default for Fanout<T> {
    fn default() -> Self {
        Self {
            state: Mutex::new(State {
                next_id: 0,
                topics: HashMap::new(),
            }),
        }
    }
}

impl<T> Fanout<T> {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn subscribe<F>(&self, topic: &str, subscriber: F) -> SubscriptionId
    where
        F: Fn(&T) -> Result<(), String> + Send + Sync + 'static,
    {
        let mut state = self.lock();
        state.next_id += 1;
        let id = SubscriptionId(state.next_id);
        state
            .topics
            .entry(topic.to_owned())
            .or_default()
            .push((id, Arc::new(subscriber)));
        id
    }

    pub fn unsubscribe(&self, topic: &str, id: SubscriptionId) -> bool {
        let mut state = self.lock();
        let Some(subscribers) = state.topics.get_mut(topic) else {
            return false;
        };
        let before = subscribers.len();
        subscribers.retain(|(existing, _)| *existing != id);
        let removed = subscribers.len() != before;
        if subscribers.is_empty() {
            state.topics.remove(topic);
        }
        removed
    }

    pub fn publish(&self, topic: &str, event: &T) -> Delivery {
        let subscribers: Vec<Subscriber<T>> = self
            .lock()
            .topics
            .get(topic)
            .map(|subscribers| subscribers.iter().map(|(_, sub)| Arc::clone(sub)).collect())
            .unwrap_or_default();
        let mut delivery = Delivery::default();
        for subscriber in subscribers {
            match subscriber(event) {
                Ok(()) => delivery.delivered += 1,
                Err(_) => delivery.failed += 1,
            }
        }
        delivery
    }

    fn lock(&self) -> MutexGuard<'_, State<T>> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
