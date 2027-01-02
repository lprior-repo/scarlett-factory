use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{TimeZone, Utc};
use tokio::sync::Notify;
use uuid::Uuid;

use super::super::{FailureReason, RunStatus};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use super::{
    EventSource, EventSubscription, FollowConfig, FollowEnd, FollowFrom, GuardError, ItemBody,
    SourceError, StreamGuard, StreamItem, StreamPage, StreamPageRequest, follow, follow_guarded,
    read_page,
};

struct Guard {
    allowed: Arc<AtomicBool>,
    checks: Arc<AtomicUsize>,
}

impl StreamGuard for Guard {
    fn check(&self) -> Pin<Box<dyn Future<Output = Result<(), GuardError>> + Send + '_>> {
        Box::pin(async move {
            self.checks.fetch_add(1, Ordering::SeqCst);
            if self.allowed.load(Ordering::SeqCst) {
                Ok(())
            } else {
                Err(GuardError::Revoked)
            }
        })
    }
}

fn guard(allowed: bool) -> (Arc<AtomicBool>, Arc<AtomicUsize>, Box<dyn StreamGuard>) {
    let flag = Arc::new(AtomicBool::new(allowed));
    let checks = Arc::new(AtomicUsize::new(0));
    let guard = Guard {
        allowed: Arc::clone(&flag),
        checks: Arc::clone(&checks),
    };
    (flag, checks, Box::new(guard))
}

#[derive(Clone)]
struct Memory {
    inner: Arc<Inner>,
}

struct Inner {
    run: Uuid,
    items: Mutex<Vec<StreamItem>>,
    head: Mutex<u64>,
    status: Mutex<RunStatus>,
    exists: Mutex<bool>,
    fail_reads: Mutex<bool>,
    wake: Arc<Notify>,
    subscription_dropped: Arc<Notify>,
}

impl Memory {
    fn new(run: Uuid) -> Self {
        Self {
            inner: Arc::new(Inner {
                run,
                items: Mutex::new(Vec::new()),
                head: Mutex::new(0),
                status: Mutex::new(RunStatus::Running),
                exists: Mutex::new(true),
                fail_reads: Mutex::new(false),
                wake: Arc::new(Notify::new()),
                subscription_dropped: Arc::new(Notify::new()),
            }),
        }
    }

    fn push(&self, body: ItemBody) -> u64 {
        let seq = {
            let mut head = self.inner.head.lock().unwrap();
            *head += 1;
            *head
        };
        self.inner.items.lock().unwrap().push(StreamItem {
            run: self.inner.run,
            seq,
            recorded_at: Utc
                .timestamp_millis_opt(1_700_000_000_000)
                .single()
                .unwrap(),
            body: body.clone(),
        });
        if let ItemBody::Lifecycle { status } = body {
            *self.inner.status.lock().unwrap() = status;
        }
        self.inner.wake.notify_waiters();
        seq
    }

    fn running(&self) -> u64 {
        self.push(ItemBody::Lifecycle {
            status: RunStatus::Running,
        })
    }

    fn records(&self, count: u64) {
        for n in 0..count {
            self.push(ItemBody::Record {
                execution: 0,
                seq: n,
                origin: "test".to_owned(),
                body: serde_json::json!({"n": n}),
            });
        }
    }
}

impl EventSource for Memory {
    type Subscription = Watch;

    fn subscribe(&self, run: Uuid) -> Result<Watch, SourceError> {
        if run != self.inner.run || !*self.inner.exists.lock().unwrap() {
            return Err(SourceError::NotFound);
        }
        Ok(Watch {
            wake: Arc::clone(&self.inner.wake),
            dropped: Arc::clone(&self.inner.subscription_dropped),
        })
    }

    fn read_page(
        &self,
        request: StreamPageRequest,
    ) -> Pin<Box<dyn Future<Output = Result<StreamPage, SourceError>> + Send + '_>> {
        Box::pin(async move {
            if !*self.inner.exists.lock().unwrap() {
                return Err(SourceError::Deleted);
            }
            if *self.inner.fail_reads.lock().unwrap() {
                return Err(SourceError::Failed("storage failed".to_owned()));
            }
            if request.run != self.inner.run {
                return Err(SourceError::NotFound);
            }
            let head = *self.inner.head.lock().unwrap();
            let status = *self.inner.status.lock().unwrap();
            let items = self.inner.items.lock().unwrap();
            let selected: Vec<_> = items
                .iter()
                .filter(|item| item.seq > request.after)
                .take(request.limit)
                .cloned()
                .collect();
            let last = selected.last().map_or(request.after, |item| item.seq);
            Ok(StreamPage {
                has_more: last < head,
                items: selected,
                head,
                status,
            })
        })
    }
}

