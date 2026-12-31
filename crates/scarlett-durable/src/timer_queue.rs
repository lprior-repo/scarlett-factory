//! Timer queue for Scarlett durable state.
//!
//! A priority queue of timers ordered by their wake-up time. The earliest
//! timer is popped first; [`TimerQueue::await_timer`] sleeps until the
//! earliest entry is due and then returns it. Ported from the Restate
//! timer-queue design, renamed to `scarlett_*` and stripped of its
//! original attribution.

use std::cmp::{Ordering, Reverse};
use std::collections::BinaryHeap;
use std::time::SystemTime;

/// A single timer entry: a payload scheduled to wake at `sleep_until`.
#[derive(Debug)]
pub struct TimerEntry<T> {
    sleep_until: SystemTime,
    payload: T,
}

impl<T> TimerEntry<T> {
    pub fn new(sleep_until: SystemTime, payload: T) -> Self {
        Self { sleep_until, payload }
    }

    /// Consume the entry and return its payload.
    pub fn into_inner(self) -> T {
        self.payload
    }

    /// The instant at which this entry wakes.
    pub fn sleep_until(&self) -> SystemTime {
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

/// A heap of [`TimerEntry`]s ordered by wake-up time, earliest first.
#[derive(Debug)]
pub struct TimerQueue<T>(BinaryHeap<Reverse<TimerEntry<T>>>);

impl<T> Default for TimerQueue<T> {
    fn default() -> Self {
        TimerQueue::new()
    }
}

impl<T> TimerQueue<T> {
    pub fn new() -> Self {
        Self(BinaryHeap::new())
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Schedule `payload` to wake at `sleep_until`.
    pub fn sleep_until(&mut self, sleep_until: SystemTime, payload: T) {
        self.0.push(Reverse(TimerEntry {
            sleep_until,
            payload,
        }))
    }

    /// Wait until the earliest entry is due and return it.
    ///
    /// If the queue is empty, awaits forever (pending future).
    pub async fn await_timer(&mut self) -> TimerEntry<T> {
        if let Some(Reverse(TimerEntry { sleep_until, .. })) = self.0.peek() {
            let system_now = SystemTime::now();
            if let Ok(sleep) = sleep_until.duration_since(system_now) {
                tokio::time::sleep(sleep).await;
            }

            self.0.pop().unwrap().0
        } else {
            std::future::pending().await
        }
    }
}

impl<T> FromIterator<(SystemTime, T)> for TimerQueue<T> {
    fn from_iter<IT: IntoIterator<Item = (SystemTime, T)>>(iter: IT) -> Self {
        let mut tq = TimerQueue::new();
        for (time, payload) in iter {
            tq.sleep_until(time, payload);
        }
        tq
    }
}

#[cfg(test)]
mod tests;
