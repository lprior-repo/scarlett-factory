use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;

use serde::{Deserialize, Serialize};
use sqlx::{PgPool, Row};
use thiserror::Error;

use super::versions::{
    ProjectScope, StoredVersion, VersionError, WorkflowVersionId, workflow_slug,
};

#[derive(Debug, Error)]
pub enum DefinitionError {
    #[error(transparent)]
    Version(#[from] VersionError),
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error("run definition `{0}` was not found")]
    NotFound(Ulid),
    #[error("run definition `{0}` already exists")]
    AlreadyExists(Ulid),
    #[error("workflow `{0}` was not found")]
    WorkflowNotFound(String),
    #[error("parent run `{0}` was not found")]
    ParentNotFound(Ulid),
    #[error("invalid parent link: {0}")]
    InvalidParent(String),
    #[error("run title must contain at most 100 characters and no control characters")]
    InvalidTitle,
    #[error("invalid run target")]
    InvalidTarget,
    #[error("workflow version `{0}` is unusable: {1}")]
    UnusableVersion(WorkflowVersionId, String),
    #[error("run creation is unavailable: {0}")]
    RunPort(String),
    #[error("run integration is unavailable: {0}")]
    IntegrationUnavailable(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Ulid(#[serde(with = "ulid_serde")] pub ulid::Ulid);

mod ulid_serde {
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S>(value: &ulid::Ulid, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(&value.to_string())
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<ulid::Ulid, D::Error>
    where
        D: Deserializer<'de>,
    {
        let text = String::deserialize(deserializer)?;
        text.parse().map_err(serde::de::Error::custom)
    }
}

impl std::fmt::Display for Ulid {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(formatter)
    }
}

impl std::str::FromStr for Ulid {
    type Err = ulid::DecodeError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        text.parse().map(Self)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthMethod {
    Github,
    DevToken,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdpIdentity {
    pub issuer: String,
    pub subject: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Principal {
    User {
        identity: IdpIdentity,
        login: String,
        auth_method: AuthMethod,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        avatar_url: Option<String>,
    },
    Worker {
        run_id: Ulid,
    },
    System {
        system_kind: SystemActorKind,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SystemActorKind {
    Engine,
    Watchdog,
    Timeout,
}

impl Principal {
    pub fn user(issuer: String, subject: String, login: String, auth_method: AuthMethod) -> Self {
        Self::User {
            identity: IdpIdentity { issuer, subject },
            login,
            auth_method,
            avatar_url: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RunStatus {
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
pub enum PendingReason {
    ApprovalRequired,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlockedReason {
    HumanInputRequired,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SuccessReason {
    Completed,
    PartialSuccess,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureReason {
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

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunTiming {
    pub wall_time_ms: u64,
    pub inference_time_ms: u64,
    pub tool_time_ms: u64,
    pub active_time_ms: u64,
}

impl RunTiming {
    #[must_use]
    pub const fn new(wall_time_ms: u64, inference_time_ms: u64, tool_time_ms: u64) -> Self {
        Self {
            wall_time_ms,
            inference_time_ms,
            tool_time_ms,
            active_time_ms: inference_time_ms.saturating_add(tool_time_ms),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunModel {
    pub provider: Option<String>,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutomationRef {
    pub id: String,
    pub name: Option<String>,
    pub trigger_id: Option<String>,
    pub workflow_source: Option<serde_json::Value>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepositoryRef {
    pub name: String,
    pub origin_url: Option<String>,
    pub provider: RepositoryProvider,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RepositoryProvider {
    Github,
    Git,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunWorkflow {
    pub name: String,
    pub slug: String,
    pub graph_name: String,
    pub node_count: i64,
    pub edge_count: i64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CreatedRun {
    pub id: Ulid,
    pub parent_id: Option<Ulid>,
    pub title: String,
    pub goal: String,
    pub workflow: RunWorkflow,
    pub automation: Option<AutomationRef>,
    pub repository: Option<RepositoryRef>,
    pub created_by: Principal,
    pub labels: BTreeMap<String, String>,
    pub status: RunStatus,
    pub approval: Option<RunApproval>,
    pub pending_control: Option<RunControlAction>,
    pub queue_position: Option<i64>,
    pub error: Option<String>,
    pub archived: bool,
    pub archived_at: Option<i64>,
    pub models: Vec<RunModel>,
    pub source_directory: Option<String>,
    pub created_at: i64,
    pub started_at: Option<i64>,
    pub last_event_at: Option<i64>,
    pub completed_at: Option<i64>,
    pub timing: Option<RunTiming>,
    pub usage: RunUsage,
    pub size: RunSize,
    pub sandbox: Option<serde_json::Value>,
    pub diff: Option<serde_json::Value>,
    pub pull_request: Option<serde_json::Value>,
    pub current_question: Option<serde_json::Value>,
    pub children_count: u64,
    pub superseded_by: Option<Ulid>,
    pub retried_from: Option<Ulid>,
    pub web_url: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum RunSize {
    Xs,
    S,
    M,
    L,
    Xl,
}

impl CreatedRun {
    #[must_use]
    pub fn submitted(
        definition: &PreparedDefinition,
        principal: Principal,
        created_at: i64,
    ) -> Self {
        Self {
            id: definition.run_id,
            parent_id: definition.parent_id,
            title: definition.title.clone(),
            goal: definition.goal.clone(),
            workflow: RunWorkflow {
                name: definition.workflow_name.clone(),
                slug: definition.workflow_slug.clone(),
                graph_name: definition.graph_name.clone(),
                node_count: definition.node_count,
                edge_count: definition.edge_count,
            },
            automation: None,
            repository: match &definition.target {
                RunTarget::Git { repo, .. } => Some(RepositoryRef {
                    name: repo.clone(),
                    origin_url: None,
                    provider: RepositoryProvider::Unknown,
                }),
                _ => None,
            },
            created_by: principal,
            labels: definition.labels.clone(),
            status: RunStatus::Submitted,
            approval: None,
            pending_control: None,
            queue_position: None,
            error: None,
            archived: false,
            archived_at: None,
            models: definition.models.clone(),
            source_directory: None,
            created_at,
            started_at: None,
            last_event_at: None,
            completed_at: None,
            timing: None,
            usage: RunUsage::default(),
            size: RunSize::S,
            sandbox: None,
            diff: None,
            pull_request: None,
            current_question: None,
            children_count: 0,
            superseded_by: None,
            retried_from: None,
            web_url: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunApprovalState {
    Pending,
    Approved,
    Denied,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunApproval {
    pub state: RunApprovalState,
    pub requested_at: i64,
    pub decided_at: Option<i64>,
    pub denial_reason: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunControlAction {
    Cancel,
    Pause,
    Unpause,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenCounts {
    #[serde(default)]
    pub input: u64,
    #[serde(default)]
    pub output: u64,
    #[serde(default)]
    pub reasoning: u64,
    #[serde(default)]
    pub cache_read: u64,
    #[serde(default)]
    pub cache_write: u64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub long_cache_write: u64,
}

fn is_zero(value: &u64) -> bool {
    *value == 0
}

impl Default for TokenCounts {
    fn default() -> Self {
        Self {
            input: 0,
            output: 0,
            reasoning: 0,
            cache_read: 0,
            cache_write: 0,
            long_cache_write: 0,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunUsage {
    pub tokens: TokenCounts,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost: Option<RunCost>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunCost {
    pub usd_micros: u64,
    pub source: CostSource,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CostSource {
    Catalog,
    Provider,
    Application,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreparedDefinition {
    pub run_id: Ulid,
    pub workflow_version_id: WorkflowVersionId,
    pub workflow_name: String,
    pub workflow_slug: String,
    pub entrypoint: String,
    pub source: String,
    pub graph_name: String,
    pub node_count: i64,
    pub edge_count: i64,
    pub title: String,
    pub goal: String,
    pub target: RunTarget,
    pub environment_id: String,
    pub parent_id: Option<Ulid>,
    pub labels: BTreeMap<String, String>,
    pub models: Vec<RunModel>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum RunTarget {
    Git {
        repo: String,
        branch: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tag: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sha: Option<String>,
    },
    None {},
    Folder {
        path: String,
    },
}

impl RunTarget {
    pub fn validate(&self) -> Result<(), DefinitionError> {
        match self {
            Self::Git {
                repo,
                branch,
                tag,
                sha,
            } => {
                if repo.split('/').count() != 2
                    || repo.split('/').any(str::is_empty)
                    || branch.is_empty()
                    || branch.starts_with("heads/")
                    || branch.starts_with("refs/heads/")
                    || tag.as_deref().is_some_and(|tag| {
                        tag.is_empty() || tag.starts_with("refs/tags/") || tag.starts_with("tags/")
                    })
                    || sha.as_deref().is_some_and(|sha| {
                        sha.len() != 40 || !sha.bytes().all(|byte| byte.is_ascii_hexdigit())
                    })
                {
                    return Err(DefinitionError::InvalidTarget);
                }
            }
            Self::None {} => {}
            Self::Folder { path } => {
                if !path.starts_with('/') {
                    return Err(DefinitionError::InvalidTarget);
                }
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GitIdentity {
    #[serde(default = "default_git_name")]
    pub name: String,
    #[serde(default = "default_git_email")]
    pub email: String,
}

fn default_git_name() -> String { "Scarlett".to_owned() }
fn default_git_email() -> String { "workflow@scarlett.invalid".to_owned() }

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RunIntentArgs {
    pub model: Option<String>,
    pub provider: Option<String>,
    pub inputs: BTreeMap<String, serde_json::Value>,
    pub labels: BTreeMap<String, String>,
    pub dry_run: Option<bool>,
    pub auto_approve: Option<bool>,
    pub preserve_sandbox: Option<bool>,
    pub git_identity: Option<GitIdentity>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub goal: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub goal_file: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub artifact_include: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunIntent {
    pub workflow_version_id: WorkflowVersionId,
    pub target: RunTarget,
    #[serde(default)]
    pub args: RunIntentArgs,
    #[serde(default = "default_environment")]
    pub environment_id: Option<String>,
    #[serde(skip)]
    pub manifest_settings: Option<serde_json::Value>,
    pub parent_id: Option<Ulid>,
    pub title: Option<String>,
    pub goal: Option<String>,
}

impl RunIntent {
    pub fn environment(&self) -> Result<String, DefinitionError> {
        let environment = self
            .environment_id
            .clone()
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| "default".to_owned());
        if environment.len() > 128
            || !environment
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte))
        {
            return Err(DefinitionError::InvalidTarget);
        }
        Ok(environment)
    }

    pub fn validate(&self) -> Result<Option<String>, DefinitionError> {
        self.target.validate()?;
        self.environment()?;
        if self.args.git_identity.as_ref().is_some_and(|identity| {
            [&identity.name, &identity.email].iter().any(|value| {
                value.trim().is_empty() || value.len() > 256 || value.chars().any(char::is_control)
            })
        }) {
            return Err(DefinitionError::InvalidTarget);
        }
        if crate::flow::steps::sandbox::stage_finish::patterns(&self.args.artifact_include).is_none() {
            return Err(DefinitionError::InvalidTarget);
        }
        if self.args.inputs.values().any(|value| {
            !matches!(
                value,
                serde_json::Value::String(_)
                    | serde_json::Value::Number(_)
                    | serde_json::Value::Bool(_)
            )
        }) {
            return Err(DefinitionError::InvalidTarget);
        }
        match &self.title {
            Some(title) => normalize_title(title).map(Some),
            None => Ok(None),
        }
    }
}

fn default_environment() -> Option<String> {
    None
}

pub fn normalize_title(title: &str) -> Result<String, DefinitionError> {
    let trimmed = title.trim();
    if trimmed.is_empty() || trimmed.chars().count() > 100 || trimmed.chars().any(char::is_control)
    {
        return Err(DefinitionError::InvalidTitle);
    }
    Ok(trimmed.to_owned())
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StoredDefinition {
    pub run_id: Ulid,
    pub created_by: Principal,
    pub workflow_version_id: WorkflowVersionId,
    pub workflow_name: String,
    pub workflow_slug: String,
    pub entrypoint: String,
    pub source: String,
    pub graph_name: String,
    pub node_count: i64,
    pub edge_count: i64,
    pub title: String,
    pub goal: String,
    pub target: RunTarget,
    pub environment_id: String,
    pub parent_id: Option<Ulid>,
    pub labels: BTreeMap<String, String>,
    pub models: Vec<RunModel>,
    pub created_at: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WorkflowSummary {
    pub name: String,
    pub slug: String,
    pub filename: String,
    pub workflow_version_id: WorkflowVersionId,
    pub graph: String,
}

pub fn version_source(version: &StoredVersion) -> Result<String, DefinitionError> {
    let workflow: super::versions::WorkflowVersion =
        serde_json::from_slice(&version.canonical_bytes)
            .map_err(|error| DefinitionError::UnusableVersion(version.id, error.to_string()))?;
    workflow.execution_source().map_err(|error| DefinitionError::UnusableVersion(version.id, error.to_string()))
}

pub fn prepare(
    run_id: Ulid,
    intent: &RunIntent,
    version: &StoredVersion,
    title: String,
) -> Result<PreparedDefinition, DefinitionError> {
    if intent.parent_id == Some(run_id) {
        return Err(DefinitionError::InvalidParent(
            "A run cannot be its own parent.".to_owned(),
        ));
    }
    if intent.workflow_version_id != version.id
        || WorkflowVersionId::from_bytes(&version.canonical_bytes) != version.id
    {
        return Err(DefinitionError::UnusableVersion(
            version.id,
            "workflow version identity does not match its frozen content".to_owned(),
        ));
    }
    let workflow: super::versions::WorkflowVersion = serde_json::from_slice(&version.canonical_bytes)
        .map_err(|error| DefinitionError::UnusableVersion(version.id, error.to_string()))?;
    if workflow.entrypoint != version.entrypoint || workflow.workflow_dependencies != version.dependencies {
        return Err(DefinitionError::UnusableVersion(
            version.id,
            "workflow version metadata does not match its frozen content".to_owned(),
        ));
    }
    workflow.validate().map_err(|error| DefinitionError::UnusableVersion(version.id, error.to_string()))?;
    let source = workflow.execution_source().map_err(|error| DefinitionError::UnusableVersion(version.id, error.to_string()))?;
    let graph = scarlett_flow::yaml::load(&source).map_err(|error| {
        DefinitionError::UnusableVersion(
            version.id,
            format!(
                "invalid workflow YAML at line {}, column {}: {}",
                error.line, error.column, error.message
            ),
        )
    })?;
    let native = graph.graph();
    if let Some(super::host_processes::HostProcess::Unreadable { node, field }) =
        super::host_processes::discover(native).into_iter().next()
    {
        return Err(DefinitionError::UnusableVersion(
            version.id,
            format!("node {node}: unreadable {field}"),
        ));
    }
    let graph_name = super::versions::workflow_name(&version.entrypoint, &source);
    let goal = resolve_goal(intent, &workflow, &source, version.id)?;
    Ok(PreparedDefinition {
        run_id,
        workflow_version_id: version.id,
        workflow_name: version.name.clone(),
        workflow_slug: version.slug.clone(),
        entrypoint: version.entrypoint.clone(),
        source,
        graph_name,
        node_count: i64::try_from(native.nodes.len()).unwrap_or(i64::MAX),
        edge_count: i64::try_from(native.edges.len()).unwrap_or(i64::MAX),
        title,
        goal,
        target: intent.target.clone(),
        environment_id: intent.environment()?,
        parent_id: intent.parent_id,
        labels: intent.args.labels.clone(),
        models: intent
            .args
            .model
            .as_ref()
            .map(|name| RunModel {
                provider: intent.args.provider.clone(),
                name: name.clone(),
            })
            .into_iter()
            .collect(),
    })
}

fn resolve_goal(
    intent: &RunIntent,
    workflow: &super::versions::WorkflowVersion,
    source: &str,
    version_id: WorkflowVersionId,
) -> Result<String, DefinitionError> {
    let invalid = |message: &str| DefinitionError::UnusableVersion(version_id, message.to_owned());
    match (&intent.args.goal, &intent.args.goal_file) {
        (Some(_), Some(_)) => Err(invalid("choose either a settings goal or goal file")),
        (Some(goal), None) => Ok(goal.clone()),
        (None, Some(path)) => {
            let goal = workflow.files.get(path).ok_or_else(|| invalid("goal file is missing from the workflow version"))?;
            if goal.len() > 64 * 1024 {
                return Err(invalid("goal file exceeds 64 KiB"));
            }
            Ok(goal.clone())
        }
        (None, None) => {
            if let Some(goal) = &intent.goal {
                return Ok(goal.clone());
            }
            let document = scarlett_flow::yaml_guard::parse(source)
                .map_err(|error| invalid(&error.to_string()))?;
            Ok(document.value.get("goal").and_then(serde_json::Value::as_str)
                .map_or_else(String::new, str::to_owned))
        }
    }
}

pub async fn store_definition(
    connection: &mut sqlx::PgConnection,
    scope: &ProjectScope,
    definition: &PreparedDefinition,
    principal: &Principal,
    digest: &[u8; 32],
) -> Result<(), DefinitionError> {
    let row = sqlx::query(
        "INSERT INTO public.scarlett_api_run_definitions AS d
         (org, project_id, run_id, workflow_version_id, workflow_name, workflow_slug,
          entrypoint, source, graph_name, node_count, edge_count, title, goal,
          target, environment_id, parent_id, labels, created_by, request_digest, models)
         SELECT $1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, $19, $21
         WHERE NOT EXISTS (
             SELECT 1 FROM public.scarlett_api_runs
             WHERE org = $1 AND project_id = $2::text AND run_id = $20
         )
         ON CONFLICT (org, project_id, run_id) DO UPDATE SET
             workflow_version_id = EXCLUDED.workflow_version_id,
             workflow_name = EXCLUDED.workflow_name,
             workflow_slug = EXCLUDED.workflow_slug,
             entrypoint = EXCLUDED.entrypoint,
             source = EXCLUDED.source,
             graph_name = EXCLUDED.graph_name,
             node_count = EXCLUDED.node_count,
             edge_count = EXCLUDED.edge_count,
             title = EXCLUDED.title,
             goal = EXCLUDED.goal,
             target = EXCLUDED.target,
             environment_id = EXCLUDED.environment_id,
             parent_id = EXCLUDED.parent_id,
             labels = EXCLUDED.labels,
             created_by = EXCLUDED.created_by,
             created_at = now(),
             native_run_id = NULL,
             started_at = NULL,
             request_digest = EXCLUDED.request_digest,
             models = EXCLUDED.models
         WHERE d.started_at IS NULL
           AND NOT EXISTS (
               SELECT 1 FROM public.scarlett_api_runs n
               WHERE n.org = d.org AND n.project_id = d.project_id::text AND n.run_id = $20
           )
         RETURNING d.run_id",
    )
    .bind(scope.org())
    .bind(scope.project())
    .bind(definition.run_id.to_string())
    .bind(definition.workflow_version_id.as_bytes().as_slice())
    .bind(&definition.workflow_name)
    .bind(&definition.workflow_slug)
    .bind(&definition.entrypoint)
    .bind(&definition.source)
    .bind(&definition.graph_name)
    .bind(definition.node_count)
    .bind(definition.edge_count)
    .bind(&definition.title)
    .bind(&definition.goal)
    .bind(
        serde_json::to_value(&definition.target)
            .map_err(|error| DefinitionError::RunPort(error.to_string()))?,
    )
    .bind(&definition.environment_id)
    .bind(definition.parent_id.map(|id| id.to_string()))
    .bind(
        serde_json::to_value(&definition.labels)
            .map_err(|error| DefinitionError::RunPort(error.to_string()))?,
    )
    .bind(
        serde_json::to_value(principal)
            .map_err(|error| DefinitionError::RunPort(error.to_string()))?,
    )
    .bind(digest.as_slice())
    .bind(super::ulid_to_uuid(definition.run_id.0))
    .bind(
        serde_json::to_value(&definition.models)
            .map_err(|error| DefinitionError::RunPort(error.to_string()))?,
    )
    .fetch_optional(&mut *connection)
    .await?;
    if row.is_none() {
        return Err(DefinitionError::AlreadyExists(definition.run_id));
    }
    Ok(())
}

pub async fn freeze(
    pool: &PgPool,
    scope: &ProjectScope,
    run_id: Ulid,
    intent: &RunIntent,
    version: &StoredVersion,
    title: String,
    principal: Principal,
) -> Result<StoredDefinition, DefinitionError> {
    let definition = prepare(run_id, intent, version, title)?;
    super::definitions_pg::start_native_run(pool, scope, &definition, intent, &principal).await
}

pub async fn get(
    pool: &PgPool,
    scope: &ProjectScope,
    run_id: Ulid,
) -> Result<StoredDefinition, DefinitionError> {
    get_in(&mut *pool.acquire().await?, scope, run_id).await
}

pub async fn get_in(
    connection: &mut sqlx::PgConnection,
    scope: &ProjectScope,
    run_id: Ulid,
) -> Result<StoredDefinition, DefinitionError> {
    let row = sqlx::query(
        "SELECT d.run_id, d.workflow_version_id, d.workflow_name, d.workflow_slug, d.entrypoint,
                d.source, d.graph_name, d.node_count, d.edge_count, d.title, d.goal, d.target,
                d.environment_id, d.parent_id, d.labels, d.models, d.created_by,
                EXTRACT(EPOCH FROM d.created_at)::BIGINT AS created_at
         FROM public.scarlett_api_run_definitions d
         WHERE d.org = $1 AND d.project_id = $2 AND d.run_id = $3
           AND d.started_at IS NOT NULL
           AND EXISTS (SELECT 1 FROM public.scarlett_api_runs n
                       WHERE n.org = d.org AND n.project_id = d.project_id::text
                         AND n.run_id = d.native_run_id
                         AND n.request_digest = d.request_digest)",
    )
    .bind(scope.org())
    .bind(scope.project())
    .bind(run_id.to_string())
    .fetch_optional(connection)
    .await?
    .ok_or(DefinitionError::NotFound(run_id))?;
    decode_definition(row)
}

pub(crate) fn decode_definition(
    row: sqlx::postgres::PgRow,
) -> Result<StoredDefinition, DefinitionError> {
    let run_id: String = row.try_get("run_id")?;
    let parent_id: Option<String> = row.try_get("parent_id")?;
    Ok(StoredDefinition {
        created_by: serde_json::from_value(row.try_get("created_by")?)
            .map_err(|error| DefinitionError::RunPort(error.to_string()))?,
        run_id: run_id
            .parse()
            .map_err(|error| DefinitionError::RunPort(format!("invalid stored run id: {error}")))?,
        workflow_version_id: WorkflowVersionId::try_from(
            row.try_get::<Vec<u8>, _>("workflow_version_id")?.as_slice(),
        )
        .map_err(|error| DefinitionError::RunPort(error.to_string()))?,
        workflow_name: row.try_get("workflow_name")?,
        workflow_slug: row.try_get("workflow_slug")?,
        entrypoint: row.try_get("entrypoint")?,
        source: row.try_get("source")?,
        graph_name: row.try_get("graph_name")?,
        node_count: row.try_get("node_count")?,
        edge_count: row.try_get("edge_count")?,
        title: row.try_get("title")?,
        goal: row.try_get("goal")?,
        target: serde_json::from_value(row.try_get("target")?)
            .map_err(|error| DefinitionError::RunPort(error.to_string()))?,
        environment_id: row.try_get("environment_id")?,
        parent_id: parent_id
            .map(|id| {
                id.parse().map_err(|error| {
                    DefinitionError::RunPort(format!("invalid stored parent id: {error}"))
                })
            })
            .transpose()?,
        labels: serde_json::from_value(row.try_get("labels")?)
            .map_err(|error| DefinitionError::RunPort(error.to_string()))?,
        models: serde_json::from_value(row.try_get("models")?)
            .map_err(|error| DefinitionError::RunPort(error.to_string()))?,
        created_at: row.try_get("created_at")?,
    })
}

pub async fn workflows(
    pool: &PgPool,
    scope: &ProjectScope,
    limit: usize,
    offset: usize,
) -> Result<(Vec<WorkflowSummary>, bool), DefinitionError> {
    let limit = limit.clamp(1, 100);
    let rows = sqlx::query(
        "WITH latest AS (
             SELECT DISTINCT ON (workflow_slug)
                    workflow_version_id, workflow_name, workflow_slug, entrypoint, canonical_bytes
             FROM public.scarlett_api_workflow_versions
             WHERE org = $1 AND project_id = $2
             ORDER BY workflow_slug, created_at DESC, workflow_version_id DESC
         )
         SELECT workflow_version_id, workflow_name, workflow_slug, entrypoint, canonical_bytes
         FROM latest
         ORDER BY workflow_name, workflow_slug
         LIMIT $3 OFFSET $4",
    )
    .bind(scope.org())
    .bind(scope.project())
    .bind(i64::try_from(limit + 1).unwrap_or(i64::MAX))
    .bind(i64::try_from(offset).unwrap_or(i64::MAX))
    .fetch_all(pool)
    .await?;
    let has_more = rows.len() > limit;
    let summaries = rows
        .into_iter()
        .take(limit)
        .map(|row| {
            let id = WorkflowVersionId::try_from(
                row.try_get::<Vec<u8>, _>("workflow_version_id")?.as_slice(),
            )
            .map_err(|error| DefinitionError::RunPort(error.to_string()))?;
            let stored = StoredVersion {
                id,
                entrypoint: row.try_get("entrypoint")?,
                name: row.try_get("workflow_name")?,
                slug: row.try_get("workflow_slug")?,
                canonical_bytes: row.try_get("canonical_bytes")?,
                dependencies: BTreeMap::new(),
                created_at: 0,
            };
            Ok(WorkflowSummary {
                name: stored.name.clone(),
                slug: stored.slug.clone(),
                filename: stored.entrypoint.clone(),
                workflow_version_id: id,
                graph: version_source(&stored)?,
            })
        })
        .collect::<Result<Vec<_>, DefinitionError>>()?;
    Ok((summaries, has_more))
}

pub async fn workflow(
    pool: &PgPool,
    scope: &ProjectScope,
    name_or_slug: &str,
) -> Result<WorkflowSummary, DefinitionError> {
    let slug = workflow_slug(name_or_slug);
    let row = sqlx::query(
        "SELECT workflow_version_id, workflow_name, workflow_slug, entrypoint, canonical_bytes
         FROM public.scarlett_api_workflow_versions
         WHERE org = $1 AND project_id = $2 AND (workflow_slug = $3 OR workflow_name = $4)
         ORDER BY created_at DESC, workflow_version_id DESC
         LIMIT 1",
    )
    .bind(scope.org())
    .bind(scope.project())
    .bind(&slug)
    .bind(name_or_slug)
    .fetch_optional(pool)
    .await?
    .ok_or_else(|| DefinitionError::WorkflowNotFound(name_or_slug.to_owned()))?;
    let id =
        WorkflowVersionId::try_from(row.try_get::<Vec<u8>, _>("workflow_version_id")?.as_slice())
            .map_err(|error| DefinitionError::RunPort(error.to_string()))?;
    let stored = StoredVersion {
        id,
        entrypoint: row.try_get("entrypoint")?,
        name: row.try_get("workflow_name")?,
        slug: row.try_get("workflow_slug")?,
        canonical_bytes: row.try_get("canonical_bytes")?,
        dependencies: BTreeMap::new(),
        created_at: 0,
    };
    Ok(WorkflowSummary {
        name: stored.name.clone(),
        slug: stored.slug.clone(),
        filename: stored.entrypoint.clone(),
        workflow_version_id: id,
        graph: version_source(&stored)?,
    })
}

#[derive(Clone, Debug, PartialEq)]
pub struct PreparedRun {
    pub definition: PreparedDefinition,
    intent: RunIntent,
}

impl PreparedRun {
    #[must_use]
    pub fn run_id(&self) -> Ulid {
        self.definition.run_id
    }
}

pub fn prepare_run(
    intent: RunIntent,
    version: &StoredVersion,
) -> Result<PreparedRun, DefinitionError> {
    let title = intent.validate()?;
    let title = title.unwrap_or_else(|| version.name.clone());
    let run_id = Ulid(ulid::Ulid::new());
    let definition = prepare(run_id, &intent, version, title)?;
    Ok(PreparedRun { definition, intent })
}

pub trait RunDefinitions: Send + Sync + 'static {
    fn create<'a>(
        &'a self,
        scope: ProjectScope,
        definition: PreparedDefinition,
        intent: RunIntent,
        principal: Principal,
    ) -> Pin<Box<dyn Future<Output = Result<CreatedRun, DefinitionError>> + Send + 'a>>;

    fn runs<'a>(
        &'a self,
        scope: ProjectScope,
        workflow_slug: String,
        limit: usize,
        offset: usize,
    ) -> Pin<Box<dyn Future<Output = Result<(Vec<CreatedRun>, bool), DefinitionError>> + Send + 'a>>;
}

pub async fn create_run<R: RunDefinitions + ?Sized>(
    pool: &PgPool,
    runs: &R,
    scope: &ProjectScope,
    intent: RunIntent,
    principal: Principal,
) -> Result<CreatedRun, DefinitionError> {
    let version = super::versions::get(pool, scope, intent.workflow_version_id).await?;
    create_run_with_version(pool, runs, scope, intent, principal, version).await
}

pub async fn create_run_with_version<R: RunDefinitions + ?Sized>(
    pool: &PgPool,
    runs: &R,
    scope: &ProjectScope,
    intent: RunIntent,
    principal: Principal,
    version: StoredVersion,
) -> Result<CreatedRun, DefinitionError> {
    let prepared = prepare_run(intent, &version)?;
    runs.create(
        scope.clone(),
        prepared.definition,
        prepared.intent,
        principal,
    )
    .await
}

pub async fn create_prepared_run_in(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    scope: &ProjectScope,
    prepared: PreparedRun,
    principal: Principal,
) -> Result<CreatedRun, DefinitionError> {
    let stored = super::definitions_pg::start_native_run_in(
        transaction,
        scope,
        &prepared.definition,
        &prepared.intent,
        &principal,
    )
    .await?;
    Ok(stored.created_run())
}

#[cfg(test)]
#[path = "definitions-tests.rs"]
mod tests;
