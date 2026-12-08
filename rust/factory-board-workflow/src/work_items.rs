//! Work-item repository as the start coordinator uses it (JS `storage`
//! handle for work items and pending starts).

use serde_json::Value;

/// The work-item storage the start coordinator reads and writes.
pub trait WorkItemRepository {
    /// `storage.get`: a work item by id, `None` when it does not exist.
    fn get(&self, org_id: &str, id: &str) -> Result<Option<Value>, String>;

    /// `storage.prepareRunStart`: create or update the work item and its
    /// binding for a run, returning `item`, `binding` and `pendingStart`.
    fn prepare_run_start(&self, input: &Value) -> Result<Value, String>;

    /// `storage.markPendingStart`: record a pending start as `sent` or `failed`.
    fn mark_pending_start(&self, binding_id: &str, status: &str) -> Result<(), String>;
}
