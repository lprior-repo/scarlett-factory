use std::collections::BTreeMap;

use serde_json::Value;

pub const MAX_SCHEDULE_ID_BYTES: usize = 128;

pub const TARGET_AGENT: &str = "agent";
pub const TARGET_WORKFLOW: &str = "workflow";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TargetKind {
    Agent,
    Workflow,
    Report,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Active,
    Paused,
    Completed,
}

impl Status {
    pub const SETTABLE: [Self; 2] = [Self::Active, Self::Paused];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Paused => "paused",
            Self::Completed => "completed",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "active" => Some(Self::Active),
            "paused" => Some(Self::Paused),
            "completed" => Some(Self::Completed),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SignalType {
    User,
    State,
    Reactive,
    Notification,
    UserMessage,
    SystemReminder,
}

impl SignalType {
    pub const ALL: [Self; 6] = [
        Self::User,
        Self::State,
        Self::Reactive,
        Self::Notification,
        Self::UserMessage,
        Self::SystemReminder,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::State => "state",
            Self::Reactive => "reactive",
            Self::Notification => "notification",
            Self::UserMessage => "user-message",
            Self::SystemReminder => "system-reminder",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == text)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attributes(pub BTreeMap<String, Value>);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IfActive {
    pub behavior: Option<ActiveBehavior>,
    pub attributes: Option<Attributes>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActiveBehavior {
    Deliver,
    Persist,
    Discard,
}

impl ActiveBehavior {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Deliver => "deliver",
            Self::Persist => "persist",
            Self::Discard => "discard",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "deliver" => Some(Self::Deliver),
            "persist" => Some(Self::Persist),
            "discard" => Some(Self::Discard),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IfIdle {
    pub behavior: Option<IdleBehavior>,
    pub attributes: Option<Attributes>,
    pub stream_options: Option<Value>,
    pub require_claimed_owner: Option<bool>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IdleBehavior {
    Wake,
    Persist,
    Discard,
}

impl IdleBehavior {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Wake => "wake",
            Self::Persist => "persist",
            Self::Discard => "discard",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "wake" => Some(Self::Wake),
            "persist" => Some(Self::Persist),
            "discard" => Some(Self::Discard),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentTarget {
    pub agent_id: String,
    pub prompt: String,
    pub name: Option<String>,
    pub thread_id: Option<String>,
    pub resource_id: Option<String>,
    pub signal_type: Option<SignalType>,
    pub tag_name: Option<String>,
    pub attributes: Option<Attributes>,
    pub if_active: Option<IfActive>,
    pub if_idle: Option<IfIdle>,
    pub provider_options: Option<Value>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TargetUpdate {
    pub prompt: Option<String>,
    pub name: Option<Option<String>>,
    pub signal_type: Option<SignalType>,
    pub tag_name: Option<Option<String>>,
    pub attributes: Option<Attributes>,
    pub if_active: Option<IfActive>,
    pub if_idle: Option<IfIdle>,
    pub provider_options: Option<Value>,
    pub input_data: Option<Value>,
    pub initial_state: Option<Value>,
    pub request_context: Option<Value>,
    pub resource_id: Option<Option<String>>,
    pub thread_id: Option<Option<String>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkflowTarget {
    pub workflow_id: String,
    pub input_data: Option<Value>,
    pub initial_state: Option<Value>,
    pub request_context: Option<Value>,
    pub resource_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    Agent(AgentTarget),
    Workflow(WorkflowTarget),
    Report(String),
}

impl Target {
    pub const fn kind(&self) -> TargetKind {
        match self {
            Self::Agent(_) => TargetKind::Agent,
            Self::Workflow(_) => TargetKind::Workflow,
            Self::Report(_) => TargetKind::Report,
        }
    }

    pub fn id(&self) -> &str {
        match self {
            Self::Agent(target) => &target.agent_id,
            Self::Workflow(target) => &target.workflow_id,
            Self::Report(kind) => kind,
        }
    }

    pub fn resource_id(&self) -> Option<&str> {
        match self {
            Self::Agent(target) => target.resource_id.as_deref(),
            Self::Workflow(target) => target.resource_id.as_deref(),
            Self::Report(_) => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Timing {
    Cron(String),
    RunAt(i64),
}

impl Timing {
    pub const fn is_cron(&self) -> bool {
        matches!(self, Self::Cron(_))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Schedule {
    pub id: String,
    pub org: String,
    pub project: uuid::Uuid,
    pub owner: Option<String>,
    pub target: Target,
    pub timing: Timing,
    pub end_at: Option<i64>,
    pub timezone: Option<String>,
    pub status: Status,
    pub next_fire_at: i64,
    pub last_fire_at: Option<i64>,
    pub last_run_id: Option<String>,
    pub metadata: Option<Value>,
    pub created_at: i64,
    pub updated_at: i64,
    pub claim_id: Option<String>,
    pub claimed_at: Option<i64>,
}

impl Schedule {
    pub fn id_prefix(target: TargetKind) -> &'static str {
        match target {
            TargetKind::Agent => "agent_",
            TargetKind::Workflow => "schedule_",
            TargetKind::Report => "report_",
        }
    }

    pub fn normalize_id(raw: &str, target: TargetKind) -> Option<String> {
        let prefix = Self::id_prefix(target);
        let slug = raw.trim().strip_prefix(prefix).unwrap_or(raw.trim());
        let mut id = prefix.to_owned();
        for word in slug
            .split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|w| !w.is_empty())
        {
            if id.len() > prefix.len() {
                id.push('-');
            }
            id.extend(word.chars().map(|c| c.to_ascii_lowercase()));
        }
        (id.len() > prefix.len() && id.len() <= MAX_SCHEDULE_ID_BYTES).then_some(id)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HydratedTrigger {
    pub trigger: Trigger,
    pub run: Option<RunSummary>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Trigger {
    pub id: String,
    pub claim_id: String,
    pub schedule_id: String,
    pub org: String,
    pub project: uuid::Uuid,
    pub run_id: Option<String>,
    pub scheduled_fire_at: i64,
    pub actual_fire_at: i64,
    pub outcome: TriggerOutcome,
    pub error: Option<String>,
    pub trigger_kind: Option<TriggerKind>,
    pub parent_trigger_id: Option<String>,
    pub metadata: Option<Value>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TriggerOutcome {
    Pending,
    Running,
    Published,
    Succeeded,
    Delivered,
    Persisted,
    Discarded,
    Skipped,
    Aborted,
    Failed,
    Acked,
    Alerted,
    Deferred,
    AppendedFromQueue,
    DroppedStale,
    DroppedSuperseded,
    DroppedBusy,
}

impl TriggerOutcome {
    pub const ALL: [Self; 17] = [
        Self::Pending,
        Self::Running,
        Self::Published,
        Self::Succeeded,
        Self::Delivered,
        Self::Persisted,
        Self::Discarded,
        Self::Skipped,
        Self::Aborted,
        Self::Failed,
        Self::Acked,
        Self::Alerted,
        Self::Deferred,
        Self::AppendedFromQueue,
        Self::DroppedStale,
        Self::DroppedSuperseded,
        Self::DroppedBusy,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Running => "running",
            Self::Published => "published",
            Self::Succeeded => "succeeded",
            Self::Delivered => "delivered",
            Self::Persisted => "persisted",
            Self::Discarded => "discarded",
            Self::Skipped => "skipped",
            Self::Aborted => "aborted",
            Self::Failed => "failed",
            Self::Acked => "acked",
            Self::Alerted => "alerted",
            Self::Deferred => "deferred",
            Self::AppendedFromQueue => "appended-from-queue",
            Self::DroppedStale => "dropped-stale",
            Self::DroppedSuperseded => "dropped-superseded",
            Self::DroppedBusy => "dropped-busy",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == text)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TriggerKind {
    ScheduleFire,
    QueueDrain,
    Manual,
}

impl TriggerKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ScheduleFire => "schedule-fire",
            Self::QueueDrain => "queue-drain",
            Self::Manual => "manual",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "schedule-fire" => Some(Self::ScheduleFire),
            "queue-drain" => Some(Self::QueueDrain),
            "manual" => Some(Self::Manual),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BackgroundTask {
    pub id: String,
    pub org: String,
    pub project: uuid::Uuid,
    pub status: BackgroundStatus,
    pub tool_name: String,
    pub tool_call_id: String,
    pub args: Value,
    pub agent_id: String,
    pub thread_id: Option<String>,
    pub resource_id: Option<String>,
    pub run_id: String,
    pub result: Option<Value>,
    pub error: Option<Value>,
    pub created_at: i64,
    pub started_at: Option<i64>,
    pub completed_at: Option<i64>,
    pub retry_count: i32,
    pub max_retries: i32,
    pub timeout_ms: i32,
    pub suspend_payload: Option<Value>,
    pub suspended_at: Option<i64>,
    pub resume_data: Option<Value>,
    /// Internal idempotency receipt: outer None means never resumed; the inner
    /// value is the suspension token accepted by that transition (including None).
    pub resume_token: Option<Option<i64>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BackgroundStatus {
    Pending,
    Running,
    Suspended,
    Completed,
    Failed,
    Cancelled,
    TimedOut,
}

impl BackgroundStatus {
    pub const ALL: [Self; 7] = [
        Self::Pending,
        Self::Running,
        Self::Suspended,
        Self::Completed,
        Self::Failed,
        Self::Cancelled,
        Self::TimedOut,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Running => "running",
            Self::Suspended => "suspended",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::TimedOut => "timed_out",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == text)
    }
}

pub fn valid_timezone(zone: &str) -> bool {
    jiff::tz::TimeZone::get(zone).is_ok()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunSummary {
    pub status: String,
    pub started_at: Option<i64>,
    pub completed_at: Option<i64>,
    pub duration_ms: Option<i64>,
    pub error: Option<String>,
}
