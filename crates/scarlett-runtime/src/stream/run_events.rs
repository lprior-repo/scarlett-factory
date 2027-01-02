use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, Weak};

use serde_json::Value;
use tokio::sync::mpsc;
use uuid::Uuid;

const MAX_SUBSCRIBERS: usize = 1024;
const QUEUE_CAPACITY: usize = 128;

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct RunTopic {
    pub organization: String,
    pub project: Uuid,
    pub run: String,
}

#[derive(Default)]
struct State {
    next_id: u64,
    subscribers: HashMap<RunTopic, Vec<(u64, mpsc::Sender<Arc<Value>>)>>,
    count: usize,
}

#[derive(Clone, Default)]
pub struct RunEvents {
    state: Arc<Mutex<State>>,
}

pub struct RunSubscription {
    state: Weak<Mutex<State>>,
    topic: RunTopic,
    id: u64,
    receiver: mpsc::Receiver<Arc<Value>>,
}

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    match state.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

impl RunEvents {
    pub fn shared() -> &'static Self {
        static EVENTS: LazyLock<RunEvents> = LazyLock::new(RunEvents::default);
        &EVENTS
    }

    pub fn subscribe(&self, topic: RunTopic) -> Option<RunSubscription> {
        let mut state = lock(&self.state);
        if state.count >= MAX_SUBSCRIBERS {
            return None;
        }
        let id = state.next_id.checked_add(1)?;
        state.next_id = id;
        let (sender, receiver) = mpsc::channel(QUEUE_CAPACITY);
        state.subscribers.entry(topic.clone()).or_default().push((id, sender));
        state.count += 1;
        Some(RunSubscription { state: Arc::downgrade(&self.state), topic, id, receiver })
    }

    pub async fn publish(&self, topic: &RunTopic, event: Value) {
        let subscribers = {
            let state = lock(&self.state);
            match state.subscribers.get(topic) {
                Some(subscribers) => subscribers.clone(),
                None => Vec::new(),
            }
        };
        let event = Arc::new(event);
        for (_, sender) in subscribers {
            let _ = sender.send(Arc::clone(&event)).await;
        }
    }
}

impl RunSubscription {
    pub async fn recv(&mut self) -> Option<Arc<Value>> {
        self.receiver.recv().await
    }
}

impl Drop for RunSubscription {
    fn drop(&mut self) {
        let Some(state) = self.state.upgrade() else { return; };
        let mut state = lock(&state);
        let mut removed = 0;
        let mut empty = false;
        if let Some(subscribers) = state.subscribers.get_mut(&self.topic) {
            let before = subscribers.len();
            subscribers.retain(|(id, _)| *id != self.id);
            removed = before - subscribers.len();
            empty = subscribers.is_empty();
        }
        state.count -= removed;
        if empty { state.subscribers.remove(&self.topic); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn full_subscriber_queue_preserves_events_and_subscription() {
        let events = RunEvents::default();
        let topic = RunTopic { organization: "org".into(), project: Uuid::new_v4(), run: "run".into() };
        let mut subscriber = events.subscribe(topic.clone()).expect("subscription");
        for index in 0..QUEUE_CAPACITY {
            events.publish(&topic, json!(index)).await;
        }
        let publisher = events.clone();
        let target = topic.clone();
        let task = tokio::spawn(async move { publisher.publish(&target, json!(QUEUE_CAPACITY)).await });
        tokio::task::yield_now().await;
        assert!(!task.is_finished());
        for index in 0..=QUEUE_CAPACITY {
            assert_eq!(*subscriber.recv().await.expect("event"), json!(index));
        }
        task.await.expect("publisher");
        events.publish(&topic, json!("next")).await;
        assert_eq!(*subscriber.recv().await.expect("next event"), json!("next"));
    }

    #[tokio::test]
    async fn scoped_runs_deliver_ordered_chunks_and_errors_without_cross_talk() {
        let events = RunEvents::default();
        let project = Uuid::new_v4();
        let first = RunTopic { organization: "org".into(), project, run: "one".into() };
        let second = RunTopic { run: "two".into(), ..first.clone() };
        let other_project = RunTopic { project: Uuid::new_v4(), ..first.clone() };
        let mut one = events.subscribe(first.clone()).expect("subscription");
        let mut two = events.subscribe(second.clone()).expect("subscription");
        let mut isolated = events.subscribe(other_project.clone()).expect("subscription");
        events.publish(&first, json!({"type":"text-delta","payload":{"text":"hello"}})).await;
        events.publish(&second, json!({"type":"error","payload":{"message":"failure"}})).await;
        events.publish(&first, json!({"type":"finish"})).await;
        events.publish(&other_project, json!({"type":"start"})).await;
        assert_eq!(*one.recv().await.expect("chunk"), json!({"type":"text-delta","payload":{"text":"hello"}}));
        assert_eq!(*one.recv().await.expect("finish"), json!({"type":"finish"}));
        assert_eq!(*two.recv().await.expect("error"), json!({"type":"error","payload":{"message":"failure"}}));
        assert_eq!(*isolated.recv().await.expect("start"), json!({"type":"start"}));
    }
}
