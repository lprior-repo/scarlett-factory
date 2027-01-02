use super::*;

use std::time::{Duration, SystemTime};

#[tokio::test(start_paused = true)]
async fn simple_timer() {
    let mut timer_queue = TimerQueue::new();

    let now = tokio::time::Instant::now();
    let sleep_duration = Duration::from_millis(10);
    timer_queue.sleep_until(SystemTime::UNIX_EPOCH + sleep_duration, 1);

    let mut reads = 0;
    let result = timer_queue
        .await_timer_with_now(|| {
            reads += 1;
            SystemTime::UNIX_EPOCH
                + if reads == 1 { Duration::ZERO } else { sleep_duration }
        })
        .await
        .expect("timer was inserted");

    assert_eq!(result.payload, 1);
    assert_eq!(reads, 2);
    assert!(now.elapsed() >= sleep_duration);
}

#[tokio::test]
async fn timer_ordering() {
    let now = SystemTime::UNIX_EPOCH;

    let mut timer_queue: TimerQueue<i32> = [
        (now + Duration::from_millis(3600), 1),
        (now + Duration::from_millis(10), 2),
    ]
    .into_iter()
    .collect();

    let result = timer_queue
        .await_timer_with_now(|| now + Duration::from_secs(1))
        .await
        .expect("timer was inserted");

    assert_eq!(result.payload, 2);
}

#[tokio::test]
async fn completed_timers() {
    let now = SystemTime::UNIX_EPOCH;
    let completed_at = now + Duration::from_millis(50);

    let mut timer_queue: TimerQueue<i32> = [
        (now + Duration::from_millis(10), 1),
        (now + Duration::from_millis(20), 2),
    ]
    .into_iter()
    .collect();

    assert_eq!(
        timer_queue
            .await_timer_with_now(|| completed_at)
            .await
            .expect("first timer was inserted")
            .payload,
        1
    );
    assert_eq!(
        timer_queue
            .await_timer_with_now(|| completed_at)
            .await
            .expect("second timer was inserted")
            .payload,
        2
    );
}

#[test]
fn new_queue_is_empty() {
    let queue: TimerQueue<i32> = TimerQueue::new();
    assert!(queue.is_empty());
    assert_eq!(queue.len(), 0);
    assert_eq!(queue.next_payload(), None);
}

#[test]
fn len_tracks_insertions() {
    let mut queue = TimerQueue::new();
    queue.sleep_until(SystemTime::UNIX_EPOCH, 1);
    queue.sleep_until(SystemTime::UNIX_EPOCH + Duration::from_secs(1), 2);
    assert!(!queue.is_empty());
    assert_eq!(queue.len(), 2);
}

#[tokio::test]
async fn earliest_of_many_wakes_first() {
    let now = SystemTime::UNIX_EPOCH;
    let mut queue: TimerQueue<i32> = [
        (now + Duration::from_millis(30), 3),
        (now + Duration::from_millis(10), 1),
        (now + Duration::from_millis(20), 2),
    ]
    .into_iter()
    .collect();

    assert_eq!(
        queue
            .await_timer_with_now(|| now + Duration::from_millis(30))
            .await
            .expect("timer was inserted")
            .payload,
        1
    );
    assert_eq!(queue.len(), 2);
}

#[tokio::test]
async fn entry_into_inner_returns_payload() {
    let now = SystemTime::UNIX_EPOCH;
    let mut queue: TimerQueue<i32> = [(now, 42)].into_iter().collect();
    assert_eq!(
        queue
            .await_timer_with_now(|| now)
            .await
            .expect("timer was inserted")
            .into_inner(),
        42
    );
}