struct Watch {
    wake: Arc<Notify>,
    dropped: Arc<Notify>,
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.dropped.notify_one();
    }
}

impl EventSubscription for Watch {
    fn changed(&mut self) -> Pin<Box<dyn Future<Output = Result<(), SourceError>> + Send + '_>> {
        Box::pin(async move {
            self.wake.notified().await;
            Ok(())
        })
    }
}

fn run() -> Uuid {
    Uuid::from_u128(0x0123_4567_89ab_cdef_0123_4567_89ab_cdef)
}

fn config() -> FollowConfig {
    FollowConfig {
        buffer: 2,
        batch: 2,
        poll: Duration::from_millis(10),
        stall: Duration::from_millis(30),
    }
}

async fn next(following: &mut super::Following) -> Result<StreamItem, FollowEnd> {
    following.next().await?.ok_or(FollowEnd::Stopped)
}

async fn collect(
    following: &mut super::Following,
    count: usize,
) -> Result<Vec<StreamItem>, FollowEnd> {
    let mut items = Vec::with_capacity(count);
    for _ in 0..count {
        items.push(next(following).await?);
    }
    Ok(items)
}

#[tokio::test]
async fn replay_and_live_have_no_gap_or_duplicate() {
    let source = Memory::new(run());
    source.running();
    source.records(4);
    let mut following = follow(source.clone(), run(), FollowFrom::After(0), config())
        .await
        .unwrap();
    let first = collect(&mut following, 3).await.unwrap();
    source.records(3);
    let rest = collect(&mut following, 4).await.unwrap();
    let seqs: Vec<_> = first
        .iter()
        .chain(rest.iter())
        .map(|item| item.seq)
        .collect();
    assert_eq!(seqs, vec![1, 2, 3, 4, 5, 6, 7]);
}

#[tokio::test]
async fn reconnect_resumes_after_the_last_received_sequence() {
    let source = Memory::new(run());
    source.running();
    source.records(5);
    let mut first = follow(source.clone(), run(), FollowFrom::After(0), config())
        .await
        .unwrap();
    assert_eq!(next(&mut first).await.unwrap().seq, 1);
    assert_eq!(next(&mut first).await.unwrap().seq, 2);
    let cursor = first.resume_after();
    drop(first);
    let mut second = follow(source, run(), FollowFrom::After(cursor), config())
        .await
        .unwrap();
    let seqs = collect(&mut second, 4)
        .await
        .unwrap()
        .iter()
        .map(|item| item.seq)
        .collect::<Vec<_>>();
    assert_eq!(seqs, vec![3, 4, 5, 6]);
}

#[tokio::test]
async fn slow_reader_is_disconnected_with_a_retryable_error() {
    let source = Memory::new(run());
    source.running();
    source.records(8);
    let mut following = follow(source.clone(), run(), FollowFrom::After(0), config())
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    let items = collect(&mut following, 2).await.unwrap();
    assert_eq!(
        items.iter().map(|item| item.seq).collect::<Vec<_>>(),
        vec![1, 2]
    );
    let result = tokio::time::timeout(Duration::from_secs(1), following.next()).await;
    assert_eq!(result.unwrap(), Err(FollowEnd::SlowReader));
    assert!(FollowEnd::SlowReader.retryable());
    tokio::time::timeout(
        Duration::from_secs(1),
        source.inner.subscription_dropped.notified(),
    )
    .await
    .expect("slow-reader termination must drop the producer subscription");
}

#[tokio::test]
async fn client_disconnect_drops_the_producer_subscription() {
    let source = Memory::new(run());
    source.running();
    source.records(2);
    let following = follow(source.clone(), run(), FollowFrom::After(0), config())
        .await
        .unwrap();
    drop(following);
    tokio::time::timeout(
        Duration::from_secs(1),
        source.inner.subscription_dropped.notified(),
    )
    .await
    .expect("dropping Following must cancel the producer and drop its subscription");
}

#[tokio::test]
async fn completed_run_closes_after_the_terminal_event() {
    let source = Memory::new(run());
    source.running();
    source.push(ItemBody::Lifecycle {
        status: RunStatus::Succeeded,
    });
    let mut following = follow(source, run(), FollowFrom::After(0), config())
        .await
        .unwrap();
    assert_eq!(next(&mut following).await.unwrap().seq, 1);
    assert!(next(&mut following).await.unwrap().is_terminal());
    assert_eq!(following.next().await.unwrap(), None);
}

#[tokio::test]
async fn already_completed_run_replays_and_closes() {
    let source = Memory::new(run());
    source.running();
    source.records(3);
    source.push(ItemBody::Lifecycle {
        status: RunStatus::Failed(FailureReason::Cancelled),
    });
    let mut following = follow(source, run(), FollowFrom::After(0), config())
        .await
        .unwrap();
    let items = collect(&mut following, 5).await.unwrap();
    assert_eq!(items.last().unwrap().seq, 5);
    assert_eq!(following.next().await.unwrap(), None);
}

