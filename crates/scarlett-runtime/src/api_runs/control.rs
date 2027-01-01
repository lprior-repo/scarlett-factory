use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::str::FromStr;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

pub const MAX_TEXT_BYTES: usize = 8192;
pub const MAX_STAGE_BYTES: usize = 200;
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
                char::from_u32(u32::try_from(b"0123456789ABCDEFGHJKMNPQRSTVWXYZ".get(index).copied()?).ok()?)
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
            && uppercase.bytes().enumerate().all(|(index, byte)| match index {
                0 => matches!(byte, b'0'..=b'7'),
                _ => b"0123456789ABCDEFGHJKMNPQRSTVWXYZ".contains(&byte),
            });
        if !valid {
            return Err(ControlError::InvalidRunId);
        }
        let timestamp = uppercase.bytes().take(10).try_fold(0_u64, |value, byte| {
            let digit = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ".iter().position(|candidate| *candidate == byte)?;
            value.checked_mul(32)?.checked_add(u64::try_from(digit).ok()?)
        });
        let Some(timestamp) = timestamp else {
            return Err(ControlError::InvalidRunId);
        };
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map_err(|_| ControlError::InvalidRunId)?;
        let latest = now.saturating_add(std::time::Duration::from_secs(24 * 60 * 60)).as_millis();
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

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Scope {
    org: String,
    project: String,
}

impl Scope {
    pub fn new(org: impl Into<String>, project: impl Into<String>) -> Result<Self, ControlError> {
        let org = org.into();
        let project = project.into();
        for (value, name) in [(&org, "org"), (&project, "project")] {
            if value.is_empty() || value.len() > MAX_ID_BYTES || value.chars().any(char::is_control) {
                return Err(ControlError::Invalid {
                    detail: format!("invalid {name}"),
                });
            }
        }
        Ok(Self { org, project })
    }

    pub fn org(&self) -> &str {
        &self.org
    }

