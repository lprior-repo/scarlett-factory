use std::collections::BTreeMap;
use std::future::Future;

use serde::{Deserialize, Serialize};
use sqlx::{PgPool, Row};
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
    #[error("git target branch must not start with heads/")]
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
    None,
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
            Self::None => {}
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
    pub environment_id: String,
    pub parent_id: Option<Ulid>,
    pub title: Option<String>,
    pub goal: Option<String>,
}

fn default_environment() -> String {
    "default".to_owned()
}

impl RunIntent {
    pub fn validate(&self) -> Result<Option<String>, DefinitionError> {
        self.target.validate()?;
        if self.environment_id.is_empty()
            || self.environment_id.len() > 128
            || !self
                .environment_id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte))
        {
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

pub fn normalize_title(title: &str) -> Result<String, DefinitionError> {
    let trimmed = title.trim();
    if trimmed.is_empty()
        || trimmed.chars().count() > 100
        || trimmed.chars().any(char::is_control)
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
    pub title: String,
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

pub async fn freeze(
    pool: &PgPool,
    scope: &ProjectScope,
    run_id: Ulid,
    intent: &RunIntent,
    version: &StoredVersion,
    title: String,
) -> Result<StoredDefinition, DefinitionError> {
    if intent.parent_id == Some(run_id) {
        return Err(DefinitionError::InvalidTarget);
    }
    let source = version_source(version)?;
    let result = sqlx::query(
        "INSERT INTO public.scarlett_api_run_definitions
         (org, project_id, run_id, workflow_version_id, workflow_name, workflow_slug,
          entrypoint, source, title, target, environment_id, parent_id, labels)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13)
         ON CONFLICT (org, project_id, run_id) DO NOTHING",
    )
    .bind(scope.org())
    .bind(scope.project())
    .bind(run_id.to_string())
    .bind(version.id.as_bytes().as_slice())
    .bind(&version.name)
    .bind(&version.slug)
    .bind(&version.entrypoint)
    .bind(&source)
    .bind(&title)
    .bind(serde_json::to_value(&intent.target).map_err(|error| {
        DefinitionError::RunPort(error.to_string())
    })?)
    .bind(&intent.environment_id)
    .bind(intent.parent_id.map(|id| id.to_string()))
    .bind(serde_json::to_value(&intent.args.labels).map_err(|error| {
        DefinitionError::RunPort(error.to_string())
    })?)
    .execute(pool)
    .await?;
    if result.rows_affected() == 0 {
        return Err(DefinitionError::AlreadyExists(run_id));
    }
    get(pool, scope, run_id).await
}

pub fn version_source(version: &StoredVersion) -> Result<String, DefinitionError> {
    let workflow: super::versions::WorkflowVersion = serde_json::from_slice(&version.canonical_bytes)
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

pub async fn get(
    pool: &PgPool,
    scope: &ProjectScope,
    run_id: Ulid,
) -> Result<StoredDefinition, DefinitionError> {
    let row = sqlx::query(
        "SELECT run_id, workflow_version_id, workflow_name, workflow_slug, entrypoint, source,
                title, target, environment_id, parent_id, labels,
                EXTRACT(EPOCH FROM created_at)::BIGINT AS created_at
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
        title: row.try_get("title")?,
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
        "SELECT DISTINCT ON (workflow_slug) workflow_version_id, workflow_name, workflow_slug,
                entrypoint, canonical_bytes
         FROM public.scarlett_api_workflow_versions
         WHERE org = $1 AND project_id = $2
         ORDER BY workflow_slug, created_at DESC, workflow_version_id DESC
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
}

pub trait RunDefinitions: Send + Sync + 'static {
    fn create(
        &self,
        scope: ProjectScope,
        run_id: Ulid,
        intent: RunIntent,
        title: String,
        definition: StoredDefinition,
    ) -> impl Future<Output = Result<CreatedRun, DefinitionError>> + Send;

    fn runs(
        &self,
        scope: ProjectScope,
        workflow_slug: String,
        limit: usize,
        offset: usize,
    ) -> impl Future<Output = Result<(Vec<CreatedRun>, bool), DefinitionError>> + Send;
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CreatedRun {
    pub id: Ulid,
    pub title: String,
    pub workflow_name: String,
    pub workflow_slug: String,
    pub status: String,
    pub created_at: i64,
}

pub async fn create_run<R: RunDefinitions>(
    pool: &PgPool,
    runs: &R,
    scope: &ProjectScope,
    intent: RunIntent,
) -> Result<CreatedRun, DefinitionError> {
    let title = intent.validate()?;
    let version = super::versions::get(pool, scope, intent.workflow_version_id).await?;
    let title = title.unwrap_or_else(|| version.name.clone());
    let run_id = Ulid(ulid::Ulid::new());
    let definition = freeze(pool, scope, run_id, &intent, &version, title.clone()).await?;
    runs.create(scope.clone(), run_id, intent, title, definition)
        .await
}

pub fn run_uuid(run_id: Ulid) -> Uuid {
    Uuid::from_u128(run_id.0 .0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api_runs::versions::WorkflowVersion;

    const YAML: &str = "name: Test Workflow\nentry: start\nnodes:\n  start: {step: noop, config: {}}\n";

    fn scope(project: Uuid) -> ProjectScope {
        ProjectScope::new("org", project)
    }

    async fn pool() -> PgPool {
        let url = std::env::var("SCARLETT_PG_TEST_URL").expect("SCARLETT_PG_TEST_URL is required");
        let pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(8)
            .connect(&url)
            .await
            .unwrap();
        sqlx::raw_sql(include_str!("../../../../migrations/0120-api-workflow-versions.sql"))
            .execute(&pool)
            .await
            .unwrap();
        pool
    }

    fn intent(version: WorkflowVersionId) -> RunIntent {
        RunIntent {
            workflow_version_id: version,
            target: RunTarget::None,
            args: RunIntentArgs::default(),
            environment_id: default_environment(),
            parent_id: None,
            title: Some("  Explicit server title  ".to_owned()),
            goal: None,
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
        let stored = super::super::versions::create(&pool, &first, &version).await.unwrap();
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
        assert_eq!(definition.workflow_slug, "test-workflow");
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
        assert_eq!(workflow(&pool, &project, "Test Workflow").await.unwrap().slug, "test-workflow");
        assert!(matches!(
            workflow(&pool, &project, "does-not-exist").await,
            Err(DefinitionError::WorkflowNotFound(_))
        ));
    }

    #[test]
    fn validates_titles_and_targets() {
        assert_eq!(normalize_title("  Explicit server title  ").unwrap(), "Explicit server title");
        for title in ["   ", "First\nSecond", &"x".repeat(101)] {
            assert!(matches!(normalize_title(title), Err(DefinitionError::InvalidTitle)));
        }
        let target = RunTarget::Git {
            repo: "fabro-sh/fabro".to_owned(),
            branch: "heads/main".to_owned(),
            tag: None,
            sha: None,
        };
        assert!(matches!(target.validate(), Err(DefinitionError::InvalidTarget)));
    }
}
