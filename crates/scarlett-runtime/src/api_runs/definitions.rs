use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use sqlx::{Connection, PgPool, Row};
use thiserror::Error;
use uuid::Uuid;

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
    #[error("run title must contain at most 100 characters and no control characters")]
    InvalidTitle,
    #[error("invalid run target")]
    InvalidTarget,
    #[error("workflow version `{0}` is unusable: {1}")]
    UnusableVersion(WorkflowVersionId, String),
    #[error("run creation is unavailable: {0}")]
    RunPort(String),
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
            repository: None,
            created_by: principal,
            labels: definition.labels.clone(),
            status: RunStatus::Submitted,
            approval: None,
            pending_control: None,
            queue_position: None,
            error: None,
            archived: false,
            archived_at: None,
            models: Vec::new(),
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
    workflow
        .files
        .get(&version.entrypoint)
        .cloned()
        .ok_or_else(|| {
            DefinitionError::UnusableVersion(
                version.id,
                "entrypoint is not present in workflow files".to_owned(),
            )
        })
}

pub fn prepare(
    run_id: Ulid,
    intent: &RunIntent,
    version: &StoredVersion,
    title: String,
) -> Result<PreparedDefinition, DefinitionError> {
    if intent.parent_id == Some(run_id) {
        return Err(DefinitionError::InvalidTarget);
    }
    let source = version_source(version)?;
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
    let graph_name = super::versions::workflow_name(&version.entrypoint, &source);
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
        goal: intent.goal.clone().unwrap_or_default(),
        target: intent.target.clone(),
        environment_id: intent.environment()?,
        parent_id: intent.parent_id,
        labels: intent.args.labels.clone(),
    })
}

pub async fn store_definition(
    connection: &mut sqlx::PgConnection,
    scope: &ProjectScope,
    definition: &PreparedDefinition,
) -> Result<i64, DefinitionError> {
    let row = sqlx::query(
        "INSERT INTO public.scarlett_api_run_definitions
         (org, project_id, run_id, workflow_version_id, workflow_name, workflow_slug,
          entrypoint, source, graph_name, node_count, edge_count, title, goal,
          target, environment_id, parent_id, labels)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17)
         ON CONFLICT (org, project_id, run_id) DO NOTHING
         RETURNING EXTRACT(EPOCH FROM created_at)::BIGINT AS created_at",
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
    .fetch_optional(&mut *connection)
    .await?;
    let row = row.ok_or(DefinitionError::AlreadyExists(definition.run_id))?;
    Ok(row.try_get("created_at")?)
}

pub async fn freeze(
    pool: &PgPool,
    scope: &ProjectScope,
    run_id: Ulid,
    intent: &RunIntent,
    version: &StoredVersion,
    title: String,
) -> Result<StoredDefinition, DefinitionError> {
    let definition = prepare(run_id, intent, version, title)?;
    let mut connection = pool.acquire().await?;
    let mut transaction = connection.begin().await?;
    store_definition(&mut transaction, scope, &definition).await?;
    transaction.commit().await?;
    get(pool, scope, run_id).await
}

pub async fn get(
    pool: &PgPool,
    scope: &ProjectScope,
    run_id: Ulid,
) -> Result<StoredDefinition, DefinitionError> {
    let row = sqlx::query(
        "SELECT run_id, workflow_version_id, workflow_name, workflow_slug, entrypoint, source,
                graph_name, node_count, edge_count, title, goal, target, environment_id,
                parent_id, labels, EXTRACT(EPOCH FROM created_at)::BIGINT AS created_at
         FROM public.scarlett_api_run_definitions
         WHERE org = $1 AND project_id = $2 AND run_id = $3",
    )
    .bind(scope.org())
    .bind(scope.project())
    .bind(run_id.to_string())
    .fetch_optional(pool)
    .await?
    .ok_or(DefinitionError::NotFound(run_id))?;
    decode_definition(row)
}

