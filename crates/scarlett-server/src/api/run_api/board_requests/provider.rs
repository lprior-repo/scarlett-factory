use super::{ApiError, BoardRequest, ProjectReads, Target, conflict};
use axum::http::{Method, StatusCode};
use serde_json::{Value, json};
use crate::units::{github_collaborator::WriteAccess, gitlab::DirectGitLab};

pub(super) enum MergeFailure {
    Refused(ApiError),
    Unknown(ApiError),
}

pub(super) enum Connection<'a> {
    Github(WriteAccess<'a>),
    Gitlab(std::sync::Arc<DirectGitLab>),
}

impl<'a> Connection<'a> {
    pub(super) async fn open(storage: &'a ProjectReads, org: &str, project: &str, target: &Target) -> Result<Option<Self>, ApiError> {
        if let Some(installation) = target.installation {
            return storage.github_write_access(org, Some(installation), false).await
                .map(|access| access.map(Self::Github)).map_err(|_| unavailable());
        }
        storage.gitlab_for(org, project, &target.pin.connection_id.to_string()).await
            .map(|access| access.map(Self::Gitlab)).map_err(super::storage_error)
    }

    async fn read(&self, row: &BoardRequest) -> Result<Value, ApiError> {
        match self {
            Self::Github(client) => client.board_request(Method::GET, &pull_path(row), None, None).await.map_err(github_error),
            Self::Gitlab(client) => client.board_merge_request(row.repository_id, row.number).await.map_err(|_| upstream()),
        }
    }

    pub(super) async fn merged(&self, row: &BoardRequest, sha: &str) -> Result<Option<String>, ApiError> {
        let change = self.read(row).await?;
        let (merged, head) = self.identity(row, &change)?;
        if !merged { return Ok(None); }
        if head != sha { return Err(conflict("Provider merged a different candidate head")); }
        change["merge_commit_sha"].as_str().or_else(|| change["squash_commit_sha"].as_str())
            .filter(|id| super::valid_sha(id)).map(|id| Some(id.to_owned())).ok_or_else(upstream)
    }

