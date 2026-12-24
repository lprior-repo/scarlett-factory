use std::collections::VecDeque;
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::task::{Context, Poll, Waker};
use std::time::{Duration, Instant};

pub const SSE_HEARTBEAT_INTERVAL: Duration = Duration::from_secs(25);
pub const SSE_MAX_PENDING_FRAMES: usize = 5_000;
pub const SSE_MAX_PENDING_AGE: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SseFrame(Arc<str>);

impl SseFrame {
    pub fn new(frame: impl Into<Arc<str>>) -> Self {
        Self(frame.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    fn connected() -> Self {
        Self::new(Arc::<str>::from(": connected\n\n"))
    }

    fn heartbeat() -> Self {
        Self::new(Arc::<str>::from(": heartbeat\n\n"))
    }

    fn done() -> Self {
        Self::new(Arc::<str>::from("data: [DONE]\n\n"))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SseView {
    Full,
    Lean,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct ProducerBatchId(u64);

impl ProducerBatchId {
    pub fn new(value: u64) -> Self {
        Self(value)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SseMessage {
    Raw(SseFrame),
    DisplaySnapshot {
        frame: SseFrame,
        producer_batch: ProducerBatchId,
    },
}

impl SseMessage {
    pub fn raw(frame: SseFrame) -> Self {
        Self::Raw(frame)
    }

    pub fn display_snapshot(frame: SseFrame, producer_batch: ProducerBatchId) -> Self {
        Self::DisplaySnapshot {
            frame,
            producer_batch,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventFrames {
    full: SseMessage,
    lean: Option<SseMessage>,
}

impl EventFrames {
    pub fn shared(frame: SseFrame) -> Self {
        Self {
            full: SseMessage::raw(frame.clone()),
            lean: Some(SseMessage::raw(frame)),
        }
    }

    pub fn full_only(frame: SseFrame) -> Self {
        Self {
            full: SseMessage::raw(frame),
            lean: None,
        }
    }

    pub fn display_snapshot(frame: SseFrame, producer_batch: ProducerBatchId) -> Self {
        Self {
            full: SseMessage::display_snapshot(frame, producer_batch),
            lean: None,
        }
    }

    pub fn with_views(full: SseMessage, lean: Option<SseMessage>) -> Self {
        Self { full, lean }
    }

    fn for_view(&self, view: SseView) -> Option<&SseMessage> {
        match view {
            SseView::Full => Some(&self.full),
            SseView::Lean => self.lean.as_ref(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionSseError {
    SessionShutdown,
    ResourceExhausted,
}

impl fmt::Display for SessionSseError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SessionShutdown => formatter.write_str("session SSE fanout is shut down"),
            Self::ResourceExhausted => formatter.write_str("session SSE resources are exhausted"),
        }
    }
}

impl std::error::Error for SessionSseError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionSseCloseReason {
    SessionShutdown,
    SlowConsumer,
    ResourceExhausted,
    ConsumerDisconnected,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SubscriberStatus {
    Open,
    Shutdown { done_delivered: bool },
    Closed(SessionSseCloseReason),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum QueuedKind {
    Raw,
    DisplaySnapshot(ProducerBatchId),
}

struct QueuedFrame {
    frame: SseFrame,
    kind: QueuedKind,
    queued_at: Instant,
}

struct SubscriberQueue {
    view: SseView,
    frames: VecDeque<QueuedFrame>,
    last_activity: Instant,
    waker: Option<Waker>,
    wake_pending: bool,
    status: SubscriberStatus,
}

type SubscriberRef = Arc<Mutex<SubscriberQueue>>;
type SubscriberWeak = Weak<Mutex<SubscriberQueue>>;
type SubscriberList = Arc<Vec<SubscriberWeak>>;

impl SubscriberQueue {
    fn new(
        view: SseView,
        now: Instant,
        initial_frames: Vec<SseMessage>,
    ) -> Result<Self, SessionSseError> {
        let mut queue = Self {
            view,
            frames: VecDeque::new(),
            last_activity: now,
            waker: None,
            wake_pending: false,
            status: SubscriberStatus::Open,
        };
        let connected = SseMessage::raw(SseFrame::connected());
        if !queue.enqueue(&connected, now, false) {
            return Err(SessionSseError::ResourceExhausted);
        }
        initial_frames.into_iter().try_for_each(|frame| {
            if queue.enqueue(&frame, now, false) {
                Ok(())
            } else {
                Err(SessionSseError::ResourceExhausted)
            }
        })?;
        queue.wake_pending = false;
        Ok(queue)
    }

    fn enqueue(&mut self, message: &SseMessage, now: Instant, notify: bool) -> bool {
        if self.status != SubscriberStatus::Open {
            return false;
        }
        let (frame, kind) = match message {
            SseMessage::Raw(frame) => (frame, QueuedKind::Raw),
            SseMessage::DisplaySnapshot {
                frame,
                producer_batch,
            } => (frame, QueuedKind::DisplaySnapshot(*producer_batch)),
        };
        if self.view == SseView::Full
            && let QueuedKind::DisplaySnapshot(batch) = kind
        {
            self.frames.retain(|queued| match queued.kind {
                QueuedKind::Raw => true,
                QueuedKind::DisplaySnapshot(older) => older >= batch,
            });
        }
        if self.pending_is_expired(now) {
            self.close(SessionSseCloseReason::SlowConsumer);
            return false;
        }
        if self.frames.len() >= SSE_MAX_PENDING_FRAMES {
            self.close(SessionSseCloseReason::SlowConsumer);
            return false;
        }
        if self.frames.try_reserve(1).is_err() {
            self.close(SessionSseCloseReason::ResourceExhausted);
            return false;
        }
        let queued_at = now.max(self.last_activity);
        self.frames.push_back(QueuedFrame {
            frame: frame.clone(),
            kind,
            queued_at,
        });
        self.last_activity = queued_at;
        self.wake_pending |= notify;
        true
    }

    fn mark_shutdown(&mut self, now: Instant) {
        if self.status != SubscriberStatus::Open {
            return;
        }
        if self.pending_is_expired(now) {
            self.close(SessionSseCloseReason::SlowConsumer);
            return;
        }
        self.status = SubscriberStatus::Shutdown {
            done_delivered: false,
        };
        self.wake_pending = true;
    }

    fn pending_is_expired(&self, now: Instant) -> bool {
        self.frames.front().is_some_and(|frame| {
            now.saturating_duration_since(frame.queued_at) > SSE_MAX_PENDING_AGE
        })
    }

    fn close(&mut self, reason: SessionSseCloseReason) {
        self.frames.clear();
        self.status = SubscriberStatus::Closed(reason);
        self.wake_pending = true;
    }
}

struct SessionState<S> {
    snapshot: S,
    subscribers: SubscriberList,
    shutdown: bool,
}

pub struct SessionSseFanout<E, S, R, P> {
    state: Mutex<SessionState<S>>,
    reducer: R,
    projection: P,
    event: std::marker::PhantomData<fn(&E)>,
}

impl<E, S, R, P> SessionSseFanout<E, S, R, P>
where
    R: Fn(&mut S, &E) + Send + Sync,
    P: Fn(&S, SseView) -> Vec<SseMessage> + Send + Sync,
{
    pub fn new(initial_snapshot: S, reducer: R, projection: P) -> Self {
        Self {
            state: Mutex::new(SessionState {
                snapshot: initial_snapshot,
                subscribers: Arc::new(Vec::new()),
                shutdown: false,
            }),
            reducer,
            projection,
            event: std::marker::PhantomData,
        }
    }

    pub fn subscribe(
        &self,
        view: SseView,
        now: Instant,
    ) -> Result<SessionSseSubscription, SessionSseError> {
        self.subscribe_with_tail(view, now, None)
    }

    pub fn subscribe_with_tail(
        &self,
        view: SseView,
        now: Instant,
        tail: Option<SseMessage>,
    ) -> Result<SessionSseSubscription, SessionSseError> {
        let mut state = lock(&self.state);
        if state.shutdown {
            return Err(SessionSseError::SessionShutdown);
        }
        prune_subscribers(&mut state.subscribers)?;
        let mut initial_frames = (self.projection)(&state.snapshot, view);
        initial_frames.extend(tail);
        let subscriber = Arc::new(Mutex::new(SubscriberQueue::new(view, now, initial_frames)?));
        let subscribers = subscribers_mut(&mut state.subscribers)?;
        subscribers
            .try_reserve(1)
            .map_err(|_| SessionSseError::ResourceExhausted)?;
        subscribers.push(Arc::downgrade(&subscriber));
        Ok(SessionSseSubscription { subscriber })
    }

    pub fn publish(
        &self,
        event: &E,
        frames: &EventFrames,
        now: Instant,
    ) -> Result<usize, SessionSseError> {
        self.publish_with(event, |_| std::slice::from_ref(frames), now)
    }

    pub fn publish_with<I: AsRef<[EventFrames]>>(
        &self,
        event: &E,
        project: impl FnOnce(&S) -> I,
        now: Instant,
    ) -> Result<usize, SessionSseError> {
        let (subscribers, delivered) = {
            let mut state = lock(&self.state);
            if state.shutdown {
                return Err(SessionSseError::SessionShutdown);
            }
            prune_subscribers(&mut state.subscribers)?;
            (self.reducer)(&mut state.snapshot, event);
            let frames = project(&state.snapshot);
            let frames = frames.as_ref();
            let subscribers = Arc::clone(&state.subscribers);
            let delivered = subscribers
                .iter()
                .filter_map(Weak::upgrade)
                .map(|subscriber| {
                    let mut queue = lock(&subscriber);
                    let view = queue.view;
                    frames
                        .iter()
                        .filter_map(|frame| frame.for_view(view))
                        .filter(|frame| queue.enqueue(frame, now, true))
                        .count()
                })
                .sum();
            (subscribers, delivered)
        };
        wake_subscribers(&subscribers);
        Ok(delivered)
    }

    pub fn shutdown(&self, now: Instant) -> bool {
        let subscribers = {
            let mut state = lock(&self.state);
            if state.shutdown {
                return false;
            }
            state.shutdown = true;
            let subscribers = Arc::clone(&state.subscribers);
            subscribers
                .iter()
                .filter_map(Weak::upgrade)
                .for_each(|subscriber| lock(&subscriber).mark_shutdown(now));
            subscribers
        };
        wake_subscribers(&subscribers);
        true
    }

    pub fn is_shutdown(&self) -> bool {
        lock(&self.state).shutdown
    }
}

pub struct SessionSseSubscription {
    subscriber: SubscriberRef,
}

impl SessionSseSubscription {
    pub fn poll_frame(
        &mut self,
        now: Instant,
        context: &mut Context<'_>,
    ) -> Poll<Option<SseFrame>> {
        let mut state = lock(&self.subscriber);
        if let SubscriberStatus::Closed(_) = state.status {
            return Poll::Ready(None);
        }
        if state.pending_is_expired(now) {
            state.close(SessionSseCloseReason::SlowConsumer);
            return Poll::Ready(None);
        }
        if let Some(frame) = state.frames.pop_front() {
            return Poll::Ready(Some(frame.frame));
        }
        match state.status {
            SubscriberStatus::Open => {
                if now.saturating_duration_since(state.last_activity) >= SSE_HEARTBEAT_INTERVAL {
                    state.last_activity = now.max(state.last_activity);
                    Poll::Ready(Some(SseFrame::heartbeat()))
                } else {
                    match state.waker.as_ref() {
                        Some(waker) if waker.will_wake(context.waker()) => {}
                        _ => state.waker = Some(context.waker().clone()),
                    }
                    Poll::Pending
                }
            }
            SubscriberStatus::Shutdown {
                done_delivered: false,
            } => {
                state.status = SubscriberStatus::Shutdown {
                    done_delivered: true,
                };
                Poll::Ready(Some(SseFrame::done()))
            }
            SubscriberStatus::Shutdown {
                done_delivered: true,
            } => {
                state.status = SubscriberStatus::Closed(SessionSseCloseReason::SessionShutdown);
                Poll::Ready(None)
            }
            SubscriberStatus::Closed(_) => Poll::Ready(None),
        }
    }

    pub fn next_deadline(&self) -> Option<Instant> {
        let state = lock(&self.subscriber);
        if state.status != SubscriberStatus::Open {
            return None;
        }
        match state.frames.front() {
            Some(frame) => frame
                .queued_at
                .checked_add(SSE_MAX_PENDING_AGE)
                .and_then(|deadline| deadline.checked_add(Duration::from_nanos(1))),
            None => state.last_activity.checked_add(SSE_HEARTBEAT_INTERVAL),
        }
    }

    pub fn close_reason(&self) -> Option<SessionSseCloseReason> {
        match lock(&self.subscriber).status {
            SubscriberStatus::Closed(reason) => Some(reason),
            SubscriberStatus::Shutdown {
                done_delivered: true,
            } => Some(SessionSseCloseReason::SessionShutdown),
            SubscriberStatus::Open
            | SubscriberStatus::Shutdown {
                done_delivered: false,
            } => None,
        }
    }
}

impl Drop for SessionSseSubscription {
    fn drop(&mut self) {
        let mut state = lock(&self.subscriber);
        if state.status != SubscriberStatus::Closed(SessionSseCloseReason::SessionShutdown)
            && state.status != SubscriberStatus::Closed(SessionSseCloseReason::ConsumerDisconnected)
            && state.status != SubscriberStatus::Closed(SessionSseCloseReason::SlowConsumer)
            && state.status != SubscriberStatus::Closed(SessionSseCloseReason::ResourceExhausted)
        {
            state.close(SessionSseCloseReason::ConsumerDisconnected);
            state.waker = None;
            state.wake_pending = false;
        }
    }
}

fn subscribers_mut(
    subscribers: &mut SubscriberList,
) -> Result<&mut Vec<SubscriberWeak>, SessionSseError> {
    if Arc::get_mut(subscribers).is_none() {
        let mut copied = Vec::new();
        copied
            .try_reserve(subscribers.len())
            .map_err(|_| SessionSseError::ResourceExhausted)?;
        copied.extend(subscribers.iter().cloned());
        *subscribers = Arc::new(copied);
    }
    match Arc::get_mut(subscribers) {
        Some(entries) => Ok(entries),
        None => Err(SessionSseError::ResourceExhausted),
    }
}

fn prune_subscribers(subscribers: &mut SubscriberList) -> Result<(), SessionSseError> {
    if !subscribers
        .iter()
        .any(|subscriber| subscriber.strong_count() == 0)
    {
        return Ok(());
    }
    let mut live = Vec::new();
    live.try_reserve(subscribers.len())
        .map_err(|_| SessionSseError::ResourceExhausted)?;
    live.extend(
        subscribers
            .iter()
            .filter(|subscriber| subscriber.strong_count() != 0)
            .cloned(),
    );
    *subscribers = Arc::new(live);
    Ok(())
}

fn wake_subscribers(subscribers: &[SubscriberWeak]) {
    subscribers
        .iter()
        .filter_map(Weak::upgrade)
        .filter_map(|subscriber| {
            let mut queue = lock(&subscriber);
            if queue.wake_pending {
                queue.wake_pending = false;
                queue.waker.take()
            } else {
                None
            }
        })
        .for_each(Waker::wake);
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => PoisonError::into_inner(poisoned),
    }
}
