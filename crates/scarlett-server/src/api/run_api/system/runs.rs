use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use jiff::{SignedDuration, Timestamp};
use scarlett_runtime::flow::store::prune::{ProjectRun, StoredStatus};

use super::{
    PruneRunEntry, PruneRunsRequest, RequestScope, SystemError, SystemRepairRunIssue,
    SystemRunCounts, saturating_i64,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunStatus {
    Submitted,
    Pending,
    Running,
    Succeeded,
    Failed,
    Cancelled,
    Halted,
}

impl RunStatus {
    pub fn is_active(self) -> bool {
        matches!(self, Self::Submitted | Self::Pending | Self::Running)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Submitted => "submitted",
            Self::Pending => "pending",
            Self::Running => "running",
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::Halted => "halted",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParentScope {
    held: bool,
}

impl ParentScope {
    fn of(run: &ProjectRun) -> Self {
        Self {
            held: run.parent_holds_scope(),
        }
    }

    pub fn is_held(self) -> bool {
        self.held
    }

    #[cfg(test)]
    pub(super) fn from_parent(parent: Option<&RunRecord>) -> Self {
        Self {
            held: parent.is_some_and(|parent| parent.has_held_scope),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunRecord {
    pub id: String,
    pub workflow_name: String,
    pub status: RunStatus,
    pub started_at: Option<Timestamp>,
    pub ended_at: Option<Timestamp>,
    pub size_bytes: u64,
    pub labels: BTreeMap<String, String>,
    pub orphan: bool,
    pub has_children: bool,
    pub parent_running_or_halted: bool,
    pub parent_scope: ParentScope,
    pub has_queued_or_running_step: bool,
    pub has_timer: bool,
    pub has_held_scope: bool,
}

impl From<&ProjectRun> for RunRecord {
    fn from(run: &ProjectRun) -> Self {
        Self {
            id: run.id().to_string(),
            workflow_name: run.workflow().unwrap_or("-").to_owned(),
            status: match run.status() {
                StoredStatus::Submitted => RunStatus::Submitted,
                StoredStatus::Running => RunStatus::Running,
                StoredStatus::Succeeded => RunStatus::Succeeded,
                StoredStatus::Failed => RunStatus::Failed,
                StoredStatus::Cancelled => RunStatus::Cancelled,
                StoredStatus::Halted => RunStatus::Halted,
            },
            started_at: Some(run.created_at()),
            ended_at: run.finished_at(),
            size_bytes: run.size_bytes(),
            labels: run
                .labels()
                .iter()
                .filter_map(|(key, value)| Some((key.clone(), value.as_str()?.to_owned())))
                .collect(),
            orphan: run.is_orphan(),
            has_children: run.has_children(),
            parent_running_or_halted: run.parent_unfinished(),
            parent_scope: ParentScope::of(run),
            has_queued_or_running_step: run.has_step(),
            has_timer: run.has_timer(),
            has_held_scope: run.holds_scope(),
        }
    }
}

impl RunRecord {
    fn start_time(&self) -> String {
        self.started_at.map(rfc3339).unwrap_or_default()
    }

    pub fn deletion_blocked(&self) -> bool {
        self.status.is_active()
            || self.status == RunStatus::Halted
            || self.has_children
            || self.parent_running_or_halted
            || self.parent_scope.is_held()
            || self.has_queued_or_running_step
            || self.has_timer
            || self.has_held_scope
    }
}

pub fn rfc3339(time: Timestamp) -> String {
    let nanos = time.subsec_nanosecond().unsigned_abs();
    let format = match nanos {
        0 => "%Y-%m-%dT%H:%M:%S%:z",
        nanos if nanos.is_multiple_of(1_000_000) => "%Y-%m-%dT%H:%M:%S%.3f%:z",
        nanos if nanos.is_multiple_of(1_000) => "%Y-%m-%dT%H:%M:%S%.6f%:z",
        _ => "%Y-%m-%dT%H:%M:%S%.9f%:z",
    };
    time.strftime(format).to_string()
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HostRunUsage {
    pub database_bytes: u64,
    pub finished_run_bytes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Deletion {
    Removed,
    Protected,
    Absent,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PruneDeletion {
    pub run_id: String,
    pub outcome: Deletion,
    pub size_bytes: u64,
}

pub type StoreFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T, SystemError>> + Send + 'a>>;

pub trait RunStore: Send + Sync {
    fn counts<'a>(&'a self, scope: &'a RequestScope) -> StoreFuture<'a, SystemRunCounts>;
    fn list<'a>(&'a self, scope: &'a RequestScope) -> StoreFuture<'a, Vec<RunRecord>>;
    fn host_usage(&self) -> StoreFuture<'_, HostRunUsage>;
    fn repair_issues<'a>(
        &'a self,
        scope: &'a RequestScope,
    ) -> StoreFuture<'a, Vec<SystemRepairRunIssue>>;
    fn prune<'a>(
        &'a self,
        scope: &'a RequestScope,
        run_ids: &'a [String],
    ) -> StoreFuture<'a, Vec<PruneDeletion>>;
}

#[derive(Debug, Clone)]
pub struct PrunePlan {
    pub rows: Vec<PruneRunEntry>,
    pub total_size_bytes: u64,
}

pub async fn plan_prune(
    store: &dyn RunStore,
    scope: &RequestScope,
    request: &PruneRunsRequest,
    now: Timestamp,
) -> Result<PrunePlan, SystemError> {
    let explicit =
        request.before.is_some() || request.workflow.is_some() || !request.labels.is_empty();
    let threshold = match request.older_than.as_deref() {
        Some(raw) => Some(parse_system_duration(raw)?),
        None if !explicit => Some(Duration::from_secs(24 * 60 * 60)),
        None => None,
    };
    let cutoff = threshold
        .map(|threshold| {
            SignedDuration::try_from(threshold)
                .and_then(|threshold| now.checked_sub(threshold))
                .map_err(|_| SystemError::BadRequest("duration is too large".to_owned()))
        })
        .transpose()?;
    let mut records = store.list(scope).await?;
    records.retain(|record| {
        !record.deletion_blocked()
            && matches_filters(record, request)
            && cutoff.is_none_or(|cutoff| {
                record
                    .ended_at
                    .or(record.started_at)
                    .is_some_and(|time| time < cutoff)
            })
    });
    records.sort_by(|left, right| {
        right
            .started_at
            .cmp(&left.started_at)
            .then_with(|| right.id.cmp(&left.id))
    });
    let total_size_bytes = records
        .iter()
        .try_fold(0_u64, |total, record| total.checked_add(record.size_bytes))
        .ok_or_else(|| SystemError::Store("run size overflow".to_owned()))?;
    let rows = records
        .into_iter()
        .map(|record| PruneRunEntry {
            dir_name: record.id.clone(),
            run_id: record.id,
            workflow_name: record.workflow_name,
            size_bytes: saturating_i64(record.size_bytes),
        })
        .collect();
    Ok(PrunePlan {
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
        .is_some_and(|pattern| !record.workflow_name.contains(pattern))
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