    pub fn project(&self) -> &str {
        &self.project
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Actor {
    User(String),
    Worker { run_id: RunId },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Status {
    Submitted,
    PendingApproval,
    Runnable,
    Starting,
    Running,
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
    Start { resume: bool },
    Approve,
    Deny { reason: Option<String> },
    Pause,
    Unpause,
    Steer { text: String, stage: Option<String>, interrupt: bool },
    Interrupt { text: Option<String>, stage: Option<String> },
    Answer { question: QuestionId, answer: Answer },
    Retry { new_id: RunId },
    Fork { new_id: RunId, target: Option<ForkTarget> },
    Rewind { new_id: RunId, target: Option<ForkTarget> },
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

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ControlError {
    NotFound,
    InvalidRunId,
    Invalid { detail: String },
    Conflict { detail: String, code: Option<&'static str> },
    Unavailable { detail: String, code: Option<&'static str> },
    RevisionConflict,
    ArchiveFailed { applied: Applied, detail: String },
    Store(String),
}

impl fmt::Display for ControlError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound => formatter.write_str("Run not found."),
            Self::InvalidRunId => formatter.write_str("invalid run id"),
            Self::Invalid { detail } => formatter.write_str(detail),
            Self::Conflict { detail, .. } | Self::Unavailable { detail, .. } => formatter.write_str(detail),
            Self::RevisionConflict => formatter.write_str("run changed during control; retry the request"),
            Self::ArchiveFailed { detail, .. } => formatter.write_str(detail),
            Self::Store(detail) => formatter.write_str(detail),
        }
    }
}

impl std::error::Error for ControlError {}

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
    ) -> Pin<Box<dyn Future<Output = Result<Applied, ControlError>> + Send + 'a>>;
}

pub async fn execute(
    store: &dyn ControlStore,
    scope: &Scope,
    id: &RunId,
    actor: &Actor,
    command: Command,
) -> Result<Applied, ControlError> {
    store.apply(scope, id, actor, command).await
}

pub async fn get_run(
    store: &dyn ControlStore,
    scope: &Scope,
    id: &RunId,
) -> Result<Run, ControlError> {
    store.get(scope, id).await
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct QuestionPage {
    pub data: Vec<Question>,
    pub has_more: bool,
}

pub fn paginate_questions(run: &Run, limit: u32, offset: u32) -> QuestionPage {
    let limit = limit.clamp(1, 100) as usize;
    let offset = offset.min(MAX_PAGE_OFFSET) as usize;
    let mut data: Vec<Question> = run
        .questions
        .iter()
        .skip(offset)
        .take(limit.saturating_add(1))
        .cloned()
        .collect();
    let has_more = data.len() > limit;
    data.truncate(limit);
    QuestionPage { data, has_more }
}

pub async fn list_questions(
    store: &dyn ControlStore,
    scope: &Scope,
    id: &RunId,
    limit: u32,
    offset: u32,
) -> Result<QuestionPage, ControlError> {
    store.get(scope, id).await.map(|run| paginate_questions(&run, limit, offset))
}

pub async fn list_questions_for_actor(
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
) -> Result<Timeline, ControlError> {
    store.get(scope, id).await.map(|run| run.timeline)
}

pub async fn get_timeline_for_actor(
    store: &dyn ControlStore,
    scope: &Scope,
    id: &RunId,
    actor: &Actor,
) -> Result<Timeline, ControlError> {
    let run = store.get(scope, id).await?;
    if !read_authorized(&run, actor) {
        return Err(ControlError::NotFound);
    }
    Ok(run.timeline)
}

fn read_authorized(run: &Run, actor: &Actor) -> bool {
    match actor {
        Actor::Worker { run_id } => run.id == *run_id || run.parent_id.as_ref() == Some(run_id),
        Actor::User(_) => true,
    }
}

fn conflict(detail: impl Into<String>) -> ControlError {
    ControlError::Conflict {
        detail: detail.into(),
        code: None,
    }
}

fn coded_conflict(detail: impl Into<String>, code: &'static str) -> ControlError {
    ControlError::Conflict {
        detail: detail.into(),
        code: Some(code),
    }
}

fn archived(run: &Run) -> Result<(), ControlError> {
    if run.archived {
        Err(conflict(format!(
            "run {} is archived; run `fabro unarchive {}` to restore it and try again",
            run.id, run.id
        )))
    } else {
        Ok(())
    }
}

fn ensure_pending_control(run: &Run) -> Result<(), ControlError> {
    if run.pending_control.is_some() {
        Err(conflict("Run control request is already pending."))
    } else {
        Ok(())
    }
}

fn completed(run: Run) -> Applied {
    Applied {
        run,
        inserted: None,
        result: ResultKind::Completed,
    }
}

fn cancel(run: &Run) -> Result<Applied, ControlError> {
    archived(run)?;
    if run.status.is_terminal() {
        return Err(conflict("Run is already terminal and cannot be cancelled."));
    }
    if run.pending_control == Some(ControlKind::Cancel) {
        return Ok(Applied {
            run: run.clone(),
            inserted: None,
            result: ResultKind::Accepted,
        });
    }
    ensure_pending_control(run)?;
    let mut next = run.clone();
    next.revision = next.revision.saturating_add(1);
    let accepted = !matches!(
        run.status,
        Status::Submitted | Status::PendingApproval | Status::Runnable
    );
    if accepted {
        next.pending_control = Some(ControlKind::Cancel);
    } else {
        next.status = Status::Failed {
            reason: Some("cancelled".to_owned()),
        };
        next.failure_reason = Some("cancelled".to_owned());
        next.channel = ControlChannel::None;
    }
    Ok(Applied {
        run: next,
        inserted: None,
        result: if accepted {
            ResultKind::Accepted
        } else {
            ResultKind::Completed
        },
    })
}

fn approval_required(run: &Run, actor: &Actor) -> bool {
    matches!(actor, Actor::Worker { run_id } if run.parent_id.as_ref() == Some(run_id))
}

fn start(run: &Run, actor: &Actor, resume: bool) -> Result<Applied, ControlError> {
    archived(run)?;
    if run.status.is_active() {
        let detail = if resume {
            "an engine process is still running for this run — cannot resume"
        } else if matches!(run.status, Status::PendingApproval | Status::Runnable) {
            "start has already been requested for this run"
        } else {
            "an engine process is still running for this run — cannot start"
        };
        return Err(conflict(detail));
    }
    if resume {
        if run.status.is_terminal() {
            return Err(conflict(format!("cannot resume run: status is {}", run.status)));
        }
        if run.timeline.entries.is_empty() {
            return Err(conflict("no checkpoint to resume from"));
        }
    } else if !matches!(run.status, Status::Submitted) {
        return Err(conflict(format!(
            "cannot start run: status is {}, expected submitted",
            run.status
        )));
    }
    let mut next = run.clone();
    next.revision = next.revision.saturating_add(1);
    next.status = if !resume && approval_required(run, actor) {
        Status::PendingApproval
    } else {
        Status::Runnable
    };
    next.pending_control = None;
    Ok(completed(next))
}

fn approve(run: &Run) -> Result<Applied, ControlError> {
    archived(run)?;
    if !matches!(run.status, Status::PendingApproval) {
        return Err(conflict("Run is not pending approval."));
    }
    let mut next = run.clone();
    next.revision = next.revision.saturating_add(1);
    next.status = Status::Runnable;
    next.pending_control = None;
    Ok(completed(next))
}

fn deny(run: &Run, reason: Option<&str>) -> Result<Applied, ControlError> {
    archived(run)?;
    if !matches!(run.status, Status::PendingApproval) {
        return Err(conflict("Run is not pending approval."));
    }
    let reason = reason.map(str::trim).filter(|reason| !reason.is_empty());
    let message = reason.unwrap_or("Not approved for execution").to_owned();
    let mut next = run.clone();
    next.revision = next.revision.saturating_add(1);
    next.status = Status::Failed {
        reason: Some("approval_denied".to_owned()),
    };
    next.failure_reason = Some(message);
    next.pending_control = None;
    next.channel = ControlChannel::None;
    Ok(completed(next))
}

fn pause(run: &Run) -> Result<Applied, ControlError> {
    archived(run)?;
    match run.status {
        Status::Running if run.channel == ControlChannel::None => {
            return Err(conflict("Run worker is not available."));
        }
        Status::Running | Status::Blocked => {}
        _ => return Err(conflict("Run is not pausable.")),
    }
    ensure_pending_control(run)?;
    let mut next = run.clone();
    next.revision = next.revision.saturating_add(1);
    next.status = Status::Paused {
        prior: Box::new(run.status.clone()),
    };
    next.pending_control = None;
    Ok(completed(next))
}

fn unpause(run: &Run) -> Result<Applied, ControlError> {
    archived(run)?;
    let Status::Paused { prior } = &run.status else {
        return Err(conflict("Run is not paused."));
    };
    ensure_pending_control(run)?;
    if matches!(prior.as_ref(), Status::Running) && run.channel == ControlChannel::None {
        return Err(conflict("Run worker is not available."));
    }
    let mut next = run.clone();
    next.revision = next.revision.saturating_add(1);
    next.status = prior.as_ref().clone();
    next.pending_control = None;
    Ok(completed(next))
}

fn validate_stage(stage: Option<&str>, kind: &str) -> Result<(), ControlError> {
    if let Some(stage) = stage {
        if stage.trim().is_empty() {
            return Err(ControlError::Invalid {
                detail: format!("{kind} stage must not be empty."),
            });
        }
        if stage.len() > MAX_STAGE_BYTES {
            return Err(ControlError::Invalid {
                detail: format!("{kind} stage must be at most {MAX_STAGE_BYTES} bytes."),
            });
        }
    }
    Ok(())
}

fn validate_text(text: &str, kind: &str) -> Result<(), ControlError> {
    if text.trim().is_empty() {
        return Err(ControlError::Invalid {
            detail: format!("{kind} text must not be empty."),
        });
    }
    if text.len() > MAX_TEXT_BYTES {
        return Err(ControlError::Invalid {
            detail: format!("{kind} text must be at most {MAX_TEXT_BYTES} bytes."),
        });
    }
    Ok(())
}

fn control(
    run: &Run,
    text: Option<&str>,
    stage: Option<&str>,
    interrupt: bool,
    validation_kind: &str,
) -> Result<Applied, ControlError> {
    if let Some(text) = text {
        validate_text(text, validation_kind)?;
    } else if !interrupt {
        return Err(ControlError::Invalid {
            detail: "Steer text must not be empty.".to_owned(),
        });
    }
    validate_stage(stage, validation_kind)?;
    archived(run)?;
    let code = if interrupt { "run_not_interruptible" } else { "run_not_steerable" };
    let noun = if interrupt { "interrupt" } else { "steer" };
    match &run.status {
        Status::Blocked if !interrupt => {
            return Err(coded_conflict(
                "Run is blocked on a question; use the interview-answer endpoint instead.",
                "use_answer_endpoint",
            ));
        }
        Status::Running | Status::Blocked => {}
        Status::Removing | Status::Failed { .. } | Status::Succeeded | Status::Dead => {
            return Err(coded_conflict(
                format!("Run no longer accepts a {noun}."),
                code,
            ));
        }
        _ => return Err(coded_conflict("Run is not currently running.", code)),
    }
    let ControlChannel::Available { steerable, live_turn } = run.channel else {
        return Err(ControlError::Unavailable {
            detail: "Run has no live worker control channel.".to_owned(),
            code: Some("worker_control_unavailable"),
        });
    };
    if !steerable {
        return Err(coded_conflict(
            "All currently running agent stages use a non-steerable backend.",
            "agent_not_steerable",
        ));
    }
    if interrupt && !live_turn {
        return Err(coded_conflict("Run has no live turn to interrupt.", "no_live_turn"));
    }
    let outcome = if !interrupt && !live_turn {
        ControlOutcome::Pending
    } else {
        ControlOutcome::Delivered
    };
    Ok(Applied {
        run: run.clone(),
        inserted: None,
        result: ResultKind::Control(Acknowledgement {
            outcome,
            stage: if outcome == ControlOutcome::Pending {
                None
            } else {
                stage.map(str::to_owned)
            },
        }),
    })
}

pub fn validate_answer(question: &Question, answer: &Answer) -> Result<(), ControlError> {
    let invalid_key = || ControlError::Invalid {
        detail: "Invalid option key.".to_owned(),
    };
    match answer {
        Answer::Selected(key) => {
            if !question.options.iter().any(|option| option.key == *key) {
                return Err(invalid_key());
            }
        }
        Answer::MultiSelected(keys) => {
            if !keys.iter().all(|key| question.options.iter().any(|option| option.key == *key)) {
                return Err(invalid_key());
            }
        }
        _ => {}
    }
    let matches = match (&question.question_type, answer) {
        (QuestionType::YesNo | QuestionType::Confirmation, Answer::Yes | Answer::No) => true,
        (QuestionType::MultipleChoice, Answer::Selected(_)) => true,
        (QuestionType::MultiSelect, Answer::MultiSelected(_)) => true,
        (QuestionType::Freeform, Answer::Text(text)) if !text.trim().is_empty() => true,
        (_, Answer::Text(text)) if question.allow_freeform && !text.trim().is_empty() => true,
        (_, Answer::Interrupted | Answer::Skipped | Answer::Timeout) => true,
        _ => false,
    };
    if matches {
        Ok(())
    } else {
        Err(ControlError::Invalid {
            detail: "Answer does not match question type.".to_owned(),
        })
    }
}

fn answer(run: &Run, question_id: &QuestionId, answer: &Answer) -> Result<Applied, ControlError> {
    archived(run)?;
    let question = run
        .questions
        .iter()
        .find(|question| &question.id == question_id)
        .ok_or_else(|| conflict("Question no longer exists or was already answered."))?;
    validate_answer(question, answer)?;
    let mut next = run.clone();
    next.revision = next.revision.saturating_add(1);
    next.questions.retain(|question| &question.id != question_id);
    Ok(Applied {
        run: next,
        inserted: None,
        result: ResultKind::Answered,
    })
}

fn ensure_retryable(run: &Run, verb: &str) -> Result<(), ControlError> {
    archived(run)?;
    if run.status.is_terminal() {
        Ok(())
    } else {
        Err(conflict(format!(
            "run {} must be terminal (succeeded, failed, or dead) to {verb}; current status is {}",
            run.id, run.status
        )))
    }
}

fn retry(run: &Run, new_id: &RunId) -> Result<Applied, ControlError> {
    ensure_retryable(run, "retry")?;
    if run.id == *new_id {
        return Err(ControlError::Invalid {
            detail: "new run id must differ from source run id".to_owned(),
        });
    }
    let mut inserted = Run::new(new_id.clone(), Status::Runnable);
    inserted.title = run.title.clone();
    inserted.parent_id = run.parent_id.clone();
    inserted.checkpoint_push = run.checkpoint_push;
    inserted.retried_from = Some(run.id.clone());
    Ok(Applied {
        run: run.clone(),
        inserted: Some(inserted),
        result: ResultKind::Completed,
    })
}

fn resolve_target<'a>(timeline: &'a Timeline, target: Option<&ForkTarget>) -> Result<&'a TimelineEntry, ControlError> {
    let invalid = |detail: String| ControlError::Invalid { detail };
    let entries = &timeline.entries;
    match target {
        None => entries.last().ok_or_else(|| invalid("the run has no checkpoint to fork at".to_owned())),
        Some(ForkTarget::Ordinal(ordinal)) => entries
            .iter()
            .find(|entry| entry.ordinal == *ordinal)
            .ok_or_else(|| {
                invalid(format!(
                    "ordinal @{ordinal} out of range (max @{})",
                    entries.len()
                ))
            }),
        Some(ForkTarget::LatestVisit(name)) => entries
            .iter()
            .rev()
            .find(|entry| &entry.node_name == name)
            .ok_or_else(|| invalid(format!("no checkpoint found for node '{name}'"))),
        Some(ForkTarget::SpecificVisit(name, visit)) => entries
            .iter()
            .find(|entry| &entry.node_name == name && entry.visit == *visit)
            .ok_or_else(|| invalid(format!("no visit {visit} found for node '{name}'"))),
    }
}

