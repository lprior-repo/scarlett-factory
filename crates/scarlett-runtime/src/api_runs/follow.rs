use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde_json::Value;
use thiserror::Error;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;
use uuid::Uuid;

use super::RunStatus;

#[cfg(test)]
mod tests;

pub const STREAM_PAGE_MAX: usize = 1000;
pub const DEFAULT_BUFFER: usize = 256;
pub const DEFAULT_BATCH: usize = 256;
pub const DEFAULT_POLL: Duration = Duration::from_secs(1);
pub const DEFAULT_STALL: Duration = Duration::from_secs(10);

#[derive(Clone, Debug, PartialEq)]
pub enum ItemBody {
    Record {
        execution: i32,
        seq: u64,
        origin: String,
        body: Value,
    },
    Lifecycle {
        status: RunStatus,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct StreamItem {
    pub run: Uuid,
    pub seq: u64,
    pub recorded_at: DateTime<Utc>,
    pub body: ItemBody,
}

impl StreamItem {
    pub fn is_terminal(&self) -> bool {
        matches!(&self.body, ItemBody::Lifecycle { status } if status.is_terminal())
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct StreamPage {
    pub items: Vec<StreamItem>,
    pub head: u64,
    pub status: RunStatus,
    pub has_more: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StreamPageRequest {
    pub run: Uuid,
    pub after: u64,
    pub limit: usize,
}

#[derive(Clone, Debug, Eq, Error, PartialEq)]
pub enum SourceError {
    #[error("run not found")]
    NotFound,
    #[error("run was deleted")]
    Deleted,
    #[error("event source: {0}")]
    Failed(String),
}

pub trait EventSubscription: Send {
    fn changed(&mut self) -> Pin<Box<dyn Future<Output = Result<(), SourceError>> + Send + '_>>;
}

pub trait EventSource: Send + Sync + 'static {
    type Subscription: EventSubscription;

    fn subscribe(&self, run: Uuid) -> Result<Self::Subscription, SourceError>;

    fn read_page(
        &self,
        request: StreamPageRequest,
    ) -> Pin<Box<dyn Future<Output = Result<StreamPage, SourceError>> + Send + '_>>;
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FollowFrom {
    Head,
    After(u64),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FollowConfig {
    pub buffer: usize,
    pub batch: usize,
    pub poll: Duration,
    pub stall: Duration,
}

impl Default for FollowConfig {
    fn default() -> Self {
        Self {
            buffer: DEFAULT_BUFFER,
            batch: DEFAULT_BATCH,
            poll: DEFAULT_POLL,
            stall: DEFAULT_STALL,
        }
    }
}

impl FollowConfig {
    fn check(&self) -> Result<(), FollowEnd> {
        if self.buffer == 0 || self.batch == 0 || self.batch > STREAM_PAGE_MAX {
            return Err(FollowEnd::InvalidConfig);
        }
        if self.poll.is_zero() || self.stall.is_zero() {
            return Err(FollowEnd::InvalidConfig);
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Eq, Error, PartialEq)]
pub enum GuardError {
    #[error("access to this run is no longer authorized; reconnect to re-authenticate")]
    Revoked,
    #[error("run access could not be re-verified; reconnect")]
    Unavailable,
}

impl GuardError {
    pub fn retryable(&self) -> bool {
        matches!(self, Self::Unavailable)
    }
}

pub trait StreamGuard: Send + Sync {
    fn check(&self) -> Pin<Box<dyn Future<Output = Result<(), GuardError>> + Send + '_>>;
}

#[derive(Clone, Debug, Eq, Error, PartialEq)]
pub enum FollowEnd {
    #[error("invalid follower configuration")]
    InvalidConfig,
    #[error("{0}")]
    Access(#[from] GuardError),
    #[error("run finished before its terminal event was published")]
    Terminal,
    #[error("reader too slow; reconnect after the last received sequence")]
    SlowReader,
    #[error("run not found")]
    NotFound,
    #[error("run was deleted while followed")]
    Deleted,
    #[error("{0}")]
    Source(String),
    #[error("follower stopped unexpectedly; reconnect after the last received sequence")]
    Stopped,
}

impl FollowEnd {
    pub fn retryable(&self) -> bool {
        match self {
            Self::Access(error) => error.retryable(),
            _ => matches!(self, Self::SlowReader | Self::Source(_) | Self::Stopped),
        }
    }
}

impl From<SourceError> for FollowEnd {
    fn from(error: SourceError) -> Self {
        match error {
            SourceError::NotFound => Self::NotFound,
            SourceError::Deleted => Self::Deleted,
            SourceError::Failed(message) => Self::Source(message),
        }
    }
}

pub struct Following {
    receiver: mpsc::Receiver<StreamItem>,
    end: Option<oneshot::Receiver<Option<FollowEnd>>>,
    task: JoinHandle<()>,
    cursor: u64,
    guard: Option<Box<dyn StreamGuard>>,
    pending_item: Option<StreamItem>,
    poll: Duration,
}

impl Following {
    pub async fn next(&mut self) -> Result<Option<StreamItem>, FollowEnd> {
        if self.end.is_none() {
            return Ok(None);
        }
        if let Err(error) = self.receive_authorized().await {
            self.task.abort();
            self.receiver.close();
            self.pending_item = None;
            self.end = None;
            return Err(error.into());
        }
        if let Some(item) = self.pending_item.take() {
            self.cursor = item.seq;
            return Ok(Some(item));
        }
        let result = match self.end.as_mut() {
            Some(end) => match end.await {
                Ok(None) => Ok(None),
                Ok(Some(end)) => Err(end),
                Err(_) => Err(FollowEnd::Stopped),
            },
            None => Ok(None),
        };
        self.end = None;
        result
    }

    async fn receive_authorized(&mut self) -> Result<(), GuardError> {
        let Some(guard) = &self.guard else {
            self.pending_item = self.receiver.recv().await;
            return Ok(());
        };
        while self.pending_item.is_none() {
            match tokio::time::timeout(self.poll, self.receiver.recv()).await {
                Ok(Some(item)) => self.pending_item = Some(item),
                Ok(None) => return Ok(()),
                Err(_) => guard.check().await?,
            }
        }
        guard.check().await
    }

    pub fn resume_after(&self) -> u64 {
        self.cursor
    }
}

impl Drop for Following {
    fn drop(&mut self) {
        self.task.abort();
    }
}

pub async fn read_page<S>(source: &S, request: StreamPageRequest) -> Result<StreamPage, FollowEnd>
where
    S: EventSource + ?Sized,
{
    if request.limit == 0 || request.limit > STREAM_PAGE_MAX {
        return Err(FollowEnd::InvalidConfig);
    }
    let page = source.read_page(request).await?;
    validate_page(request.run, request.after, request.limit, &page)?;
    Ok(page)
}

pub async fn follow<S>(
    source: S,
    run: Uuid,
    from: FollowFrom,
    config: FollowConfig,
) -> Result<Following, FollowEnd>
where
    S: EventSource,
{
    follow_guarded(source, run, from, config, None).await
}

pub async fn follow_guarded<S>(
    source: S,
    run: Uuid,
    from: FollowFrom,
    config: FollowConfig,
    guard: Option<Box<dyn StreamGuard>>,
) -> Result<Following, FollowEnd>
where
    S: EventSource,
{
    config.check()?;
    let subscription = source.subscribe(run)?;
    let after = match from {
        FollowFrom::Head => 0,
        FollowFrom::After(seq) => seq,
    };
    let first = read_page(
        &source,
        StreamPageRequest {
            run,
            after,
            limit: config.batch,
        },
    )
    .await?;
    let (cursor, pending) = match from {
        FollowFrom::Head => (first.head, None),
        FollowFrom::After(seq) => (seq, Some(first)),
    };
    let (sender, receiver) = mpsc::channel(config.buffer);
    let (end_sender, end) = oneshot::channel();
    let task = Task {
        source,
        run,
        config,
        sender,
        end: end_sender,
        subscription,
        pending,
        head_started: matches!(from, FollowFrom::Head),
    };
    let handle = crate::background::spawn(task.run(cursor));
    Ok(Following {
        receiver,
        end: Some(end),
        task: handle,
        cursor,
        guard,
        pending_item: None,
        poll: config.poll,
    })
}

fn validate_page(run: Uuid, after: u64, limit: usize, page: &StreamPage) -> Result<(), FollowEnd> {
    if after > page.head || page.items.len() > limit || (page.has_more && page.items.is_empty()) {
        return Err(FollowEnd::Source(
            "event source returned an invalid page".to_owned(),
        ));
    }
    let mut previous = after;
    for item in &page.items {
        let expected = previous
            .checked_add(1)
            .ok_or_else(|| FollowEnd::Source("event source sequence overflow".to_owned()))?;
        if item.run != run || item.seq != expected || item.seq > page.head {
            return Err(FollowEnd::Source(
                "event source returned an invalid sequence".to_owned(),
            ));
        }
        previous = item.seq;
    }
    if (page.has_more && previous >= page.head) || (!page.has_more && previous != page.head) {
        return Err(FollowEnd::Source(
            "event source omitted committed events".to_owned(),
        ));
    }
    Ok(())
}

struct Task<S: EventSource> {
    source: S,
    run: Uuid,
    config: FollowConfig,
    sender: mpsc::Sender<StreamItem>,
    end: oneshot::Sender<Option<FollowEnd>>,
    subscription: S::Subscription,
    pending: Option<StreamPage>,
    head_started: bool,
}

enum Step {
    Continue,
    Finished,
}

impl<S> Task<S>
where
    S: EventSource,
{
    async fn run(mut self, cursor: u64) {
        let end = self.drive(cursor).await.err();
        let _ = self.end.send(end);
    }

    async fn drive(&mut self, mut cursor: u64) -> Result<(), FollowEnd> {
        let mut terminal_seen_without_item = 0u32;
        loop {
            let page = match self.pending.take() {
                Some(page) => page,
                None => read_task_page(&self.source, self.run, cursor, self.config.batch).await?,
            };
            for item in page.items {
                let terminal = item.is_terminal();
                let seq = item.seq;
                deliver(&self.sender, &self.config, item).await?;
                cursor = seq;
                if terminal {
                    return Ok(());
                }
            }
            if page.has_more {
                terminal_seen_without_item = 0;
                continue;
            }
            if page.status.is_terminal() && cursor >= page.head {
                if self.head_started && terminal_seen_without_item >= 1 {
                    return Ok(());
                }
                terminal_seen_without_item += 1;
                if terminal_seen_without_item >= 3 {
                    return Err(FollowEnd::Terminal);
                }
                if let Step::Finished = self.wait().await? {
                    return Ok(());
                }
                continue;
            }
            terminal_seen_without_item = 0;
            if let Step::Finished = self.wait().await? {
                return Ok(());
            }
        }
    }

    async fn wait(&mut self) -> Result<Step, FollowEnd> {
        tokio::select! {
            changed = self.subscription.changed() => {
                changed?;
                Ok(Step::Continue)
            }
            () = tokio::time::sleep(self.config.poll) => Ok(Step::Continue),
            () = self.sender.closed() => Ok(Step::Finished),
        }
    }
}

async fn deliver(
    sender: &mpsc::Sender<StreamItem>,
    config: &FollowConfig,
    item: StreamItem,
) -> Result<(), FollowEnd> {
    match sender.send_timeout(item, config.stall).await {
        Ok(()) => Ok(()),
        Err(mpsc::error::SendTimeoutError::Timeout(_)) => Err(FollowEnd::SlowReader),
        Err(mpsc::error::SendTimeoutError::Closed(_)) => Err(FollowEnd::Stopped),
    }
}

async fn read_task_page<S>(
    source: &S,
    run: Uuid,
    cursor: u64,
    batch: usize,
) -> Result<StreamPage, FollowEnd>
where
    S: EventSource + ?Sized,
{
    read_page(
        source,
        StreamPageRequest {
            run,
            after: cursor,
            limit: batch,
        },
    )
    .await
    .map_err(|error| match error {
        FollowEnd::NotFound => FollowEnd::Deleted,
        other => other,
    })
}