    fn identity<'b>(&self, row: &BoardRequest, change: &'b Value) -> Result<(bool, &'b str), ApiError> {
        let (matches, merged, head) = match self {
            Self::Github(_) => (change["base"]["repo"]["id"] == row.repository_id
                && change["number"] == row.number && change["head"]["ref"] == row.branch,
                change["merged"] == true, &change["head"]["sha"]),
            Self::Gitlab(_) => (change["target_project_id"] == row.repository_id
                && change["iid"] == row.number && change["source_branch"] == row.branch,
                change["state"] == "merged", &change["sha"]),
        };
        if !matches { return Err(conflict("Provider candidate does not match the board run")); }
        let head = head.as_str().filter(|head| super::valid_sha(head)).ok_or_else(upstream)?;
        Ok((merged, head))
    }

    pub(super) async fn current_open_head(&self, row: &BoardRequest) -> Result<Option<String>, ApiError> {
        let change = self.read(row).await?;
        let (merged, head) = self.identity(row, &change)?;
        let open = match self { Self::Github(_) => change["state"] == "open", Self::Gitlab(_) => change["state"] == "opened" };
        Ok((!merged && open).then(|| head.to_owned()))
    }

    pub(super) async fn ready(&self, row: &BoardRequest, sha: &str) -> Result<(), ApiError> {
        let change = self.read(row).await?;
        self.identity(row, &change)?;
        match self {
            Self::Github(client) => {
                if change["state"] != "open" || change["draft"] != false || change["head"]["sha"] != sha {
                    return Err(conflict("Candidate is not open at the approved head"));
                }
                let base = format!("/repositories/{}/commits/{sha}", row.repository_id);
                let statuses = client.board_request(Method::GET, &format!("{base}/status?per_page=1"), None, None).await.map_err(github_error)?;
                let checks = client.board_request(Method::GET, &format!("{base}/check-runs?filter=latest&per_page=100"), None, None).await.map_err(github_error)?;
                let runs = checks["check_runs"].as_array().ok_or_else(upstream)?;
                let count = checks["total_count"].as_u64().ok_or_else(upstream)?;
                let status_count = statuses["total_count"].as_u64().ok_or_else(upstream)?;
                if (status_count == 0 && count == 0) || (status_count > 0 && statuses["state"] != "success")
                    || count != runs.len() as u64 || count > 100 || !runs.iter().all(passing) {
                    return Err(conflict("Candidate checks have not passed"));
                }
            }
            Self::Gitlab(_) => {
                if change["state"] != "opened" || change["draft"] != false || change["sha"] != sha {
                    return Err(conflict("Candidate is not open at the approved head"));
                }
                if change["head_pipeline"]["sha"] != sha || change["head_pipeline"]["status"] != "success" {
                    return Err(conflict("Candidate pipeline has not passed at the approved head"));
                }
            }
        }
        Ok(())
    }

    pub(super) async fn merge(&self, row: &BoardRequest, sha: &str) -> Result<String, MergeFailure> {
        let result = match self {
            Self::Github(client) => client.board_request(Method::PUT, &format!("{}/merge", pull_path(row)),
                Some(json!({"sha":sha,"merge_method":"merge"})), Some(row.binding_id)).await,
            Self::Gitlab(client) => client.merge_at_head(row.repository_id as u64, row.number as u64, sha, row.binding_id).await,
        };
        match result {
            Ok(value) if match self {
                Self::Github(_) => value["merged"] == true,
                Self::Gitlab(_) => value["state"] == "merged" && value["sha"] == sha,
            } => {
                let commit = match self {
                    Self::Github(_) => value["sha"].as_str(),
                    Self::Gitlab(_) => value["merge_commit_sha"].as_str().or_else(|| value["squash_commit_sha"].as_str()),
                };
                if let Some(commit) = commit.filter(|id| super::valid_sha(id)) { return Ok(commit.to_owned()); }
                self.merged(row,sha).await.map_err(MergeFailure::Unknown)?
                    .ok_or_else(|| MergeFailure::Unknown(upstream()))
            },
            Ok(value) if matches!(self, Self::Github(_)) && value["merged"] == false => Err(MergeFailure::Refused(conflict("Provider refused the candidate change"))),
            Err(status) if status.is_client_error() && status != StatusCode::REQUEST_TIMEOUT => {
                Err(MergeFailure::Refused(github_error(status)))
            }
            _ => match self.merged(row, sha).await {
                Ok(Some(commit)) => Ok(commit),
                Ok(None) => Err(MergeFailure::Unknown(upstream())),
                Err(error) => Err(MergeFailure::Unknown(error)),
            },
        }
    }

    pub(super) async fn close_issue(&self, row: &BoardRequest, issue: u64) -> Result<(), ApiError> {
        match self {
            Self::Github(client) => {
                let path = format!("/repositories/{}/issues/{issue}", row.repository_id);
                let current = client.board_request(Method::GET, &path, None, None).await.map_err(github_error)?;
                if current["number"] != issue || current.get("pull_request").is_some() { return Err(upstream()); }
                if current["state"] == "closed" { return Ok(()); }
                let closed = client.board_request(Method::PATCH, &path, Some(json!({"state":"closed","state_reason":"completed"})), Some(row.binding_id))
                    .await.map_err(github_error)?;
                if closed["state"] == "closed" && closed["number"] == issue { Ok(()) } else { Err(upstream()) }
            }
            Self::Gitlab(client) => client.close_board_issue(row.repository_id, issue, row.binding_id).await.map_err(|_| upstream()),
        }
    }
}

fn passing(check: &Value) -> bool {
    check["status"] == "completed" && matches!(check["conclusion"].as_str(), Some("success" | "neutral" | "skipped"))
}

fn pull_path(row: &BoardRequest) -> String {
    format!("/repositories/{}/pulls/{}", row.repository_id, row.number)
}

fn github_error(status: StatusCode) -> ApiError {
    match status {
        StatusCode::TOO_MANY_REQUESTS => ApiError::new(status, "Source control rate limit reached"),
        StatusCode::CONFLICT | StatusCode::METHOD_NOT_ALLOWED | StatusCode::UNPROCESSABLE_ENTITY =>
            conflict("Provider refused the candidate change"),
        _ => upstream(),
    }
}

fn upstream() -> ApiError { ApiError::new(StatusCode::BAD_GATEWAY, "Source control did not confirm the operation") }
fn unavailable() -> ApiError { ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "Source control integration is unavailable") }
