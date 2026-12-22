use std::error::Error;
use std::sync::{Arc, Barrier};
use std::task::{Context, Poll, Waker};
use std::thread;
use std::time::{Duration, Instant};

use scarlett_runtime::stream::session_sse::{
    EventFrames, ProducerBatchId, SSE_HEARTBEAT_INTERVAL, SSE_MAX_PENDING_AGE,
    SSE_MAX_PENDING_FRAMES, SessionSseCloseReason, SessionSseError, SessionSseFanout,
    SessionSseSubscription, SseFrame, SseMessage, SseView,
};

fn context() -> (Waker, Context<'static>) {
    let waker = Waker::noop().clone();
    let context = Context::from_waker(Waker::noop());
    (waker, context)
}

fn next_frame(subscription: &mut SessionSseSubscription, now: Instant) -> Result<SseFrame, String> {
    let (_waker, mut context) = context();
    match subscription.poll_frame(now, &mut context) {
        Poll::Ready(Some(frame)) => Ok(frame),
        other => Err(format!("expected a frame, received {other:?}")),
    }
}

fn snapshot(value: &u64, view: SseView) -> Vec<SseMessage> {
    match view {
        SseView::Full => vec![SseMessage::display_snapshot(
            SseFrame::new(format!("data: snapshot={value}\n\n")),
            ProducerBatchId::new(0),
        )],
        SseView::Lean => Vec::new(),
    }
}

fn reduce(snapshot: &mut u64, amount: &u64) {
    *snapshot = snapshot.saturating_add(*amount);
}

type TestHub = SessionSseFanout<u64, u64, fn(&mut u64, &u64), fn(&u64, SseView) -> Vec<SseMessage>>;

fn make_hub() -> TestHub {
    SessionSseFanout::new(0, reduce, snapshot)
}

#[test]
fn given_publish_in_progress_when_subscribed_then_snapshot_precedes_callbacks()
-> Result<(), Box<dyn Error>> {
    let entered = Arc::new(Barrier::new(2));
    let release = Arc::new(Barrier::new(2));
    let reducer_entered = Arc::clone(&entered);
    let reducer_release = Arc::clone(&release);
    let hub = Arc::new(SessionSseFanout::new(
        0_u64,
        move |snapshot: &mut u64, amount: &u64| {
            if *amount == 1 {
                let _ = reducer_entered.wait();
                let _ = reducer_release.wait();
            }
            *snapshot = snapshot.saturating_add(*amount);
        },
        snapshot,
    ));
    let start = Instant::now();
    let publisher_hub = Arc::clone(&hub);
    let publisher = thread::spawn(move || {
        publisher_hub.publish(
            &1,
            &EventFrames::shared(SseFrame::new("data: callback-1\n\n")),
            start + Duration::from_secs(1),
        )
    });
    let _ = entered.wait();
    let subscribe_started = Arc::new(Barrier::new(2));
    let subscriber_started = Arc::clone(&subscribe_started);
    let subscriber_hub = Arc::clone(&hub);
    let subscriber = thread::spawn(move || {
        let _ = subscriber_started.wait();
        subscriber_hub.subscribe(SseView::Full, start + Duration::from_secs(2))
    });
    let _ = subscribe_started.wait();
    let _ = release.wait();
    let published = publisher
        .join()
        .map_err(|_| std::io::Error::other("publisher thread panicked"))??;
    assert_eq!(published, 0);
    let mut subscription = subscriber
        .join()
        .map_err(|_| std::io::Error::other("subscriber thread panicked"))??;
    assert_eq!(
        next_frame(&mut subscription, start)?.as_str(),
        ": connected\n\n"
    );
    assert_eq!(
        next_frame(&mut subscription, start)?.as_str(),
        "data: snapshot=1\n\n"
    );
    hub.publish(
        &2,
        &EventFrames::shared(SseFrame::new("data: callback-2\n\n")),
        start + Duration::from_secs(3),
    )?;
    assert_eq!(
        next_frame(&mut subscription, start)?.as_str(),
        "data: callback-2\n\n"
    );
    Ok(())
}