#[tokio::test]
async fn missing_and_deleted_runs_are_visible_errors() {
    let source = Memory::new(run());
    assert_eq!(
        follow(source.clone(), run(), FollowFrom::After(0), config())
            .await
            .err(),
        None
    );
    let mut following = follow(source.clone(), run(), FollowFrom::After(0), config())
        .await
        .unwrap();
    *source.inner.exists.lock().unwrap() = false;
    source.inner.wake.notify_waiters();
    assert_eq!(following.next().await, Err(FollowEnd::Deleted));
    assert_eq!(
        follow(source, run(), FollowFrom::After(0), config())
            .await
            .err(),
        Some(FollowEnd::NotFound)
    );
}

#[tokio::test]
async fn source_failure_is_retryable_and_preserves_the_cursor() {
    let source = Memory::new(run());
    source.running();
    let mut following = follow(source.clone(), run(), FollowFrom::After(0), config())
        .await
        .unwrap();
    assert_eq!(next(&mut following).await.unwrap().seq, 1);
    *source.inner.fail_reads.lock().unwrap() = true;
    source.inner.wake.notify_waiters();
    assert_eq!(
        following.next().await,
        Err(FollowEnd::Source("storage failed".to_owned()))
    );
    assert_eq!(following.resume_after(), 1);
    assert!(FollowEnd::Source("storage failed".to_owned()).retryable());
}

#[tokio::test]
async fn invalid_pages_and_cursors_are_rejected() {
    let source = Memory::new(run());
    source.running();
    assert!(matches!(
        follow(source.clone(), run(), FollowFrom::After(2), config()).await,
        Err(FollowEnd::Source(_))
    ));
    assert_eq!(
        read_page(
            &source,
            StreamPageRequest {
                run: run(),
                after: 0,
                limit: 0,
            },
        )
        .await,
        Err(FollowEnd::InvalidConfig)
    );
}

#[tokio::test]
async fn head_starts_after_committed_history_without_duplicates() {
    let source = Memory::new(run());
    source.running();
    source.records(3);
    let mut following = follow(source.clone(), run(), FollowFrom::Head, config())
        .await
        .unwrap();
    source.records(2);
    let seqs = collect(&mut following, 2)
        .await
        .unwrap()
        .iter()
        .map(|item| item.seq)
        .collect::<Vec<_>>();
    assert_eq!(seqs, vec![5, 6]);
}

#[tokio::test]
async fn revoked_access_stops_the_stream_with_a_non_retryable_end() {
    let source = Memory::new(run());
    source.running();
    source.records(2);
    let (allowed, checks, guard) = guard(true);
    let mut following = follow_guarded(
        source.clone(),
        run(),
        FollowFrom::After(0),
        config(),
        Some(guard),
    )
    .await
    .unwrap();
    assert_eq!(next(&mut following).await.unwrap().seq, 1);
    allowed.store(false, Ordering::SeqCst);
    source.inner.wake.notify_waiters();
    assert_eq!(
        following.next().await,
        Err(FollowEnd::Access(GuardError::Revoked))
    );
    assert_eq!(following.resume_after(), 1);
    assert_eq!(following.next().await, Ok(None));
    assert!(!FollowEnd::Access(GuardError::Revoked).retryable());
    assert!(FollowEnd::Access(GuardError::Unavailable).retryable());
    assert!(checks.load(Ordering::SeqCst) >= 2);
}

#[tokio::test]
async fn authorized_access_keeps_delivering_while_the_guard_allows_it() {
    let source = Memory::new(run());
    source.running();
    let (_, _, guard) = guard(true);
    let mut following = follow_guarded(
        source.clone(),
        run(),
        FollowFrom::After(0),
        config(),
        Some(guard),
    )
    .await
    .unwrap();
    assert_eq!(next(&mut following).await.unwrap().seq, 1);
    source.records(2);
    let seqs = collect(&mut following, 2)
        .await
        .unwrap()
        .iter()
        .map(|item| item.seq)
        .collect::<Vec<_>>();
    assert_eq!(seqs, vec![2, 3]);
}

#[tokio::test]
async fn finished_run_attached_from_the_head_closes_without_an_error() {
    let source = Memory::new(run());
    source.running();
    source.records(2);
    source.push(ItemBody::Lifecycle {
        status: RunStatus::Succeeded,
    });
    let mut following = follow(source, run(), FollowFrom::Head, config())
        .await
        .unwrap();
    assert_eq!(following.next().await.unwrap(), None);
}

#[allow(dead_code)]
fn bounded_queue(_: VecDeque<StreamItem>) {}
