use std::collections::HashMap;

use crate::boards::Board;
use crate::sessions::Visibility;
use chrono::{DateTime, Utc};
use serde_json::Value;

use crate::processors::js::Thrown;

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
    pub title: Option<Value>,
    pub origin_muted_at: Option<DateTime<Utc>>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
pub struct WorkItem {
    pub id: String,
    pub title: Option<Value>,
    pub board: Option<Value>,
    pub stages: Vec<Value>,
    pub updated_at: DateTime<Utc>,
    pub work_item_metadata: Option<Value>,
    pub card_metadata: Option<Value>,
}

#[derive(Debug, Clone)]
pub struct RunBinding {
    pub work_item_id: String,
    pub session_id: String,
    pub thread_id: String,
    pub role: String,
    pub active: bool,
}

#[derive(Debug, Clone)]
pub struct Notification {
    pub kind: String,
    pub created_at: DateTime<Utc>,
    pub source_id: Option<String>,
    pub attributes: HashMap<String, String>,
}

pub trait SessionsStore {
    fn session_by_id(&self, session_id: &str) -> Result<Option<SessionRow>, Thrown>;
    fn project_exists(&self, org_id: &str, project_id: &str) -> Result<bool, Thrown>;
    fn has_run_binding(
        &self,
        org_id: &str,
        project_id: &str,
        session_id: &str,
    ) -> Result<bool, Thrown>;
    fn sessions_by_origin(
        &self,
        org_id: &str,
        origin_session_id: &str,
    ) -> Result<Vec<SessionRow>, Thrown>;
    fn is_running(&self, session_id: &str) -> Result<bool, Thrown>;
    fn is_parked(&self, session_id: &str) -> Result<bool, Thrown>;
    fn last_activity(&self, thread_id: &str) -> Result<Option<DateTime<Utc>>, Thrown>;
    fn active_run_binding(
        &self,
        org_id: &str,
        project_id: &str,
        session_id: &str,
    ) -> Result<Option<RunBinding>, Thrown>;
    fn subscriber_sessions(&self, org_id: &str, work_item_id: &str) -> Result<Vec<String>, Thrown>;
    fn item_for_project(
        &self,
        org_id: &str,
        project_id: &str,
        work_item_id: &str,
    ) -> Result<Option<WorkItem>, Thrown>;
    fn items_by_ids(
        &self,
        org_id: &str,
        project_id: &str,
        ids: &[String],
    ) -> Result<Vec<WorkItem>, Thrown>;
    fn run_bindings(
        &self,
        org_id: &str,
        project_id: &str,
        work_item_ids: &[String],
    ) -> Result<Vec<RunBinding>, Thrown>;
    fn session_subscriptions(
        &self,
        org_id: &str,
        project_id: &str,
        session_id: &str,
    ) -> Result<Vec<String>, Thrown>;
    fn notifications(&self, thread_id: &str) -> Result<Vec<Notification>, Thrown>;
    fn boards(&self, org_id: &str, project_id: &str) -> Result<HashMap<String, Board>, Thrown>;
}
