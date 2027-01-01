use std::cmp::{Ordering, Reverse};
use std::collections::BinaryHeap;
use std::time::SystemTime;

#[derive(Debug)]
pub struct TimerEntry<T> {
    sleep_until: SystemTime,
    payload: T,
}

impl<T> TimerEntry<T> {
    pub fn new(sleep_until: SystemTime, payload: T) -> Self {
        Self {
            sleep_until,
            payload,
        }
    }

    pub fn into_inner(self) -> T {
        self.payload
    }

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

#[derive(Debug)]
pub struct TimerQueue<T> {
    entries: BinaryHeap<Reverse<TimerEntry<T>>>,
    capacity: usize,
}

impl<T> Default for TimerQueue<T> {
    fn default() -> Self {
        TimerQueue::new()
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

    pub fn sleep_until(&mut self, sleep_until: SystemTime, payload: T) {
        let inserted = self.try_sleep_until(sleep_until, payload);
        assert!(inserted);
    }

    pub fn try_sleep_until(&mut self, sleep_until: SystemTime, payload: T) -> bool {
        self.assert_heap_ordered();
        if self.is_full() {
            return false;
        }
        self.entries
            .push(Reverse(TimerEntry::new(sleep_until, payload)));
        self.assert_heap_ordered();
        true
    }

    pub fn next_payload(&self) -> Option<&T> {
        self.entries.peek().map(|Reverse(entry)| &entry.payload)
    }

    pub fn pop_ready(&mut self, now: SystemTime) -> Option<TimerEntry<T>> {
        self.assert_heap_ordered();
        let earliest = self.entries.peek().map(|Reverse(entry)| entry.sleep_until);
        let earliest = earliest?;
        if earliest > now {
            return None;
        }
        let Some(Reverse(entry)) = self.entries.pop() else {
            unreachable!("peeked timer entry vanished before pop");
        };
        self.assert_heap_ordered();
        Some(entry)
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }

    #[allow(clippy::disallowed_methods)]
    pub async fn await_timer(&mut self) -> TimerEntry<T> {
        self.await_timer_with_now(SystemTime::now).await
    }

    pub async fn await_timer_with_now<F>(&mut self, mut now: F) -> TimerEntry<T>
    where
        F: FnMut() -> SystemTime,
    {
        self.assert_heap_ordered();
        let earliest = self.entries.peek().map(|Reverse(entry)| entry.sleep_until);
        let Some(expected) = earliest else {
            std::future::pending::<()>().await;
            unreachable!("pending future never resolves");
        };
        let clock_now = now();
        if let Ok(delay) = expected.duration_since(clock_now) {
            tokio::time::sleep(delay).await;
        }
        let Some(Reverse(entry)) = self.entries.pop() else {
            unreachable!("peeked timer entry vanished before pop");
        };
        self.assert_heap_ordered();
        entry
    }

    fn assert_heap_ordered(&self) {
        if let Some(Reverse(earliest)) = self.entries.peek() {
            for Reverse(entry) in self.entries.iter() {
                assert!(earliest.sleep_until <= entry.sleep_until);
            }
        }
    }
}

impl<T> FromIterator<(SystemTime, T)> for TimerQueue<T> {
    fn from_iter<IT: IntoIterator<Item = (SystemTime, T)>>(iter: IT) -> Self {
        let mut tq = TimerQueue::new();
        for (time, payload) in iter {
            tq.sleep_until(time, payload);
        }
        tq.assert_heap_ordered();
        tq
    }
}

#[cfg(test)]
mod tests;