fn decode_definition(row: sqlx::postgres::PgRow) -> Result<StoredDefinition, DefinitionError> {
    let run_id: String = row.try_get("run_id")?;
    let parent_id: Option<String> = row.try_get("parent_id")?;
    Ok(StoredDefinition {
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

pub trait RunDefinitions: Send + Sync + 'static {
    fn create<'a>(
        &'a self,
        scope: ProjectScope,
        definition: PreparedDefinition,
        intent: RunIntent,
        principal: Principal,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<CreatedRun, DefinitionError>> + Send + 'a>,
    >;

    fn runs<'a>(
        &'a self,
        scope: ProjectScope,
        workflow_slug: String,
        limit: usize,
        offset: usize,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<Output = Result<(Vec<CreatedRun>, bool), DefinitionError>>
                + Send
                + 'a,
        >,
    >;
}

pub async fn create_run<R: RunDefinitions + ?Sized>(
    pool: &PgPool,
    runs: &R,
    scope: &ProjectScope,
    intent: RunIntent,
    principal: Principal,
) -> Result<CreatedRun, DefinitionError> {
    let title = intent.validate()?;
    let version = super::versions::get(pool, scope, intent.workflow_version_id).await?;
    let title = title.unwrap_or_else(|| version.name.clone());
    let run_id = Ulid(ulid::Ulid::new());
    let definition = prepare(run_id, &intent, &version, title)?;
    runs.create(scope.clone(), definition, intent, principal)
        .await
}

pub fn run_uuid(run_id: Ulid) -> Uuid {
    Uuid::from_u128(run_id.0.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api_runs::versions::WorkflowVersion;

    // `set` lowers to a noop node whose config is the wrapped expression
    // `${{ <value> }}`. A bare `hello` would be parsed as an identifier, which
    // the expression validator rejects; quote it so the value is a string
    // literal and the two-node set/finish graph stays valid.
    const YAML: &str = "version: scarlett/v1\nname: Test Workflow\nwhen:\n  manual: {}\nsteps:\n  - id: start\n    set:\n      output: result\n      value: \"'hello'\"\n  - id: finish\n    needs: [start]\n    finish:\n      result: $result\n";

    fn scope(project: Uuid) -> ProjectScope {
        ProjectScope::new("org", project)
    }

    static MIGRATION: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    async fn pool() -> PgPool {
        let _migration = MIGRATION.lock().await;
        let url = std::env::var("SCARLETT_PG_TEST_URL").expect("SCARLETT_PG_TEST_URL is required");
        let pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(8)
            .connect(&url)
            .await
            .unwrap();
        sqlx::raw_sql(include_str!(
            "../../../../migrations/0120-api-workflow-versions.sql"
        ))
        .execute(&pool)
        .await
        .unwrap();
        pool
    }

    fn intent(version: WorkflowVersionId) -> RunIntent {
        RunIntent {
            workflow_version_id: version,
            target: RunTarget::None {},
            args: RunIntentArgs::default(),
            environment_id: None,
            parent_id: None,
            title: Some("  Explicit server title  ".to_owned()),
            goal: Some("Ship the workflow".to_owned()),
        }
    }

    #[tokio::test]
    async fn freezes_exact_source_and_isolates_projects() {
        let pool = pool().await;
        let first = scope(Uuid::new_v4());
        let second = scope(Uuid::new_v4());
        let version = WorkflowVersion {
            entrypoint: "workflow.yaml".to_owned(),
            files: BTreeMap::from([("workflow.yaml".to_owned(), YAML.to_owned())]),
            workflow_dependencies: BTreeMap::new(),
        };
        let stored = super::super::versions::create(&pool, &first, &version)
            .await
            .unwrap();
        let definition = freeze(
            &pool,
            &first,
            Ulid(ulid::Ulid::new()),
            &intent(stored.id),
            &stored,
            "Explicit server title".to_owned(),
        )
        .await
        .unwrap();
        assert_eq!(definition.source, YAML);
        assert_eq!(definition.title, "Explicit server title");
        assert_eq!(definition.goal, "Ship the workflow");
        assert_eq!(definition.workflow_slug, "test-workflow");
        assert_eq!(definition.graph_name, "Test Workflow");
        assert_eq!(definition.node_count, 2);
        assert_eq!(definition.edge_count, 1);
        assert_eq!(definition.environment_id, "default");
        assert!(matches!(
            get(&pool, &second, definition.run_id).await,
            Err(DefinitionError::NotFound(_))
        ));
        assert!(matches!(
            freeze(
                &pool,
                &first,
                definition.run_id,
                &intent(stored.id),
                &stored,
                "Explicit server title".to_owned(),
            )
            .await,
            Err(DefinitionError::AlreadyExists(_))
        ));
    }

    #[tokio::test]
    async fn catalogs_workflows_and_rejects_unknown_names() {
        let pool = pool().await;
        let project = scope(Uuid::new_v4());
        let version = WorkflowVersion {
            entrypoint: "workflow.yaml".to_owned(),
            files: BTreeMap::from([("workflow.yaml".to_owned(), YAML.to_owned())]),
            workflow_dependencies: BTreeMap::new(),
        };
        super::super::versions::create(&pool, &project, &version)
            .await
            .unwrap();
        let (items, has_more) = workflows(&pool, &project, 20, 0).await.unwrap();
        assert!(!has_more);
        assert!(items.iter().any(|item| item.name == "Test Workflow"
            && item.slug == "test-workflow"
            && item.filename == "workflow.yaml"
            && item.graph == YAML));
        assert_eq!(
            workflow(&pool, &project, "Test Workflow")
                .await
                .unwrap()
                .slug,
            "test-workflow"
        );
        assert!(matches!(
            workflow(&pool, &project, "does-not-exist").await,
            Err(DefinitionError::WorkflowNotFound(_))
        ));
    }

    #[test]
    fn validates_titles_and_targets() {
        assert_eq!(
            normalize_title("  Explicit server title  ").unwrap(),
            "Explicit server title"
        );
        for title in ["   ", "First\nSecond", &"x".repeat(101)] {
            assert!(matches!(
                normalize_title(title),
                Err(DefinitionError::InvalidTitle)
            ));
        }
        let target = RunTarget::Git {
            repo: "fabro-sh/fabro".to_owned(),
            branch: "heads/main".to_owned(),
            tag: None,
            sha: None,
        };
        assert!(matches!(
            target.validate(),
            Err(DefinitionError::InvalidTarget)
        ));
        assert!(serde_json::from_str::<RunTarget>(r#"{"kind":"none","path":"/tmp"}"#).is_err());
        assert!(matches!(
            serde_json::from_str::<RunTarget>(r#"{"kind":"none"}"#).unwrap(),
            RunTarget::None {}
        ));
    }

    #[test]
    fn prepares_graph_counts_and_default_environment() {
        let version = StoredVersion {
            id: WorkflowVersionId::from_bytes(b"test"),
            entrypoint: "workflow.yaml".to_owned(),
            name: "Test Workflow".to_owned(),
            slug: "test-workflow".to_owned(),
            canonical_bytes: serde_json::to_vec(&WorkflowVersion {
                entrypoint: "workflow.yaml".to_owned(),
                files: BTreeMap::from([("workflow.yaml".to_owned(), YAML.to_owned())]),
                workflow_dependencies: BTreeMap::new(),
            })
            .unwrap(),
            dependencies: BTreeMap::new(),
            created_at: 0,
        };
        let prepared = prepare(
            Ulid(ulid::Ulid::new()),
            &intent(version.id),
            &version,
            "Explicit server title".to_owned(),
        )
        .unwrap();
        assert_eq!(prepared.graph_name, "Test Workflow");
        assert_eq!(prepared.node_count, 2);
        assert_eq!(prepared.edge_count, 1);
        assert_eq!(prepared.environment_id, "default");
        assert_eq!(prepared.goal, "Ship the workflow");
        assert_eq!(prepared.source, YAML);
    }

    #[test]
    fn status_and_principal_serialise_like_the_public_contract() {
        let principal = Principal::user(
            "https://issuer.example".to_owned(),
            "subject".to_owned(),
            "octocat".to_owned(),
            AuthMethod::Github,
        );
        let encoded = serde_json::to_value(&principal).unwrap();
        assert_eq!(encoded["kind"], "user");
        assert_eq!(encoded["identity"]["issuer"], "https://issuer.example");
        assert_eq!(encoded["auth_method"], "github");
        assert_eq!(
            serde_json::to_value(RunStatus::Failed {
                reason: FailureReason::WorkflowError,
            })
            .unwrap(),
            serde_json::json!({"kind": "failed", "reason": "workflow_error"})
        );
        assert_eq!(
            serde_json::to_value(RunStatus::Submitted).unwrap(),
            serde_json::json!({"kind": "submitted"})
        );
        assert_eq!(
            serde_json::to_value(RunSize::Xs).unwrap(),
            serde_json::json!("XS")
        );
        assert_eq!(
            serde_json::to_value(RunControlAction::Unpause).unwrap(),
            serde_json::json!("unpause")
        );
        assert_eq!(
            serde_json::to_value(Principal::System {
                system_kind: SystemActorKind::Engine,
            })
            .unwrap(),
            serde_json::json!({"kind": "system", "system_kind": "engine"})
        );
        assert_eq!(
            serde_json::to_value(RunTiming::new(100, 60, 40)).unwrap(),
            serde_json::json!({
                "wall_time_ms": 100,
                "inference_time_ms": 60,
                "tool_time_ms": 40,
                "active_time_ms": 100
            })
        );
    }
}
