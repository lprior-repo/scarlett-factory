use std::cmp::{Ordering, Reverse};
use std::collections::BinaryHeap;
use std::time::Duration;
use tokio::time::Instant;

#[derive(Debug)]
pub struct TimerEntry<T> {
    sleep_until: Instant,
    payload: T,
}

impl<T> TimerEntry<T> {
    pub fn new(sleep_until: Instant, payload: T) -> Self {
        Self {
            sleep_until,
            payload,
        }
    }

    pub fn into_inner(self) -> T {
        self.payload
    }

    pub fn sleep_until(&self) -> Instant {
        self.sleep_until
    }
}

impl<T> Ord for TimerEntry<T> {
    fn cmp(&self, other: &Self) -> Ordering {
        self.sleep_until.cmp(&other.sleep_until)
    }
}

impl<T> PartialOrd for TimerEntry<T> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl<T> PartialEq for TimerEntry<T> {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl<T> Eq for TimerEntry<T> {}

#[derive(Debug)]
pub struct TimerQueue<T> {
    entries: BinaryHeap<Reverse<TimerEntry<T>>>,
    capacity: usize,
}

impl<T> Default for TimerQueue<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> TimerQueue<T> {
    pub fn new() -> Self {
        Self::with_capacity(usize::MAX)
    }

    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            entries: BinaryHeap::with_capacity(capacity.min(4096)),
            capacity,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_full(&self) -> bool {
        self.entries.len() >= self.capacity
    }

    pub fn sleep_until(&mut self, sleep_until: Instant, payload: T) -> bool {
        if self.is_full() {
            return false;
        }
        self.entries
            .push(Reverse(TimerEntry::new(sleep_until, payload)));
        true
    }

    pub fn next_deadline(&self) -> Option<Instant> {
        self.entries.peek().map(|Reverse(entry)| entry.sleep_until)
    }

    pub fn pop_ready(&mut self, now: Instant) -> Option<TimerEntry<T>> {
        let Reverse(entry) = self.entries.peek()?;
        if entry.sleep_until > now {
            return None;
        }
        self.entries.pop().map(|Reverse(entry)| entry)
    }

    pub fn pop_expired(&mut self) -> Option<TimerEntry<T>> {
        self.pop_ready(Instant::now())
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }

    pub async fn await_timer(&mut self) -> TimerEntry<T> {
        loop {
            let Some(expected) = self.next_deadline() else {
                std::future::pending::<()>().await;
            };
            let now = Instant::now();
            if expected > now {
                tokio::time::sleep_until(expected).await;
                continue;
            }
            if let Some(entry) = self.pop_ready(now) {
                return entry;
            }
        }
    }
}

impl<T> FromIterator<(Instant, T)> for TimerQueue<T> {
    fn from_iter<IT: IntoIterator<Item = (Instant, T)>>(iter: IT) -> Self {
        let mut queue = Self::new();
        for (time, payload) in iter {
            assert!(queue.sleep_until(time, payload));
        }
        queue
    }
}

#[cfg(test)]
mod tests;
