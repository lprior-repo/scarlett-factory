mod page;
mod signal;

use std::time::Duration;

use chrono::{DateTime, Utc};
use serde_json::Value;
use sqlx::PgPool;
use thiserror::Error;
use tokio::sync::{mpsc, oneshot};
use uuid::Uuid;

use super::{ApiRunError, RunStatus, Scope};
pub use signal::{CHANNEL, Signals};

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
pub struct Page {
    pub items: Vec<StreamItem>,
    pub head: u64,
    pub status: RunStatus,
    pub has_more: bool,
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
    fn check(&self) -> Result<(), ApiRunError> {
        if self.buffer == 0 || self.poll.is_zero() || self.stall.is_zero() {
            return Err(ApiRunError::Invalid("follow config"));
        }
        if self.batch == 0 || self.batch > STREAM_PAGE_MAX {
            return Err(ApiRunError::Invalid("follow config"));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Eq, Error, PartialEq)]
pub enum FollowEnd {
    #[error("reader too slow, resume after the last received sequence")]
    SlowReader,
    #[error("run not found")]
    NotFound,
    #[error("run was deleted while followed")]
    Deleted,
    #[error("database: {0}")]
    Database(String),
    #[error("follower stopped")]
    Stopped,
}

impl From<ApiRunError> for FollowEnd {
    fn from(error: ApiRunError) -> Self {
        match error {
            ApiRunError::NotFound => Self::NotFound,
            other => Self::Database(other.to_string()),
        }
    }
}

pub async fn read_page(
    pool: &PgPool,
    scope: &Scope,
    run: Uuid,
    after: u64,
    limit: usize,
) -> Result<Page, ApiRunError> {
    if limit == 0 {
        return Err(ApiRunError::Invalid("limit"));
    }
    if limit > STREAM_PAGE_MAX {
        return Err(ApiRunError::TooLarge("limit"));
    }
    let head = page::head(pool, scope, run).await?;
    let (items, has_more) = page::items(pool, run, after, limit).await?;
    Ok(page::page_of(head, items, has_more))
}

pub async fn head(pool: &PgPool, scope: &Scope, run: Uuid) -> Result<u64, ApiRunError> {
    Ok(page::head(pool, scope, run).await?.head)
}

pub struct Following {
    receiver: mpsc::Receiver<StreamItem>,
    end: Option<oneshot::Receiver<FollowEnd>>,
}

impl Following {
    pub async fn next(&mut self) -> Result<Option<StreamItem>, FollowEnd> {
        match self.receiver.recv().await {
            Some(item) => Ok(Some(item)),
            None => match self.end.take() {
                Some(end) => match end.await {
                    Ok(FollowEnd::Stopped) | Err(_) => Ok(None),
                    Ok(end) => Err(end),
                },
                None => Ok(None),
            },
        }
    }
}

pub async fn follow(
    pool: &PgPool,
    signals: &Signals,
    scope: &Scope,
    run: Uuid,
    from: FollowFrom,
    config: FollowConfig,
) -> Result<Following, ApiRunError> {
    config.check()?;
    let subscription = signals.subscribe(run);
    let opened = page::head(pool, scope, run).await?;
    let cursor = match from {
        FollowFrom::Head => opened.head,
        FollowFrom::After(seq) => seq,
    };
    let (sender, receiver) = mpsc::channel(config.buffer);
    let (end_sender, end) = oneshot::channel();
    let task = Task {
        pool: pool.clone(),
        scope: scope.clone(),
        run,
        config,
        sender,
        end: end_sender,
        subscription,
    };
    tokio::spawn(task.run(cursor));
    Ok(Following {
        receiver,
        end: Some(end),
    })
}

struct Task {
    pool: PgPool,
    scope: Scope,
    run: Uuid,
    config: FollowConfig,
    sender: mpsc::Sender<StreamItem>,
    end: oneshot::Sender<FollowEnd>,
    subscription: signal::Subscription,
}

enum Step {
    Continue,
    Finished,
}

impl Task {
    async fn run(mut self, cursor: u64) {
        let end = match self.drive(cursor).await {
            Ok(()) => FollowEnd::Stopped,
            Err(end) => end,
        };
        let _ = self.end.send(end);
    }

    async fn drive(&mut self, mut cursor: u64) -> Result<(), FollowEnd> {
        loop {
            let page = match read_page(&self.pool, &self.scope, self.run, cursor, self.config.batch)
                .await
            {
                Err(ApiRunError::NotFound) => return Err(FollowEnd::Deleted),
                other => other?,
            };
            let delivered_any = !page.items.is_empty();
            for item in page.items {
                cursor = item.seq;
                let terminal = item.is_terminal();
                self.deliver(item).await?;
                if terminal {
                    return Ok(());
                }
            }
            if page.has_more {
                continue;
            }
            if page.status.is_terminal() && cursor >= page.head && !delivered_any {
                return Ok(());
            }
            if page.status.is_terminal() && cursor >= page.head {
                continue;
            }
            if let Step::Finished = self.wait().await {
                return Ok(());
            }
        }
    }

    async fn deliver(&self, item: StreamItem) -> Result<(), FollowEnd> {
        match self.sender.send_timeout(item, self.config.stall).await {
            Ok(()) => Ok(()),
            Err(mpsc::error::SendTimeoutError::Timeout(_)) => Err(FollowEnd::SlowReader),
            Err(mpsc::error::SendTimeoutError::Closed(_)) => Err(FollowEnd::Stopped),
        }
    }

    async fn wait(&mut self) -> Step {
        tokio::select! {
            () = self.subscription.changed() => Step::Continue,
            () = tokio::time::sleep(self.config.poll) => Step::Continue,
            () = self.sender.closed() => Step::Finished,
        }
    }
}
