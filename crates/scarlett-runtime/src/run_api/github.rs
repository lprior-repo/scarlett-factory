use std::fmt;
use std::future::Future;
use std::time::Duration;

use reqwest::{Method, RequestBuilder, Response, StatusCode};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullRequestAuthor {
    pub login: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullRequestTimestamps {
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullRequestDetails {
    pub title: String,
    pub state: String,
    pub draft: bool,
    pub merged: bool,
    pub additions: u64,
    pub deletions: u64,
    pub changed_files: u64,
    pub author: PullRequestAuthor,
    pub head_branch: String,
    pub head_sha: Option<String>,
    pub base_branch: String,
    pub timestamps: PullRequestTimestamps,
    pub body: Option<String>,
    pub merged_at: Option<String>,
    pub merge_commit_sha: Option<String>,
    pub mergeable: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepositoryDetails {
    pub default_branch: String,
    pub private: bool,
    pub permissions: Option<serde_json::Value>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullRequest {
    pub number: u64,
    pub html_url: String,
    pub state: String,
    pub merged: bool,
    pub head_branch: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CreatePullRequest<'a> {
    pub title: &'a str,
    pub head: &'a str,
    pub base: &'a str,
    pub body: &'a str,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum GithubError {
    #[error("GitHub resource not found")]
    NotFound,
    #[error("GitHub access forbidden")]
    Forbidden,
    #[error("GitHub authentication failed")]
    Unauthorized,
    #[error("GitHub unavailable: {0}")]
    Unavailable(String),
    #[error("GitHub HTTP error: {0}")]
    Http(String),
    #[error("Invalid GitHub response: {0}")]
    InvalidResponse(String),
    #[error("GitHub response exceeded {0} bytes")]
    OversizedBody(usize),
    #[error("GitHub request timed out after {0:?}")]
    Timeout(Duration),
    #[error("GitHub pagination exceeded {0} pages")]
    TooManyPages(usize),
}

const MAX_BODY_BYTES: usize = 4 * 1024 * 1024;
const MAX_PAGES: usize = 10;
const PAGE_SIZE: usize = 100;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

pub trait GithubClient: Send + Sync + 'static {
    fn pull_request(
        &self,
        owner: &str,
        repo: &str,
        number: u64,
    ) -> impl Future<Output = Result<PullRequestDetails, GithubError>> + Send;
    fn check_integration(
        &self, owner: &str, repo: &str, number: u64, candidate: &PullRequestDetails,
    ) -> impl Future<Output = Result<bool, GithubError>> + Send;
    fn merge_pull_request(
        &self,
        owner: &str,
        repo: &str,
        number: u64,
        method: &str,
        expected_head_sha: Option<&str>,
    ) -> impl Future<Output = Result<(), GithubError>> + Send;
    fn close_pull_request(
        &self,
        owner: &str,
        repo: &str,
        number: u64,
    ) -> impl Future<Output = Result<(), GithubError>> + Send;
    fn repository(
        &self,
        owner: &str,
        name: &str,
    ) -> impl Future<Output = Result<RepositoryDetails, GithubError>> + Send;
    fn create_pull_request(
        &self,
        owner: &str,
        repo: &str,
        request: CreatePullRequest<'_>,
    ) -> impl Future<Output = Result<PullRequest, GithubError>> + Send;
    fn find_open_pull_request(
        &self,
        owner: &str,
        repo: &str,
        head_branch: &str,
    ) -> impl Future<Output = Result<Option<PullRequest>, GithubError>> + Send;
}

#[derive(Clone)]
pub struct ReqwestGithubClient {
    client: reqwest::Client,
    base_url: String,
    bearer_token: String,
    effect: Option<RunEffect>,
}

#[derive(Clone)]
struct RunEffect {
    pool: sqlx::PgPool,
    slug: String,
    number: Option<u64>,
    key: serde_json::Value,
    expected: Option<(String, String)>,
}

impl fmt::Debug for ReqwestGithubClient {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ReqwestGithubClient")
            .field("base_url", &self.base_url)
            .field("bearer_token", &"<redacted>")
            .finish_non_exhaustive()
    }
}

impl ReqwestGithubClient {
    pub fn with_client(
        client: reqwest::Client,
        base_url: impl Into<String>,
        bearer_token: impl Into<String>,
    ) -> Self {
        Self {
            client,
            base_url: base_url.into().trim_end_matches('/').to_owned(),
            bearer_token: bearer_token.into(),
            effect: None,
        }
    }

    pub fn for_run(mut self, pool: sqlx::PgPool, run: &super::store::RunScope, slug: String,
        number: Option<u64>, action: &str, expected: Option<(String, String)>) -> Self {
        let key = serde_json::json!(["run",run.org_id,run.project_id,run.run_id,action,slug.to_ascii_lowercase(),number]);
        self.effect = Some(RunEffect { pool, slug, number, key, expected });
        self
    }

    fn check_target(&self, owner: &str, repo: &str, number: Option<u64>) -> Result<(), GithubError> {
        if self.effect.as_ref().is_some_and(|e| e.number != number || e.slug != format!("{owner}/{repo}")) {
            return Err(GithubError::Forbidden);
        }
        Ok(())
    }

    async fn claim(&self) -> Result<(), GithubError> {
        let Some(effect) = &self.effect else { return Ok(()); };
        let inserted = sqlx::query("INSERT INTO public.scarlett_session_pull_receipts(identity_key) VALUES($1) ON CONFLICT DO NOTHING")
            .bind(&effect.key).execute(&effect.pool).await
            .map_err(|_| GithubError::Unavailable("Cannot reserve GitHub write".into()))?;
        if inserted.rows_affected() == 0 {
            return Err(GithubError::Unavailable("Previous GitHub write requires reconciliation".into()));
        }
        Ok(())
    }

    async fn mutate(&self, request: RequestBuilder) -> Result<Response, GithubError> {
        self.claim().await?;
        let result = send(request).await;
        if let (Some(effect), Err(GithubError::Forbidden | GithubError::Unauthorized | GithubError::NotFound | GithubError::Http(_))) = (&self.effect, &result) {
            sqlx::query("DELETE FROM public.scarlett_session_pull_receipts WHERE identity_key=$1 AND NOT completed")
                .bind(&effect.key).execute(&effect.pool).await
                .map_err(|_| GithubError::Unavailable("Cannot settle rejected GitHub write".into()))?;
        }
        result
    }

    fn request(&self, method: Method, path: String) -> RequestBuilder {
        self.client
            .request(method, format!("{}{path}", self.base_url))
            .bearer_auth(&self.bearer_token)
            .header(reqwest::header::ACCEPT, "application/vnd.github+json")
            .header(reqwest::header::USER_AGENT, "scarlett-server")
    }

    fn matches(&self, pull: &GithubPullRequestSummary, head: &str) -> bool {
        if pull.head.name != head || pull.number == 0 || i64::try_from(pull.number).is_err() { return false; }
        let Some(effect) = &self.effect else { return true; };
        let Some((base, sha)) = &effect.expected else { return false; };
        pull.html_url.eq_ignore_ascii_case(&format!("https://github.com/{}/pull/{}", effect.slug, pull.number))
            && pull.base.as_ref().is_some_and(|branch| branch.name == *base)
            && pull.head.sha.as_ref() == Some(sha)
            && pull.head.repo.as_ref().is_some_and(|repo| repo.full_name.eq_ignore_ascii_case(&effect.slug))
    }

    fn pull_request_path(owner: &str, repo: &str, number: u64) -> String {
        format!("/repos/{owner}/{repo}/pulls/{number}")
    }
}

impl GithubClient for ReqwestGithubClient {
    fn pull_request(
        &self,
        owner: &str,
        repo: &str,
        number: u64,
    ) -> impl Future<Output = Result<PullRequestDetails, GithubError>> + Send {
        async move {
            self.check_target(owner, repo, Some(number))?;
            let response =
                send(self.request(Method::GET, Self::pull_request_path(owner, repo, number)))
                    .await?;
            let wire: GithubPullRequest = decode(response).await?;
            Ok(wire.into_details())
        }
    }

    fn check_integration(
        &self, owner: &str, repo: &str, number: u64, candidate: &PullRequestDetails,
    ) -> impl Future<Output = Result<bool, GithubError>> + Send {
        async move {
            self.check_target(owner, repo, Some(number))?;
            let (Some(head), Some(test_merge)) = (&candidate.head_sha, &candidate.merge_commit_sha) else {
                return Ok(false);
            };
            if ![head, test_merge].into_iter().all(|sha| full_commit_id(sha)) {
                return Ok(false);
            }
            let mut branch = String::new();
            extend_ref_path(&mut branch, &candidate.base_branch);
            let root = format!("/repos/{owner}/{repo}");
            let base = self.merge_evidence(format!("{root}/git/ref/heads/{branch}")).await?;
            let parents = self.merge_evidence(format!("{root}/git/commits/{test_merge}")).await?;
            let Some(base_sha) = base["object"]["sha"].as_str().filter(|sha| full_commit_id(sha)) else {
                return Ok(false);
            };
            let parent_pair = parents["parents"].as_array().is_some_and(|parents| {
                matches!(parents.as_slice(), [base, tip] if base["sha"] == base_sha && tip["sha"] == head.as_str())
            });
            if !parent_pair { return Ok(false); }
            let commit = format!("{root}/commits/{test_merge}");
            let checks = self.merge_evidence(format!("{commit}/check-runs?filter=latest&per_page=100")).await?;
            let statuses = self.merge_evidence(format!("{commit}/status?per_page=1")).await?;
            Ok(integration_checks_pass(&checks, &statuses))
        }
    }

    fn merge_pull_request(
        &self,
        owner: &str,
        repo: &str,
        number: u64,
        method: &str,
        expected_head_sha: Option<&str>,
    ) -> impl Future<Output = Result<(), GithubError>> + Send {
        async move {
            self.check_target(owner, repo, Some(number))?;
            let path = format!("{}/merge", Self::pull_request_path(owner, repo, number));
            let mut body = serde_json::json!({ "merge_method": method });
            if let Some(sha) = expected_head_sha {
                body["sha"] = serde_json::json!(sha);
            }
            let response = self.mutate(with_json(self.request(Method::PUT, path), body)).await?;
            if decode::<serde_json::Value>(response).await?["merged"] != true {
                return Err(GithubError::InvalidResponse("Merge not confirmed".into()));
            }
            Ok(())
        }
    }

    fn close_pull_request(
        &self,
        owner: &str,
        repo: &str,
        number: u64,
    ) -> impl Future<Output = Result<(), GithubError>> + Send {
        async move {
            self.check_target(owner, repo, Some(number))?;
            if let Some(effect) = &self.effect {
                let closed = sqlx::query_scalar::<_, bool>("SELECT completed FROM public.scarlett_session_pull_receipts WHERE identity_key=$1")
                    .bind(&effect.key).fetch_optional(&effect.pool).await
                    .map_err(|_| GithubError::Unavailable("Cannot read close receipt".into()))?;
                if closed == Some(true) { return Ok(()); }
            }
            let response = self.mutate(with_json(
                self.request(Method::PATCH, Self::pull_request_path(owner, repo, number)),
                serde_json::json!({ "state": "closed" }),
            ))
            .await?;
            if decode::<serde_json::Value>(response).await?["state"] != "closed" {
                return Err(GithubError::InvalidResponse("Close not confirmed".into()));
            }
            if let Some(effect) = &self.effect {
                sqlx::query("UPDATE public.scarlett_session_pull_receipts SET completed=true,result=$2 WHERE identity_key=$1")
                    .bind(&effect.key).bind(serde_json::json!({"number":number,"state":"closed"})).execute(&effect.pool).await
                    .map_err(|_| GithubError::Unavailable("Cannot record close receipt".into()))?;
            }
            Ok(())
        }
    }

    fn repository(
        &self,
        owner: &str,
        name: &str,
    ) -> impl Future<Output = Result<RepositoryDetails, GithubError>> + Send {
        async move {
            let response =
                send(self.request(Method::GET, format!("/repos/{owner}/{name}"))).await?;
            decode(response).await
        }
    }

    fn create_pull_request(
        &self,
        owner: &str,
        repo: &str,
        request: CreatePullRequest<'_>,
    ) -> impl Future<Output = Result<PullRequest, GithubError>> + Send {
        async move {
            self.check_target(owner, repo, None)?;
            let response = self.mutate(with_json(
                self.request(Method::POST, format!("/repos/{owner}/{repo}/pulls")),
                serde_json::json!({
                    "title": request.title,
                    "head": request.head,
                    "base": request.base,
                    "body": request.body,
                }),
            ))
            .await?;
            let wire: GithubPullRequestSummary = decode(response).await?;
            if !self.matches(&wire, request.head) {
                return Err(GithubError::InvalidResponse("Unexpected pull request identity".into()));
            }
            Ok(wire.into_pull_request())
        }
    }

    fn find_open_pull_request(
        &self,
        owner: &str,
        repo: &str,
        head_branch: &str,
    ) -> impl Future<Output = Result<Option<PullRequest>, GithubError>> + Send {
        async move {
            self.check_target(owner, repo, None)?;
            let head = format!("{owner}:{head_branch}");
            let params = url::form_urlencoded::Serializer::new(String::new())
                .append_pair("head", &head).finish();
            for page in 1..=MAX_PAGES {
                let path = format!("/repos/{owner}/{repo}/pulls?state=open&{params}&per_page={PAGE_SIZE}&page={page}");
                let response = send(self.request(Method::GET, path)).await?;
                let wire: Vec<GithubPullRequestSummary> = decode(response).await?;
                let last = wire.len() < PAGE_SIZE;
                let found = wire
                    .into_iter()
                    .find(|pull_request| self.matches(pull_request, head_branch));
                if found.is_some() || last {
                    return Ok(found.map(GithubPullRequestSummary::into_pull_request));
                }
            }
            Err(GithubError::TooManyPages(MAX_PAGES))
        }
    }
}

#[derive(Deserialize)]
struct GithubPullRequest {
    title: String,
    state: String,
    draft: bool,
    merged: bool,
    additions: u64,
    deletions: u64,
    changed_files: u64,
    user: PullRequestAuthor,
    head: GithubBranch,
    base: GithubBranch,
    created_at: String,
    updated_at: String,
    body: Option<String>,
    merged_at: Option<String>,
    merge_commit_sha: Option<String>,
    mergeable: Option<bool>,
}

#[derive(Deserialize)]
struct GithubBranch {
    #[serde(rename = "ref")]
    name: String,
    sha: Option<String>,
    repo: Option<BranchRepository>,
}

#[derive(Deserialize)]
struct BranchRepository {
    full_name: String,
}

#[derive(Deserialize)]
struct GithubPullRequestSummary {
    number: u64,
    html_url: String,
    state: String,
    #[serde(default)]
    merged: bool,
    head: GithubBranch,
    base: Option<GithubBranch>,
}

impl GithubPullRequestSummary {
    fn into_pull_request(self) -> PullRequest {
        PullRequest {
            number: self.number,
            html_url: self.html_url,
            state: self.state,
            merged: self.merged,
            head_branch: self.head.name,
        }
    }
}

impl GithubPullRequest {
    fn into_details(self) -> PullRequestDetails {
        PullRequestDetails {
            title: self.title,
            state: self.state,
            draft: self.draft,
            merged: self.merged,
            additions: self.additions,
            deletions: self.deletions,
            changed_files: self.changed_files,
            author: self.user,
            head_branch: self.head.name,
            head_sha: self.head.sha,
            base_branch: self.base.name,
            timestamps: PullRequestTimestamps {
                created_at: self.created_at,
                updated_at: self.updated_at,
            },
            body: self.body,
            merged_at: self.merged_at,
            merge_commit_sha: self.merge_commit_sha,
            mergeable: self.mergeable,
        }
    }
}

impl ReqwestGithubClient {
    async fn merge_evidence(&self, path: String) -> Result<serde_json::Value, GithubError> {
        decode(send(self.request(Method::GET, path)).await?).await
    }
}

fn extend_ref_path(path: &mut String, branch: &str) {
    use std::fmt::Write;
    for byte in branch.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'/') {
            path.push(char::from(byte));
        } else {
            let _ = write!(path, "%{byte:02X}");
        }
    }
}