#[test]
fn given_full_and_lean_views_when_display_events_arrive_then_raw_callbacks_keep_order()
-> Result<(), Box<dyn Error>> {
    let hub = make_hub();
    let now = Instant::now();
    let mut full = hub.subscribe(SseView::Full, now)?;
    let mut lean = hub.subscribe(SseView::Lean, now)?;
    assert_eq!(next_frame(&mut full, now)?.as_str(), ": connected\n\n");
    assert_eq!(next_frame(&mut full, now)?.as_str(), "data: snapshot=0\n\n");
    assert_eq!(next_frame(&mut lean, now)?.as_str(), ": connected\n\n");
    assert!(matches!(
        {
            let (_waker, mut context) = context();
            lean.poll_frame(now, &mut context)
        },
        Poll::Pending
    ));
    hub.publish(
        &1,
        &EventFrames::shared(SseFrame::new("data: raw-callback\n\n")),
        now,
    )?;
    hub.publish(
        &2,
        &EventFrames::display_snapshot(
            SseFrame::new("data: display-state\n\n"),
            ProducerBatchId::new(1),
        ),
        now,
    )?;
    assert_eq!(
        next_frame(&mut full, now)?.as_str(),
        "data: raw-callback\n\n"
    );
    assert_eq!(
        next_frame(&mut full, now)?.as_str(),
        "data: display-state\n\n"
    );
    assert_eq!(
        next_frame(&mut lean, now)?.as_str(),
        "data: raw-callback\n\n"
    );
    assert!(matches!(
        {
            let (_waker, mut context) = context();
            lean.poll_frame(now, &mut context)
        },
        Poll::Pending
    ));
    Ok(())
}
#[test]
fn given_live_reconnect_when_subscribed_then_initial_state_events_follow_connected_in_order()
-> Result<(), Box<dyn Error>> {
    let initial_state_events = vec![
        SseMessage::raw(SseFrame::new("data: initial-state-1\n\n")),
        SseMessage::raw(SseFrame::new("data: initial-state-2\n\n")),
    ];
    let hub = SessionSseFanout::new(7_u64, reduce, move |snapshot: &u64, view| match view {
        SseView::Full => vec![SseMessage::display_snapshot(
            SseFrame::new(format!("data: snapshot={snapshot}\n\n")),
            ProducerBatchId::new(7),
        )],
        SseView::Lean => initial_state_events.clone(),
    });
    let now = Instant::now();
    let mut full = hub.subscribe(SseView::Full, now)?;
    let mut lean = hub.subscribe(SseView::Lean, now)?;
    assert_eq!(next_frame(&mut full, now)?.as_str(), ": connected\n\n");
    assert_eq!(next_frame(&mut full, now)?.as_str(), "data: snapshot=7\n\n");
    assert_eq!(next_frame(&mut lean, now)?.as_str(), ": connected\n\n");
    assert_eq!(
        next_frame(&mut lean, now)?.as_str(),
        "data: initial-state-1\n\n"
    );
    assert_eq!(
        next_frame(&mut lean, now)?.as_str(),
        "data: initial-state-2\n\n"
    );
    hub.publish(
        &1,
        &EventFrames::shared(SseFrame::new("data: live-callback\n\n")),
        now,
    )?;
    assert_eq!(
        next_frame(&mut lean, now)?.as_str(),
        "data: live-callback\n\n"
    );
    Ok(())
}

#[test]
fn given_queued_snapshots_when_newer_batch_arrives_then_only_older_snapshots_coalesce()
-> Result<(), Box<dyn Error>> {
    let hub = make_hub();
    let now = Instant::now();
    let mut full = hub.subscribe(SseView::Full, now)?;
    hub.publish(
        &1,
        &EventFrames::shared(SseFrame::new("data: semantic-1\n\n")),
        now,
    )?;
    hub.publish(
        &1,
        &EventFrames::display_snapshot(
            SseFrame::new("data: snapshot-1a\n\n"),
            ProducerBatchId::new(1),
        ),
        now,
    )?;
    hub.publish(
        &1,
        &EventFrames::display_snapshot(
            SseFrame::new("data: snapshot-1b\n\n"),
            ProducerBatchId::new(1),
        ),
        now,
    )?;
    hub.publish(
        &1,
        &EventFrames::shared(SseFrame::new("data: semantic-2\n\n")),
        now,
    )?;
    hub.publish(
        &1,
        &EventFrames::display_snapshot(
            SseFrame::new("data: snapshot-2a\n\n"),
            ProducerBatchId::new(2),
        ),
        now,
    )?;
    hub.publish(
        &1,
        &EventFrames::display_snapshot(
            SseFrame::new("data: snapshot-2b\n\n"),
            ProducerBatchId::new(2),
        ),
        now,
    )?;
    assert_eq!(next_frame(&mut full, now)?.as_str(), ": connected\n\n");
    assert_eq!(next_frame(&mut full, now)?.as_str(), "data: semantic-1\n\n");
    assert_eq!(next_frame(&mut full, now)?.as_str(), "data: semantic-2\n\n");
    assert_eq!(
        next_frame(&mut full, now)?.as_str(),
        "data: snapshot-2a\n\n"
    );
    assert_eq!(
        next_frame(&mut full, now)?.as_str(),
        "data: snapshot-2b\n\n"
    );
    Ok(())
}

#[test]
fn given_full_queue_when_newer_snapshot_arrives_then_capacity_is_checked_after_coalescing()
-> Result<(), Box<dyn Error>> {
    let hub = make_hub();
    let now = Instant::now();
    let mut full = hub.subscribe(SseView::Full, now)?;
    (0..SSE_MAX_PENDING_FRAMES - 2).try_for_each(|number| {
        let frame = SseFrame::new(format!("data: semantic-{number}\n\n"));
        hub.publish(&1, &EventFrames::shared(frame), now)?;
        Ok::<(), SessionSseError>(())
    })?;
    assert_eq!(
        hub.publish(
            &1,
            &EventFrames::display_snapshot(
                SseFrame::new("data: newest-snapshot\n\n"),
                ProducerBatchId::new(1),
            ),
            now,
        )?,
        1
    );
    assert_eq!(full.close_reason(), None);
    assert_eq!(next_frame(&mut full, now)?.as_str(), ": connected\n\n");
    assert_eq!(next_frame(&mut full, now)?.as_str(), "data: semantic-0\n\n");
    Ok(())
}

