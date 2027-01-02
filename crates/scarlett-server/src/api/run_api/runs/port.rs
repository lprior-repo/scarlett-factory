use std::fmt;

use async_trait::async_trait;
use jiff::Timestamp;
use serde_json::Value;

use super::access::Scope;
use super::codec::RunId;
use super::shape::{RunRecord, RunStatus};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StoreError {
    NotFound,
    ParentNotFound,
    Cycle,
    SelfParent,
    Active(RunStatus),
    HasChildren,
    Releasing,
    CleanupPending,
    Budget,
    Contended,
    Database,
}

impl fmt::Display for StoreError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "run store rejected the operation: {self:?}")
    }
}

impl std::error::Error for StoreError {}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Deletion {
    Deleted,
    AlreadyAbsent,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ArchiveOutcome {
    Archived,
    AlreadyArchived,
    Unarchived,
    NotArchived,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Sort {
    #[default]
    CreatedAt,
    UpdatedAt,
    Status,
    Elapsed,
    Repo,
    Title,
    Workflow,
    Changes,
    Size,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Direction {
    Asc,
    #[default]
    Desc,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BoardColumn {
    Pending,
    Runnable,
    Initializing,
    Running,
    Blocked,
    Succeeded,
    Failed,
    Archived,
    Removing,
}

#[derive(Clone, Debug, Default)]
pub struct ListQuery {
    pub limit: u32,
    pub offset: u32,
    pub include_archived: bool,
    pub parent_id: Option<RunId>,
    pub columns: Vec<BoardColumn>,
    pub sort: Sort,
    pub direction: Direction,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RunView {
    pub run: RunRecord,
    pub children: u64,
    pub observed_at: Timestamp,
}

#[derive(Clone, Debug)]
pub struct ListPage {
    pub runs: Vec<RunView>,
    pub total: u64,
}

#[derive(Clone, Debug)]
pub struct Identity {
    pub id: RunId,
    pub workflow_slug: Option<String>,
    pub workflow_name: Option<String>,
    pub repository_origin_url: Option<String>,
}

#[derive(Clone, Debug)]
pub enum Resolution {
    Found(Box<RunView>),
    Ambiguous { total: u64, first: Vec<Identity> },
    Missing,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Settings {
    Stored(Value),
    NotStored,
}

#[async_trait]
pub trait RunStore: Send + Sync {
    async fn list(&self, scope: &Scope, query: &ListQuery) -> Result<ListPage, StoreError>;
    async fn get(&self, scope: &Scope, id: RunId) -> Result<RunView, StoreError>;
    async fn resolve(&self, scope: &Scope, selector: &str) -> Result<Resolution, StoreError>;
    async fn set_title(&self, scope: &Scope, id: RunId, title: &str)
    -> Result<RunView, StoreError>;
    async fn link_parent(
        &self,
        scope: &Scope,
        id: RunId,
        parent: RunId,
    ) -> Result<RunView, StoreError>;
    async fn unlink_parent(&self, scope: &Scope, id: RunId) -> Result<RunView, StoreError>;
    async fn archive(
        &self,
        scope: &Scope,
        id: RunId,
    ) -> Result<(ArchiveOutcome, RunView), StoreError>;
    async fn unarchive(
        &self,
        scope: &Scope,
        id: RunId,
    ) -> Result<(ArchiveOutcome, RunView), StoreError>;
    async fn delete(&self, scope: &Scope, id: RunId, force: bool) -> Result<Deletion, StoreError>;
    async fn settings(&self, scope: &Scope, id: RunId) -> Result<Settings, StoreError>;
}
