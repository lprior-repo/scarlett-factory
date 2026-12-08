//! The storage the `factory-sessions` processor reads, and the rows it reads from it.
//!
//! Every method maps to one call the dist makes on its `sessions`, `workItems`, `notifications`,
//! `projects`, `boards` or run-state dependency. A method that throws in the dist returns `Err`.
//! Fields the dist can see as `undefined`, `null` or another JSON type are carried as `Option<Value>`
//! or `Value` so the processor renders them the way the dist does.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use factory_boards::Board;
use mastra_sessions::Visibility;
use serde_json::Value;

use crate::js::Thrown;

/// A session row: `sessions.getBySessionId` and `sessions.listByOrigin`.
#[derive(Debug, Clone)]
pub struct SessionRow {
    pub session_id: String,
    pub org_id: String,
    pub user_id: String,
    pub factory_project_id: Option<String>,
    pub branch: Option<String>,
    pub origin_session_id: Option<String>,
    pub origin_thread_id: Option<String>,
    pub visibility: Visibility,
    /// `row.title`; `None` when the dist sees `null` or `undefined`. Any other type is kept as-is.
    pub title: Option<Value>,
    /// `row.originMutedAt`, `None` when the dist sees `null`.
    pub origin_muted_at: Option<DateTime<Utc>>,
    pub updated_at: DateTime<Utc>,
}

/// A work item: `workItems.getForProject` and `workItems.listByIds`.
#[derive(Debug, Clone)]
pub struct WorkItem {
    pub id: String,
    /// `item.title`; `None` when the dist sees `undefined`.
    pub title: Option<Value>,
    /// `item.board`; `None` or `null` means the dist's default board `"work"`.
    pub board: Option<Value>,
    /// `item.stages`, in order.
    pub stages: Vec<Value>,
    pub updated_at: DateTime<Utc>,
    /// `item.workItem?.metadata`.
    pub work_item_metadata: Option<Value>,
    /// `item.metadata` (the card's own metadata, which carries `cardNumber`).
    pub card_metadata: Option<Value>,
}

/// An active or revoked run binding: `workItems.findActiveRunBindingForSession` and `listRunBindings`.
#[derive(Debug, Clone)]
pub struct RunBinding {
    pub work_item_id: String,
    pub session_id: String,
    pub thread_id: String,
    pub role: String,
    /// `binding.status === "active"`.
    pub active: bool,
}

/// A session notification from the `factory-session` source, as the processor reads it.
#[derive(Debug, Clone)]
pub struct Notification {
    pub kind: String,
    pub created_at: DateTime<Utc>,
    /// `record.sourceId`.
    pub source_id: Option<String>,
    /// String-valued `record.attributes`. A non-string attribute never equals the string the
    /// processor compares it with, so it is left out.
    pub attributes: HashMap<String, String>,
}

/// The storage behind one `computeStateSignal` call.
pub trait SessionsStore {
    /// `sessions.getBySessionId`.
    fn session_by_id(&self, session_id: &str) -> Result<Option<SessionRow>, Thrown>;
    /// `projects.get(...)` is truthy.
    fn project_exists(&self, org_id: &str, project_id: &str) -> Result<bool, Thrown>;
    /// `runs.hasRunBindingForSession`: any binding, active or revoked.
    fn has_run_binding(
        &self,
        org_id: &str,
        project_id: &str,
        session_id: &str,
    ) -> Result<bool, Thrown>;
    /// `sessions.listByOrigin`.
    fn sessions_by_origin(
        &self,
        org_id: &str,
        origin_session_id: &str,
    ) -> Result<Vec<SessionRow>, Thrown>;
    /// `isRunning(sessionId)`.
    fn is_running(&self, session_id: &str) -> Result<bool, Thrown>;
    /// `isParked(sessionId)`.
    fn is_parked(&self, session_id: &str) -> Result<bool, Thrown>;
    /// `lastActivity(threadId)`: the thread's last activity, `None` when unknown.
    fn last_activity(&self, thread_id: &str) -> Result<Option<DateTime<Utc>>, Thrown>;
    /// `workItems.findActiveRunBindingForSession`.
    fn active_run_binding(
        &self,
        org_id: &str,
        project_id: &str,
        session_id: &str,
    ) -> Result<Option<RunBinding>, Thrown>;
    /// `workItems.listWorkItemSubscribers`: the subscribing session ids.
    fn subscriber_sessions(&self, org_id: &str, work_item_id: &str) -> Result<Vec<String>, Thrown>;
    /// `workItems.getForProject`.
    fn item_for_project(
        &self,
        org_id: &str,
        project_id: &str,
        work_item_id: &str,
    ) -> Result<Option<WorkItem>, Thrown>;
    /// `workItems.listByIds`.
    fn items_by_ids(
        &self,
        org_id: &str,
        project_id: &str,
        ids: &[String],
    ) -> Result<Vec<WorkItem>, Thrown>;
    /// `workItems.listRunBindings`: every binding on the ids, active or not, in store order.
    fn run_bindings(
        &self,
        org_id: &str,
        project_id: &str,
        work_item_ids: &[String],
    ) -> Result<Vec<RunBinding>, Thrown>;
    /// `workItems.listSessionSubscriptions`: the work item ids the session follows, in order.
    fn session_subscriptions(
        &self,
        org_id: &str,
        project_id: &str,
        session_id: &str,
    ) -> Result<Vec<String>, Thrown>;
    /// `notifications.listNotifications({ threadId, source: "factory-session", limit: 100 })`;
    /// empty when the notifications service is absent.
    fn notifications(&self, thread_id: &str) -> Result<Vec<Notification>, Thrown>;
    /// `toBoardSource(boards).load(scope)`: the project's compiled boards by id.
    fn boards(&self, org_id: &str, project_id: &str) -> Result<HashMap<String, Board>, Thrown>;
}
