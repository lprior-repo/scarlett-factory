use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::{PgConnection, PgPool, Postgres, Row};
use thiserror::Error;
use uuid::Uuid;

mod bundle;
mod inline_bundle;
pub use bundle::freeze_bundle_in;
pub(super) mod prompt_files;

pub const MAX_FILES: usize = 512;
pub const MAX_DEPENDENCIES: usize = 512;
pub const MAX_FILE_BYTES: usize = 512 * 1024;
pub const MAX_VERSION_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_PATH_BYTES: usize = 240;
pub const MAX_PATH_COMPONENTS: usize = 16;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProjectScope {
    org: String,
    project: Uuid,
}

impl ProjectScope {
    #[must_use]
    pub fn new(org: impl Into<String>, project: Uuid) -> Self {
        Self {
            org: org.into(),
            project,
        }
    }

    #[must_use]
    pub fn org(&self) -> &str {
        &self.org
    }

    #[must_use]
    pub const fn project(&self) -> Uuid {
        self.project
    }
}

#[derive(Debug, Error)]
pub enum VersionError {
    #[error("{0}")]
    Invalid(String),
    #[error("workflow version is {0} canonical bytes; maximum is {MAX_VERSION_BYTES}")]
    TooLarge(usize),
    #[error("invalid workflow YAML in `{path}`: {source}")]
    InvalidYaml {
        path: String,
        #[source]
        source: scarlett_flow::yaml_guard::Error,
    },
    #[error("Workflow source must be Scarlett YAML")]
    UnsupportedSource,
    #[error("workflow dependency `{0}` was not found")]
    DependencyNotFound(WorkflowVersionId),
    #[error("workflow dependency `{0}` is invalid")]
    DependencyInvalid(WorkflowVersionId),
    #[error("workflow dependency closure contains a cycle at `{0}`")]
    DependencyCycle(WorkflowVersionId),
    #[error("workflow version `{0}` collides with different stored content")]
    VersionCollision(WorkflowVersionId),
    #[error("workflow dependency closure exceeds 512 versions")]
    DependencyClosureTooLarge,
    #[error("workflow dependency closure exceeds the nested run depth limit")]
    DependencyDepthExceeded,
    #[error("workflow version `{0}` was not found")]
    NotFound(WorkflowVersionId),
    #[error("invalid workflow version id")]
    InvalidId,
    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(into = "String", try_from = "String")]
pub struct WorkflowVersionId([u8; 32]);

impl WorkflowVersionId {
    #[must_use]
    pub fn from_bytes(bytes: &[u8]) -> Self {
        Self(Sha256::digest(bytes).into())
    }

    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl fmt::Display for WorkflowVersionId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        for byte in self.0 {
            write!(formatter, "{byte:02x}")?;
        }
        Ok(())
    }
}

impl From<WorkflowVersionId> for String {
    fn from(value: WorkflowVersionId) -> Self {
        value.to_string()
    }
}

impl FromStr for WorkflowVersionId {
    type Err = VersionError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        if value.len() != 64 || !value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(VersionError::InvalidId);
        }
        let mut bytes = [0_u8; 32];
        for (index, byte) in bytes.iter_mut().enumerate() {
            *byte = u8::from_str_radix(&value[index * 2..index * 2 + 2], 16)
                .map_err(|_| VersionError::InvalidId)?;
        }
        Ok(Self(bytes))
    }
}

impl TryFrom<String> for WorkflowVersionId {
    type Error = VersionError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        value.parse()
    }
}

impl TryFrom<&[u8]> for WorkflowVersionId {
    type Error = VersionError;

