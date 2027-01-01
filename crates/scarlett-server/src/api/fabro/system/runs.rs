use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Mutex;
use std::time::Duration;

use chrono::{DateTime, Utc};

use crate::api::fabro::system::{
    PruneRunEntry, PruneRunsRequest, SystemError, SystemRunCounts, saturating_i64,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunStatus {
    Submitted,
    Pending,
    Runnable,
    Starting,
    Running,
    Blocked,
    Paused,
    Succeeded,
    Failed,
    Cancelled,
    Removing,
    Halted,
}

impl RunStatus {
    pub fn is_active(self) -> bool {
        matches!(
            self,
            Self::Submitted
                | Self::Removing
                | Self::Pending
                | Self::Runnable
                | Self::Starting
                | Self::Running
                | Self::Blocked
                | Self::Paused
        )
    }

    pub fn counts_as_active(self) -> bool {
        matches!(
            self,
            Self::Pending
                | Self::Runnable
                | Self::Starting
                | Self::Running
                | Self::Blocked
                | Self::Paused
        )
    }

    pub fn uses_scheduler_slot(self) -> bool {
        matches!(
            self,
            Self::Starting | Self::Running | Self::Blocked | Self::Paused
        )
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Submitted => "submitted",
            Self::Pending => "pending",
            Self::Runnable => "runnable",
            Self::Starting => "starting",
            Self::Running => "running",
            Self::Blocked => "blocked",
            Self::Paused => "paused",
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::Removing => "removing",
            Self::Halted => "halted",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParentScopeHeld {
    Held,
    NotHeld,
}

impl ParentScopeHeld {
    pub fn from_parent(parent: &RunRecord) -> Self {
        if matches!(parent.status, RunStatus::Running | RunStatus::Halted) || parent.has_held_scope
        {
            Self::Held
        } else {
            Self::NotHeld
        }
    }

    fn is_held(self) -> bool {
        self == Self::Held
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunRecord {
    pub id: String,
    pub project_id: String,
    pub workflow_name: String,
    pub workflow_graph_name: Option<String>,
    pub workflow_slug: Option<String>,
    pub status: RunStatus,
    pub started_at: Option<DateTime<Utc>>,
    pub ended_at: Option<DateTime<Utc>>,
    pub size_bytes: u64,
    pub labels: BTreeMap<String, String>,
    pub orphan: bool,
    pub deletion_protected: bool,
    pub has_children: bool,
    pub parent_running_or_halted: bool,
    parent_scope_held: ParentScopeHeld,
    pub has_queued_or_running_step: bool,
    pub has_timer: bool,
    pub has_held_scope: bool,
}

impl RunRecord {
    pub fn new(
        id: impl Into<String>,
        project_id: impl Into<String>,
        status: RunStatus,
        parent_scope_held: ParentScopeHeld,
    ) -> Self {
        Self {
            id: id.into(),
            project_id: project_id.into(),
            workflow_name: "-".to_owned(),
            workflow_graph_name: None,
            workflow_slug: None,
            status,
            started_at: None,
            ended_at: None,
            size_bytes: 0,
            labels: BTreeMap::new(),
            orphan: false,
            deletion_protected: false,
            has_children: false,
            parent_running_or_halted: false,
            parent_scope_held,
            has_queued_or_running_step: false,
            has_timer: false,
            has_held_scope: false,
        }
    }

    fn workflow_matches(&self, pattern: &str) -> bool {
        [
            Some(self.workflow_name.as_str()),
            self.workflow_graph_name.as_deref(),
            self.workflow_slug.as_deref(),
        ]
        .into_iter()
        .flatten()
        .any(|name| name.contains(pattern))
    }

    fn start_time(&self) -> String {
        self.started_at
            .map(|time| time.to_rfc3339())
            .unwrap_or_default()
    }

    pub fn deletion_blocked(&self) -> bool {
        self.deletion_protected
            || self.has_children
            || self.parent_running_or_halted
            || self.parent_scope_held.is_held()
            || self.has_queued_or_running_step
            || self.has_timer
            || self.has_held_scope
            || self.status == RunStatus::Halted
    }
}

pub trait RunStore: Send + Sync {
    fn counts<'a>(
        &'a self,
        project_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<SystemRunCounts, SystemError>> + Send + 'a>>;
    fn list<'a>(
        &'a self,
        project_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<RunRecord>, SystemError>> + Send + 'a>>;
    fn list_all<'a>(
        &'a self,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<RunRecord>, SystemError>> + Send + 'a>>;
    fn delete<'a>(
        &'a self,
        project_id: &'a str,
        run_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<(), SystemError>> + Send + 'a>>;
}

#[derive(Debug, Clone)]
pub struct PrunePlan {
    pub run_ids: Vec<String>,
    pub rows: Vec<PruneRunEntry>,
    pub total_size_bytes: u64,
}
#[derive(Default)]
pub struct SystemRunStore {
    records: Mutex<Vec<RunRecord>>,
}

impl SystemRunStore {
    pub fn new(records: Vec<RunRecord>) -> Self {
        Self {
            records: Mutex::new(records),
        }
    }

    pub fn insert(&self, record: RunRecord) -> Result<(), SystemError> {
        let mut records = self
            .records
            .lock()
            .map_err(|_| SystemError::Store("run store lock poisoned".to_owned()))?;
        records.push(record);
        Ok(())
    }

    fn scoped_records(&self, project_id: &str) -> Result<Vec<RunRecord>, SystemError> {
        let records = self
            .records
            .lock()
            .map_err(|_| SystemError::Store("run store lock poisoned".to_owned()))?;
        Ok(records
            .iter()
            .filter(|record| record.project_id == project_id)
            .cloned()
            .collect())
    }
}

impl RunStore for SystemRunStore {
    fn counts<'a>(
        &'a self,
        project_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<SystemRunCounts, SystemError>> + Send + 'a>> {
        Box::pin(async move {
            let records = self.scoped_records(project_id)?;
            Ok(SystemRunCounts {
                total: saturating_i64(records.len()),
                active: saturating_i64(
                    records
                        .iter()
                        .filter(|record| record.status.counts_as_active())
                        .count(),
                ),
                scheduler_slots_used: saturating_i64(
                    records
                        .iter()
                        .filter(|record| record.status.uses_scheduler_slot())
                        .count(),
                ),
            })
        })
    }

    fn list<'a>(
        &'a self,
        project_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<RunRecord>, SystemError>> + Send + 'a>> {
        Box::pin(async move { self.scoped_records(project_id) })
    }

    fn list_all<'a>(
        &'a self,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<RunRecord>, SystemError>> + Send + 'a>> {
        Box::pin(async move {
            let records = self
                .records
                .lock()
                .map_err(|_| SystemError::Store("run store lock poisoned".to_owned()))?;
            Ok(records.clone())
        })
    }

    fn delete<'a>(
        &'a self,
        project_id: &'a str,
        run_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<(), SystemError>> + Send + 'a>> {
        Box::pin(async move {
            let mut records = self
                .records
                .lock()
                .map_err(|_| SystemError::Store("run store lock poisoned".to_owned()))?;
            let index = records
                .iter()
                .position(|record| record.project_id == project_id && record.id == run_id)
                .ok_or_else(|| SystemError::Store(format!("run {run_id:?} was not found")))?;
            let record = records.get(index).ok_or_else(|| {
                SystemError::Store("run store changed during deletion".to_owned())
            })?;
            if record.status.is_active() || record.deletion_blocked() {
                return Err(SystemError::Conflict(
                    "run is protected from deletion".to_owned(),
                ));
            }
            records.remove(index);
            Ok(())
        })
    }
}

pub async fn plan_prune(
    store: &dyn RunStore,
    project_id: &str,
    request: &PruneRunsRequest,
    now: DateTime<Utc>,
) -> Result<PrunePlan, SystemError> {
    let mut records = store.list(project_id).await?;
    records.retain(|record| matches_filters(record, request));
    let explicit =
        request.before.is_some() || request.workflow.is_some() || !request.labels.is_empty();
    let threshold = match request.older_than.as_deref() {
        Some(raw) => Some(parse_system_duration(raw)?),
        None if !explicit => Some(Duration::from_secs(24 * 60 * 60)),
        None => None,
    };
    if let Some(threshold) = threshold {
        let delta = chrono::Duration::from_std(threshold)
            .map_err(|_| SystemError::BadRequest("duration is too large".to_owned()))?;
        let cutoff = now
            .checked_sub_signed(delta)
            .ok_or_else(|| SystemError::BadRequest("duration is too large".to_owned()))?;
        records.retain(|record| {
            record
                .ended_at
                .or(record.started_at)
                .is_some_and(|time| time < cutoff)
        });
    }
    records.retain(|record| !record.status.is_active() && !record.deletion_blocked());
    records.sort_by(|left, right| {
        right
            .started_at
            .cmp(&left.started_at)
            .then_with(|| right.id.cmp(&left.id))
    });
    let rows = records
        .iter()
        .map(|record| PruneRunEntry {
            run_id: record.id.clone(),
            dir_name: record.id.clone(),
            workflow_name: record.workflow_name.clone(),
            size_bytes: saturating_i64(record.size_bytes),
        })
        .collect::<Vec<_>>();
    let total_size_bytes = records
        .iter()
        .try_fold(0_u64, |total, record| total.checked_add(record.size_bytes))
        .ok_or_else(|| SystemError::Store("run size overflow".to_owned()))?;
    Ok(PrunePlan {
        run_ids: records.into_iter().map(|record| record.id).collect(),
        rows,
        total_size_bytes,
    })
}

fn matches_filters(record: &RunRecord, request: &PruneRunsRequest) -> bool {
    if record.orphan && !request.orphans {
        return false;
    }
    if request.before.as_deref().is_some_and(|before| {
        !record.start_time().is_empty() && record.start_time().as_str() >= before
    }) {
        return false;
    }
    if request
        .workflow
        .as_deref()
        .is_some_and(|pattern| !record.workflow_matches(pattern))
    {
        return false;
    }
    request
        .labels
        .iter()
        .all(|(key, value)| record.labels.get(key) == Some(value))
}

pub fn parse_system_duration(raw: &str) -> Result<Duration, SystemError> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err(SystemError::BadRequest("empty duration string".to_owned()));
    }
    let split = raw.char_indices().last().map_or(0, |(index, _)| index);
    let (number, unit) = raw.split_at(split);
    let amount = number
        .parse::<u64>()
        .map_err(|error| SystemError::BadRequest(error.to_string()))?;
    let seconds = match unit {
        "h" => amount.checked_mul(60 * 60),
        "d" => amount.checked_mul(24 * 60 * 60),
        _ => {
            return Err(SystemError::BadRequest(format!(
                "invalid duration unit '{unit}' in '{raw}' (expected 'h' or 'd')"
            )));
        }
    }
    .ok_or_else(|| SystemError::BadRequest("duration is too large".to_owned()))?;
    Ok(Duration::from_secs(seconds))
}
