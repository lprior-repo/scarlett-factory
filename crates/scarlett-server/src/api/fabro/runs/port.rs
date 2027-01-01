use async_trait::async_trait;
use chrono::Utc;
use serde_json::Value;

use super::codec::RunId;
use super::shape::RunRecord;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StoreError {
    NotFound,
    ParentNotFound,
    Cycle,
    SelfParent,
    Active,
    HasChildren,
    Releasing,
    Database,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Deletion {
    Deleted,
    AlreadyAbsent,
    Releasing,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ArchiveOutcome {
    Archived,
    AlreadyArchived,
    Unarchived,
    NotArchived,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Sort {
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

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Direction {
    Asc,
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

impl BoardColumn {
    pub fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "pending" => Self::Pending,
            "runnable" => Self::Runnable,
            "initializing" => Self::Initializing,
            "running" => Self::Running,
            "blocked" => Self::Blocked,
            "succeeded" => Self::Succeeded,
            "failed" => Self::Failed,
            "archived" => Self::Archived,
            "removing" => Self::Removing,
            _ => return None,
        })
    }

    fn rank(self) -> Option<u8> {
        match self {
            Self::Pending => Some(0),
            Self::Runnable => Some(1),
            Self::Initializing => Some(2),
            Self::Running => Some(3),
            Self::Blocked => Some(4),
            Self::Succeeded => Some(5),
            Self::Failed => Some(6),
            Self::Archived => None,
            Self::Removing => Some(8),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct ListQuery {
    pub limit: usize,
    pub offset: usize,
    pub include_archived: bool,
    pub parent_id: Option<RunId>,
    pub columns: Vec<BoardColumn>,
    pub sort: Option<Sort>,
    pub direction: Direction,
}

impl Direction {
    fn is_desc(self) -> bool {
        matches!(self, Self::Desc)
    }
}

impl Default for Direction {
    fn default() -> Self {
        Self::Desc
    }
}

#[derive(Clone, Debug)]
pub struct ListPage {
    pub runs: Vec<RunRecord>,
    pub children: Vec<(RunId, u64)>,
    pub total: u64,
}

#[derive(Clone, Debug)]
pub struct Identity {
    pub id: RunId,
    pub workflow_slug: Option<String>,
    pub workflow_name: Option<String>,
    pub repository_origin_url: Option<String>,
}

#[async_trait]
pub trait RunStore: Send + Sync {
    fn project_exists(&self, project: &str) -> bool;
    async fn list(&self, project: &str, query: &ListQuery) -> Result<ListPage, StoreError>;
    async fn get(&self, project: &str, id: RunId) -> Result<Option<RunRecord>, StoreError>;
    async fn children_count(&self, project: &str, id: RunId) -> Result<u64, StoreError>;
    async fn engine_children_count(&self, project: &str, id: RunId) -> Result<u64, StoreError>;
    async fn identities(&self, project: &str) -> Result<Vec<Identity>, StoreError>;
    async fn set_title(&self, project: &str, id: RunId, title: &str) -> Result<RunRecord, StoreError>;
    async fn link_parent(&self, project: &str, id: RunId, parent: RunId) -> Result<RunRecord, StoreError>;
    async fn unlink_parent(&self, project: &str, id: RunId) -> Result<RunRecord, StoreError>;
    async fn archive(&self, project: &str, id: RunId) -> Result<(ArchiveOutcome, RunRecord), StoreError>;
    async fn unarchive(&self, project: &str, id: RunId) -> Result<(ArchiveOutcome, RunRecord), StoreError>;
    async fn delete(&self, project: &str, id: RunId, force: bool) -> Result<Deletion, StoreError>;
    async fn settings(&self, project: &str, id: RunId) -> Result<Option<Value>, StoreError>;
}

pub fn matches_columns(run: &RunRecord, columns: &[BoardColumn], include_archived: bool) -> bool {
    if columns.is_empty() {
        return include_archived || run.archived_at.is_none();
    }
    let archived_selected = columns.iter().any(|column| column.rank().is_none());
    if run.archived_at.is_some() {
        return archived_selected;
    }
    let rank = run.status.board_rank();
    columns.iter().any(|column| column.rank() == Some(rank))
}

pub fn sort_runs(runs: &mut [RunRecord], query: &ListQuery) {
    let descending = query.direction.is_desc();
    let sort = query.sort.unwrap_or(Sort::CreatedAt);
    runs.sort_by(|left, right| {
        let ordering = match sort {
            Sort::Title => left.title.to_lowercase().cmp(&right.title.to_lowercase()),
            Sort::Status => super::shape::status_rank(left).cmp(&super::shape::status_rank(right)),
            Sort::UpdatedAt => left.created_at.cmp(&right.created_at),
            Sort::Elapsed => elapsed_ms(left).cmp(&elapsed_ms(right)),
            Sort::Workflow => left.workflow_name.cmp(&right.workflow_name),
            Sort::Repo => left.repository_origin_url.cmp(&right.repository_origin_url),
            Sort::CreatedAt | Sort::Changes | Sort::Size => left.created_at.cmp(&right.created_at),
        };
        let ordering = if descending { ordering.reverse() } else { ordering };
        ordering.then_with(|| right.id.cmp(&left.id))
    });
}

fn elapsed_ms(run: &RunRecord) -> i64 {
    let start = run.started_at.unwrap_or(run.created_at);
    let end = run.completed_at.unwrap_or_else(Utc::now);
    (end - start).num_milliseconds()
}
