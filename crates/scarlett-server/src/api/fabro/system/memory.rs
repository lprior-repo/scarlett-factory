use std::sync::Mutex;

use super::runs::StoreFuture;
use super::{
    Deletion, HostRunUsage, ParentScope, PruneDeletion, RequestScope, RunRecord, RunStatus,
    RunStore, SystemError, SystemRepairRunIssue, SystemRunCounts, saturating_i64,
};

#[derive(Debug, Clone)]
pub struct StoredRecord {
    pub project_id: String,
    pub parent_id: Option<String>,
    pub record: RunRecord,
    pub repair_error: Option<String>,
}

#[derive(Default)]
pub struct SystemRunStore {
    records: Mutex<Vec<StoredRecord>>,
}

impl SystemRunStore {
    pub fn new(records: Vec<StoredRecord>) -> Self {
        Self {
            records: Mutex::new(records),
        }
    }

    pub fn insert(&self, record: StoredRecord) {
        self.records.lock().unwrap().push(record);
    }

    pub fn hold_scope(&self, run_id: &str) {
        let mut records = self.records.lock().unwrap();
        let parent = records
            .iter_mut()
            .find(|stored| stored.record.id == run_id)
            .unwrap();
        parent.record.has_held_scope = true;
    }

    fn scoped(&self, scope: &RequestScope) -> Vec<RunRecord> {
        let records = self.records.lock().unwrap();
        Self::scoped_records(&records, scope)
    }

    fn scoped_records(records: &[StoredRecord], scope: &RequestScope) -> Vec<RunRecord> {
        records
            .iter()
            .filter(|stored| stored.project_id == scope.project_id)
            .map(|stored| {
                let parent = stored.parent_id.as_ref().and_then(|id| {
                    records
                        .iter()
                        .map(|stored| &stored.record)
                        .find(|parent| parent.id == *id)
                });
                let mut record = stored.record.clone();
                record.parent_scope = ParentScope::from_parent(parent);
                record.parent_running_or_halted |= parent.is_some_and(|parent| {
                    matches!(parent.status, RunStatus::Running | RunStatus::Halted)
                });
                record
            })
            .collect()
    }
}

impl RunStore for SystemRunStore {
    fn counts<'a>(&'a self, scope: &'a RequestScope) -> StoreFuture<'a, SystemRunCounts> {
        Box::pin(async move {
            let records = self.scoped(scope);
            let count = |keep: fn(RunStatus) -> bool| {
                saturating_i64(records.iter().filter(|record| keep(record.status)).count())
            };
            Ok(SystemRunCounts {
                total: saturating_i64(records.len()),
                active: count(|status| matches!(status, RunStatus::Pending | RunStatus::Running)),
                scheduler_slots_used: count(|status| status == RunStatus::Running),
            })
        })
    }

    fn list<'a>(&'a self, scope: &'a RequestScope) -> StoreFuture<'a, Vec<RunRecord>> {
        Box::pin(async move { Ok(self.scoped(scope)) })
    }

    fn host_usage(&self) -> StoreFuture<'_, HostRunUsage> {
        Box::pin(async move {
            let records = self.records.lock().unwrap();
            let size = |finished: bool| {
                records
                    .iter()
                    .map(|stored| &stored.record)
                    .filter(|record| !finished || !record.status.is_active())
                    .map(|record| record.size_bytes)
                    .sum::<u64>()
            };
            Ok(HostRunUsage {
                database_bytes: size(false),
                finished_run_bytes: size(true),
            })
        })
    }

    fn repair_issues<'a>(
        &'a self,
        scope: &'a RequestScope,
    ) -> StoreFuture<'a, Vec<SystemRepairRunIssue>> {
        Box::pin(async move {
            let records = self
                .records
                .lock()
                .map_err(|_| SystemError::Store("run store lock poisoned".to_owned()))?;
            Ok(records
                .iter()
                .filter(|stored| stored.project_id == scope.project_id)
                .filter_map(|stored| {
                    Some(SystemRepairRunIssue {
                        run_id: stored.record.id.clone(),
                        created_at: stored.record.started_at?,
                        error: stored.repair_error.clone()?,
                    })
                })
                .collect())
        })
    }

    fn prune<'a>(
        &'a self,
        scope: &'a RequestScope,
        run_ids: &'a [String],
    ) -> StoreFuture<'a, Vec<PruneDeletion>> {
        let result = (|| {
            let mut records = self
                .records
                .lock()
                .map_err(|_| SystemError::Store("run store lock poisoned".to_owned()))?;
            let current = Self::scoped_records(&records, scope);
            let results = run_ids
                .iter()
                .map(|run_id| {
                    let run = current.iter().find(|run| run.id == *run_id);
                    let outcome = match run {
                        None => Deletion::Absent,
                        Some(run) if run.deletion_blocked() => Deletion::Protected,
                        Some(_) => Deletion::Removed,
                    };
                    PruneDeletion {
                        run_id: run_id.clone(),
                        outcome,
                        size_bytes: run.map_or(0, |run| run.size_bytes),
                    }
                })
                .collect::<Vec<_>>();
            records.retain(|stored| {
                stored.project_id != scope.project_id
                    || !results.iter().any(|result| {
                        result.outcome == Deletion::Removed && result.run_id == stored.record.id
                    })
            });
            Ok(results)
        })();
        Box::pin(async move { result })
    }
}
