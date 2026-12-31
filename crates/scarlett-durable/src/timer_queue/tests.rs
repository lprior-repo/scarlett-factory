use super::*;

use std::ops::Add;
use std::time::{Duration, Instant, SystemTime};

#[tokio::test]
async fn simple_timer() {
    let mut timer_queue = TimerQueue::new();

    let now = Instant::now();

    let sleep_duration = Duration::from_millis(10);
    timer_queue.sleep_until(SystemTime::now().add(sleep_duration), 1);

    let result = timer_queue.await_timer().await;

    assert_eq!(result.payload, 1);
    assert!(now.elapsed() >= sleep_duration);
}

#[tokio::test]
async fn timer_ordering() {
    let now = SystemTime::now();

    let mut timer_queue: TimerQueue<i32> = [
        (now + Duration::from_millis(3600), 1),
        (now + Duration::from_millis(10), 2),
    ]
    .into_iter()
    .collect();

    let result = timer_queue.await_timer().await;

    assert_eq!(result.payload, 2);
}

#[tokio::test]
async fn completed_timers() {
    let now = SystemTime::now();

    let mut timer_queue: TimerQueue<i32> = [
        (now + Duration::from_millis(10), 1),
        (now + Duration::from_millis(20), 2),
    ]
    .into_iter()
    .collect();

    tokio::time::sleep(Duration::from_millis(50)).await;

    assert_eq!(timer_queue.await_timer().await.payload, 1);
    assert_eq!(timer_queue.await_timer().await.payload, 2);
}

#[test]
fn new_queue_is_empty() {
    let queue: TimerQueue<i32> = TimerQueue::new();
    assert!(queue.is_empty());
    assert_eq!(queue.len(), 0);
}

#[test]
fn len_tracks_insertions() {
    let mut queue = TimerQueue::new();
    queue.sleep_until(SystemTime::now(), 1);
    queue.sleep_until(SystemTime::now(), 2);
    assert!(!queue.is_empty());
    assert_eq!(queue.len(), 2);
}

#[tokio::test]
async fn earliest_of_many_wakes_first() {
    let now = SystemTime::now();
    let mut queue: TimerQueue<i32> = [
        (now + Duration::from_millis(30), 3),
        (now + Duration::from_millis(10), 1),
        (now + Duration::from_millis(20), 2),
    ]
    .into_iter()
    .collect();

    assert_eq!(queue.await_timer().await.payload, 1);
    assert_eq!(queue.len(), 2);
}

#[tokio::test]
async fn entry_into_inner_returns_payload() {
    let mut queue: TimerQueue<i32> = [(SystemTime::now(), 42)].into_iter().collect();
    assert_eq!(queue.await_timer().await.into_inner(), 42);
}

#[test]
fn entry_ordering_is_by_sleep_until() {
    let now = SystemTime::now();
    let early = TimerEntry { sleep_until: now, payload: 1 };
    let late = TimerEntry {
        sleep_until: now + Duration::from_secs(1),
        payload: 2,
    };
    assert!(early < late);
    assert_eq!(early.sleep_until(), now);
}
