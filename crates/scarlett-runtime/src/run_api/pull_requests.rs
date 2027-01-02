use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::auth::identity::percent_decode;
use crate::run_api::github::{GithubClient, GithubError, PullRequestDetails};
use crate::run_api::store::{
    CreateValidationError, MergeStatus, PullRequestCreation, PullRequestLink, PullRequestStore,
    RequestCreation, RequestCreationError, RunFacade, RunFacadeError, RunPullRequestInputs,
    StoreError,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ApiErrorKind {
    BadRequest,
    NotFound,
    Conflict,
    IntegrationUnavailable,
    BadGateway,
    Internal,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApiError {
    pub status: ApiErrorKind,
    pub code: Option<String>,
    pub detail: String,
}

impl ApiError {
    fn new(status: ApiErrorKind, code: Option<&str>, detail: impl Into<String>) -> Self {
        Self {
            status,
            code: code.map(str::to_owned),
            detail: detail.into(),
        }
    }
}

impl From<StoreError> for ApiError {
    fn from(error: StoreError) -> Self {
        Self::new(ApiErrorKind::Internal, None, error.to_string())
    }
}

impl From<RunFacadeError> for ApiError {
    fn from(error: RunFacadeError) -> Self {
        match error {
            RunFacadeError::NotFound => no_run_error(),
            RunFacadeError::Unavailable(detail) => Self::new(
                ApiErrorKind::IntegrationUnavailable,
                Some("integration_unavailable"),
                detail,
            ),
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct CreateRunPullRequestRequest {
    pub force: bool,
    #[serde(default)]
    pub model: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct LinkRunPullRequestRequest {
    pub html_url: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MergeMethod {
    Merge,
    Squash,
    Rebase,
}

impl MergeMethod {
    fn as_str(self) -> &'static str {
        match self {
            Self::Merge => "merge",
            Self::Squash => "squash",
            Self::Rebase => "rebase",
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct MergeRunPullRequestRequest {
    pub method: MergeMethod,
    pub expected_head_sha: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullRequestLinkResponse {
    pub owner: String,
    pub repo: String,
    pub number: u64,
    pub html_url: String,
}

impl From<&PullRequestLink> for PullRequestLinkResponse {
    fn from(link: &PullRequestLink) -> Self {
        Self {
            owner: link.owner.clone(),
            repo: link.repo.clone(),
            number: link.number,
            html_url: link.html_url(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullRequestResponse {
    pub data: PullRequestData,
    pub meta: PullRequestMeta,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullRequestData {
    pub link: PullRequestLinkResponse,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<PullRequestDetails>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullRequestMeta {
    pub details_status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details_unavailable_reason: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergeRunPullRequestResponse {
    pub number: u64,
    pub html_url: String,
    pub method: MergeMethod,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloseRunPullRequestResponse {
    pub number: u64,
    pub html_url: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GithubRepoResponse {
    pub owner: String,
    pub name: String,
    pub accessible: bool,
    pub default_branch: Option<String>,
    pub private: Option<bool>,
    pub permissions: Option<serde_json::Value>,
    pub install_url: Option<String>,
}

pub struct PullRequestService<R, G> {
    pub runs: R,
    pub store: PullRequestStore,
    pub github: Option<G>,
    pub clock: fn() -> Timestamp,
}

impl<R, G> PullRequestService<R, G>
where
    R: RunFacade,
    G: GithubClient,
{
    pub fn new(runs: R, store: PullRequestStore, github: Option<G>) -> Self {
        Self {
            runs,
            store,
            github,
            clock: Timestamp::now,
        }
    }

    pub fn with_clock(mut self, clock: fn() -> Timestamp) -> Self {
        self.clock = clock;
        self
    }

    pub async fn create(
        &self,
        external_run_id: &str,
        request: CreateRunPullRequestRequest,
    ) -> Result<(u16, PullRequestCreation), ApiError> {
        let scope = self.runs.scope(external_run_id).await?;
        let request_model = request
            .model
            .filter(|model| !model.trim().is_empty())
            .map(|model| model.trim().to_owned());
        let prepare = || async {
            let inputs = self
                .runs
                .pull_request_inputs(&scope, request.force)
                .await
                .map_err(validation_error)?;
            validate_creation_inputs(&inputs, request.force).map_err(validation_error)?;
            self.github.as_ref().ok_or_else(integration_unavailable)?;
            match &request_model {
                Some(model) => Ok(model.clone()),
                None => self
                    .runs
                    .default_model()
                    .await
                    .map_err(|error| match error {
                        RunFacadeError::Unavailable(detail) => {
                            ApiError::new(ApiErrorKind::BadRequest, None, detail)
                        }
                        other => other.into(),
                    }),
            }
        };
        match self
            .store
            .request_creation_with(&scope, request.force, (self.clock)(), self.runs.creation_requester(), prepare)
            .await
            .map_err(|error| match error {
                RequestCreationError::Store(error) => error.into(),
                RequestCreationError::Prepare(error) => error,
            })? {
            RequestCreation::Accepted(creation) | RequestCreation::Pending(creation) => {
                self.runs
                    .enqueue_pull_request_creation(&scope, creation.requested_at)
                    .await?;
                Ok((202, creation))
            }
            RequestCreation::AlreadyLinked(link) => Err(pull_request_exists(&link)),
        }
    }

    pub async fn creation(&self, external_run_id: &str) -> Result<PullRequestCreation, ApiError> {
        let scope = self.runs.scope(external_run_id).await?;
        self.store.creation(&scope).await?.ok_or_else(|| {
            ApiError::new(
                ApiErrorKind::NotFound,
                Some("no_pull_request_creation"),
                "No explicit pull request creation was requested for this run.",
            )
        })
    }

    pub async fn link(
        &self,
        external_run_id: &str,
        request: LinkRunPullRequestRequest,
    ) -> Result<PullRequestLinkResponse, ApiError> {
        let link =
            PullRequestLink::from_github_url(request.html_url.trim()).map_err(
                |error| match error {
                    crate::run_api::store::LinkUrlError::Invalid(detail) => ApiError::new(
                        ApiErrorKind::BadRequest,
                        Some("invalid_pull_request_url"),
                        detail,
                    ),
                    crate::run_api::store::LinkUrlError::UnsupportedProvider(detail) => {
                        ApiError::new(
                            ApiErrorKind::BadRequest,
                            Some("unsupported_pull_request_provider"),
                            detail,
                        )
                    }
                },
            )?;
        let scope = self.runs.scope(external_run_id).await?;
        self.store
            .link_replace(&scope, &link, (self.clock)())
            .await?;
        Ok(PullRequestLinkResponse::from(&link))
    }

    pub async fn unlink(&self, external_run_id: &str) -> Result<PullRequestLinkResponse, ApiError> {
        let scope = self.runs.scope(external_run_id).await?;
        self.store
            .unlink(&scope)
            .await?
            .map(|link| PullRequestLinkResponse::from(&link))
            .ok_or_else(|| no_stored_record(external_run_id))
    }

    pub async fn get(&self, external_run_id: &str) -> Result<PullRequestResponse, ApiError> {
        let scope = self.runs.scope(external_run_id).await?;
        let link = self
            .store
            .link(&scope)
            .await?
            .ok_or_else(|| no_stored_record(external_run_id))?;
        let Some(github) = self.github.as_ref() else {
            return Ok(unavailable(link, "integration_unavailable"));
        };
        match github
            .pull_request(&link.owner, &link.repo, link.number)
            .await
        {
            Ok(details) => Ok(PullRequestResponse {
                data: PullRequestData {
                    link: PullRequestLinkResponse::from(&link),
                    details: Some(details),
                },
                meta: PullRequestMeta {
                    details_status: "available".to_owned(),
                    details_unavailable_reason: None,
                },
            }),
            Err(GithubError::NotFound) => Ok(unavailable(link, "not_found")),
            Err(_) => Ok(unavailable(link, "fetch_failed")),
        }
    }

    pub async fn merge(
        &self,
        external_run_id: &str,
        request: MergeRunPullRequestRequest,
    ) -> Result<MergeRunPullRequestResponse, ApiError> {
        let scope = self.runs.scope(external_run_id).await?;
        let link = self
            .store
            .link(&scope)
            .await?
            .ok_or_else(|| no_stored_record(external_run_id))?;
        let github = self.github.as_ref().ok_or_else(integration_unavailable)?;
        if request.expected_head_sha.as_deref().is_some_and(|sha| {
            !matches!(sha.len(), 40 | 64) || !sha.bytes().all(|byte| byte.is_ascii_hexdigit())
        }) {
            return Err(ApiError::new(ApiErrorKind::BadRequest, Some("invalid_review_head"), "Expected a full reviewed commit SHA."));
        }
        let intent = self
            .store
            .request_merge(&scope, request.method.as_str(), (self.clock)())
            .await?;
        let response = MergeRunPullRequestResponse {
            number: link.number,
            html_url: link.html_url(),
            method: request.method,
        };
        if intent.status == MergeStatus::Merged && intent.merge_commit_sha.is_some() {
            return Ok(response);
        }
        if let Some(sha) = self.merged_commit(github, &link).await {
            self.store.complete_merge(&scope, &sha, (self.clock)()).await?;
            return Ok(response);
        }
        match github
            .merge_pull_request(
                &link.owner,
                &link.repo,
                link.number,
                request.method.as_str(),
                request.expected_head_sha.as_deref(),
            )
            .await
        {
            Ok(()) => {
                let sha = self.merged_commit(github, &link).await.ok_or_else(||
                    ApiError::new(ApiErrorKind::BadGateway, None, "Merge succeeded but its commit identity is unavailable; retry to reconcile."))?;
                self.store.complete_merge(&scope, &sha, (self.clock)()).await?;
                Ok(response)
            }
            Err(error) => {
                if let Some(sha) = self.merged_commit(github, &link).await {
                    self.store.complete_merge(&scope, &sha, (self.clock)()).await?;
                    return Ok(response);
                }
                self.store
                    .fail_merge(&scope, &error.to_string(), (self.clock)())
                    .await?;
                Err(github_mutation_error(error, link.number))
            }
        }
    }

    async fn merged_commit(&self, github: &G, link: &PullRequestLink) -> Option<String> {
        let details = github.pull_request(&link.owner, &link.repo, link.number).await.ok()?;
        if details.merged { details.merge_commit_sha } else { None }
    }

    pub async fn close(
        &self,
        external_run_id: &str,
    ) -> Result<CloseRunPullRequestResponse, ApiError> {
        let scope = self.runs.scope(external_run_id).await?;
        let link = self
            .store
            .link(&scope)
            .await?
            .ok_or_else(|| no_stored_record(external_run_id))?;
        let github = self.github.as_ref().ok_or_else(integration_unavailable)?;
        if let Err(error) = github.close_pull_request(&link.owner, &link.repo, link.number).await {
            if !matches!(github.pull_request(&link.owner, &link.repo, link.number).await,
                Ok(details) if details.state == "closed" && !details.merged) {
                return Err(github_mutation_error(error, link.number));
            }
        }
        Ok(CloseRunPullRequestResponse {
            number: link.number,
            html_url: link.html_url(),
        })
    }

    pub async fn repo(&self, owner: &str, name: &str) -> Result<GithubRepoResponse, ApiError> {
        validate_slug("owner", owner, 39)?;
        validate_slug("repo", name, 100)?;
        let Some(github) = self.github.as_ref() else {
            return Err(ApiError::new(
                ApiErrorKind::IntegrationUnavailable,
                None,
                "GITHUB_TOKEN is not configured -- run run_api install or run run_api secret set GITHUB_TOKEN",
            ));
        };
        match github.repository(owner, name).await {
            Ok(repository) => Ok(GithubRepoResponse {
                owner: owner.to_owned(),
                name: name.to_owned(),
                accessible: true,
                default_branch: Some(repository.default_branch),
                private: Some(repository.private),
                permissions: repository.permissions,
                install_url: None,
            }),
            Err(GithubError::NotFound | GithubError::Forbidden) => Ok(GithubRepoResponse {
                owner: owner.to_owned(),
                name: name.to_owned(),
                accessible: false,
                default_branch: None,
                private: None,
                permissions: None,
                install_url: None,
            }),
            Err(GithubError::Unauthorized) => Err(ApiError::new(
                ApiErrorKind::IntegrationUnavailable,
                None,
                "Stored GitHub token is invalid -- run run_api install or run run_api secret set GITHUB_TOKEN",
            )),
            Err(GithubError::InvalidResponse(error)) => Err(ApiError::new(
                ApiErrorKind::BadGateway,
                None,
                format!("Failed to parse GitHub repo response: {error}"),
            )),
            Err(GithubError::Unavailable(error)) => {
                Err(ApiError::new(ApiErrorKind::BadGateway, None, error))
            }
            Err(error) => Err(ApiError::new(
                ApiErrorKind::BadGateway,
                None,
                format!("GitHub repo lookup failed: {error}"),
            )),
        }
    }
}

fn unavailable(link: PullRequestLink, reason: &str) -> PullRequestResponse {
    PullRequestResponse {
        data: PullRequestData {
            link: PullRequestLinkResponse::from(&link),
            details: None,
        },
        meta: PullRequestMeta {
            details_status: "unavailable".to_owned(),
            details_unavailable_reason: Some(reason.to_owned()),
        },
    }
}

fn integration_unavailable() -> ApiError {
    ApiError::new(
        ApiErrorKind::IntegrationUnavailable,
        Some("integration_unavailable"),
        "GitHub integration unavailable on server.",
    )
}

fn no_run_error() -> ApiError {
    ApiError::new(ApiErrorKind::NotFound, None, "Run not found.")
}

fn no_stored_record(external_run_id: &str) -> ApiError {
    ApiError::new(
        ApiErrorKind::NotFound,
        Some("no_stored_record"),
        format!(
            "No pull request found in store. Create one first with: run_api pr create {external_run_id}"
        ),
    )
}

fn pull_request_exists(link: &PullRequestLink) -> ApiError {
    ApiError::new(
        ApiErrorKind::Conflict,
        Some("pull_request_exists"),
        format!("Pull request already exists at {}", link.html_url()),
    )
}

pub(crate) fn validation_error(error: CreateValidationError) -> ApiError {
    let (status, code, detail) = match error {
        CreateValidationError::PullRequestExists(link) => {
            return pull_request_exists(&link);
        }
        CreateValidationError::MissingRepoOrigin => (
            ApiErrorKind::BadRequest,
            "missing_repo_origin",
            "Run has no repo origin URL — pull request creation requires git metadata.".to_owned(),
        ),
        CreateValidationError::MissingBaseBranch => (
            ApiErrorKind::BadRequest,
            "missing_base_branch",
            "Run has no base branch — pull request creation requires git metadata.".to_owned(),
        ),
        CreateValidationError::MissingRunBranch => (
            ApiErrorKind::BadRequest,
            "missing_run_branch",
            "Run has no run_branch — was it run with git push enabled?".to_owned(),
        ),
        CreateValidationError::EmptyDiff => (
            ApiErrorKind::BadRequest,
            "empty_diff",
            "Stored diff is empty — nothing to create a PR for".to_owned(),
        ),
        CreateValidationError::RunNotFinished => (
            ApiErrorKind::BadRequest,
            "run_not_finished",
            "Run is not finished yet.".to_owned(),
        ),
        CreateValidationError::MissingFinalGitCommit => (
            ApiErrorKind::BadRequest,
            "missing_final_git_commit",
            "Run has no final git commit SHA — the remote branch cannot be verified.".to_owned(),
        ),
        CreateValidationError::RunNotSuccessful(status) => (
            ApiErrorKind::BadRequest,
            "run_not_successful",
            format!("Run status is '{status}', expected succeeded or partially_succeeded"),
        ),
        CreateValidationError::UnsupportedHost(host) => (
            ApiErrorKind::BadRequest,
            "unsupported_host",
            format!("Pull request operations support github.com only (got {host})."),
        ),
        CreateValidationError::InvalidOrigin(detail) => {
            (ApiErrorKind::BadRequest, "invalid_repo_origin", detail)
        }
    };
    ApiError::new(status, (!code.is_empty()).then_some(code), detail)
}

fn github_mutation_error(error: GithubError, number: u64) -> ApiError {
    match error {
        GithubError::NotFound => ApiError::new(
            ApiErrorKind::BadGateway,
            Some("github_not_found"),
            format!("Pull request #{number} was deleted on GitHub."),
        ),
        other => ApiError::new(ApiErrorKind::BadGateway, None, other.to_string()),
    }
}

fn validate_slug(kind: &str, value: &str, max_len: usize) -> Result<(), ApiError> {
    if value.is_empty()
        || value.len() > max_len
        || matches!(value, "." | "..")
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
    {
        return Err(ApiError::new(
            ApiErrorKind::BadRequest,
            None,
            format!("invalid github {kind}"),
        ));
    }
    Ok(())
}

pub fn validate_creation_inputs(
    inputs: &RunPullRequestInputs,
    force: bool,
) -> Result<(), CreateValidationError> {
    if inputs.normalized_origin.is_empty() {
        return Err(CreateValidationError::MissingRepoOrigin);
    }
    if inputs.base_branch.is_empty() {
        return Err(CreateValidationError::MissingBaseBranch);
    }
    if inputs.run_branch.is_empty() {
        return Err(CreateValidationError::MissingRunBranch);
    }
    if inputs.diff.trim().is_empty() {
        return Err(CreateValidationError::EmptyDiff);
    }
    let Some(conclusion) = inputs.conclusion.as_deref() else {
        return Err(CreateValidationError::RunNotFinished);
    };
    if inputs.final_git_sha.trim().is_empty() {
        return Err(CreateValidationError::MissingFinalGitCommit);
    }
    if !force && !inputs.successful {
        return Err(CreateValidationError::RunNotSuccessful(
            conclusion.to_owned(),
        ));
    }
    let origin = url::Url::parse(&inputs.normalized_origin).map_err(|error| {
        CreateValidationError::InvalidOrigin(format!("Invalid repo origin URL: {error}"))
    })?;
    match origin.host_str() {
        Some("github.com") => validate_github_origin_path(&inputs.normalized_origin),
        Some(host) => Err(CreateValidationError::UnsupportedHost(host.to_owned())),
        None => Err(CreateValidationError::InvalidOrigin(
            "Invalid repo origin URL: missing host".to_owned(),
        )),
    }
}

pub(crate) fn pull_request_title(inputs: &RunPullRequestInputs) -> String {
    let summary = inputs
        .goal
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty());
    match summary {
        Some(summary) => summary.to_owned(),
        None => format!("Automated changes on {}", inputs.run_branch),
    }
}

pub(crate) fn pull_request_body(inputs: &RunPullRequestInputs) -> String {
    format!(
        "{}\n\n```diff\n{}\n```\n",
        inputs.goal.trim(),
        inputs.diff.trim_end()
    )
}

pub(crate) fn github_repository_coordinates(raw_url: &str) -> Option<(String, String)> {
    let path = raw_github_path(raw_url)?;
    let path = path.strip_suffix('/').unwrap_or(path);
    let mut segments = path.split('/');
    let owner = segments.next().filter(|segment| !segment.is_empty())?;
    let repo = segments.next().filter(|segment| !segment.is_empty())?;
    if segments.next().is_some() {
        return None;
    }
    let repo = repo.strip_suffix(".git").unwrap_or(repo);
    if repo.is_empty() {
        return None;
    }
    Some((owner.to_owned(), repo.to_owned()))
}

fn validate_github_origin_path(raw_url: &str) -> Result<(), CreateValidationError> {
    let invalid = || {
        CreateValidationError::InvalidOrigin(
            "Not a GitHub HTTPS URL identifying one repository".to_owned(),
        )
    };
    let origin = url::Url::parse(raw_url).map_err(|_| invalid())?;
    if origin.scheme() != "https"
        || origin.host_str() != Some("github.com")
        || origin.port_or_known_default() != Some(443)
        || origin.port().is_some_and(|port| port != 443)
        || !origin.username().is_empty()
        || origin.password().is_some()
        || origin.query().is_some()
        || origin.fragment().is_some()
    {
        return Err(invalid());
    }
    let path = raw_github_path(raw_url).ok_or_else(invalid)?;
    let path = path.strip_suffix('/').unwrap_or(path);
    let mut segments = path.split('/');
    let owner = segments.next().filter(|segment| !segment.is_empty());
    let repo = segments.next().filter(|segment| !segment.is_empty());
    if owner.is_none() || repo.is_none() || segments.next().is_some() {
        return Err(invalid());
    }
    let owner = owner.ok_or_else(invalid)?;
    let repo = repo.ok_or_else(invalid)?;
    for segment in [owner, repo] {
        validate_origin_segment(segment).map_err(|_| invalid())?;
    }
    if repo.strip_suffix(".git").is_some_and(str::is_empty) {
        return Err(invalid());
    }
    Ok(())
}

fn raw_github_path(raw_url: &str) -> Option<&str> {
    let authority = raw_url.find("://")? + 3;
    let remainder = raw_url.get(authority..)?;
    let path_start = remainder.find('/')?;
    remainder.get(path_start + 1..)
}

fn validate_origin_segment(segment: &str) -> Result<(), ()> {
    if matches!(segment, "." | "..") {
        return Err(());
    }
    let decoded = percent_decode(segment).ok_or(())?;
    if decoded.contains(['/', '\\']) || matches!(decoded.as_str(), "." | "..") {
        return Err(());
    }
    Ok(())
}

#[cfg(test)]
#[path = "pull_requests-tests.rs"]
mod tests;
