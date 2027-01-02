use std::future::Future;

use crate::pg::source_control_target::SourceControlTarget;
use jiff::Timestamp;
use serde::de::Error as _;
use serde::ser::SerializeStruct as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

async fn queue_hosted_outcome(tx: &mut Transaction<'_, Postgres>, scope: &RunScope, sha: &str, verified: Option<(&str, &str)>) -> Result<(), StoreError> {
    let card = sqlx::query_as::<_, super::outcome_queue::Card>("SELECT b.id AS card_id,b.work_item_id,b.board,b.metadata
        FROM factory_board_items b WHERE b.org_id=$1 AND b.factory_project_id=$2 AND EXISTS (
          SELECT 1 FROM factory_work_item_sources s JOIN scarlett_api_run_pull_requests p
            ON p.org_id=s.org_id AND p.project_id=s.factory_project_id AND p.run_id=$3 AND p.state='link' AND lower(s.url)=lower(p.html_url)
          WHERE s.org_id=b.org_id AND s.factory_project_id=b.factory_project_id AND s.work_item_id=b.work_item_id
            AND s.provider='github' AND s.source_type='pull-request' AND s.metadata->'factoryAuthored'='true'::jsonb)
        ORDER BY b.id LIMIT 1").bind(&scope.org_id).bind(&scope.project_id).bind(scope.run_id).fetch_optional(&mut **tx).await?;
    let repo: Option<String> = sqlx::query_scalar("SELECT lower(owner || '/' || repo) FROM scarlett_api_run_pull_requests
        WHERE org_id=$1 AND project_id=$2 AND run_id=$3 AND state='link'")
        .bind(&scope.org_id).bind(&scope.project_id).bind(scope.run_id).fetch_optional(&mut **tx).await?;
    super::outcome_queue::Delivery { org: &scope.org_id, project: &scope.project_id, revision: sha,
        baseline: None, repository_id: None, repository: repo.as_deref(), branch: verified.map(|(_,branch)| branch) }
        .enqueue(&mut **tx, scope.run_id, card.as_ref()).await?;
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunScope {
    pub org_id: String,
    pub project_id: String,
    pub run_id: Uuid,
    pub external_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PullRequestLink {
    pub owner: String,
    pub repo: String,
    pub number: u64,
}

impl Serialize for PullRequestLink {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let mut state = serializer.serialize_struct("PullRequestLink", 4)?;
        state.serialize_field("owner", &self.owner)?;
        state.serialize_field("repo", &self.repo)?;
        state.serialize_field("number", &self.number)?;
        state.serialize_field("html_url", &self.html_url())?;
        state.end()
    }
}

impl<'de> Deserialize<'de> for PullRequestLink {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Wire {
            owner: String,
            repo: String,
            number: u64,
            html_url: Option<String>,
        }
        let wire = Wire::deserialize(deserializer)?;
        let link = Self {
            owner: wire.owner,
            repo: wire.repo,
            number: wire.number,
        };
        if let Some(html_url) = wire.html_url {
            let parsed = Self::from_github_url(&html_url).map_err(D::Error::custom)?;
            if parsed != link {
                return Err(D::Error::custom(
                    "pull request html_url does not match owner/repo/number",
                ));
            }
        }
        Ok(link)
    }
}

impl PullRequestLink {
    pub fn html_url(&self) -> String {
        format!(
            "https://github.com/{}/{}/pull/{}",
            self.owner, self.repo, self.number
        )
    }

    pub fn from_github_url(raw_url: &str) -> Result<Self, LinkUrlError> {
        let parsed = url::Url::parse(raw_url.trim())
            .map_err(|error| LinkUrlError::Invalid(format!("Invalid pull request URL: {error}")))?;
        if parsed.scheme() != "https" || parsed.host_str() != Some("github.com") {
            return Err(LinkUrlError::UnsupportedProvider(
                "Pull request link must be a GitHub pull request URL like https://github.com/owner/repo/pull/123."
                    .to_owned(),
            ));
        }
        let segments = parsed
            .path_segments()
            .map(|segments| {
                segments
                    .filter(|segment| !segment.is_empty())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let [owner, repo, "pull", number] = segments.as_slice() else {
            return Err(LinkUrlError::Invalid(
                "Pull request link must use https://github.com/owner/repo/pull/123.".to_owned(),
            ));
        };
        let number = number.parse().map_err(|_| {
            LinkUrlError::Invalid("Pull request URL number must be an unsigned integer.".to_owned())
        })?;
        Ok(Self {
            owner: (*owner).to_owned(),
            repo: (*repo).to_owned(),
            number,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum LinkUrlError {
    #[error("{0}")]
    Invalid(String),
    #[error("{0}")]
    UnsupportedProvider(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PullRequestCreationStatus {
    Pending,
    Succeeded,
    Failed,
}

impl PullRequestCreationStatus {
    fn parse(value: &str) -> Result<Self, StoreError> {
        match value {
            "pending" => Ok(Self::Pending),
            "succeeded" => Ok(Self::Succeeded),
            "failed" => Ok(Self::Failed),
            _ => Err(StoreError::InvalidData(format!(
                "unknown pull request creation status {value}"
            ))),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullRequestCreation {
    pub id: String,
    pub status: PullRequestCreationStatus,
    pub model: String,
    pub force: bool,
    pub requested_at: Timestamp,
    pub updated_at: Timestamp,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pull_request: Option<PullRequestLink>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MergeStatus {
    Pending,
    Merged,
    Failed,
}

impl MergeStatus {
    fn parse(value: &str) -> Result<Self, StoreError> {
        match value {
            "pending" => Ok(Self::Pending),
            "merged" => Ok(Self::Merged),
            "failed" => Ok(Self::Failed),
            _ => Err(StoreError::InvalidData(format!(
                "unknown merge status {value}"
            ))),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergeRequest {
    pub method: String,
    pub status: MergeStatus,
    pub requested_at: Timestamp,
    pub updated_at: Timestamp,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merge_commit_sha: Option<String>,
}

#[derive(Clone, Debug)]
pub struct RunPullRequestInputs {
    pub goal: String,
    pub base_branch: String,
    pub run_branch: String,
    pub final_git_sha: String,
    pub diff: String,
    pub conclusion: Option<String>,
    pub successful: bool,
    pub normalized_origin: String,
}

#[derive(Clone, Debug)]
pub enum RunFacadeError {
    NotFound,
    Unavailable(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CreateValidationError {
    PullRequestExists(PullRequestLink),
    MissingRepoOrigin,
    MissingBaseBranch,
    MissingRunBranch,
    EmptyDiff,
    RunNotFinished,
    MissingFinalGitCommit,
    RunNotSuccessful(String),
    UnsupportedHost(String),
    InvalidOrigin(String),
}

pub trait RunFacade: Send + Sync + 'static {
    fn scope(
        &self,
        external_run_id: &str,
    ) -> impl Future<Output = Result<RunScope, RunFacadeError>> + Send;
    fn pull_request_inputs(
        &self,
        scope: &RunScope,
        force: bool,
    ) -> impl Future<Output = Result<RunPullRequestInputs, CreateValidationError>> + Send;
    fn default_model(&self) -> impl Future<Output = Result<String, RunFacadeError>> + Send;
    fn creation_requester(&self) -> Option<&str> { None }
    fn approved_creation_target(&self) -> Option<&SourceControlTarget> { None }
    fn description(&self, inputs: &RunPullRequestInputs, _model: &str)
        -> impl Future<Output = Result<String, StoreError>> + Send {
        async move { Ok(super::pull_requests::pull_request_body(inputs)) }
    }
    fn enqueue_pull_request_creation(
        &self,
        scope: &RunScope,
        requested_at: Timestamp,
    ) -> impl Future<Output = Result<(), RunFacadeError>> + Send;
}

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("database error: {0}")]
    Database(#[from] sqlx::Error),
    #[error("invalid stored data: {0}")]
    InvalidData(String),
    #[error("invalid input: {0}")]
    InvalidInput(String),
    #[error(transparent)]
    OutcomeInput(#[from] crate::goals::GoalReadError),
}

#[derive(Debug)]
pub enum RequestCreationError<E> {
    Store(StoreError),
    Prepare(E),
}

impl<E> From<StoreError> for RequestCreationError<E> {
    fn from(error: StoreError) -> Self {
        Self::Store(error)
    }
}

impl<E> From<sqlx::Error> for RequestCreationError<E> {
    fn from(error: sqlx::Error) -> Self {
        Self::Store(error.into())
    }
}

#[derive(Clone)]
pub struct PullRequestStore {
    pool: PgPool,
}

impl PullRequestStore {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    #[cfg(test)]
    pub(crate) async fn install_schema(&self) -> Result<(), sqlx::Error> {
        static INSTALLED: tokio::sync::OnceCell<()> = tokio::sync::OnceCell::const_new();
        INSTALLED.get_or_try_init(|| self.apply_schema()).await?;
        Ok(())
    }

    #[cfg(test)]
    pub(super) async fn apply_schema(&self) -> Result<(), sqlx::Error> {
        let mut transaction = self.pool.begin().await?;
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,0))")
            .bind("scarlett_api_run_pull_requests_schema")
            .execute(&mut *transaction)
            .await?;
        sqlx::raw_sql(include_str!(
            "../../../../migrations/0140-pull-requests.sql"
        ))
        .execute(&mut *transaction)
        .await?;
        sqlx::query("ALTER TABLE public.scarlett_api_run_pull_requests ADD COLUMN IF NOT EXISTS requested_by text, ADD COLUMN IF NOT EXISTS approved_target jsonb")
            .execute(&mut *transaction)
            .await?;
        sqlx::raw_sql(include_str!(
            "../../../../migrations/0476-fb09-run-pull-request-merges.sql"
        ))
        .execute(&mut *transaction)
        .await?;
        sqlx::raw_sql(include_str!("../../../../migrations/0540-post-merge-checks.sql"))
            .execute(&mut *transaction)
            .await?;
        sqlx::raw_sql(include_str!("../../../../migrations/0547-work-item-landings.sql"))
            .execute(&mut *transaction)
            .await?;
        sqlx::raw_sql(include_str!("../../../../migrations/0554-landing-capacity-dimensions.sql"))
            .execute(&mut *transaction)
            .await?;
        sqlx::raw_sql(include_str!("../../../../migrations/0563-learning-stations.sql"))
            .execute(&mut *transaction)
            .await?;
        sqlx::raw_sql(include_str!("../../../../migrations/0566-station-flow.sql"))
            .execute(&mut *transaction).await?;
        sqlx::raw_sql(include_str!("../../../../migrations/0572-station-learning-inputs.sql"))
            .execute(&mut *transaction).await?;
        sqlx::raw_sql(include_str!("../../../../migrations/0573-station-external-work.sql"))
            .execute(&mut *transaction).await?;
        for migration in [
            include_str!("../../../../migrations/0585-post-merge-corpus-replay.sql"),
            include_str!("../../../../migrations/0600-outcome-check-order.sql"),
            include_str!("../../../../migrations/0601-outcome-check-evidence.sql"),
            include_str!("../../../../migrations/0602-outcome-cost.sql"),
            include_str!("../../../../migrations/0603-outcome-verdict.sql"),
            include_str!("../../../../migrations/0604-outcome-link-index.sql"),
            include_str!("../../../../migrations/0647-quality-escapes.sql"),
            include_str!("../../../../migrations/0630-routing-proposals.sql"),
            include_str!("../../../../migrations/0631-routing-decisions.sql"),
            include_str!("../../../../migrations/0632-routing-landings.sql"),
            include_str!("../../../../migrations/0655-engineering-findings.sql"),
            include_str!("../../../../migrations/0657-engineering-work.sql"),
        ] {
            sqlx::raw_sql(migration).execute(&mut *transaction).await?;
        }
        sqlx::raw_sql(include_str!("../../../../migrations/whole-schema-projects-runs.sql"))
            .execute(&mut *transaction).await?;
        sqlx::raw_sql(include_str!("../../../../migrations/whole-schema-boards.sql"))
            .execute(&mut *transaction)
            .await?;
        sqlx::raw_sql(include_str!("../../../../migrations/whole-schema-work-items.sql"))
            .execute(&mut *transaction)
            .await?;
        sqlx::raw_sql(include_str!("../events/schema.sql"))
            .execute(&mut *transaction)
            .await?;
        transaction.commit().await?;
        Ok(())
    }

    pub async fn link(&self, scope: &RunScope) -> Result<Option<PullRequestLink>, StoreError> {
        let row = sqlx::query_as::<_, LinkRow>(
            "SELECT owner, repo, number FROM scarlett_api_run_pull_requests \
             WHERE org_id=$1 AND project_id=$2 AND run_id=$3 AND state='link'",
        )
        .bind(&scope.org_id)
        .bind(&scope.project_id)
        .bind(scope.run_id)
        .fetch_optional(&self.pool)
        .await?;
        row.map(LinkRow::try_into_link).transpose()
    }

    pub async fn creation(
        &self,
        scope: &RunScope,
    ) -> Result<Option<PullRequestCreation>, StoreError> {
        let row = sqlx::query_as::<_, CreationRow>(
            "SELECT creation_id,status,model,force,\
             floor(extract(epoch FROM requested_at)*1000)::bigint AS requested_at,\
             floor(extract(epoch FROM updated_at)*1000)::bigint AS updated_at,\
             error,owner,repo,number FROM scarlett_api_run_pull_requests \
             WHERE org_id=$1 AND project_id=$2 AND run_id=$3 AND state='creation'",
        )
        .bind(&scope.org_id)
        .bind(&scope.project_id)
        .bind(scope.run_id)
        .fetch_optional(&self.pool)
        .await?;
        row.map(CreationRow::try_into_creation).transpose()
    }

    pub async fn link_replace(
        &self,
        scope: &RunScope,
        link: &PullRequestLink,
        now: Timestamp,
    ) -> Result<(), StoreError> {
        let mut transaction = self.pool.begin().await?;
        lock_run_row(&mut transaction, scope).await?;
        if read_link(&mut transaction, scope).await?.as_ref() != Some(link) {
            sqlx::query("DELETE FROM scarlett_api_run_pull_request_merges WHERE org_id=$1 AND project_id=$2 AND run_id=$3")
                .bind(&scope.org_id).bind(&scope.project_id).bind(scope.run_id).execute(&mut *transaction).await?;
        }
        sqlx::query(
            "INSERT INTO scarlett_api_run_pull_requests \
             (org_id,project_id,run_id,state,status,owner,repo,number,html_url,updated_at) \
             VALUES ($1,$2,$3,'link','linked',$4,$5,$6,$7,to_timestamp($8/1000.0)) \
             ON CONFLICT (org_id,project_id,run_id,state) DO UPDATE SET \
             status='linked',owner=EXCLUDED.owner,repo=EXCLUDED.repo,number=EXCLUDED.number,\
             html_url=EXCLUDED.html_url,updated_at=EXCLUDED.updated_at,\
             creation_id=NULL,model=NULL,force=NULL,error=NULL,requested_at=NULL",
        )
        .bind(&scope.org_id)
        .bind(&scope.project_id)
        .bind(scope.run_id)
        .bind(&link.owner)
        .bind(&link.repo)
        .bind(i64::try_from(link.number).map_err(|_| {
            StoreError::InvalidData("pull request number exceeds PostgreSQL bigint".to_owned())
        })?)
        .bind(link.html_url())
        .bind(now.as_millisecond())
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(())
    }

    pub async fn unlink(&self, scope: &RunScope) -> Result<Option<PullRequestLink>, StoreError> {
        let mut transaction = self.pool.begin().await?;
        lock_run_row(&mut transaction, scope).await?;
        sqlx::query("DELETE FROM scarlett_api_run_pull_request_merges WHERE org_id=$1 AND project_id=$2 AND run_id=$3")
            .bind(&scope.org_id).bind(&scope.project_id).bind(scope.run_id).execute(&mut *transaction).await?;
        let row = sqlx::query_as::<_, LinkRow>(
            "DELETE FROM scarlett_api_run_pull_requests \
             WHERE org_id=$1 AND project_id=$2 AND run_id=$3 AND state='link' \
             RETURNING owner,repo,number",
        )
        .bind(&scope.org_id)
        .bind(&scope.project_id)
        .bind(scope.run_id)
        .fetch_optional(&mut *transaction)
        .await?;
        transaction.commit().await?;
        row.map(LinkRow::try_into_link).transpose()
    }

    pub async fn request_creation(
        &self,
        scope: &RunScope,
        model: &str,
        force: bool,
        now: Timestamp,
    ) -> Result<RequestCreation, StoreError> {
        self.request_creation_with(scope, force, now, None, None, || async {
            Ok::<_, std::convert::Infallible>(model.to_owned())
        })
        .await
        .map_err(|error| match error {
            RequestCreationError::Store(error) => error,
            RequestCreationError::Prepare(never) => match never {},
        })
    }

    pub async fn request_creation_with<F, Fut, E>(
        &self,
        scope: &RunScope,
        force: bool,
        now: Timestamp,
        requester: Option<&str>,
        target: Option<&SourceControlTarget>,
        prepare: F,
    ) -> Result<RequestCreation, RequestCreationError<E>>
    where
        F: FnOnce() -> Fut + Send,
        Fut: Future<Output = Result<String, E>> + Send,
    {
        let mut transaction = self.pool.begin().await?;
        lock_run_row(&mut transaction, scope).await?;
        if let Some(link) = read_link(&mut transaction, scope).await? {
            transaction.commit().await?;
            return Ok(RequestCreation::AlreadyLinked(link));
        }
        if let Some(creation) = read_creation(&mut transaction, scope).await? {
            if creation.status == PullRequestCreationStatus::Pending {
                transaction.commit().await?;
                return Ok(RequestCreation::Pending(creation));
            }
        }
        let model = prepare().await.map_err(RequestCreationError::Prepare)?;
        let id = new_creation_id(now);
        sqlx::query(
            "INSERT INTO scarlett_api_run_pull_requests \
             (org_id,project_id,run_id,state,status,creation_id,model,force,requested_at,updated_at,requested_by,approved_target) \
             VALUES ($1,$2,$3,'creation','pending',$4,$5,$6,to_timestamp($7/1000.0),to_timestamp($7/1000.0),$8,$9) \
             ON CONFLICT (org_id,project_id,run_id,state) DO UPDATE SET \
             status='pending',creation_id=EXCLUDED.creation_id,model=EXCLUDED.model,\
             force=EXCLUDED.force,requested_at=EXCLUDED.requested_at,updated_at=EXCLUDED.updated_at,requested_by=EXCLUDED.requested_by,\
             approved_target=EXCLUDED.approved_target,owner=NULL,repo=NULL,number=NULL,html_url=NULL,error=NULL",
        )
        .bind(&scope.org_id)
        .bind(&scope.project_id)
        .bind(scope.run_id)
        .bind(&id)
        .bind(&model)
        .bind(force)
        .bind(now.as_millisecond())
        .bind(requester)
        .bind(target.map(sqlx::types::Json))
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(RequestCreation::Accepted(PullRequestCreation {
            id,
            status: PullRequestCreationStatus::Pending,
            model,
            force,
            requested_at: now,
            updated_at: now,
            pull_request: None,
            error: None,
        }))
    }

    pub async fn complete_creation(
        &self,
        scope: &RunScope,
        creation_id: &str,
        outcome: CreationOutcome,
        now: Timestamp,
    ) -> Result<bool, StoreError> {
        let mut transaction = self.pool.begin().await?;
        lock_run_row(&mut transaction, scope).await?;
        let current = read_creation(&mut transaction, scope).await?;
        if current.as_ref().is_none_or(|creation| {
            creation.id != creation_id || creation.status != PullRequestCreationStatus::Pending
        }) {
            transaction.commit().await?;
            return Ok(false);
        }
        match outcome {
            CreationOutcome::Succeeded(link) => {
                sqlx::query(
                    "INSERT INTO scarlett_api_run_pull_requests
                     (org_id,project_id,run_id,state,status,owner,repo,number,html_url,updated_at)
                     VALUES ($1,$2,$3,'link','linked',$4,$5,$6,$7,to_timestamp($8/1000.0))
                     ON CONFLICT (org_id,project_id,run_id,state) DO NOTHING",
                )
                .bind(&scope.org_id)
                .bind(&scope.project_id)
                .bind(scope.run_id)
                .bind(&link.owner)
                .bind(&link.repo)
                .bind(i64::try_from(link.number).map_err(|_| {
                    StoreError::InvalidData(
                        "pull request number exceeds PostgreSQL bigint".to_owned(),
                    )
                })?)
                .bind(link.html_url())
                .bind(now.as_millisecond())
                .execute(&mut *transaction)
                .await?;
                sqlx::query(
                    "UPDATE scarlett_api_run_pull_requests SET status='succeeded',\
                     owner=$4,repo=$5,number=$6,html_url=$7,error=NULL,\
                     updated_at=to_timestamp($8/1000.0) \
                     WHERE org_id=$1 AND project_id=$2 AND run_id=$3 AND state='creation' \
                     AND creation_id=$9 AND status='pending'",
                )
                .bind(&scope.org_id)
                .bind(&scope.project_id)
                .bind(scope.run_id)
                .bind(&link.owner)
                .bind(&link.repo)
                .bind(i64::try_from(link.number).map_err(|_| {
                    StoreError::InvalidData(
                        "pull request number exceeds PostgreSQL bigint".to_owned(),
                    )
                })?)
                .bind(link.html_url())
                .bind(now.as_millisecond())
                .bind(creation_id)
                .execute(&mut *transaction)
                .await?;
            }
            CreationOutcome::Failed(error) => {
                sqlx::query(
                    "UPDATE scarlett_api_run_pull_requests SET status='failed',error=$4,\
                     updated_at=to_timestamp($5/1000.0) \
                     WHERE org_id=$1 AND project_id=$2 AND run_id=$3 AND state='creation' \
                     AND creation_id=$6 AND status='pending'",
                )
                .bind(&scope.org_id)
                .bind(&scope.project_id)
                .bind(scope.run_id)
                .bind(error)
                .bind(now.as_millisecond())
                .bind(creation_id)
                .execute(&mut *transaction)
                .await?;
            }
        }
        transaction.commit().await?;
        Ok(true)
    }

    pub async fn request_merge(
        &self,
        scope: &RunScope,
        method: &str,
        now: Timestamp,
    ) -> Result<MergeRequest, StoreError> {
        validate_merge_method(method)?;
        let mut transaction = self.pool.begin().await?;
        lock_run_row(&mut transaction, scope).await?;
        if let Some(existing) = read_merge(&mut transaction, scope).await? {
            transaction.commit().await?;
            return Ok(existing);
        }
        sqlx::query(
            "INSERT INTO scarlett_api_run_pull_request_merges \
             (org_id,project_id,run_id,method,status,requested_at,updated_at) \
             VALUES ($1,$2,$3,$4,'pending',to_timestamp($5/1000.0),to_timestamp($5/1000.0))",
        )
        .bind(&scope.org_id)
        .bind(&scope.project_id)
        .bind(scope.run_id)
        .bind(method)
        .bind(now.as_millisecond())
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(MergeRequest {
            method: method.to_owned(),
            status: MergeStatus::Pending,
            requested_at: now,
            updated_at: now,
            error: None,
            merge_commit_sha: None,
        })
    }

    #[cfg(test)]
    pub async fn complete_merge(&self, scope: &RunScope, sha: &str, now: Timestamp) -> Result<(), StoreError> {
        self.record_merge(scope, sha, now, None).await
    }

    pub(super) async fn record_merge(&self, scope: &RunScope, sha: &str, now: Timestamp, verified: Option<(&str,&str)>) -> Result<(), StoreError> {
        if !matches!(sha.len(), 40 | 64) || !sha.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(StoreError::InvalidInput("invalid merge commit identity".to_owned()));
        }
        let mut tx = self.pool.begin().await?;
        let updated = sqlx::query(
            "UPDATE scarlett_api_run_pull_request_merges SET status='merged',error=NULL, merge_commit_sha=$5,\
             updated_at=to_timestamp($4/1000.0) \
             WHERE org_id=$1 AND project_id=$2 AND run_id=$3 AND (merge_commit_sha IS NULL OR merge_commit_sha=$5)",
        )
        .bind(&scope.org_id).bind(&scope.project_id).bind(scope.run_id)
        .bind(now.as_millisecond()).bind(sha).execute(&mut *tx).await?;
        if updated.rows_affected() != 1 {
            return Err(StoreError::InvalidData("merge record is missing or has a different commit".to_owned()));
        }
        queue_hosted_outcome(&mut tx, scope, sha, verified).await?;
        super::landing::record(&mut tx, scope, sha, now.as_millisecond()).await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn fail_merge(
        &self,
        scope: &RunScope,
        error: &str,
        now: Timestamp,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "UPDATE scarlett_api_run_pull_request_merges SET status='failed',error=$4,\
             updated_at=to_timestamp($5/1000.0) \
             WHERE org_id=$1 AND project_id=$2 AND run_id=$3 AND status <> 'merged' ",
        )
        .bind(&scope.org_id)
        .bind(&scope.project_id)
        .bind(scope.run_id)
        .bind(error)
        .bind(now.as_millisecond())
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn read_merge(&self, scope: &RunScope) -> Result<Option<MergeRequest>, StoreError> {
        sqlx::query_as::<_, MergeRow>(MERGE_SELECT)
            .bind(&scope.org_id)
            .bind(&scope.project_id)
            .bind(scope.run_id)
            .fetch_optional(&self.pool)
            .await?
            .map(MergeRow::try_into_merge)
            .transpose()
    }

    pub async fn pending_creations(&self, limit: i64) -> Result<Vec<PendingCreation>, StoreError> {
        let rows = sqlx::query_as::<_, PendingRow>(
            "SELECT org_id,project_id,run_id,creation_id,\
             floor(extract(epoch FROM requested_at)*1000)::bigint AS requested_at \
             FROM scarlett_api_run_pull_requests \
             WHERE state='creation' AND status='pending' ORDER BY requested_at LIMIT $1",
        )
        .bind(limit)
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|row| {
                Ok(PendingCreation {
                    scope: RunScope {
                        org_id: row.org_id,
                        project_id: row.project_id,
                        run_id: row.run_id,
                        external_id: String::new(),
                    },
                    creation_id: row.creation_id.ok_or_else(|| {
                        StoreError::InvalidData("pending creation has no id".to_owned())
                    })?,
                    requested_at: Timestamp::from_millisecond(row.requested_at.ok_or_else(
                        || {
                            StoreError::InvalidData(
                                "pending creation has no request time".to_owned(),
                            )
                        },
                    )?)
                    .map_err(|error| StoreError::InvalidData(error.to_string()))?,
                })
            })
            .collect()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RequestCreation {
    Accepted(PullRequestCreation),
    Pending(PullRequestCreation),
    AlreadyLinked(PullRequestLink),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CreationOutcome {
    Succeeded(PullRequestLink),
    Failed(String),
}

#[derive(Clone, Debug)]
pub struct PendingCreation {
    pub scope: RunScope,
    pub creation_id: String,
    pub requested_at: Timestamp,
}

async fn lock_run_row(
    transaction: &mut Transaction<'_, Postgres>,
    scope: &RunScope,
) -> Result<(), StoreError> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,0))")
        .bind(
            serde_json::to_string(&(&scope.org_id, &scope.project_id, scope.run_id)).map_err(
                |error| StoreError::InvalidData(format!("run scope does not serialize: {error}")),
            )?,
        )
        .execute(&mut **transaction)
        .await?;
    Ok(())
}

async fn read_link(
    transaction: &mut Transaction<'_, Postgres>,
    scope: &RunScope,
) -> Result<Option<PullRequestLink>, StoreError> {
    sqlx::query_as::<_, LinkRow>(
        "SELECT owner,repo,number FROM scarlett_api_run_pull_requests \
         WHERE org_id=$1 AND project_id=$2 AND run_id=$3 AND state='link'",
    )
    .bind(&scope.org_id)
    .bind(&scope.project_id)
    .bind(scope.run_id)
    .fetch_optional(&mut **transaction)
    .await?
    .map(LinkRow::try_into_link)
    .transpose()
}

fn validate_merge_method(method: &str) -> Result<(), StoreError> {
    if matches!(method, "merge" | "squash" | "rebase") {
        Ok(())
    } else {
        Err(StoreError::InvalidInput(format!(
            "unsupported merge method {method}"
        )))
    }
}

const MERGE_SELECT: &str = "SELECT method,status,\
     floor(extract(epoch FROM requested_at)*1000)::bigint AS requested_at,\
     floor(extract(epoch FROM updated_at)*1000)::bigint AS updated_at,\
     error,merge_commit_sha FROM scarlett_api_run_pull_request_merges \
     WHERE org_id=$1 AND project_id=$2 AND run_id=$3";

async fn read_merge(
    transaction: &mut Transaction<'_, Postgres>,
    scope: &RunScope,
) -> Result<Option<MergeRequest>, StoreError> {
    sqlx::query_as::<_, MergeRow>(MERGE_SELECT)
        .bind(&scope.org_id)
        .bind(&scope.project_id)
        .bind(scope.run_id)
        .fetch_optional(&mut **transaction)
        .await?
        .map(MergeRow::try_into_merge)
        .transpose()
}

async fn read_creation(
    transaction: &mut Transaction<'_, Postgres>,
    scope: &RunScope,
) -> Result<Option<PullRequestCreation>, StoreError> {
    sqlx::query_as::<_, CreationRow>(
        "SELECT creation_id,status,model,force,\
         floor(extract(epoch FROM requested_at)*1000)::bigint AS requested_at,\
         floor(extract(epoch FROM updated_at)*1000)::bigint AS updated_at,\
         error,owner,repo,number FROM scarlett_api_run_pull_requests \
         WHERE org_id=$1 AND project_id=$2 AND run_id=$3 AND state='creation'",
    )
    .bind(&scope.org_id)
    .bind(&scope.project_id)
    .bind(scope.run_id)
    .fetch_optional(&mut **transaction)
    .await?
    .map(CreationRow::try_into_creation)
    .transpose()
}

#[derive(sqlx::FromRow)]
struct LinkRow {
    owner: Option<String>,
    repo: Option<String>,
    number: Option<i64>,
}

impl LinkRow {
    fn try_into_link(self) -> Result<PullRequestLink, StoreError> {
        Ok(PullRequestLink {
            owner: self
                .owner
                .ok_or_else(|| StoreError::InvalidData("stored link has no owner".to_owned()))?,
            repo: self
                .repo
                .ok_or_else(|| StoreError::InvalidData("stored link has no repo".to_owned()))?,
            number: u64::try_from(
                self.number.ok_or_else(|| {
                    StoreError::InvalidData("stored link has no number".to_owned())
                })?,
            )
            .map_err(|_| StoreError::InvalidData("stored link number is negative".to_owned()))?,
        })
    }
}

#[derive(sqlx::FromRow)]
struct CreationRow {
    creation_id: Option<String>,
    status: String,
    model: Option<String>,
    force: Option<bool>,
    requested_at: Option<i64>,
    updated_at: i64,
    error: Option<String>,
    owner: Option<String>,
    repo: Option<String>,
    number: Option<i64>,
}

impl CreationRow {
    fn try_into_creation(self) -> Result<PullRequestCreation, StoreError> {
        let link = match (self.owner, self.repo, self.number) {
            (Some(owner), Some(repo), Some(number)) => Some(PullRequestLink {
                owner,
                repo,
                number: u64::try_from(number).map_err(|_| {
                    StoreError::InvalidData("stored creation number is negative".to_owned())
                })?,
            }),
            (None, None, None) => None,
            _ => {
                return Err(StoreError::InvalidData(
                    "stored creation has incomplete pull request coordinates".to_owned(),
                ));
            }
        };
        Ok(PullRequestCreation {
            id: self
                .creation_id
                .ok_or_else(|| StoreError::InvalidData("stored creation has no id".to_owned()))?,
            status: PullRequestCreationStatus::parse(&self.status)?,
            model: self.model.ok_or_else(|| {
                StoreError::InvalidData("stored creation has no model".to_owned())
            })?,
            force: self.force.ok_or_else(|| {
                StoreError::InvalidData("stored creation has no force flag".to_owned())
            })?,
            requested_at: self.requested_at.map_or_else(
                || {
                    Err(StoreError::InvalidData(
                        "stored creation has no request time".to_owned(),
                    ))
                },
                |milliseconds| {
                    Timestamp::from_millisecond(milliseconds)
                        .map_err(|error| StoreError::InvalidData(error.to_string()))
                },
            )?,
            updated_at: Timestamp::from_millisecond(self.updated_at)
                .map_err(|error| StoreError::InvalidData(error.to_string()))?,
            pull_request: link,
            error: self.error,
        })
    }
}

#[derive(sqlx::FromRow)]
struct MergeRow {
    method: String,
    status: String,
    requested_at: i64,
    updated_at: i64,
    error: Option<String>,
    merge_commit_sha: Option<String>,
}

impl MergeRow {
    fn try_into_merge(self) -> Result<MergeRequest, StoreError> {
        Ok(MergeRequest {
            method: self.method,
            status: MergeStatus::parse(&self.status)?,
            requested_at: Timestamp::from_millisecond(self.requested_at)
                .map_err(|error| StoreError::InvalidData(error.to_string()))?,
            updated_at: Timestamp::from_millisecond(self.updated_at)
                .map_err(|error| StoreError::InvalidData(error.to_string()))?,
            error: self.error,
            merge_commit_sha: self.merge_commit_sha,
        })
    }
}

#[derive(sqlx::FromRow)]
struct PendingRow {
    org_id: String,
    project_id: String,
    run_id: Uuid,
    creation_id: Option<String>,
    requested_at: Option<i64>,
}

fn new_creation_id(now: Timestamp) -> String {
    let timestamp = u64::try_from(now.as_millisecond()).unwrap_or(0);
    let random = Uuid::new_v4();
    let mut bytes = [0_u8; 16];
    bytes[..6].copy_from_slice(&timestamp.to_be_bytes()[2..]);
    bytes[6..16].copy_from_slice(&random.as_bytes()[..10]);
    crockford_base32(&bytes)
}

fn crockford_base32(bytes: &[u8; 16]) -> String {
    const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
    let mut value = u128::from_be_bytes(*bytes);
    let mut encoded = [b'0'; 26];
    for digit in encoded.iter_mut().rev() {
        *digit = ALPHABET[(value & 31) as usize];
        value >>= 5;
    }
    encoded.into_iter().map(char::from).collect()
}

#[cfg(test)]
#[path = "store-tests.rs"]
mod tests;