pub(super) fn full_commit_id(value: &str) -> bool {
    matches!(value.len(), 40 | 64) && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn integration_checks_pass(checks: &serde_json::Value, statuses: &serde_json::Value) -> bool {
    let (Some(total), Some(runs), Some(contexts)) = (
        checks["total_count"].as_u64(), checks["check_runs"].as_array(), statuses["total_count"].as_u64(),
    ) else { return false; };
    (total > 0 || contexts > 0) && total <= 100 && total == runs.len() as u64
        && (contexts == 0 || statuses["state"] == "success")
        && runs.iter().all(|run| run["status"] == "completed" && run["conclusion"] == "success")
}

fn with_json(request: RequestBuilder, body: serde_json::Value) -> RequestBuilder {
    request
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .body(body.to_string())
}

async fn send(request: RequestBuilder) -> Result<Response, GithubError> {
    let request = request.timeout(REQUEST_TIMEOUT);
    let retry = request.try_clone().filter(|request| {
        request.try_clone().is_some_and(|builder|
            builder.build().is_ok_and(|request| request.method() == Method::GET))
    });
    let mut response = request.send().await.map_err(transport_error)?;
    if let Some(retry) = retry
        && let Some(delay) = read_retry_delay(&response)
    {
        drop(response);
        tokio::time::sleep(delay).await;
        response = retry.send().await.map_err(transport_error)?;
    }
    if response.status().is_success() {
        Ok(response)
    } else {
        Err(status_error(response.status()))
    }
}

fn read_retry_delay(response: &Response) -> Option<Duration> {
    if !matches!(response.status(), StatusCode::TOO_MANY_REQUESTS | StatusCode::FORBIDDEN) {
        return None;
    }
    let seconds = response.headers().get(reqwest::header::RETRY_AFTER)?.to_str().ok()?.parse().ok()?;
    (seconds <= 2).then(|| Duration::from_secs(seconds))
}

async fn read_bounded(mut response: Response) -> Result<Vec<u8>, GithubError> {
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(transport_error)? {
        if chunk.len() > MAX_BODY_BYTES - body.len() {
            return Err(GithubError::OversizedBody(MAX_BODY_BYTES));
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

fn transport_error(error: reqwest::Error) -> GithubError {
    if error.is_timeout() {
        GithubError::Timeout(REQUEST_TIMEOUT)
    } else {
        GithubError::Unavailable(error.to_string())
    }
}

fn status_error(status: StatusCode) -> GithubError {
    match status {
        StatusCode::NOT_FOUND => GithubError::NotFound,
        StatusCode::FORBIDDEN => GithubError::Forbidden,
        StatusCode::UNAUTHORIZED => GithubError::Unauthorized,
        _ if status.is_server_error() || status == StatusCode::TOO_MANY_REQUESTS => {
            GithubError::Unavailable(format!("Unexpected status {status}"))
        }
        _ => GithubError::Http(format!("Unexpected status {status}")),
    }
}

async fn decode<T: DeserializeOwned>(response: Response) -> Result<T, GithubError> {
    let body = read_bounded(response).await?;
    serde_json::from_slice(&body).map_err(|error| GithubError::InvalidResponse(error.to_string()))
}

#[cfg(test)]
#[path = "github-tests.rs"]
mod tests;
