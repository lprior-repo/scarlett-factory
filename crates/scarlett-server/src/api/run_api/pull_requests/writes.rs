use super::*;
use crate::units::contract::ApiPrincipal;
use scarlett_runtime::api_runs::run_lineage::pull_request_lineage;
use scarlett_runtime::run_api::{
    create::perform_creation,
    github::ReqwestGithubClient,
    pull_requests::{self as api, ApiErrorKind, CreateRunPullRequestRequest, MergeRunPullRequestRequest, PullRequestService},
    store::{CreateValidationError, PullRequestCreation, PullRequestCreationStatus, RunFacade, RunFacadeError, RunPullRequestInputs},
};
use jiff::Timestamp;
use tokio::sync::Semaphore;

static ACTIVE: Semaphore = Semaphore::const_new(8);

#[derive(Clone)]
struct ScopedRun {
    run: RunScope,
    store: PullRequestStore,
    projects: ProjectReads,
    scope: ProjectScope,
}

impl ScopedRun {
    async fn client(&self, slug: String, number: Option<u64>, action: &str, expected: Option<(String,String)>) -> Result<ReqwestGithubClient, ApiError> {
        let installation = github::access(&self.projects, &self.scope, &slug).await?;
        let access = self.projects.github_write_access(Some(installation)).await.ok_or_else(github::unavailable)?;
        Ok(access.run_client().for_run(self.store.pool().clone(), &self.run, slug, number, action, expected))
    }

    async fn service(&self, action: &str) -> Result<PullRequestService<Self,ReqwestGithubClient>,ApiError> {
        let link = self.store.link(&self.run).await.map_err(internal)?.ok_or_else(|| no_link(&self.run))?;
        let client = self.client(format!("{}/{}",link.owner,link.repo),Some(link.number),action,None).await?;
        Ok(PullRequestService::new(self.clone(),self.store.clone(),Some(client)))
    }

    async fn creation_client(&self) -> Result<ReqwestGithubClient,ApiError> {
        let (origin,base,sha): (String,String,String) = sqlx::query_as(
            "SELECT l.repository,l.base_branch,c.final_sha FROM public.scarlett_api_run_lineage l
             JOIN public.scarlett_api_run_changes c ON (c.org,c.project_id,c.run_id)=(l.org_id,l.project_id,l.run_id)
             WHERE l.org_id=$1 AND l.project_id=$2 AND l.run_id=$3 AND c.final_state='captured'")
            .bind(&self.run.org_id).bind(&self.run.project_id).bind(self.run.run_id)
            .fetch_optional(self.store.pool()).await.map_err(internal)?
            .ok_or_else(|| ApiError::bad_request("A completed run with captured git changes is required."))?;
        let path = origin.strip_prefix("https://github.com/").ok_or_else(|| ApiError::bad_request("Expected a GitHub repository."))?.trim_end_matches('/');
        let slug = path.strip_suffix(".git").unwrap_or(path);
        self.client(slug.to_owned(),None,"create",Some((base,sha))).await
    }

    async fn resume(self, creation: &PullRequestCreation) {
        if creation.status != PullRequestCreationStatus::Pending { return; }
        let Ok(permit) = ACTIVE.try_acquire() else { return; };
        let id = creation.id.clone();
        tokio::spawn(async move {
            let _permit = permit;
            if let Err(error) = self.publish(&id).await {
                tracing::warn!(status = error.status().as_u16(), run = %self.run.run_id, "Pull request publication did not complete");
            }
        });
    }

    async fn publish(&self, id: &str) -> Result<(),ApiError> {
        let mut guard = self.store.pool().begin().await.map_err(internal)?;
        let held: bool = sqlx::query_scalar("SELECT pg_try_advisory_xact_lock(hashtextextended($1,1))")
            .bind(id).fetch_one(&mut *guard).await.map_err(internal)?;
        if !held { return Ok(()); }
        let client = self.creation_client().await?;
        perform_creation(&self.store,&client,self,&self.run,id).await.map_err(internal)?;
        guard.commit().await.map_err(internal)
    }
}

impl RunFacade for ScopedRun {
    async fn scope(&self, external: &str) -> Result<RunScope,RunFacadeError> {
        if self.run.external_id != external { return Err(RunFacadeError::NotFound); }
        Ok(self.run.clone())
    }