    fn try_from(value: &[u8]) -> Result<Self, Self::Error> {
        let bytes: [u8; 32] = value.try_into().map_err(|_| VersionError::InvalidId)?;
        Ok(Self(bytes))
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkflowVersion {
    pub entrypoint: String,
    pub files: BTreeMap<String, String>,
    #[serde(default)]
    pub workflow_dependencies: BTreeMap<String, WorkflowVersionId>,
}

impl WorkflowVersion {
    pub fn validate(&self) -> Result<Vec<u8>, VersionError> {
        validate_path(&self.entrypoint)?;
        if self.files.len() > MAX_FILES {
            return Err(VersionError::Invalid(format!(
                "workflow version has {} files; maximum is {MAX_FILES}",
                self.files.len()
            )));
        }
        if self.workflow_dependencies.len() > MAX_DEPENDENCIES {
            return Err(VersionError::Invalid(format!(
                "workflow version has {} workflow dependencies; maximum is {MAX_DEPENDENCIES}",
                self.workflow_dependencies.len()
            )));
        }
        for (path, source) in &self.files {
            validate_path(path)?;
            if source.len() > MAX_FILE_BYTES {
                return Err(VersionError::Invalid(format!(
                    "workflow file `{path}` is {} bytes; maximum is {MAX_FILE_BYTES}",
                    source.len()
                )));
            }
        }
        for path in self.workflow_dependencies.keys() {
            validate_path(path)?;
        }
        let source = self.execution_source()?;
        load_workflow(&self.entrypoint, &source)?;
        let bytes =
            serde_json::to_vec(self).map_err(|error| VersionError::Invalid(error.to_string()))?;
        if bytes.len() > MAX_VERSION_BYTES {
            return Err(VersionError::TooLarge(bytes.len()));
        }
        Ok(bytes)
    }

    pub fn execution_source(&self) -> Result<String, VersionError> {
        let source = self.files.get(&self.entrypoint).ok_or_else(|| {
            VersionError::Invalid(format!("entrypoint `{}` is not present in workflow files", self.entrypoint))
        })?;
        prompt_files::freeze(&self.entrypoint, source.clone(), |path| Ok(self.files.get(path).cloned()))
    }

    #[must_use]
    pub fn id(&self) -> Result<WorkflowVersionId, VersionError> {
        self.validate()
            .map(|bytes| WorkflowVersionId::from_bytes(&bytes))
    }
}

fn validate_path(path: &str) -> Result<(), VersionError> {
    if path.is_empty()
        || path.len() > MAX_PATH_BYTES
        || path.starts_with('/')
        || path.ends_with('/')
        || path.contains('\\')
        || path.contains('\0')
    {
        return Err(VersionError::Invalid(format!(
            "invalid workflow path `{path}`"
        )));
    }
    let components: Vec<_> = path.split('/').collect();
    if components.len() > MAX_PATH_COMPONENTS
        || components
            .iter()
            .any(|part| part.is_empty() || *part == "." || *part == "..")
    {
        return Err(VersionError::Invalid(format!(
            "invalid workflow path `{path}`"
        )));
    }
    Ok(())
}

pub fn load_workflow(path: &str, source: &str) -> Result<scarlett_flow::CheckedGraph, VersionError> {
    if !path.rsplit_once('.').is_some_and(|(_, extension)| {
        extension.eq_ignore_ascii_case("yaml") || extension.eq_ignore_ascii_case("yml")
    }) {
        return Err(VersionError::UnsupportedSource);
    }
    scarlett_flow::yaml::load(source).map_err(|error| {
        if scarlett_flow::yaml_guard::parse(source).is_ok_and(|document| {
            !document.value.is_object()
                || document.value.get("version").is_some_and(|version| version != "scarlett/v1")
        }) {
            return VersionError::UnsupportedSource;
        }
        VersionError::InvalidYaml {
            path: path.to_owned(),
            source: error,
        }
    })
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StoredVersion {
    pub id: WorkflowVersionId,
    pub entrypoint: String,
    pub name: String,
    pub slug: String,
    pub canonical_bytes: Vec<u8>,
    pub dependencies: BTreeMap<String, WorkflowVersionId>,
    pub created_at: i64,
}

#[must_use]
pub fn workflow_name(entrypoint: &str, source: &str) -> String {
    let parsed = scarlett_flow::yaml_guard::parse(source)
        .ok()
        .and_then(|document| document.value.get("name").cloned())
        .and_then(|value| value.as_str().map(str::to_owned))
        .filter(|name| !name.trim().is_empty());
    parsed.unwrap_or_else(|| {
        entrypoint
            .rsplit('/')
            .next()
            .and_then(|file| {
                file.rsplit_once('.')
                    .map_or(Some(file), |(stem, _)| Some(stem))
            })
            .unwrap_or(entrypoint)
            .to_owned()
    })
}

#[must_use]
pub fn workflow_slug(name: &str) -> String {
    let mut slug = String::with_capacity(name.len());
    let mut separator = false;
    for character in name.trim().chars() {
        if character.is_ascii_alphanumeric() {
            if separator && !slug.is_empty() {
                slug.push('-');
            }
            separator = false;
            slug.extend(character.to_lowercase());
        } else {
            separator = true;
        }
    }
    if slug.is_empty() {
        "workflow".to_owned()
    } else {
        slug
    }
}

pub async fn create(
    pool: &PgPool,
    scope: &ProjectScope,
    version: &WorkflowVersion,
) -> Result<StoredVersion, VersionError> {
    let canonical = version.validate()?;
    let id = WorkflowVersionId::from_bytes(&canonical);
    validate_dependencies(pool, scope, version).await?;
    let source = &version.files[&version.entrypoint];
    let name = workflow_name(&version.entrypoint, source);
    let slug = workflow_slug(&name);
    let inserted = sqlx::query(
        "INSERT INTO public.scarlett_api_workflow_versions
         (org, project_id, workflow_version_id, entrypoint, workflow_name, workflow_slug, canonical_bytes, dependencies)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
         ON CONFLICT (org, project_id, workflow_version_id) DO NOTHING
         RETURNING workflow_version_id",
    )
    .bind(scope.org())
    .bind(scope.project())
    .bind(id.as_bytes().as_slice())
    .bind(&version.entrypoint)
    .bind(&name)
    .bind(&slug)
    .bind(&canonical)
    .bind(serde_json::to_value(&version.workflow_dependencies).map_err(|error| {
        VersionError::Invalid(error.to_string())
    })?)
    .fetch_optional(pool)
    .await?;
    let stored = get(pool, scope, id).await?;
    if inserted.is_none() {
        ensure_same_content(&stored, &version.entrypoint, &name, &slug, &canonical)?;
    }
    Ok(stored)
}

fn ensure_same_content(
    stored: &StoredVersion,
    entrypoint: &str,
    name: &str,
    slug: &str,
    canonical: &[u8],
) -> Result<(), VersionError> {
    if stored.entrypoint != entrypoint
        || stored.name != name
        || stored.slug != slug
        || stored.canonical_bytes != canonical
    {
        return Err(VersionError::VersionCollision(stored.id));
    }
    Ok(())
}

async fn validate_dependencies(
    pool: &PgPool,
    scope: &ProjectScope,
    version: &WorkflowVersion,
) -> Result<(), VersionError> {
    let mut closure = BTreeMap::new();
    let mut pending: Vec<_> = version.workflow_dependencies.values().copied().collect();
    while let Some(id) = pending.pop() {
        if closure.contains_key(&id) {
            continue;
        }
        if closure.len() >= MAX_DEPENDENCIES {
            return Err(VersionError::DependencyClosureTooLarge);
        }
        let stored = get(pool, scope, id).await.map_err(|error| match error {
            VersionError::NotFound(_) => VersionError::DependencyNotFound(id),
            other => other,
        })?;
        let dependency: WorkflowVersion = serde_json::from_slice(&stored.canonical_bytes)
            .map_err(|_| VersionError::DependencyInvalid(id))?;
        dependency
            .validate()
            .map_err(|_| VersionError::DependencyInvalid(id))?;
        let children: BTreeSet<_> = dependency.workflow_dependencies.values().copied().collect();
        pending.extend(children.iter().copied());
        closure.insert(id, children);
    }
    if let Some(id) = dependency_cycle(&closure) {
        return Err(VersionError::DependencyCycle(id));
    }
    Ok(())
}

fn dependency_cycle(
    closure: &BTreeMap<WorkflowVersionId, BTreeSet<WorkflowVersionId>>,
) -> Option<WorkflowVersionId> {
    enum Visit {
        Active,
        Finished,
    }

    let mut states = BTreeMap::new();
    for root in closure.keys() {
        if states.contains_key(root) {
            continue;
        }
        states.insert(*root, Visit::Active);
        let mut stack = vec![(*root, closure.get(root).map(|children| children.iter()))];
        while !stack.is_empty() {
            let next = stack
                .last_mut()
                .and_then(|(_, children)| children.as_mut())
                .and_then(|children| children.next())
                .copied();
            let Some(child) = next else {
                if let Some((id, _)) = stack.pop() {
                    states.insert(id, Visit::Finished);
                }
                continue;
            };
            match states.get(&child) {
                Some(Visit::Active) => return Some(child),
                Some(Visit::Finished) => {}
                None => {
                    states.insert(child, Visit::Active);
                    stack.push((child, closure.get(&child).map(|children| children.iter())));
                }
            }
        }
    }
    None
}

pub async fn get(
    pool: &PgPool,
    scope: &ProjectScope,
    id: WorkflowVersionId,
) -> Result<StoredVersion, VersionError> {
    get_using(pool, scope, id).await
}

pub async fn get_on(
    connection: &mut PgConnection,
    scope: &ProjectScope,
    id: WorkflowVersionId,
) -> Result<StoredVersion, VersionError> {
    get_using(connection, scope, id).await
}

async fn get_using<'e, E>(
    executor: E,
    scope: &ProjectScope,
    id: WorkflowVersionId,
) -> Result<StoredVersion, VersionError>
where
    E: sqlx::Executor<'e, Database = Postgres>,
{
    let row = sqlx::query(
        "SELECT workflow_version_id, entrypoint, workflow_name, workflow_slug, canonical_bytes, dependencies,
                EXTRACT(EPOCH FROM created_at)::BIGINT AS created_at
         FROM public.scarlett_api_workflow_versions
         WHERE org = $1 AND project_id = $2 AND workflow_version_id = $3",
    )
    .bind(scope.org())
    .bind(scope.project())
    .bind(id.as_bytes().as_slice())
    .fetch_optional(executor)
    .await?
    .ok_or(VersionError::NotFound(id))?;
    decode(row)
}

pub async fn list(
    pool: &PgPool,
    scope: &ProjectScope,
    limit: usize,
    offset: usize,
) -> Result<Vec<StoredVersion>, VersionError> {
    let limit = i64::try_from(limit.clamp(1, 100)).unwrap_or(100);
    let offset = i64::try_from(offset).unwrap_or(i64::MAX);
    let rows = sqlx::query(
        "SELECT workflow_version_id, entrypoint, workflow_name, workflow_slug, canonical_bytes, dependencies,
                EXTRACT(EPOCH FROM created_at)::BIGINT AS created_at
         FROM public.scarlett_api_workflow_versions
         WHERE org = $1 AND project_id = $2
         ORDER BY created_at DESC, workflow_version_id DESC
         LIMIT $3 OFFSET $4",
    )
    .bind(scope.org())
    .bind(scope.project())
    .bind(limit)
    .bind(offset)
    .fetch_all(pool)
    .await?;
    rows.into_iter().map(decode).collect()
}

fn decode(row: sqlx::postgres::PgRow) -> Result<StoredVersion, VersionError> {
    let bytes: Vec<u8> = row.try_get("workflow_version_id")?;
    let bytes: [u8; 32] = bytes
        .try_into()
        .map_err(|_| VersionError::Database(sqlx::Error::Decode("invalid version id".into())))?;
    Ok(StoredVersion {
        id: WorkflowVersionId(bytes),
        entrypoint: row.try_get("entrypoint")?,
        name: row.try_get("workflow_name")?,
        slug: row.try_get("workflow_slug")?,
        canonical_bytes: row.try_get("canonical_bytes")?,
        dependencies: row
            .try_get::<sqlx::types::Json<BTreeMap<String, WorkflowVersionId>>, _>("dependencies")?
            .0,
        created_at: row.try_get("created_at")?,
    })
}

#[cfg(test)]
pub(super) async fn install_test_schema(pool: &PgPool) -> Result<(), sqlx::Error> {
    static INSTALLED: tokio::sync::OnceCell<()> = tokio::sync::OnceCell::const_new();
    INSTALLED.get_or_try_init(|| async {
        crate::flow::owner::install(pool).await?;
        sqlx::raw_sql(include_str!("../../../../migrations/0100-api-runs.sql"))
            .execute(pool)
            .await?;
        sqlx::raw_sql(include_str!("../../../../migrations/0120-api-workflow-versions.sql"))
            .execute(pool)
            .await?;
        sqlx::raw_sql(include_str!("../../../../migrations/0537-run-definition-models.sql"))
            .execute(pool)
            .await?;
        Ok::<(), sqlx::Error>(())
    }).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use sqlx::postgres::PgPoolOptions;
    use tokio::sync::Barrier;

    use super::*;

    fn expected_error<T: std::fmt::Debug, E>(result: Result<T, E>) -> Result<E, String> {
        match result {
            Err(error) => Ok(error),
            Ok(value) => Err(format!("expected an error, got {value:?}")),
        }
    }

    const YAML: &str = "version: scarlett/v1\nname: example\nwhen:\n  manual: {}\nsteps:\n  - id: start\n    step: noop\n";
    async fn pool() -> Result<PgPool, Box<dyn std::error::Error>> {
        let url = std::env::var("SCARLETT_PG_TEST_URL")?;
        let pool = PgPoolOptions::new()
            .max_connections(8)
            .connect(&url)
            .await?;
        install_test_schema(&pool).await?;
        Ok(pool)
    }

    fn scope(project: Uuid) -> ProjectScope {
        ProjectScope::new("test-org", project)
    }

    fn version(source: &str) -> WorkflowVersion {
        WorkflowVersion {
            entrypoint: "workflow.yaml".to_owned(),
            files: BTreeMap::from([("workflow.yaml".to_owned(), source.to_owned())]),
            workflow_dependencies: BTreeMap::new(),
        }
    }

    #[tokio::test]
    async fn isolates_projects_and_replays_duplicate_content() -> Result<(), Box<dyn std::error::Error>> {
        let pool = pool().await?;
        let first = scope(Uuid::new_v4());
        let second = scope(Uuid::new_v4());
        let created = create(&pool, &first, &version(YAML)).await?;
        assert_eq!(
            create(&pool, &first, &version(YAML)).await?.id,
            created.id
        );
        assert_eq!(
            create(&pool, &second, &version(YAML)).await?.id,
            created.id
        );
        assert!(matches!(
            get(&pool, &scope(Uuid::new_v4()), created.id).await,
            Err(VersionError::NotFound(id)) if id == created.id
        ));
        assert_eq!(list(&pool, &first, 10, 0).await?.len(), 1);
        assert_eq!(list(&pool, &second, 10, 0).await?.len(), 1);
        Ok(())
    }

    #[tokio::test]
    async fn reports_invalid_yaml_location() -> Result<(), Box<dyn std::error::Error>> {
        let pool = pool().await?;
        let error = expected_error(create(
            &pool,
            &scope(Uuid::new_v4()),
            &version("name: example\nentry: start\nnodes: [\n"),
        )
        .await)?;
        let source = std::error::Error::source(&error)
            .and_then(|source| source.downcast_ref::<scarlett_flow::yaml_guard::Error>())
            .ok_or("missing workflow parser cause")?;
        assert!(source.line >= 3);
        assert!(source.column >= 1);
        assert!(!source.message.is_empty());
        assert!(error.to_string().contains(&source.to_string()));
        Ok(())
    }

    #[tokio::test]
    async fn concurrent_create_has_one_stored_version() -> Result<(), Box<dyn std::error::Error>> {
        let pool = pool().await?;
        let scope = Arc::new(scope(Uuid::new_v4()));
        let barrier = Arc::new(Barrier::new(2));
        let mut tasks = Vec::new();
        for _ in 0..2 {
            let pool = pool.clone();
            let scope = scope.clone();
            let barrier = barrier.clone();
            tasks.push(tokio::spawn(async move {
                barrier.wait().await;
                create(&pool, &scope, &version(YAML)).await
            }));
        }
        let results = futures::future::join_all(tasks).await;
        let versions: Vec<_> = results
            .into_iter()
            .map(|result| Ok::<_, Box<dyn std::error::Error>>(result??))
            .collect::<Result<_, _>>()?;
        assert_eq!(versions[0].id, versions[1].id);
        assert_eq!(list(&pool, &scope, 10, 0).await?.len(), 1);
        Ok(())
    }

    fn id(byte: u8) -> WorkflowVersionId {
        WorkflowVersionId::from_bytes(&[byte])
    }

    fn reaches(
        closure: &BTreeMap<WorkflowVersionId, BTreeSet<WorkflowVersionId>>,
        start: WorkflowVersionId,
        target: WorkflowVersionId,
    ) -> bool {
        let mut seen = BTreeSet::new();
        let mut pending: Vec<_> = closure.get(&start).into_iter().flatten().copied().collect();
        while let Some(id) = pending.pop() {
            if id == target {
                return true;
            }
            if seen.insert(id) {
                if let Some(children) = closure.get(&id) {
                    pending.extend(children.iter().copied());
                }
            }
        }
        false
    }

    #[test]
    fn detects_cycles_anywhere_in_the_dependency_closure() {
        let acyclic = BTreeMap::from([
            (id(1), BTreeSet::from([id(2), id(3)])),
            (id(2), BTreeSet::from([id(3)])),
            (id(3), BTreeSet::new()),
        ]);
        assert_eq!(dependency_cycle(&acyclic), None);
        let direct = BTreeMap::from([(id(1), BTreeSet::from([id(1)]))]);
        assert_eq!(dependency_cycle(&direct), Some(id(1)));
        let indirect = BTreeMap::from([
            (id(1), BTreeSet::from([id(2)])),
            (id(2), BTreeSet::from([id(3)])),
            (id(3), BTreeSet::from([id(1)])),
        ]);
        assert!(matches!(
            dependency_cycle(&indirect),
            Some(cycle) if reaches(&indirect, cycle, cycle)
        ));
        assert_eq!(dependency_cycle(&BTreeMap::new()), None);
    }

    #[test]
    fn reports_a_member_of_the_cycle() {
        let with_tail = BTreeMap::from([
            (id(1), BTreeSet::from([id(2)])),
            (id(2), BTreeSet::from([id(1)])),
            (id(3), BTreeSet::from([id(1)])),
        ]);
        assert!(matches!(
            dependency_cycle(&with_tail),
            Some(cycle) if reaches(&with_tail, cycle, cycle)
        ));
    }

    #[test]
    fn allows_converging_siblings_that_are_already_queued() {
        let converging = BTreeMap::from([
            (id(1), BTreeSet::from([id(2), id(4)])),
            (id(2), BTreeSet::from([id(4)])),
            (id(3), BTreeSet::from([id(1), id(2)])),
            (id(4), BTreeSet::new()),
        ]);
        assert_eq!(dependency_cycle(&converging), None);
    }

    fn reference_visit(node: usize, adjacency: &[[bool; 4]; 4], states: &mut [u8; 4]) -> bool {
        states[node] = 1;
        for child in 0..4 {
            if !adjacency[node][child] {
                continue;
            }
            let state = states[child];
            match state {
                1 => return true,
                0 => {
                    if reference_visit(child, adjacency, states) {
                        return true;
                    }
                }
                _ => {}
            }
        }
        states[node] = 2;
        false
    }

    fn reference_cycle(adjacency: &[[bool; 4]; 4]) -> bool {
        let mut states = [0; 4];
        for node in 0..4 {
            if states[node] == 0 && reference_visit(node, adjacency, &mut states) {
                return true;
            }
        }
        false
    }

    #[test]
    fn matches_reference_for_every_four_node_graph() {
        let ids = [id(1), id(2), id(3), id(4)];
        for mask in 0..(1_u32 << 16) {
            let mut adjacency = [[false; 4]; 4];
            let mut closure = BTreeMap::new();
            for source in 0..4 {
                let mut children = BTreeSet::new();
                for target in 0..4 {
                    let edge = source * 4 + target;
                    if mask & (1_u32 << edge) == 0 {
                        continue;
                    }
                    adjacency[source][target] = true;
                    children.insert(ids[target]);
                }
                closure.insert(ids[source], children);
            }
            let actual = dependency_cycle(&closure);
            assert_eq!(
                actual.is_some(),
                reference_cycle(&adjacency),
                "cycle presence differs for graph {mask:#06x}"
            );
            if let Some(cycle) = actual {
                assert!(
                    reaches(&closure, cycle, cycle),
                    "returned ID cannot reach itself in graph {mask:#06x}"
                );
            }
        }
    }

    #[test]
    fn rejects_a_version_id_that_collides_with_different_content() -> Result<(), Box<dyn std::error::Error>> {
        let version = version(YAML);
        let canonical = version.validate()?;
        let stored = StoredVersion {
            id: id(9),
            entrypoint: version.entrypoint.clone(),
            name: workflow_name(&version.entrypoint, YAML),
            slug: workflow_slug("example"),
            canonical_bytes: canonical.clone(),
            dependencies: BTreeMap::new(),
            created_at: 0,
        };
        assert!(
            ensure_same_content(
                &stored,
                &version.entrypoint,
                &stored.name,
                &stored.slug,
                &canonical
            )
            .is_ok()
        );
        assert!(matches!(
            ensure_same_content(&stored, "other.yaml", &stored.name, &stored.slug, &canonical),
            Err(VersionError::VersionCollision(id)) if id == stored.id
        ));
        assert!(matches!(
            ensure_same_content(&stored, &version.entrypoint, &stored.name, &stored.slug, b"other"),
            Err(VersionError::VersionCollision(id)) if id == stored.id
        ));
        Ok(())
    }

    #[test]
    fn accepts_scarlett_v1_step_workflows() {
        let created = version(YAML);
        assert!(created.validate().is_ok());
        assert_eq!(workflow_name(&created.entrypoint, YAML), "example");
        assert_eq!(workflow_slug("Example Workflow"), "example-workflow");
    }
}
