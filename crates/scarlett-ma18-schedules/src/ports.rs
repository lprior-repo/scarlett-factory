use async_trait::async_trait;
use serde_json::Value;

use crate::domain::{
    BackgroundStatus, BackgroundTask, RunSummary, Schedule, Status, TargetKind, Trigger,
    TriggerKind, TriggerOutcome,
};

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
        self.permits(permission).then_some(()).ok_or_else(|| {
            PortError::Forbidden(format!("Missing required permission: {permission}"))
        })
    }

    pub fn permits(&self, permission: &str) -> bool {
        self.admin
            || self.scopes.iter().any(|pattern| {
                pattern == "*"
                    || pattern == "*:*"
                    || pattern == permission
                    || match (pattern.split_once(':'), permission.split_once(':')) {
                        (Some((resource, action)), Some((required_resource, required_action))) => {
                            (resource == "*" || resource == required_resource)
                                && (action == "*" || action == required_action)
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
    async fn resolve(
        &self,
        principal: &Principal,
        requested: Option<&str>,
    ) -> Result<ProjectScope, PortError>;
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
    async fn require(
        &self,
        scope: &ProjectScope,
        principal: &Principal,
        kind: TargetKind,
        id: &str,
    ) -> Result<(), PortError>;
    async fn authorize(
        &self,
        scope: &ProjectScope,
        principal: &Principal,
        kind: TargetKind,
        id: &str,
        access: TargetAccess,
    ) -> Result<bool, PortError>;
}

#[async_trait]
pub trait RunSummaries: Send + Sync {
    async fn get(
        &self,
        scope: &ProjectScope,
        workflow_id: &str,
        run_id: &str,
    ) -> Result<Option<RunSummary>, PortError>;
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
    async fn list(
        &self,
        scope: &ProjectScope,
        filter: &ScheduleFilter,
    ) -> Result<Vec<Schedule>, PortError>;
    async fn get(&self, scope: &ProjectScope, id: &str) -> Result<Option<Schedule>, PortError>;
    async fn insert(&self, scope: &ProjectScope, schedule: Schedule)
    -> Result<Schedule, PortError>;
    async fn update(&self, scope: &ProjectScope, schedule: Schedule)
    -> Result<Schedule, PortError>;
    async fn delete(&self, scope: &ProjectScope, id: &str) -> Result<bool, PortError>;
    async fn list_triggers(
        &self,
        scope: &ProjectScope,
        schedule_id: &str,
        filter: &TriggerFilter,
    ) -> Result<Vec<Trigger>, PortError>;
    async fn claim_due(
        &self,
        scope: &ProjectScope,
        now: i64,
        limit: u32,
        lease_ms: i64,
    ) -> Result<Vec<(Schedule, Fire)>, PortError>;
    async fn claim_manual(
        &self,
        scope: &ProjectScope,
        expected: &Schedule,
        fire: &Fire,
        now: i64,
        lease_ms: i64,
    ) -> Result<Schedule, PortError>;
    async fn resume(
        &self,
        scope: &ProjectScope,
        expected: &Schedule,
        resumed: &Schedule,
    ) -> Result<Schedule, PortError>;
    /// Inserts the trigger as the durable per-claim settled marker and updates the
    /// schedule only while the expected claim is still owned. Returns false when
    /// the claim was already settled or its ownership/guard changed.
    async fn settle(
        &self,
        scope: &ProjectScope,
        claimed: &Schedule,
        settled: &Schedule,
        trigger: &Trigger,
    ) -> Result<bool, PortError>;
}

/// External effects must be idempotent keyed by `Fire::claim_id`. Claim and workflow
/// execution IDs include project scope so equal caller IDs in different projects cannot
/// collide in global workflow-run tables. Trigger markers prevent a reclaimed,
/// already-settled claim from being fired again, but cannot make a non-idempotent
/// external side effect exactly once after an uncertain crash.
#[async_trait]
pub trait Scheduler: Send + Sync {
    async fn fire(
        &self,
        scope: &ProjectScope,
        schedule: &Schedule,
        fire: &Fire,
    ) -> Result<FireOutcome, PortError>;
    fn runs_enabled(&self) -> bool {
        true
    }
}

#[async_trait]
pub trait BackgroundTaskStore: Send + Sync {
    async fn list(&self, scope: &ProjectScope, filter: &TaskFilter) -> Result<TaskPage, PortError>;
    async fn get(
        &self,
        scope: &ProjectScope,
        id: &str,
    ) -> Result<Option<BackgroundTask>, PortError>;
    async fn snapshot(
        &self,
        scope: &ProjectScope,
        filter: &TaskStreamFilter,
    ) -> Result<Vec<Value>, PortError>;
}

/// Atomically transitions a suspended task and publishes its resume notification.
/// A retry carrying the same suspension token returns the current task without
/// publishing again, including when the previous attempt committed but its response was lost.
/// None means no caller token: use the current suspension token, or recognize a
/// prior resume as a retry when the task is no longer suspended.
#[async_trait]
pub trait BackgroundTaskRunner: Send + Sync {
    async fn resume(
        &self,
        scope: &ProjectScope,
        id: &str,
        resume_data: Value,
        suspended_at: Option<i64>,
    ) -> Result<BackgroundTask, PortError>;
}

pub struct TaskEventStream {
    receiver: tokio::sync::mpsc::Receiver<Result<Value, PortError>>,
    _owner: Option<Box<dyn Send>>,
}

impl TaskEventStream {
    pub fn buffered(receiver: tokio::sync::mpsc::Receiver<Result<Value, PortError>>) -> Self {
        Self {
            receiver,
            _owner: None,
        }
    }

    pub fn owned(
        receiver: tokio::sync::mpsc::Receiver<Result<Value, PortError>>,
        owner: impl Send + 'static,
    ) -> Self {
        Self {
            receiver,
            _owner: Some(Box::new(owner)),
        }
    }

    pub async fn recv(&mut self) -> Option<Result<Value, PortError>> {
        self.receiver.recv().await
    }

    pub fn try_recv(
        &mut self,
    ) -> Result<Result<Value, PortError>, tokio::sync::mpsc::error::TryRecvError> {
        self.receiver.try_recv()
    }
}

impl futures_util::Stream for TaskEventStream {
    type Item = Result<Value, PortError>;

    fn poll_next(
        mut self: std::pin::Pin<&mut Self>,
        context: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        self.receiver.poll_recv(context)
    }
}

#[async_trait]
pub trait TaskEvents: Send + Sync {
    async fn subscribe(
        &self,
        scope: &ProjectScope,
        filter: &TaskStreamFilter,
    ) -> Result<TaskEventStream, PortError>;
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