#[test]
fn given_dropped_and_slow_clients_when_publishing_then_fast_client_keeps_order()
-> Result<(), Box<dyn Error>> {
    let hub = make_hub();
    let now = Instant::now();
    let mut dropped = hub.subscribe(SseView::Lean, now)?;
    let mut slow = hub.subscribe(SseView::Lean, now)?;
    let mut fast = hub.subscribe(SseView::Lean, now)?;
    assert_eq!(next_frame(&mut dropped, now)?.as_str(), ": connected\n\n");
    assert_eq!(next_frame(&mut slow, now)?.as_str(), ": connected\n\n");
    assert_eq!(next_frame(&mut fast, now)?.as_str(), ": connected\n\n");
    drop(dropped);
    for number in 1..=SSE_MAX_PENDING_FRAMES + 1 {
        let frame = SseFrame::new(format!("data: {number}\n\n"));
        hub.publish(&1, &EventFrames::shared(frame.clone()), now)?;
        let actual = next_frame(&mut fast, now).map_err(std::io::Error::other)?;
        assert_eq!(actual.as_str(), frame.as_str());
    }
    let (_waker, mut context) = context();
    assert!(matches!(
        slow.poll_frame(now, &mut context),
        Poll::Ready(None)
    ));
    assert_eq!(
        slow.close_reason(),
        Some(SessionSseCloseReason::SlowConsumer)
    );
    assert!(!hub.is_shutdown());
    Ok(())
}

#[test]
fn given_injected_time_when_idle_or_backlogged_then_heartbeat_and_age_are_bounded()
-> Result<(), Box<dyn Error>> {
    let hub = make_hub();
    let start = Instant::now();
    let mut idle = hub.subscribe(SseView::Lean, start)?;
    assert_eq!(next_frame(&mut idle, start)?.as_str(), ": connected\n\n");
    assert_eq!(
        idle.next_deadline(),
        start.checked_add(SSE_HEARTBEAT_INTERVAL)
    );
    let (_waker, mut context) = context();
    assert!(matches!(
        idle.poll_frame(start + Duration::from_secs(24), &mut context),
        Poll::Pending
    ));
    assert_eq!(
        idle.poll_frame(start + SSE_HEARTBEAT_INTERVAL, &mut context),
        Poll::Ready(Some(SseFrame::new(": heartbeat\n\n")))
    );
    let mut slow = hub.subscribe(SseView::Lean, start)?;
    assert_eq!(next_frame(&mut slow, start)?.as_str(), ": connected\n\n");
    hub.publish(
        &1,
        &EventFrames::shared(SseFrame::new("data: pending\n\n")),
        start,
    )?;
    let expiry = start + SSE_MAX_PENDING_AGE + Duration::from_nanos(1);
    assert_eq!(slow.next_deadline(), Some(expiry));
    assert!(matches!(
        slow.poll_frame(expiry, &mut context),
        Poll::Ready(None)
    ));
    assert_eq!(
        slow.close_reason(),
        Some(SessionSseCloseReason::SlowConsumer)
    );
    Ok(())
}

#[test]
fn given_explicit_shutdown_or_consumer_drop_when_streaming_then_done_is_explicit_only()
-> Result<(), Box<dyn Error>> {
    let now = Instant::now();
    let hub = make_hub();
    let mut active = hub.subscribe(SseView::Lean, now)?;
    let mut disconnected = hub.subscribe(SseView::Lean, now)?;
    assert_eq!(next_frame(&mut active, now)?.as_str(), ": connected\n\n");
    assert_eq!(
        next_frame(&mut disconnected, now)?.as_str(),
        ": connected\n\n"
    );
    drop(disconnected);
    assert!(!hub.is_shutdown());
    hub.publish(
        &1,
        &EventFrames::shared(SseFrame::new("data: before-shutdown\n\n")),
        now,
    )?;
    assert_eq!(
        next_frame(&mut active, now)?.as_str(),
        "data: before-shutdown\n\n"
    );
    assert!(hub.shutdown(now));
    assert!(!hub.shutdown(now));
    assert_eq!(next_frame(&mut active, now)?.as_str(), "data: [DONE]\n\n");
    let (_waker, mut context) = context();
    assert!(matches!(
        active.poll_frame(now, &mut context),
        Poll::Ready(None)
    ));
    assert_eq!(
        active.close_reason(),
        Some(SessionSseCloseReason::SessionShutdown)
    );
    assert!(matches!(
        hub.publish(
            &1,
            &EventFrames::shared(SseFrame::new("data: after-shutdown\n\n")),
            now
        ),
        Err(SessionSseError::SessionShutdown)
    ));
    assert!(matches!(
        hub.subscribe(SseView::Lean, now),
        Err(SessionSseError::SessionShutdown)
    ));
    Ok(())
}