    async fn pull_request_inputs(&self, scope: &RunScope, _: bool) -> Result<RunPullRequestInputs,CreateValidationError> {
        if scope != &self.run { return Err(CreateValidationError::MissingRepoOrigin); }
        let (goal,status): (String,String) = sqlx::query_as(
            "SELECT coalesce(nullif(m.context->>'goal',''),m.title), f.status FROM public.scarlett_api_runs m
             JOIN flow.run f ON f.run_id=m.run_id AND f.project_id=m.project_id
             WHERE m.org=$1 AND m.project_id=$2 AND m.run_id=$3")
            .bind(&scope.org_id).bind(&scope.project_id).bind(scope.run_id).fetch_one(self.store.pool()).await
            .map_err(|_| CreateValidationError::RunNotFinished)?;
        if !matches!(status.as_str(),"success"|"failed"|"cancelled"|"halted"|"partially_succeeded") {
            return Err(CreateValidationError::RunNotFinished);
        }
        let capture = pull_request_lineage(self.store.pool(),&scope.org_id,&scope.project_id,scope.run_id).await
            .map_err(|_| CreateValidationError::MissingFinalGitCommit)?.ok_or(CreateValidationError::MissingFinalGitCommit)?;
        let diff = String::from_utf8(capture.diff).map_err(|_| CreateValidationError::EmptyDiff)?;
        if diff.len().saturating_add(goal.len()) > 64_000 || capture.final_truncated {
            return Err(CreateValidationError::InvalidOrigin("Captured changes exceed the pull request description limit.".into()));
        }
        Ok(RunPullRequestInputs {
            goal, base_branch: capture.lineage.base_branch, run_branch: capture.lineage.run_branch,
            final_git_sha: capture.final_sha, diff, successful: matches!(status.as_str(),"success"|"partially_succeeded"),
            conclusion: Some(status), normalized_origin: capture.lineage.repository,
        })
    }

    async fn default_model(&self) -> Result<String,RunFacadeError> {
        Ok("run-diff".to_owned())
    }

    async fn enqueue_pull_request_creation(&self, scope: &RunScope, _: Timestamp) {
        if let Ok(Some(creation)) = self.store.creation(scope).await {
            self.clone().resume(&creation).await;
        }
    }
}

fn translate(error: api::ApiError) -> ApiError {
    let status = match error.status {
        ApiErrorKind::BadRequest => StatusCode::BAD_REQUEST,
        ApiErrorKind::NotFound => StatusCode::NOT_FOUND,
        ApiErrorKind::Conflict => StatusCode::CONFLICT,
        ApiErrorKind::IntegrationUnavailable => return github::unavailable(),
        ApiErrorKind::BadGateway => return ApiError::new(StatusCode::BAD_GATEWAY,"GitHub did not confirm the pull request operation."),
        ApiErrorKind::Internal => return internal("storage"),
    };
    match error.code {
        Some(code) => ApiError::with_code(status,error.detail,code),
        None => ApiError::new(status,error.detail),
    }
}

pub(super) async fn recover(projects: ProjectReads, scope: ProjectScope, run: RunScope, creation: &PullRequestCreation) {
    let store = PullRequestStore::new(projects.pool.clone());
    ScopedRun { store, projects, scope, run }.resume(creation).await;
}

pub(super) async fn create(
    State(store): State<PullRequestStore>, Extension(scope): Extension<ProjectScope>, Extension(projects): Extension<ProjectReads>,
    Extension(principal): Extension<ApiPrincipal>, Extension(request): Extension<RequestId>, Path(id): Path<String>,
    body: Result<Json<CreateRunPullRequestRequest>,JsonRejection>,
) -> Response {
    finish(request,async {
        principal.require_user()?;
        let run = run(&store,&scope,id.clone()).await?;
        let Json(input) = body.map_err(|_| ApiError::bad_request("Expected force and optional model."))?;
        let runs = ScopedRun { store: store.clone(), projects, scope, run };
        if let Some(link) = store.link(&runs.run).await.map_err(internal)? {
            return Err(ApiError::with_code(StatusCode::CONFLICT,format!("Pull request already exists at {}",link.html_url()),"pull_request_exists"));
        }
        let existing = store.creation(&runs.run).await.map_err(internal)?;
        let creation = if let Some(pending) = existing.filter(|c| c.status == PullRequestCreationStatus::Pending) {
            runs.resume(&pending).await;
            pending
        } else {
            let client = runs.creation_client().await?;
            let service = PullRequestService::new(runs,store,Some(client));
            service.create(&id,input).await.map_err(translate)?.1
        };
        Ok((StatusCode::ACCEPTED,[("location",format!("/api/v1/runs/{id}/pull_request/creation")),("retry-after","1".to_string())],Json(creation)))
    }.await)
}

pub(super) async fn merge(
    State(store): State<PullRequestStore>, Extension(scope): Extension<ProjectScope>, Extension(projects): Extension<ProjectReads>,
    Extension(principal): Extension<ApiPrincipal>, Extension(request): Extension<RequestId>, Path(id): Path<String>,
    body: Result<Json<MergeRunPullRequestRequest>,JsonRejection>,
) -> Response {
    finish(request,async {
        principal.require_user()?;
        let run = run(&store,&scope,id.clone()).await?;
        let Json(input) = body.map_err(|_| ApiError::bad_request("Expected a valid merge method."))?;
        let runs = ScopedRun { store, projects, scope, run };
        runs.service("merge").await?.merge(&id,input).await.map(Json).map_err(translate)
    }.await)
}

pub(super) async fn close(
    State(store): State<PullRequestStore>, Extension(scope): Extension<ProjectScope>, Extension(projects): Extension<ProjectReads>,
    Extension(principal): Extension<ApiPrincipal>, Extension(request): Extension<RequestId>, Path(id): Path<String>,
) -> Response {
    finish(request,async {
        principal.require_user()?;
        let run = run(&store,&scope,id.clone()).await?;
        let runs = ScopedRun { store, projects, scope, run };
        runs.service("close").await?.close(&id).await.map(Json).map_err(translate)
    }.await)
}