fn fork_like(run: &Run, new_id: &RunId, target: Option<&ForkTarget>, rewind: bool) -> Result<Applied, ControlError> {
    if rewind {
        ensure_retryable(run, "rewind")?;
    } else {
        archived(run)?;
    }
    if run.id == *new_id {
        return Err(ControlError::Invalid {
            detail: "new run id must differ from source run id".to_owned(),
        });
    }
    if !run.checkpoint_push {
        return Err(ControlError::Invalid {
            detail: "forking requires a GitHub-backed run with checkpoint pushes enabled".to_owned(),
        });
    }
    let entry = resolve_target(&run.timeline, target)?;
    let checkpoint_sha = entry.run_commit_sha.clone().ok_or_else(|| ControlError::Invalid {
        detail: format!("checkpoint @{} has no git_commit_sha; cannot fork", entry.ordinal),
    })?;
    let mut inserted = Run::new(new_id.clone(), Status::Runnable);
    inserted.title = run.title.clone();
    inserted.parent_id = run.parent_id.clone();
    inserted.checkpoint_push = run.checkpoint_push;
    inserted.timeline.entries = run
        .timeline
        .entries
        .iter()
        .take(usize::try_from(entry.ordinal).map_err(|_| ControlError::Invalid {
            detail: "checkpoint ordinal is too large".to_owned(),
        })?)
        .cloned()
        .collect();
    inserted.timeline.forked_from = Some(ForkOrigin {
        source_run_id: run.id.clone(),
        execution: entry.execution,
        firing: entry.firing,
        rerun_last: false,
    });
    let lineage = Lineage {
        source_run_id: run.id.clone(),
        new_run_id: new_id.clone(),
        target: format!("@{}", entry.ordinal),
        checkpoint_sha,
        execution: entry.execution,
        firing: entry.firing,
        rerun_last: false,
        archived: rewind.then_some(true),
        archive_error: None,
    };
    let mut source = run.clone();
    if rewind {
        source.revision = source.revision.saturating_add(1);
        source.archived = true;
        source.superseded_by = Some(new_id.clone());
        source.channel = ControlChannel::None;
    }
    Ok(Applied {
        run: source,
        inserted: Some(inserted),
        result: ResultKind::Lineage(lineage),
    })
}

