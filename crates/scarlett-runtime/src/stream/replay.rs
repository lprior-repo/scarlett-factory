use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc};
use std::time::{Duration, Instant};

const MAX_TOPICS: usize = 256;
const MAX_TOPIC_BYTES: usize = 256;
const MAX_EVENT_BYTES: usize = 65_536;
const MAX_SUBSCRIBERS: usize = 128;
const MAX_REPLAY: usize = 64;
const MAX_PENDING: usize = 128;

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ReplayError {
    #[error("invalid topic")]
    InvalidTopic,
    #[error("event exceeds size limit")]
    EventTooLarge,
    #[error("topic capacity reached")]
    TooManyTopics,
    #[error("subscriber capacity reached")]
    TooManySubscribers,
}

type Event = Arc<[u8]>;

#[derive(Default)]
struct Topic {
    events: VecDeque<(Instant, Event)>,
    subscribers: Vec<mpsc::SyncSender<Event>>,
}

pub struct ReplayBroker {
    topics: Mutex<HashMap<String, Topic>>,
    expiry: Duration,
}

impl ReplayBroker {
    pub fn new(expiry: Duration) -> Self {
        Self { topics: Mutex::new(HashMap::new()), expiry }
    }

    pub fn subscribe(&self, name: &str) -> Result<mpsc::Receiver<Event>, ReplayError> {
        validate_topic(name)?;
        let mut topics = self.lock();
        self.prune(&mut topics);
        let topic = get_topic(&mut topics, name)?;
        if topic.subscribers.len() >= MAX_SUBSCRIBERS {
            return Err(ReplayError::TooManySubscribers);
        }
        let (sender, receiver) = mpsc::sync_channel(MAX_PENDING);
        for (_, event) in &topic.events {
            if sender.try_send(Arc::clone(event)).is_err() {
                return Err(ReplayError::TooManySubscribers);
            }
        }
        topic.subscribers.push(sender);
        Ok(receiver)
    }

    pub fn publish(&self, name: &str, payload: &[u8]) -> Result<(), ReplayError> {
        validate_topic(name)?;
        if payload.len() > MAX_EVENT_BYTES {
            return Err(ReplayError::EventTooLarge);
        }
        let mut topics = self.lock();
        self.prune(&mut topics);
        let topic = get_topic(&mut topics, name)?;
        let event: Event = Arc::from(payload);
        if topic.events.len() == MAX_REPLAY {
            topic.events.pop_front();
        }
        topic.events.push_back((Instant::now(), Arc::clone(&event)));
        topic.subscribers.retain(|sender| sender.try_send(Arc::clone(&event)).is_ok());
        Ok(())
    }

    fn prune(&self, topics: &mut HashMap<String, Topic>) {
        let now = Instant::now();
        topics.retain(|_, topic| {
            while topic.events.front().is_some_and(|(time, _)| now.duration_since(*time) >= self.expiry) {
                topic.events.pop_front();
            }
            !topic.events.is_empty() || !topic.subscribers.is_empty()
        });
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<String, Topic>> {
        self.topics.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn validate_topic(name: &str) -> Result<(), ReplayError> {
    if name.is_empty() || name.len() > MAX_TOPIC_BYTES {
        return Err(ReplayError::InvalidTopic);
    }
    Ok(())
}

fn get_topic<'a>(topics: &'a mut HashMap<String, Topic>, name: &str) -> Result<&'a mut Topic, ReplayError> {
    if !topics.contains_key(name) && topics.len() >= MAX_TOPICS {
        return Err(ReplayError::TooManyTopics);
    }
    Ok(topics.entry(name.to_owned()).or_default())
}
