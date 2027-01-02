use serde_json::{Map, Value};

use super::encode::project_path;
use super::{GitLabApiClient, GitLabApiError, GitLabClientError};
use scarlett_core::contracts::gitlab_api_issue_normalization::normalize_issue;

pub const PROJECTS_PAGE_SIZE: u32 = 100;
pub const ISSUES_PAGE_SIZE: u32 = 30;
pub const MERGE_REQUESTS_PAGE_SIZE: u32 = 30;
pub const MIN_ACCESS_LEVEL: u32 = 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IssueStateEvent {
    Close,
    Reopen,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MergeRequestStateEvent {
    Close,
    Reopen,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommitStatusState {
    Pending,
    Running,
    Success,
    Failed,
    Canceled,
    Skipped,
}

impl CommitStatusState {}

#[derive(Debug, Clone, PartialEq)]
pub struct CommitStatus<'s> {
    pub state: CommitStatusState,
    pub name: &'s str,
    pub git_ref: Option<&'s str>,
    pub description: Option<&'s str>,
    pub target_url: Option<&'s str>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CreateMergeRequest<'s> {
    pub source_branch: &'s str,
    pub target_branch: &'s str,
    pub title: &'s str,
    pub description: Option<&'s str>,
    pub remove_source_branch: Option<bool>,
    pub squash: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct UpdateMergeRequest<'s> {
    pub title: Option<&'s str>,
    pub description: Option<&'s str>,
    pub target_branch: Option<&'s str>,
    pub state_event: Option<MergeRequestStateEvent>,
    pub remove_source_branch: Option<bool>,
    pub squash: Option<bool>,
    pub reviewer_ids: Option<Vec<i64>>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct MergeOptions<'s> {
    pub squash: Option<bool>,
    pub merge_commit_message: Option<&'s str>,
    pub squash_commit_message: Option<&'s str>,
    pub should_remove_source_branch: Option<bool>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CreateDiscussion<'s> {
    pub body: &'s str,
    pub commit_id: Option<&'s str>,
    pub position: Option<Value>,
}

fn object(fields: Vec<(&str, Option<Value>)>) -> Value {
    let mut map = Map::new();
    for (key, value) in fields {
        if let Some(value) = value {
            map.insert(key.to_owned(), value);
        }
    }
    Value::Object(map)
}

fn some(value: impl Into<String>) -> Option<String> {
    Some(value.into())
}

fn into_array(value: Option<Value>, action: &str) -> Result<Vec<Value>, GitLabClientError> {
    match value {
        Some(Value::Array(items)) => Ok(items),
        Some(other) => Err(GitLabClientError::MalformedResponse(format!(
            "{action} expected an array, got {other}"
        ))),
        None => Err(GitLabClientError::MalformedResponse(format!(
            "Cannot read properties of undefined (reading 'map') while {action}"
        ))),
    }
}

impl GitLabApiClient<'_> {
    pub fn get_current_user(&self) -> Result<Option<Value>, GitLabClientError> {
        self.request("GET", "/api/v4/user", &[], None)
    }

    pub fn list_projects(&self, page: Option<i64>) -> Result<Option<Value>, GitLabClientError> {
        let query = [
            ("membership", some("true")),
            ("simple", some("true")),
            ("with_issues_enabled", some("true")),
            ("min_access_level", some(MIN_ACCESS_LEVEL.to_string())),
            ("order_by", some("last_activity_at")),
            ("sort", some("desc")),
            (
                "page",
                some(
                    match page {
                        Some(page) => page,
                        None => 1,
                    }
                    .to_string(),
                ),
            ),
            ("per_page", some(PROJECTS_PAGE_SIZE.to_string())),
        ];
        self.request("GET", "/api/v4/projects", &query, None)
    }

    pub fn list_issues(
        &self,
        project_id: &str,
        page: Option<i64>,
        labels: &[&str],
    ) -> Result<Vec<Map<String, Value>>, GitLabClientError> {
        let labels_query = (!labels.is_empty()).then(|| labels.join(","));
        let query = [
            ("state", some("opened")),
            ("scope", some("all")),
            ("order_by", some("updated_at")),
            ("sort", some("desc")),
            (
                "page",
                some(
                    match page {
                        Some(page) => page,
                        None => 1,
                    }
                    .to_string(),
                ),
            ),
            ("per_page", some(ISSUES_PAGE_SIZE.to_string())),
            ("labels", labels_query),
            ("with_labels_details", some("true")),
        ];
        let path = format!("{}/issues", project_path(project_id));
        let items = into_array(self.request("GET", &path, &query, None)?, "listIssues")?;
        items
            .into_iter()
            .map(|item| {
                normalize_issue(item)
                    .map_err(|message| GitLabClientError::MalformedResponse(message.to_owned()))
            })
            .collect()
    }

    pub fn get_issue(
        &self,
        project_id: &str,
        issue_iid: i64,
    ) -> Result<Map<String, Value>, GitLabClientError> {
        let query = [
            ("iids[]", some(issue_iid.to_string())),
            ("state", some("all")),
            ("scope", some("all")),
            ("with_labels_details", some("true")),
        ];
        let path = format!("{}/issues", project_path(project_id));
        let items = into_array(self.request("GET", &path, &query, None)?, "getIssue")?;
        for candidate in items {
            let matched = match &candidate {
                Value::Null => {
                    return Err(GitLabClientError::MalformedResponse(
                        "Cannot read properties of null (reading 'iid')".to_owned(),
                    ));
                }
                Value::Object(fields) => {
                    fields.get("iid").and_then(Value::as_i64) == Some(issue_iid)
                }
                _ => false,
            };
            if matched {
                return normalize_issue(candidate)
                    .map_err(|message| GitLabClientError::MalformedResponse(message.to_owned()));
            }
        }
        Err(GitLabClientError::Api(GitLabApiError::new(
            format!("GitLab issue {issue_iid} was not found"),
            Some(404),
        )))
    }

    pub fn create_note(
        &self,
        project_id: &str,
        issue_iid: i64,
        body: &str,
    ) -> Result<Option<Value>, GitLabClientError> {
        let path = format!("{}/issues/{issue_iid}/notes", project_path(project_id));
        self.request(
            "POST",
            &path,
            &[],
            Some(object(vec![("body", some_value(body))])),
        )
    }

    pub fn update_issue_state(
        &self,
        project_id: &str,
        issue_iid: i64,
        state_event: IssueStateEvent,
    ) -> Result<Option<Value>, GitLabClientError> {
        let path = format!("{}/issues/{issue_iid}", project_path(project_id));
        let event = match state_event {
            IssueStateEvent::Close => "close",
            IssueStateEvent::Reopen => "reopen",
        };
        self.request(
            "PUT",
            &path,
            &[],
            Some(object(vec![("state_event", some_value(event))])),
        )
    }

    pub fn list_merge_requests(
        &self,
        project_id: &str,
        page: Option<i64>,
        state: Option<&str>,
    ) -> Result<Option<Value>, GitLabClientError> {
        let path = format!("{}/merge_requests", project_path(project_id));
        let query = [
            (
                "state",
                some(match state {
                    Some(state) => state,
                    None => "opened",
                }),
            ),
            ("order_by", some("updated_at")),
            ("sort", some("desc")),
            (
                "page",
                some(
                    match page {
                        Some(page) => page,
                        None => 1,
                    }
                    .to_string(),
                ),
            ),
            ("per_page", some(MERGE_REQUESTS_PAGE_SIZE.to_string())),
        ];
        self.request("GET", &path, &query, None)
    }
}

fn some_value(value: impl Into<Value>) -> Option<Value> {
    Some(value.into())
}
