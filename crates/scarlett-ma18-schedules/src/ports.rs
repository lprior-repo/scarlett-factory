use async_trait::async_trait;
use serde_json::Value;

use crate::domain::{BackgroundStatus, BackgroundTask, RunSummary, Schedule, Status, TargetKind, Trigger, TriggerKind, TriggerOutcome};

pub const READ_SCHEDULES: &str = "schedules:read";
pub const WRITE_SCHEDULES: &str = "schedules:write";
pub const EXECUTE_SCHEDULES: &str = "schedules:execute";
pub const DELETE_SCHEDULES: &str = "schedules:delete";
pub const READ_BACKGROUND_TASKS: &str = "background-tasks:read";
pub const EXECUTE_BACKGROUND_TASKS: &str = "background-tasks:execute";
pub const CLAIM_LIMIT: u32 = 100;
pub const CLAIM_LEASE_MS: i64 = 60_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Principal {
    pub org: String,
    pub user: String,
    pub projects: Projects,
    pub scopes: Vec<String>,
    pub admin: bool,
    pub resource_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Projects {
    Any,
    Only(Vec<String>),
}

impl Principal {
    pub fn require(&self, permission: &str) -> Result<(), PortError> {
        self.permits(permission).then_some(()).ok_or_else(|| PortError::Forbidden(format!("Missing required permission: {permission}")))
    }

    pub fn permits(&self, permission: &str) -> bool {
        self.admin || self.scopes.iter().any(|pattern| {
            pattern == "*" || pattern == "*:*" || pattern == permission || match (pattern.split_once(':'), permission.split_once(':')) {
                (Some((resource, action)), Some((required_resource, required_action))) => {
                    (resource == "*" || resource == required_resource) && (action == "*" || action == required_action)
                }
                _ => false,
            }
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectScope {
    pub org: String,
    pub project: uuid::Uuid,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PortError {
    Forbidden(String),
    NotFound(String),
    TargetNotFound(String),
    Conflict(String),
    Invalid(String),
    Internal(String),
}

#[async_trait]
pub trait ProjectResolver: Send + Sync {
    async fn resolve(&self, principal: &Principal, requested: Option<&str>) -> Result<ProjectScope, PortError>;
}

pub trait PrincipalPort: Send + Sync {
    fn from_request(request: &axum::extract::Request) -> Result<Principal, PortError>;
    fn requested_project(request: &axum::extract::Request) -> Option<String>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TargetAccess {
    Read,
    Execute,
}

#[async_trait]
pub trait TargetCatalog: Send + Sync {
    async fn require(&self, scope: &ProjectScope, principal: &Principal, kind: TargetKind, id: &str) -> Result<(), PortError>;
    async fn authorize(&self, scope: &ProjectScope, principal: &Principal, kind: TargetKind, id: &str, access: TargetAccess) -> Result<bool, PortError>;
}

#[async_trait]
pub trait RunSummaries: Send + Sync {
    async fn get(&self, scope: &ProjectScope, workflow_id: &str, run_id: &str) -> Result<Option<RunSummary>, PortError>;
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScheduleFilter {
    pub agent_id: Option<String>,
    pub workflow_id: Option<String>,
    pub status: Option<Status>,
    pub thread_id: Option<String>,
    pub resource_id: Option<String>,
    pub name: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TriggerFilter {
    pub limit: Option<u32>,
    pub from_actual_fire_at: Option<i64>,
    pub to_actual_fire_at: Option<i64>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TaskDateColumn {
    #[default]
    CreatedAt,
    StartedAt,
    SuspendedAt,
    CompletedAt,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TaskFilter {
    pub task_id: Option<String>,
    pub agent_id: Option<String>,
    pub status: Option<BackgroundStatus>,
    pub run_id: Option<String>,
    pub thread_id: Option<String>,
    pub resource_id: Option<String>,
    pub tool_name: Option<String>,
    pub tool_call_id: Option<String>,
    pub from_date: Option<i64>,
    pub to_date: Option<i64>,
    pub date_filter_by: TaskDateColumn,
    pub order_by: TaskDateColumn,
    pub descending: bool,
    pub page: Option<u32>,
    pub per_page: Option<u32>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TaskPage {
    pub tasks: Vec<BackgroundTask>,
    pub total: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TaskStreamFilter {
    pub task_id: Option<String>,
    pub agent_id: Option<String>,
    pub run_id: Option<String>,
    pub thread_id: Option<String>,
    pub resource_id: Option<String>,
    pub all_resources: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CreateSchedule {
    pub id: Option<String>,
    pub target: crate::Target,
    pub timing: crate::Timing,
    pub end_at: Option<i64>,
    pub timezone: Option<String>,
    pub metadata: Option<Value>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UpdateSchedule {
    pub cron: Option<String>,
    pub run_at: Option<i64>,
    pub end_at: Option<Option<i64>>,
    pub timezone: Option<Option<String>>,
    pub status: Option<Status>,
    pub metadata: Option<Value>,
    pub target: Option<crate::TargetUpdate>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fire {
    pub schedule_id: String,
    pub claim_id: String,
    pub scheduled_fire_at: i64,
    pub trigger_kind: TriggerKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FireOutcome {
    pub run_id: Option<String>,
    pub outcome: TriggerOutcome,
    pub error: Option<String>,
}

#[async_trait]
pub trait ScheduleStore: Send + Sync {
    async fn list(&self, scope: &ProjectScope, filter: &ScheduleFilter) -> Result<Vec<Schedule>, PortError>;
    async fn get(&self, scope: &ProjectScope, id: &str) -> Result<Option<Schedule>, PortError>;
    async fn insert(&self, scope: &ProjectScope, schedule: Schedule) -> Result<Schedule, PortError>;
    async fn update(&self, scope: &ProjectScope, schedule: Schedule) -> Result<Schedule, PortError>;
    async fn delete(&self, scope: &ProjectScope, id: &str) -> Result<bool, PortError>;
    async fn list_triggers(&self, scope: &ProjectScope, schedule_id: &str, filter: &TriggerFilter) -> Result<Vec<Trigger>, PortError>;
    async fn record_trigger(&self, scope: &ProjectScope, trigger: Trigger) -> Result<(), PortError>;
    async fn claim_due(&self, scope: &ProjectScope, now: i64, limit: u32, lease_ms: i64) -> Result<Vec<(Schedule, Fire)>, PortError>;
    async fn settle(&self, scope: &ProjectScope, claimed: &Schedule, settled: &Schedule, trigger: &Trigger) -> Result<bool, PortError>;
}

#[async_trait]
pub trait Scheduler: Send + Sync {
    async fn fire(&self, scope: &ProjectScope, schedule: &Schedule, fire: &Fire) -> Result<FireOutcome, PortError>;
    fn runs_enabled(&self) -> bool {
        true
    }
}

#[async_trait]
pub trait BackgroundTaskStore: Send + Sync {
    async fn list(&self, scope: &ProjectScope, filter: &TaskFilter) -> Result<TaskPage, PortError>;
    async fn get(&self, scope: &ProjectScope, id: &str) -> Result<Option<BackgroundTask>, PortError>;
    async fn snapshot(&self, scope: &ProjectScope, filter: &TaskStreamFilter) -> Result<Vec<Value>, PortError>;
    async fn prepare_resume(&self, scope: &ProjectScope, id: &str, resume_data: Value, suspended_at: Option<i64>) -> Result<BackgroundTask, PortError>;
}

#[async_trait]
pub trait BackgroundTaskRunner: Send + Sync {
    async fn publish_resume(&self, scope: &ProjectScope, task: &BackgroundTask, resume_data: &Value, suspended_at: Option<i64>) -> Result<(), PortError>;
}

#[async_trait]
pub trait TaskEvents: Send + Sync {
    async fn subscribe(&self, scope: &ProjectScope, filter: &TaskStreamFilter) -> Result<tokio::sync::mpsc::Receiver<Result<Value, PortError>>, PortError>;
}

pub trait Clock: Send + Sync {
    fn now_ms(&self) -> i64;
}

#[derive(Clone, Copy, Debug, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_ms(&self) -> i64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| i64::try_from(duration.as_millis()).unwrap_or(i64::MAX))
            .unwrap_or(0)
    }
}

pub trait Ids: Send + Sync {
    fn new_id(&self, prefix: &str) -> String;
}
