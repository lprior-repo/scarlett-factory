use scarlett_durable::timer_queue::{TimerEntry, TimerQueue};
use std::time::{Duration, SystemTime};

#[tokio::test]
async fn simple_timer_wakes_with_payload() {
    let mut queue: TimerQueue<i32> = TimerQueue::new();
    queue.sleep_until(SystemTime::now() + Duration::from_millis(10), 1);
    assert_eq!(
        queue
            .await_timer()
            .await
            .expect("timer was inserted")
            .into_inner(),
        1
    );
}

#[tokio::test]
async fn earliest_entry_wakes_first() {
    let now = SystemTime::now();
    let mut queue: TimerQueue<i32> = [
        (now + Duration::from_millis(3600), 1),
        (now + Duration::from_millis(10), 2),
    ]
    .into_iter()
    .collect();
    assert_eq!(
        queue
            .await_timer()
            .await
            .expect("timer was inserted")
            .into_inner(),
        2
    );
}

#[tokio::test]
async fn completed_timers_drain_in_order() {
    let now = SystemTime::now();
    let mut queue: TimerQueue<i32> = [
        (now + Duration::from_millis(10), 1),
        (now + Duration::from_millis(20), 2),
    ]
    .into_iter()
    .collect();
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(
        queue
            .await_timer()
            .await
            .expect("timer was inserted")
            .into_inner(),
        1
    );
    assert_eq!(
        queue
            .await_timer()
            .await
            .expect("timer was inserted")
            .into_inner(),
        2
    );
}

#[test]
fn entry_ordering_is_by_sleep_until() {
    let now = SystemTime::now();
    let early = TimerEntry::new(now, 1);
    let late = TimerEntry::new(now + Duration::from_secs(1), 2);
    assert!(early < late);
    assert_eq!(early.sleep_until(), now);
}