#[tokio::test]
async fn empty_queue_returns_instead_of_pending_forever() {
    let mut queue: TimerQueue<i32> = TimerQueue::new();
    let result = tokio::time::timeout(
        Duration::from_millis(20),
        queue.await_timer_with_now(SystemTime::now),
    )
    .await
    .expect("empty await returned");
    assert!(result.is_none());
    queue.sleep_until(SystemTime::now(), 7);
    assert_eq!(
        queue
            .await_timer_with_now(SystemTime::now)
            .await
            .expect("inserted timer returned")
            .into_inner(),
        7
    );
}

#[test]
fn entry_ordering_is_by_sleep_until() {
    let now = SystemTime::UNIX_EPOCH;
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
    let now = SystemTime::UNIX_EPOCH;
    let mut queue = TimerQueue::with_capacity(2);
    assert!(queue.try_sleep_until(now + Duration::from_secs(2), 1));
    assert!(queue.try_sleep_until(now + Duration::from_secs(1), 2));
    assert!(queue.is_full());
    assert!(!queue.try_sleep_until(now, 3));
    assert_eq!(queue.len(), 2);
    assert_eq!(queue.next_payload(), Some(&2));
    assert_eq!(queue.pop_ready(now).map(TimerEntry::into_inner), None);
    assert_eq!(queue.len(), 2);
    assert!(queue.is_full());
    assert_eq!(
        queue
            .pop_ready(now + Duration::from_secs(1))
            .map(TimerEntry::into_inner),
        Some(2)
    );
    assert_eq!(queue.len(), 1);
    assert!(queue.try_sleep_until(now, 3));
    assert_eq!(queue.len(), 2);
    assert!(queue.is_full());
    assert_eq!(queue.pop_ready(now).map(TimerEntry::into_inner), Some(3));
    assert_eq!(
        queue
            .pop_ready(now + Duration::from_secs(2))
            .map(TimerEntry::into_inner),
        Some(1)
    );
    assert!(queue.is_empty());
}

#[test]
fn zero_capacity_is_bounded() {
    let mut queue = TimerQueue::with_capacity(0);
    assert!(queue.is_full());
    assert!(!queue.try_sleep_until(SystemTime::UNIX_EPOCH, 1));
    assert!(!queue.sleep_until(SystemTime::UNIX_EPOCH, 2));
    assert!(queue.is_empty());
}

#[tokio::test(start_paused = true)]
async fn early_wake_does_not_pop_a_future_hint() {
    let early = SystemTime::UNIX_EPOCH + Duration::from_secs(100);
    let deadline = early + Duration::from_secs(20);
    let mut queue = TimerQueue::new();
    assert!(queue.try_sleep_until(deadline, 1));
    let mut reads = 0;
    let result = queue
        .await_timer_with_now(|| {
            reads += 1;
            if reads <= 2 { early } else { deadline }
        })
        .await
        .expect("early wake returned an empty result");
    assert_eq!(reads, 3, "early wake was not re-checked");
    assert_eq!(result.sleep_until(), deadline);
    assert_eq!(result.into_inner(), 1);
    assert!(queue.is_empty());
}

#[tokio::test(start_paused = true)]
async fn backward_clock_rechecks_instead_of_returning_none() {
    let start = SystemTime::UNIX_EPOCH + Duration::from_secs(100);
    let deadline = start + Duration::from_secs(20);
    let mut queue = TimerQueue::new();
    assert!(queue.try_sleep_until(deadline, 1));
    let mut reads = 0;
    let result = queue
        .await_timer_with_now(|| {
            reads += 1;
            match reads {
                1 => start,
                2 => start - Duration::from_secs(5),
                _ => deadline,
            }
        })
        .await
        .expect("backward clock returned an empty result");
    assert_eq!(reads, 3, "backward clock was not re-checked");
    assert_eq!(result.into_inner(), 1);
    assert!(queue.is_empty());
}

#[test]
fn clear_drops_every_hint() {
    let mut queue = TimerQueue::new();
    queue.sleep_until(SystemTime::UNIX_EPOCH, 1);
    queue.clear();
    assert!(queue.is_empty());
    assert_eq!(queue.next_payload(), None);
}
