#![allow(dead_code)]

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::str::FromStr;

use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value};
use ulid::Ulid;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum PlatformRecordKind {
    RunCreated,
    RunLifecycle,
    RunTitle,
    RunParent,
    RunArchived,
    RunUnarchived,
    RunSuperseded,
    RunNotice,
    InterviewAnswered,
    RunBranch,
    GitIdentity,
    Checkpoint,
    ArtifactCollected,
    RunDiff,
    PullRequestRequested,
    PullRequestCreated,
    PullRequestFailed,
    PullRequestLinked,
    PullRequestUnlinked,
    NotificationSent,
    RunPaired,
}

pub(super) const PLATFORM_RECORD_KINDS: [PlatformRecordKind; 21] = [
    PlatformRecordKind::RunCreated,
    PlatformRecordKind::RunLifecycle,
    PlatformRecordKind::RunTitle,
    PlatformRecordKind::RunParent,
    PlatformRecordKind::RunArchived,
    PlatformRecordKind::RunUnarchived,
    PlatformRecordKind::RunSuperseded,
    PlatformRecordKind::RunNotice,
    PlatformRecordKind::InterviewAnswered,
    PlatformRecordKind::RunBranch,
    PlatformRecordKind::GitIdentity,
    PlatformRecordKind::Checkpoint,
    PlatformRecordKind::ArtifactCollected,
    PlatformRecordKind::RunDiff,
    PlatformRecordKind::PullRequestRequested,
    PlatformRecordKind::PullRequestCreated,
    PlatformRecordKind::PullRequestFailed,
    PlatformRecordKind::PullRequestLinked,
    PlatformRecordKind::PullRequestUnlinked,
    PlatformRecordKind::NotificationSent,
    PlatformRecordKind::RunPaired,
];

