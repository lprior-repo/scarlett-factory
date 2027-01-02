use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::str::FromStr;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

mod checks;
mod decide;

pub use checks::{denial_reason, validate_answer, validate_command};
pub use decide::transition;

pub const MAX_TEXT_CHARS: usize = 8192;
pub const MAX_STAGE_CHARS: usize = 200;
pub const MAX_ID_BYTES: usize = 256;
pub const MAX_PAGE_OFFSET: u32 = 1_000_000;

#[derive(Clone, Debug, Eq, PartialEq, Hash, PartialOrd, Ord)]
pub struct RunId(String);

impl RunId {
    pub fn new() -> Option<Self> {
        let duration = match SystemTime::now().duration_since(UNIX_EPOCH) {
            Ok(duration) => duration,
            Err(_) => return None,
        };
        let millis = u128::try_from(duration.as_millis()).ok()?;
        if millis >= (1_u128 << 48) {
            return None;
        }
        let entropy = uuid::Uuid::new_v4().as_u128() & ((1_u128 << 80) - 1);
        let value = (millis << 80) | entropy;
        let encoded: Option<String> = (0..26)
            .rev()
            .map(|position| {
                let shift = position * 5;
                let index = usize::try_from((value >> shift) & 31).ok()?;
                char::from_u32(
                    u32::try_from(b"0123456789ABCDEFGHJKMNPQRSTVWXYZ".get(index).copied()?).ok()?,
                )
            })
            .collect();
        encoded.map(Self)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for RunId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl FromStr for RunId {
    type Err = ControlError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let uppercase = value.to_ascii_uppercase();
        let valid = uppercase.len() == 26
            && uppercase
                .bytes()
                .enumerate()
                .all(|(index, byte)| match index {
                    0 => matches!(byte, b'0'..=b'7'),
                    _ => b"0123456789ABCDEFGHJKMNPQRSTVWXYZ".contains(&byte),
                });
        if !valid {
            return Err(ControlError::InvalidRunId);
        }
        let timestamp = uppercase.bytes().take(10).try_fold(0_u64, |value, byte| {
            let digit = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ"
                .iter()
                .position(|candidate| *candidate == byte)?;
            value
                .checked_mul(32)?
                .checked_add(u64::try_from(digit).ok()?)
        });
        let Some(timestamp) = timestamp else {
            return Err(ControlError::InvalidRunId);
        };
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| ControlError::InvalidRunId)?;
        let latest = now
            .saturating_add(std::time::Duration::from_secs(24 * 60 * 60))
            .as_millis();
        if u128::from(timestamp) > latest {
            return Err(ControlError::InvalidRunId);
        }
        Ok(Self(uppercase))
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub struct QuestionId(String);

impl QuestionId {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for QuestionId {
    type Err = ControlError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        if value.is_empty() || value.len() > MAX_ID_BYTES || value.chars().any(char::is_control) {
            Err(ControlError::Invalid {
                detail: "invalid question id".to_owned(),
            })
        } else {
            Ok(Self(value.to_owned()))
        }
    }
}

pub use super::Scope;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Actor {
    User(String),
    Worker { run_id: RunId, run_tools: bool },
    System(String),
}

impl Actor {
    pub fn worker(run_id: RunId) -> Self {
        Self::Worker {
            run_id,
            run_tools: false,
        }
    }

    pub fn run_tools_worker(run_id: RunId) -> Self {
        Self::Worker {
            run_id,
            run_tools: true,
        }
    }

    pub fn manages_runs(&self) -> bool {
        matches!(
            self,
            Self::Worker {
                run_tools: true,
                ..
            }
        )
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Status {
    Submitted,
    PendingApproval,
    Runnable,
    Starting,
    Running,
    WaitingBudget,
    Blocked,
    Paused { prior: Box<Status> },
    Removing,
    Succeeded,
    Failed { reason: Option<String> },
    Dead,
}

impl Status {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Submitted => "submitted",
            Self::PendingApproval => "pending",
            Self::Runnable => "runnable",
            Self::Starting => "starting",
            Self::Running => "running",
            Self::WaitingBudget => "waiting-budget",
            Self::Blocked => "blocked",
            Self::Paused { .. } => "paused",
            Self::Removing => "removing",
            Self::Succeeded => "succeeded",
            Self::Failed { .. } => "failed",
            Self::Dead => "dead",
        }
    }

    pub fn is_terminal(&self) -> bool {
        matches!(self, Self::Succeeded | Self::Failed { .. } | Self::Dead)
    }

    fn is_active(&self) -> bool {
        matches!(
            self,
            Self::PendingApproval
                | Self::Runnable
                | Self::Starting
                | Self::Running
                | Self::WaitingBudget
                | Self::Blocked
                | Self::Paused { .. }
        )
    }
}

impl fmt::Display for Status {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.kind())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ControlKind {
    Cancel,
    Start,
    Approve,
    Deny,
    Pause,
    Unpause,
    Steer,
    Interrupt,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ControlChannel {
    None,
    Available { steerable: bool, live_turn: bool },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuestionType {
    YesNo,
    MultipleChoice,
    MultiSelect,
    Freeform,
    Confirmation,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct InterviewOption {
    pub key: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Question {
    pub id: QuestionId,
    pub text: String,
    pub stage: String,
    pub question_type: QuestionType,
    pub options: Vec<InterviewOption>,
    pub allow_freeform: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_answer: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_seconds: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_display: Option<String>,
}

impl Serialize for QuestionId {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for QuestionId {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        value.parse().map_err(serde::de::Error::custom)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Answer {
    Yes,
    No,
    Selected(String),
    MultiSelected(Vec<String>),
    Text(String),
    Interrupted,
    Skipped,
    Timeout,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DiffSummary {
    pub files_changed: u64,
    pub additions: u64,
    pub deletions: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TimelineEntry {
    pub ordinal: u64,
    pub checkpoint_seq: u64,
    pub execution: u64,
    pub firing: u64,
    pub attempt: u32,
    pub node_name: String,
    pub visit: u32,
    pub stage: Option<String>,
    pub workspace: Option<String>,
    pub run_commit_sha: Option<String>,
    pub diff_summary: Option<DiffSummary>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ForkOrigin {
    pub source_run_id: RunId,
    pub execution: u64,
    pub firing: u64,
    pub rerun_last: bool,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Timeline {
    pub entries: Vec<TimelineEntry>,
    pub forked_from: Option<ForkOrigin>,
}

impl Timeline {
    pub fn resolve_target(&self, target: Option<&ForkTarget>) -> Result<&TimelineEntry, ControlError> {
        decide::resolve_target(self, target)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Run {
    pub id: RunId,
    pub title: String,
    pub parent_id: Option<RunId>,
    pub status: Status,
    pub archived: bool,
    pub pending_control: Option<ControlKind>,
    pub revision: u64,
    pub channel: ControlChannel,
    pub checkpoint_push: bool,
    pub questions: Vec<Question>,
    pub timeline: Timeline,
    pub retried_from: Option<RunId>,
    pub superseded_by: Option<RunId>,
    pub failure_reason: Option<String>,
}

impl Run {
    pub fn new(id: RunId, status: Status) -> Self {
        Self {
            id,
            title: String::new(),
            parent_id: None,
            status,
            archived: false,
            pending_control: None,
            revision: 1,
            channel: ControlChannel::None,
            checkpoint_push: false,
            questions: Vec::new(),
            timeline: Timeline::default(),
            retried_from: None,
            superseded_by: None,
            failure_reason: None,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ForkTarget {
    Ordinal(u64),
    LatestVisit(String),
    SpecificVisit(String, u32),
}

impl FromStr for ForkTarget {
    type Err = ControlError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        if let Some(rest) = value.strip_prefix('@') {
            let ordinal = rest.parse::<u64>().map_err(|_| ControlError::Invalid {
                detail: format!("invalid ordinal: @{rest}"),
            })?;
            if ordinal == 0 {
                return Err(ControlError::Invalid {
                    detail: "ordinal must be >= 1".to_owned(),
                });
            }
            return Ok(Self::Ordinal(ordinal));
        }
        if let Some((name, visit)) = value.rsplit_once('@')
            && !name.is_empty()
            && !visit.is_empty()
            && let Ok(visit) = visit.parse::<u32>()
        {
            if visit == 0 {
                return Err(ControlError::Invalid {
                    detail: "visit number must be >= 1".to_owned(),
                });
            }
            return Ok(Self::SpecificVisit(name.to_owned(), visit));
        }
        if value.trim().is_empty() {
            return Err(ControlError::Invalid {
                detail: "a target names a checkpoint".to_owned(),
            });
        }
        Ok(Self::LatestVisit(value.to_owned()))
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Command {
    Cancel,
    Start {
        resume: bool,
    },
    Approve,
    Deny {
        reason: Option<String>,
    },
    Pause,
    Unpause,
    Steer {
        text: String,
        stage: Option<String>,
        interrupt: bool,
    },
    Interrupt {
        text: Option<String>,
        stage: Option<String>,
    },
    Answer {
        question: QuestionId,
        answer: Answer,
    },
    Retry {
        new_id: RunId,
    },
    Fork {
        new_id: RunId,
        target: Option<ForkTarget>,
    },
    Rewind {
        new_id: RunId,
        target: Option<ForkTarget>,
    },
}

impl Command {
    pub(crate) fn user_only(&self) -> bool {
        matches!(
            self,
            Self::Approve | Self::Deny { .. } | Self::Pause | Self::Unpause
        )
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ControlOutcome {
    Delivered,
    Pending,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Acknowledgement {
    pub outcome: ControlOutcome,
    pub stage: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Lineage {
    pub source_run_id: RunId,
    pub new_run_id: RunId,
    pub target: String,
    pub checkpoint_sha: String,
    pub execution: u64,
    pub firing: u64,
    pub rerun_last: bool,
    pub archived: Option<bool>,
    pub archive_error: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ResultKind {
    Completed,
    Accepted,
    Control(Acknowledgement),
    Answered,
    Lineage(Lineage),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Applied {
    pub run: Run,
    pub inserted: Option<Run>,
    pub result: ResultKind,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SteerError {
    NoLiveTurn,
    NoSuchStage,
    NoLiveAgent,
    SeveralLiveAgents,
    Finished,
}

impl SteerError {
    pub fn code(self) -> Option<&'static str> {
        match self {
            Self::NoLiveTurn => Some("no_live_turn"),
            Self::NoSuchStage => Some("no_such_stage"),
            Self::NoLiveAgent | Self::SeveralLiveAgents | Self::Finished => None,
        }
    }

    pub(super) fn conflict(self, detail: impl Into<String>) -> ControlError {
        ControlError::Conflict { detail: detail.into(), code: self.code() }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ControlError {
    UserRequired,
    NotFound,
    InvalidRunId,
    Invalid {
        detail: String,
    },
    Conflict {
        detail: String,
        code: Option<&'static str>,
    },
    Unavailable {
        detail: String,
        code: Option<&'static str>,
    },
    Unsupported {
        detail: String,
        code: Option<&'static str>,
    },
    RevisionConflict,
    ArchiveFailed {
        applied: Applied,
        detail: String,
    },
    Store(String),
}

impl fmt::Display for ControlError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UserRequired => formatter.write_str("Authentication required."),
            Self::NotFound => formatter.write_str("Run not found."),
            Self::InvalidRunId => formatter.write_str("invalid run id"),
            Self::Invalid { detail } => formatter.write_str(detail),
            Self::Conflict { detail, .. }
            | Self::Unavailable { detail, .. }
            | Self::Unsupported { detail, .. } => formatter.write_str(detail),
            Self::RevisionConflict => {
                formatter.write_str("run changed during control; retry the request")
            }
            Self::ArchiveFailed { detail, .. } => formatter.write_str(detail),
            Self::Store(detail) => formatter.write_str(detail),
        }
    }
}

impl std::error::Error for ControlError {}

impl From<super::ApiRunError> for ControlError {
    fn from(error: super::ApiRunError) -> Self {
        match error {
            super::ApiRunError::Invalid(name) => ControlError::Invalid {
                detail: format!("invalid {name}"),
            },
            super::ApiRunError::TooLarge(name) => ControlError::Invalid {
                detail: format!("{name} too large"),
            },
            super::ApiRunError::NotFound => ControlError::NotFound,
            super::ApiRunError::Conflict | super::ApiRunError::Active => {
                ControlError::RevisionConflict
            }
            other => ControlError::Store(other.to_string()),
        }
    }
}

pub trait ControlStore: Send + Sync + 'static {
    fn get<'a>(
        &'a self,
        scope: &'a Scope,
        id: &'a RunId,
    ) -> Pin<Box<dyn Future<Output = Result<Run, ControlError>> + Send + 'a>>;

    fn apply<'a>(
        &'a self,
        scope: &'a Scope,
        id: &'a RunId,
        actor: &'a Actor,
        command: Command,
        expected_revision: Option<u64>,
    ) -> Pin<Box<dyn Future<Output = Result<Applied, ControlError>> + Send + 'a>>;

    fn timeline<'a>(
        &'a self,
        scope: &'a Scope,
        id: &'a RunId,
    ) -> Pin<Box<dyn Future<Output = Result<Timeline, ControlError>> + Send + 'a>>;
}

pub async fn execute(
    store: &dyn ControlStore,
    scope: &Scope,
    id: &RunId,
    actor: &Actor,
    command: Command,
    expected_revision: Option<u64>,
) -> Result<Applied, ControlError> {
    if command.user_only() {
        require_user(actor)?;
    }
    validate_command(&command)?;
    store
        .apply(scope, id, actor, command, expected_revision)
        .await
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct QuestionPage {
    pub data: Vec<Question>,
    pub total: usize,
    pub has_more: bool,
}

pub fn paginate_questions(run: &Run, limit: u32, offset: u32) -> QuestionPage {
    let limit = limit.clamp(1, 100) as usize;
    let offset = offset.min(MAX_PAGE_OFFSET) as usize;
    let total = run.questions.len();
    QuestionPage {
        data: run
            .questions
            .iter()
            .skip(offset)
            .take(limit)
            .cloned()
            .collect(),
        total,
        has_more: total > offset.saturating_add(limit),
    }
}

pub async fn list_questions(
    store: &dyn ControlStore,
    scope: &Scope,
    id: &RunId,
    actor: &Actor,
    limit: u32,
    offset: u32,
) -> Result<QuestionPage, ControlError> {
    let run = store.get(scope, id).await?;
    if !read_authorized(&run, actor) {
        return Err(ControlError::NotFound);
    }
    Ok(paginate_questions(&run, limit, offset))
}

pub async fn get_timeline(
    store: &dyn ControlStore,
    scope: &Scope,
    id: &RunId,
    actor: &Actor,
) -> Result<Timeline, ControlError> {
    require_user(actor)?;
    store.timeline(scope, id).await
}

fn require_user(actor: &Actor) -> Result<(), ControlError> {
    match actor {
        Actor::User(_) => Ok(()),
        Actor::Worker { .. } | Actor::System(_) => Err(ControlError::UserRequired),
    }
}

fn read_authorized(run: &Run, actor: &Actor) -> bool {
    match actor {
        Actor::Worker { run_id, run_tools } => {
            *run_tools || run.id == *run_id || run.parent_id.as_ref() == Some(run_id)
        }
        Actor::User(_) => true,
        Actor::System(_) => false,
    }
}

#[cfg(test)]
#[path = "control-tests.rs"]
mod tests;

#[cfg(test)]
#[path = "control-target-tests.rs"]
mod target_tests;
