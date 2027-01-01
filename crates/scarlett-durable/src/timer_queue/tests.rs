use super::*;

use std::time::Duration;

#[tokio::test]
async fn simple_timer() {
    let mut timer_queue = TimerQueue::new();
    let now = Instant::now();
    let sleep_duration = Duration::from_millis(10);
    assert!(timer_queue.sleep_until(now + sleep_duration, 1));
    let result = timer_queue.await_timer().await;
    assert_eq!(result.payload, 1);
    assert!(now.elapsed() >= sleep_duration);
}

#[tokio::test]
async fn timer_ordering() {
    let now = Instant::now();
    let mut timer_queue: TimerQueue<i32> = [
        (now + Duration::from_secs(3600), 1),
        (now + Duration::from_millis(10), 2),
    ]
    .into_iter()
    .collect();
    let result = timer_queue.await_timer().await;
    assert_eq!(result.payload, 2);
}

#[tokio::test(start_paused = true)]
async fn completed_timers() {
    let now = Instant::now();
    let completed_at = now + Duration::from_millis(50);
    let mut timer_queue: TimerQueue<i32> = [
        (now + Duration::from_millis(10), 1),
        (now + Duration::from_millis(20), 2),
    ]
    .into_iter()
    .collect();
    tokio::time::advance(completed_at - now).await;
    assert_eq!(timer_queue.await_timer().await.payload, 1);
    assert_eq!(timer_queue.await_timer().await.payload, 2);
}

#[test]
fn new_queue_is_empty() {
    let queue: TimerQueue<i32> = TimerQueue::new();
    assert!(queue.is_empty());
    assert_eq!(queue.len(), 0);
    assert_eq!(queue.next_deadline(), None);
}

#[test]
fn len_tracks_insertions() {
    let mut queue = TimerQueue::new();
    assert!(queue.sleep_until(Instant::now(), 1));
    assert!(queue.sleep_until(Instant::now() + Duration::from_secs(1), 2));
    assert!(!queue.is_empty());
    assert_eq!(queue.len(), 2);
}

#[tokio::test(start_paused = true)]
async fn earliest_of_many_wakes_first() {
    let now = Instant::now();
    let mut queue: TimerQueue<i32> = [
        (now + Duration::from_millis(30), 3),
        (now + Duration::from_millis(10), 1),
        (now + Duration::from_millis(20), 2),
    ]
    .into_iter()
    .collect();
    tokio::time::advance(Duration::from_millis(30)).await;
    assert_eq!(queue.await_timer().await.payload, 1);
    assert_eq!(queue.len(), 2);
}

#[tokio::test(start_paused = true)]
async fn entry_into_inner_returns_payload() {
    let now = Instant::now();
    let mut queue: TimerQueue<i32> = [(now, 42)].into_iter().collect();
    assert_eq!(queue.await_timer().await.into_inner(), 42);
}

#[test]
fn entry_ordering_is_by_sleep_until() {
    let now = Instant::now();
    let early = TimerEntry {
        sleep_until: now,
        payload: 1,
    };
    let late = TimerEntry {
        sleep_until: now + Duration::from_secs(1),
        payload: 2,
    };
    assert!(early < late);
    assert_eq!(early.sleep_until(), now);
}

#[test]
fn capacity_rejects_without_growing() {
    let now = Instant::now();
    let mut queue = TimerQueue::with_capacity(2);
    assert!(queue.sleep_until(now + Duration::from_secs(2), 1));
    assert!(queue.sleep_until(now + Duration::from_secs(1), 2));
    assert!(queue.is_full());
    assert!(!queue.sleep_until(now, 3));
    assert_eq!(queue.len(), 2);
    assert_eq!(queue.pop_ready(now).map(TimerEntry::into_inner), Some(2));
    assert!(queue.sleep_until(now, 3));
    assert_eq!(queue.pop_ready(now).map(TimerEntry::into_inner), Some(3));
    assert_eq!(queue.pop_ready(now).map(TimerEntry::into_inner), Some(1));
}

#[test]
fn zero_capacity_is_bounded() {
    let mut queue = TimerQueue::with_capacity(0);
    assert!(queue.is_full());
    assert!(!queue.sleep_until(Instant::now(), 1));
    assert!(queue.is_empty());
}

#[test]
fn future_and_expired_entries_are_distinguished() {
    let now = Instant::now();
    let mut queue = TimerQueue::new();
    assert!(queue.sleep_until(now + Duration::from_millis(1), 1));
    assert_eq!(queue.pop_ready(now).map(TimerEntry::into_inner), None);
    assert_eq!(queue.len(), 1);
    assert_eq!(
        queue
            .pop_ready(now + Duration::from_millis(1))
            .map(TimerEntry::into_inner),
        Some(1)
    );
}

#[test]
fn clear_drops_every_hint() {
    let now = Instant::now();
    let mut queue = TimerQueue::new();
    assert!(queue.sleep_until(now, 1));
    queue.clear();
    assert!(queue.is_empty());
    assert_eq!(queue.next_deadline(), None);
}

#[tokio::test(start_paused = true)]
async fn await_timer_uses_monotonic_time_after_clock_adjustments() {
    let now = Instant::now();
    let mut queue = TimerQueue::new();
    assert!(queue.sleep_until(now + Duration::from_secs(5), 1));
    let waiting = tokio::spawn(async move { queue.await_timer().await.into_inner() });
    tokio::task::yield_now().await;
    tokio::time::advance(Duration::from_secs(4)).await;
    tokio::task::yield_now().await;
    assert!(!waiting.is_finished());
    tokio::time::advance(Duration::from_secs(1)).await;
    assert_eq!(waiting.await.expect("timer task"), 1);
}