impl PlatformRecordKind {
    pub(super) const fn as_str(self) -> &'static str {
        match self {
            Self::RunCreated => "run.created",
            Self::RunLifecycle => "run.lifecycle",
            Self::RunTitle => "run.title",
            Self::RunParent => "run.parent",
            Self::RunArchived => "run.archived",
            Self::RunUnarchived => "run.unarchived",
            Self::RunSuperseded => "run.superseded",
            Self::RunNotice => "run.notice",
            Self::InterviewAnswered => "interview.answered",
            Self::RunBranch => "run.branch",
            Self::GitIdentity => "git.identity",
            Self::Checkpoint => "checkpoint",
            Self::ArtifactCollected => "artifact.collected",
            Self::RunDiff => "run.diff",
            Self::PullRequestRequested => "pull_request.requested",
            Self::PullRequestCreated => "pull_request.created",
            Self::PullRequestFailed => "pull_request.failed",
            Self::PullRequestLinked => "pull_request.linked",
            Self::PullRequestUnlinked => "pull_request.unlinked",
            Self::NotificationSent => "notification.sent",
            Self::RunPaired => "run.paired",
        }
    }

    pub(super) fn parse(text: &str) -> Option<Self> {
        PLATFORM_RECORD_KINDS
            .into_iter()
            .find(|kind| kind.as_str() == text)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind")]
pub(super) enum PlatformRecord {
    #[serde(rename = "run.created")]
    RunCreated(RunCreatedRecord),
    #[serde(rename = "run.lifecycle")]
    RunLifecycle(RunLifecycleRecord),
    #[serde(rename = "run.title")]
    RunTitle(RunTitleRecord),
    #[serde(rename = "run.parent")]
    RunParent(RunParentRecord),
    #[serde(rename = "run.archived")]
    RunArchived,
    #[serde(rename = "run.unarchived")]
    RunUnarchived,
    #[serde(rename = "run.superseded")]
    RunSuperseded(RunSupersededRecord),
    #[serde(rename = "run.notice")]
    RunNotice(RunNoticeRecord),
    #[serde(rename = "interview.answered")]
    InterviewAnswered(InterviewAnsweredRecord),
    #[serde(rename = "run.branch")]
    RunBranch(RunBranchRecord),
    #[serde(rename = "git.identity")]
    GitIdentity(GitIdentityRecord),
    #[serde(rename = "checkpoint")]
    Checkpoint(CheckpointRecord),
    #[serde(rename = "artifact.collected")]
    ArtifactCollected(ArtifactCollectedRecord),
    #[serde(rename = "run.diff")]
    RunDiff(RunDiffRecord),
    #[serde(rename = "pull_request.requested")]
    PullRequestRequested(PullRequestRequestedRecord),
    #[serde(rename = "pull_request.created")]
    PullRequestCreated(PullRequestCreatedRecord),
    #[serde(rename = "pull_request.failed")]
    PullRequestFailed(PullRequestFailedRecord),
    #[serde(rename = "pull_request.linked")]
    PullRequestLinked(PullRequestLinkedRecord),
    #[serde(rename = "pull_request.unlinked")]
    PullRequestUnlinked(PullRequestLinkedRecord),
    #[serde(rename = "notification.sent")]
    NotificationSent(NotificationSentRecord),
    #[serde(rename = "run.paired")]
    RunPaired(RunPairedRecord),
}

impl PlatformRecord {
    pub(super) const fn kind(&self) -> PlatformRecordKind {
        match self {
            Self::RunCreated(_) => PlatformRecordKind::RunCreated,
            Self::RunLifecycle(_) => PlatformRecordKind::RunLifecycle,
            Self::RunTitle(_) => PlatformRecordKind::RunTitle,
            Self::RunParent(_) => PlatformRecordKind::RunParent,
            Self::RunArchived => PlatformRecordKind::RunArchived,
            Self::RunUnarchived => PlatformRecordKind::RunUnarchived,
            Self::RunSuperseded(_) => PlatformRecordKind::RunSuperseded,
            Self::RunNotice(_) => PlatformRecordKind::RunNotice,
            Self::InterviewAnswered(_) => PlatformRecordKind::InterviewAnswered,
            Self::RunBranch(_) => PlatformRecordKind::RunBranch,
            Self::GitIdentity(_) => PlatformRecordKind::GitIdentity,
            Self::Checkpoint(_) => PlatformRecordKind::Checkpoint,
            Self::ArtifactCollected(_) => PlatformRecordKind::ArtifactCollected,
            Self::RunDiff(_) => PlatformRecordKind::RunDiff,
            Self::PullRequestRequested(_) => PlatformRecordKind::PullRequestRequested,
            Self::PullRequestCreated(_) => PlatformRecordKind::PullRequestCreated,
            Self::PullRequestFailed(_) => PlatformRecordKind::PullRequestFailed,
            Self::PullRequestLinked(_) => PlatformRecordKind::PullRequestLinked,
            Self::PullRequestUnlinked(_) => PlatformRecordKind::PullRequestUnlinked,
            Self::NotificationSent(_) => PlatformRecordKind::NotificationSent,
            Self::RunPaired(_) => PlatformRecordKind::RunPaired,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct RunCreatedRecord {
    spec: RunSpec,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    parent_id: Option<RunId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    retried_from: Option<RunId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    web_url: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct RunLifecycleRecord {
    transition: RunLifecycleKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    status: Option<RunStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    action: Option<RunControlAction>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum RunLifecycleKind {
    Submitted,
    StartRequested,
    Pending,
    Approved,
    Denied,
    Runnable,
    Starting,
    Running,
    Blocked,
    Unblocked,
    Paused,
    Unpaused,
    Removing,
    Succeeded,
    Failed,
    Dead,
    CancelRequested,
    PauseRequested,
    UnpauseRequested,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct RunTitleRecord {
    title: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct RunParentRecord {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    parent_id: Option<RunId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    previous_parent_id: Option<RunId>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct RunSupersededRecord {
    new_run_id: RunId,
    target_checkpoint_ordinal: usize,
    target_node_id: String,
    target_visit: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct RunNoticeRecord {
    level: RunNoticeLevel,
    code: String,
    message: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum RunNoticeLevel {
    Info,
    Warn,
    Error,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct InterviewAnsweredRecord {
    question: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    principal: Option<Principal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    channel: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    answer: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct RunBranchRecord {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    run_branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    base_sha: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    workspace: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct GitIdentityRecord {
    #[serde(flatten)]
    identity: GitIdentity,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct GitIdentity {
    name: String,
    email: String,
    source: GitIdentitySource,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum GitIdentitySource {
    Explicit,
    GithubApp,
    GithubPat,
    Default,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct CheckpointRecord {
    execution: u64,
    firing: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    attempt: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    workspace: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    git_commit_sha: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    diff_summary: Option<DiffSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    patch_blob: Option<BlobHash>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    operation: Option<OperationKey>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct ArtifactCollectedRecord {
    execution: u64,
    firing: u64,
    attempt: u32,
    path: String,
    #[serde(flatten, with = "source_with_digest")]
    source: ArtifactSource,
    bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    operation: Option<OperationKey>,
}

mod source_with_digest {
    use serde::de::Error as _;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    use super::ArtifactSource;

    #[derive(Serialize)]
    struct Written<'a> {
        #[serde(flatten)]
        source: &'a ArtifactSource,
        digest: String,
    }

    #[derive(Deserialize)]
    struct Read {
        #[serde(flatten)]
        source: ArtifactSource,
        digest: String,
    }

    pub(super) fn serialize<S: Serializer>(
        source: &ArtifactSource,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        Written {
            source,
            digest: source.hash().to_string(),
        }
        .serialize(serializer)
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<ArtifactSource, D::Error> {
        let read = Read::deserialize(deserializer)?;
        if read.digest != read.source.hash().to_string() {
            return Err(D::Error::custom(
                "artifact checksum does not match its payload source",
            ));
        }
        Ok(read.source)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct RunDiffRecord {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    base_sha: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    head_sha: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    diff_summary: Option<DiffSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    patch_blob: Option<BlobHash>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct DiffSummary {
    files_changed: i64,
    additions: i64,
    deletions: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct PullRequestCreatedRecord {
    number: u64,
    owner: String,
    repo: String,
    html_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    head_sha: Option<String>,
    #[serde(default)]
    draft: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    operation: Option<OperationKey>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct PullRequestRequestedRecord {
    creation_id: PullRequestCreationId,
    model: String,
    #[serde(default)]
    force: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct PullRequestFailedRecord {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    creation_id: Option<PullRequestCreationId>,
    error: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct PullRequestLinkedRecord {
    owner: String,
    repo: String,
    number: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct NotificationSentRecord {
    route: String,
    event: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    channel: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    thread: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    message_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    question: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    operation: Option<OperationKey>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct RunPairedRecord {
    pair_id: PairId,
    target: PairTarget,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct PairTarget {
    stage_id: StageId,
    node_label: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct OperationKey {
    execution: u64,
    decision: DecisionRef,
    effect: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum DecisionRef {
    ExecutionStart,
    AttemptStart { firing: u64, attempt: u32 },
    Route { firing: u64, attempt: u32 },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct RunSpec {
    run_id: RunId,
    settings: WorkflowSettings,
    graph: RunGraph,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    graph_source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    workflow_slug: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    workflow_version_id: Option<WorkflowVersionId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    target: Option<RunTarget>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    automation: Option<AutomationRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    source_directory: Option<String>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    labels: HashMap<String, String>,
    provenance: RunProvenance,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    definition_blob: Option<BlobHash>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    spec_blob: Option<BlobHash>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    git: Option<GitContext>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    fork_source_ref: Option<ForkSourceRef>,
    admission: PetriAdmission,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct WorkflowSettings {
    project: ProjectNamespace,
    workflow: WorkflowNamespace,
    run: Map<String, Value>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(super) struct ProjectNamespace {
    name: Option<String>,
    description: Option<String>,
    metadata: HashMap<String, String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(super) struct WorkflowNamespace {
    name: Option<String>,
    description: Option<String>,
    graph: String,
    metadata: HashMap<String, String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct RunGraph {
    name: String,
    #[serde(default)]
    goal: String,
    #[serde(default)]
    nodes: BTreeMap<String, RunGraphNode>,
    #[serde(default)]
    edges: Vec<RunGraphEdge>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct RunGraphNode {
    label: String,
    kind: StageHandler,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct RunGraphEdge {
    from: String,
    to: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum StageHandler {
    Start,
    Exit,
    Agent,
    Prompt,
    Command,
    Human,
    Conditional,
    Parallel,
    #[serde(rename = "parallel.fan_in")]
    ParallelFanIn,
    #[serde(rename = "stack.manager_loop")]
    StackManagerLoop,
    Wait,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct PetriAdmission {
    graph: PetriGraphRef,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    children: Vec<PetriGraphRef>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct PetriGraphRef {
    blob: BlobHash,
    digest: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct RunProvenance {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    server: Option<RunServerProvenance>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    client: Option<RunClientProvenance>,
    subject: Principal,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct RunServerProvenance {
    version: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct RunClientProvenance {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    user_agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    version: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(super) enum Principal {
    User(UserPrincipal),
    Worker {
        run_id: RunId,
    },
    Webhook {
        delivery_id: String,
    },
    Slack {
        team_id: String,
        user_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        user_name: Option<String>,
    },
    Agent {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        parent_session_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
    },
    System {
        system_kind: SystemActorKind,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct UserPrincipal {
    identity: IdpIdentity,
    login: String,
    auth_method: AuthMethod,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    avatar_url: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(super) struct IdpIdentity {
    issuer: String,
    subject: String,
}

impl<'de> Deserialize<'de> for IdpIdentity {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Wire {
            issuer: String,
            subject: String,
        }
        let wire = Wire::deserialize(deserializer)?;
        if wire.issuer.is_empty() {
            return Err(D::Error::custom("IdP issuer must not be empty"));
        }
        if wire.subject.is_empty() {
            return Err(D::Error::custom("IdP subject must not be empty"));
        }
        Ok(Self {
            issuer: wire.issuer,
            subject: wire.subject,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum AuthMethod {
    Github,
    DevToken,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum SystemActorKind {
    Engine,
    Watchdog,
    Timeout,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct GitContext {
    origin_url: String,
    branch: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sha: Option<String>,
    dirty: DirtyStatus,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum DirtyStatus {
    Clean,
    Dirty,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct ForkSourceRef {
    source_run_id: RunId,
    checkpoint_sha: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum RunTarget {
    Git(GitRunTarget),
    None {},
    Folder { path: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct GitRunTarget {
    repo: String,
    branch: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tag: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sha: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct AutomationRef {
    id: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    trigger_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    workflow_source: Option<Box<ResolvedAutomationGitWorkflowSource>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct ResolvedAutomationGitWorkflowSource {
    repo: String,
    branch: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tag: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sha: Option<String>,
    resolved_sha: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(super) enum RunStatus {
    Submitted,
    Pending { reason: PendingReason },
    Runnable,
    Starting,
    Running,
    Blocked { blocked_reason: BlockedReason },
    Paused { prior_block: Option<BlockedReason> },
    Removing,
    Succeeded { reason: SuccessReason },
    Failed { reason: FailureReason },
    Dead,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum PendingReason {
    ApprovalRequired,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum SuccessReason {
    Completed,
    PartialSuccess,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum FailureReason {
    WorkflowError,
    PublishFailed,
    Cancelled,
    ApprovalDenied,
    Terminated,
    TransientInfra,
    BudgetExhausted,
    LaunchFailed,
    BootstrapFailed,
    SandboxInitFailed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum BlockedReason {
    HumanInputRequired,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum RunControlAction {
    Cancel,
    Pause,
    Unpause,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct BlobHash(String);

impl BlobHash {
    fn parse(value: &str) -> Result<Self, String> {
        if value.len() != 64 || !value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err("blob hash must contain exactly 64 hexadecimal characters".to_owned());
        }
        Ok(Self(value.to_ascii_lowercase()))
    }
}

impl fmt::Display for BlobHash {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl Serialize for BlobHash {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for BlobHash {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        Self::parse(&value).map_err(D::Error::custom)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct UlidId(Ulid);

impl fmt::Display for UlidId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(formatter)
    }
}

impl FromStr for UlidId {
    type Err = ulid::DecodeError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        value.parse().map(Self)
    }
}

impl Serialize for UlidId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_string())
    }
}

impl<'de> Deserialize<'de> for UlidId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        value.parse().map_err(D::Error::custom)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct StageId(String);

impl StageId {
    fn parse(value: &str) -> Result<Self, String> {
        let (node_id, visit) = value
            .rsplit_once('@')
            .ok_or_else(|| "stage id must contain '@'".to_owned())?;
        if node_id.is_empty() {
            return Err("stage id node_id must not be empty".to_owned());
        }
        let visit_number: u32 = visit
            .parse()
            .map_err(|error| format!("invalid stage id visit: {error}"))?;
        if visit_number == 0 {
            return Err("stage id visit must be greater than zero".to_owned());
        }
        Ok(Self(value.to_owned()))
    }
}

impl fmt::Display for StageId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl Serialize for StageId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for StageId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        Self::parse(&value).map_err(D::Error::custom)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(super) enum ArtifactSource {
    #[serde(rename = "blob")]
    SqliteBlob(BlobHash),
    #[serde(rename = "object")]
    ObjectStore(BlobHash),
}

impl ArtifactSource {
    fn hash(&self) -> &BlobHash {
        match self {
            Self::SqliteBlob(hash) | Self::ObjectStore(hash) => hash,
        }
    }
}

impl<'de> Deserialize<'de> for ArtifactSource {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Fields {
            #[serde(default, deserialize_with = "present_hash")]
            blob: Option<BlobHash>,
            #[serde(default, deserialize_with = "present_hash")]
            object: Option<BlobHash>,
        }
        let fields = Fields::deserialize(deserializer)?;
        match (fields.blob, fields.object) {
            (Some(hash), None) => Ok(Self::SqliteBlob(hash)),
            (None, Some(hash)) => Ok(Self::ObjectStore(hash)),
            _ => Err(D::Error::custom(
                "exactly one artifact source, blob or object, is required",
            )),
        }
    }
}

fn present_hash<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<BlobHash>, D::Error> {
    BlobHash::deserialize(deserializer).map(Some)
}

pub(super) type RunId = UlidId;
pub(super) type PairId = UlidId;
pub(super) type PullRequestCreationId = UlidId;
pub(super) type WorkflowVersionId = BlobHash;