pub fn transition(run: &Run, actor: &Actor, command: &Command) -> Result<Applied, ControlError> {
    if let Actor::Worker { run_id } = actor {
        let own_run = run_id == &run.id;
        let start_child = matches!(command, Command::Start { resume: false })
            && run.parent_id.as_ref() == Some(run_id);
        if !own_run && !start_child {
            return Err(ControlError::NotFound);
        }
    }
    match command {
        Command::Cancel => cancel(run),
        Command::Start { resume } => start(run, actor, *resume),
        Command::Approve => approve(run),
        Command::Deny { reason } => deny(run, reason.as_deref()),
        Command::Pause => pause(run),
        Command::Unpause => unpause(run),
        Command::Steer { text, stage, interrupt } => {
            control(run, Some(text), stage.as_deref(), *interrupt, "Steer")
        }
        Command::Interrupt { text, stage } => {
            control(run, text.as_deref(), stage.as_deref(), true, "Interrupt")
        }
        Command::Answer { question, answer: value } => answer(run, question, value),
        Command::Retry { new_id } => retry(run, new_id),
        Command::Fork { new_id, target } => fork_like(run, new_id, target.as_ref(), false),
        Command::Rewind { new_id, target } => fork_like(run, new_id, target.as_ref(), true),
    }
}

#[cfg(test)]
#[path = "control-tests.rs"]
mod tests;
