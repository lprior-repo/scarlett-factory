//! The `GitLabApiClient` endpoint methods. Each builds the same path, query and
//! body as the original method and returns the parsed JSON (`None` = `undefined`).

use serde_json::{Map, Value};

use super::encode::{encode_uri_component, project_path};
use super::{GitLabApiClient, GitLabApiError, GitLabClientError};
use mastra_contracts::gitlab_api_issue_normalization::normalize_issue;

pub const PROJECTS_PAGE_SIZE: u32 = 100;
pub const ISSUES_PAGE_SIZE: u32 = 30;
pub const NOTES_PAGE_SIZE: u32 = 100;
pub const MERGE_REQUESTS_PAGE_SIZE: u32 = 30;
pub const DISCUSSIONS_PAGE_SIZE: u32 = 100;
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
pub enum MergeRequestListState {
    Opened,
    Closed,
    Merged,
    All,
}

impl MergeRequestListState {
    fn as_str(self) -> &'static str {
        match self {
            Self::Opened => "opened",
            Self::Closed => "closed",
            Self::Merged => "merged",
            Self::All => "all",
        }
    }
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

impl CommitStatusState {
    fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Running => "running",
            Self::Success => "success",
            Self::Failed => "failed",
            Self::Canceled => "canceled",
            Self::Skipped => "skipped",
        }
    }
}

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
    /// GitLab position object, passed through unchanged.
    pub position: Option<Value>,
}

/// `{ key: value, ... }` with `None` fields dropped, as `JSON.stringify` drops `undefined`.
fn object(fields: Vec<(&str, Option<Value>)>) -> Value {
    let mut map = Map::new();
    for (key, value) in fields {
        if let Some(value) = value {
            map.insert(key.to_owned(), value);
        }
    }
    Value::Object(map)
}

fn opt<T: Into<Value>>(value: Option<T>) -> Option<Value> {
    value.map(Into::into)
}

fn some(value: impl Into<String>) -> Option<String> {
    Some(value.into())
}

fn page_query(page: Option<u32>, per_page: u32) -> [(&'static str, Option<String>); 2] {
    [
        ("page", some(page.unwrap_or(1).to_string())),
        ("per_page", some(per_page.to_string())),
    ]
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

    pub fn get_project(&self, project_id: &str) -> Result<Option<Value>, GitLabClientError> {
        self.request("GET", &project_path(project_id), &[], None)
    }

    pub fn list_projects(&self, page: Option<u32>) -> Result<Option<Value>, GitLabClientError> {
        let query = [
            ("membership", some("true")),
            ("simple", some("true")),
            ("with_issues_enabled", some("true")),
            ("min_access_level", some(MIN_ACCESS_LEVEL.to_string())),
            ("order_by", some("last_activity_at")),
            ("sort", some("desc")),
            ("page", some(page.unwrap_or(1).to_string())),
            ("per_page", some(PROJECTS_PAGE_SIZE.to_string())),
        ];
        self.request("GET", "/api/v4/projects", &query, None)
    }

    /// `listIssues`: each element goes through `normalizeIssue`.
    pub fn list_issues(
        &self,
        project_id: &str,
        page: Option<u32>,
        labels: &[&str],
    ) -> Result<Vec<Map<String, Value>>, GitLabClientError> {
        let labels_query = (!labels.is_empty()).then(|| labels.join(","));
        let query = [
            ("state", some("opened")),
            ("scope", some("all")),
            ("order_by", some("updated_at")),
            ("sort", some("desc")),
            ("page", some(page.unwrap_or(1).to_string())),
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

    /// `getIssue`: the first issue whose `iid` equals `issue_iid`, else a 404.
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
                Value::Object(fields) => fields
                    .get("iid")
                    .and_then(Value::as_f64)
                    .is_some_and(|iid| iid == issue_iid as f64),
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

    pub fn list_notes(
        &self,
        project_id: &str,
        issue_iid: i64,
        page: Option<u32>,
    ) -> Result<Option<Value>, GitLabClientError> {
        let path = format!("{}/issues/{issue_iid}/notes", project_path(project_id));
        let query = [
            ("order_by", some("created_at")),
            ("sort", some("asc")),
            ("page", some(page.unwrap_or(1).to_string())),
            ("per_page", some(NOTES_PAGE_SIZE.to_string())),
        ];
        self.request("GET", &path, &query, None)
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
        page: Option<u32>,
        state: Option<MergeRequestListState>,
    ) -> Result<Option<Value>, GitLabClientError> {
        let path = format!("{}/merge_requests", project_path(project_id));
        let query = [
            (
                "state",
                some(state.unwrap_or(MergeRequestListState::Opened).as_str()),
            ),
            ("order_by", some("updated_at")),
            ("sort", some("desc")),
            ("page", some(page.unwrap_or(1).to_string())),
            ("per_page", some(MERGE_REQUESTS_PAGE_SIZE.to_string())),
        ];
        self.request("GET", &path, &query, None)
    }

    pub fn get_merge_request(
        &self,
        project_id: &str,
        merge_request_iid: i64,
    ) -> Result<Option<Value>, GitLabClientError> {
        let path = format!(
            "{}/merge_requests/{merge_request_iid}",
            project_path(project_id)
        );
        self.request("GET", &path, &[], None)
    }

    pub fn create_merge_request(
        &self,
        project_id: &str,
        input: &CreateMergeRequest<'_>,
    ) -> Result<Option<Value>, GitLabClientError> {
        let path = format!("{}/merge_requests", project_path(project_id));
        let body = object(vec![
            ("source_branch", some_value(input.source_branch)),
            ("target_branch", some_value(input.target_branch)),
            ("title", some_value(input.title)),
            ("description", opt(input.description.map(str::to_owned))),
            ("remove_source_branch", opt(input.remove_source_branch)),
            ("squash", opt(input.squash)),
        ]);
        self.request("POST", &path, &[], Some(body))
    }

    pub fn update_merge_request(
        &self,
        project_id: &str,
        merge_request_iid: i64,
        input: &UpdateMergeRequest<'_>,
    ) -> Result<Option<Value>, GitLabClientError> {
        let path = format!(
            "{}/merge_requests/{merge_request_iid}",
            project_path(project_id)
        );
        let state_event = input.state_event.map(|event| match event {
            MergeRequestStateEvent::Close => "close",
            MergeRequestStateEvent::Reopen => "reopen",
        });
        let body = object(vec![
            ("title", opt(input.title.map(str::to_owned))),
            ("description", opt(input.description.map(str::to_owned))),
            ("target_branch", opt(input.target_branch.map(str::to_owned))),
            ("state_event", opt(state_event)),
            ("remove_source_branch", opt(input.remove_source_branch)),
            ("squash", opt(input.squash)),
            ("reviewer_ids", opt(input.reviewer_ids.clone())),
        ]);
        self.request("PUT", &path, &[], Some(body))
    }

    pub fn merge_merge_request(
        &self,
        project_id: &str,
        merge_request_iid: i64,
        options: &MergeOptions<'_>,
    ) -> Result<Option<Value>, GitLabClientError> {
        let path = format!(
            "{}/merge_requests/{merge_request_iid}/merge",
            project_path(project_id)
        );
        let body = object(vec![
            ("squash", opt(options.squash)),
            (
                "merge_commit_message",
                opt(options.merge_commit_message.map(str::to_owned)),
            ),
            (
                "squash_commit_message",
                opt(options.squash_commit_message.map(str::to_owned)),
            ),
            (
                "should_remove_source_branch",
                opt(options.should_remove_source_branch),
            ),
        ]);
        self.request("PUT", &path, &[], Some(body))
    }

    pub fn list_merge_request_notes(
        &self,
        project_id: &str,
        merge_request_iid: i64,
        page: Option<u32>,
    ) -> Result<Option<Value>, GitLabClientError> {
        let path = format!(
            "{}/merge_requests/{merge_request_iid}/notes",
            project_path(project_id)
        );
        let query = [
            ("order_by", some("created_at")),
            ("sort", some("asc")),
            ("page", some(page.unwrap_or(1).to_string())),
            ("per_page", some(NOTES_PAGE_SIZE.to_string())),
        ];
        self.request("GET", &path, &query, None)
    }

    pub fn create_merge_request_note(
        &self,
        project_id: &str,
        merge_request_iid: i64,
        body: &str,
    ) -> Result<Option<Value>, GitLabClientError> {
        let path = format!(
            "{}/merge_requests/{merge_request_iid}/notes",
            project_path(project_id)
        );
        self.request(
            "POST",
            &path,
            &[],
            Some(object(vec![("body", some_value(body))])),
        )
    }

    pub fn get_merge_request_note(
        &self,
        project_id: &str,
        merge_request_iid: i64,
        note_id: i64,
    ) -> Result<Option<Value>, GitLabClientError> {
        let path = format!(
            "{}/merge_requests/{merge_request_iid}/notes/{note_id}",
            project_path(project_id)
        );
        self.request("GET", &path, &[], None)
    }

    pub fn update_merge_request_note(
        &self,
        project_id: &str,
        merge_request_iid: i64,
        note_id: i64,
        body: &str,
    ) -> Result<Option<Value>, GitLabClientError> {
        let path = format!(
            "{}/merge_requests/{merge_request_iid}/notes/{note_id}",
            project_path(project_id)
        );
        self.request(
            "PUT",
            &path,
            &[],
            Some(object(vec![("body", some_value(body))])),
        )
    }

    pub fn delete_merge_request_note(
        &self,
        project_id: &str,
        merge_request_iid: i64,
        note_id: i64,
    ) -> Result<(), GitLabClientError> {
        let path = format!(
            "{}/merge_requests/{merge_request_iid}/notes/{note_id}",
            project_path(project_id)
        );
        self.request("DELETE", &path, &[], None).map(drop)
    }

    pub fn list_merge_request_discussions(
        &self,
        project_id: &str,
        merge_request_iid: i64,
        page: Option<u32>,
    ) -> Result<Option<Value>, GitLabClientError> {
        let path = format!(
            "{}/merge_requests/{merge_request_iid}/discussions",
            project_path(project_id)
        );
        let query = page_query(page, DISCUSSIONS_PAGE_SIZE);
        self.request("GET", &path, &query, None)
    }

    pub fn get_merge_request_discussion(
        &self,
        project_id: &str,
        merge_request_iid: i64,
        discussion_id: &str,
    ) -> Result<Option<Value>, GitLabClientError> {
        let path = format!(
            "{}/merge_requests/{merge_request_iid}/discussions/{}",
            project_path(project_id),
            encode_uri_component(discussion_id)
        );
        self.request("GET", &path, &[], None)
    }

    pub fn resolve_merge_request_discussion(
        &self,
        project_id: &str,
        merge_request_iid: i64,
        discussion_id: &str,
        resolved: bool,
    ) -> Result<Option<Value>, GitLabClientError> {
        let path = format!(
            "{}/merge_requests/{merge_request_iid}/discussions/{}",
            project_path(project_id),
            encode_uri_component(discussion_id)
        );
        self.request(
            "PUT",
            &path,
            &[],
            Some(object(vec![("resolved", opt(Some(resolved)))])),
        )
    }

    pub fn set_commit_status(
        &self,
        project_id: &str,
        sha: &str,
        status: &CommitStatus<'_>,
    ) -> Result<Option<Value>, GitLabClientError> {
        let path = format!(
            "{}/statuses/{}",
            project_path(project_id),
            encode_uri_component(sha)
        );
        let body = object(vec![
            ("state", some_value(status.state.as_str())),
            ("name", some_value(status.name)),
            ("ref", opt(status.git_ref.map(str::to_owned))),
            ("description", opt(status.description.map(str::to_owned))),
            ("target_url", opt(status.target_url.map(str::to_owned))),
        ]);
        self.request("POST", &path, &[], Some(body))
    }

    pub fn create_merge_request_discussion(
        &self,
        project_id: &str,
        merge_request_iid: i64,
        input: &CreateDiscussion<'_>,
    ) -> Result<Option<Value>, GitLabClientError> {
        let path = format!(
            "{}/merge_requests/{merge_request_iid}/discussions",
            project_path(project_id)
        );
        let body = object(vec![
            ("body", some_value(input.body)),
            ("commit_id", opt(input.commit_id.map(str::to_owned))),
            ("position", input.position.clone()),
        ]);
        self.request("POST", &path, &[], Some(body))
    }

    pub fn add_merge_request_discussion_note(
        &self,
        project_id: &str,
        merge_request_iid: i64,
        discussion_id: &str,
        body: &str,
    ) -> Result<Option<Value>, GitLabClientError> {
        let path = format!(
            "{}/merge_requests/{merge_request_iid}/discussions/{}/notes",
            project_path(project_id),
            encode_uri_component(discussion_id)
        );
        self.request(
            "POST",
            &path,
            &[],
            Some(object(vec![("body", some_value(body))])),
        )
    }

    pub fn update_merge_request_discussion_note(
        &self,
        project_id: &str,
        merge_request_iid: i64,
        discussion_id: &str,
        note_id: i64,
        body: &str,
    ) -> Result<Option<Value>, GitLabClientError> {
        let path = format!(
            "{}/merge_requests/{merge_request_iid}/discussions/{}/notes/{note_id}",
            project_path(project_id),
            encode_uri_component(discussion_id)
        );
        self.request(
            "PUT",
            &path,
            &[],
            Some(object(vec![("body", some_value(body))])),
        )
    }

    pub fn delete_merge_request_discussion_note(
        &self,
        project_id: &str,
        merge_request_iid: i64,
        discussion_id: &str,
        note_id: i64,
    ) -> Result<(), GitLabClientError> {
        let path = format!(
            "{}/merge_requests/{merge_request_iid}/discussions/{}/notes/{note_id}",
            project_path(project_id),
            encode_uri_component(discussion_id)
        );
        self.request("DELETE", &path, &[], None).map(drop)
    }

    pub fn get_merge_request_approvals(
        &self,
        project_id: &str,
        merge_request_iid: i64,
    ) -> Result<Option<Value>, GitLabClientError> {
        let path = format!(
            "{}/merge_requests/{merge_request_iid}/approvals",
            project_path(project_id)
        );
        self.request("GET", &path, &[], None)
    }

    /// `approveMergeRequest`: the body carries `sha` only when it is non-empty (JS truthiness).
    pub fn approve_merge_request(
        &self,
        project_id: &str,
        merge_request_iid: i64,
        sha: Option<&str>,
    ) -> Result<Option<Value>, GitLabClientError> {
        let path = format!(
            "{}/merge_requests/{merge_request_iid}/approve",
            project_path(project_id)
        );
        let body = sha
            .filter(|sha| !sha.is_empty())
            .map(|sha| object(vec![("sha", some_value(sha))]));
        self.request("POST", &path, &[], body)
    }

    pub fn unapprove_merge_request(
        &self,
        project_id: &str,
        merge_request_iid: i64,
    ) -> Result<Option<Value>, GitLabClientError> {
        let path = format!(
            "{}/merge_requests/{merge_request_iid}/unapprove",
            project_path(project_id)
        );
        self.request("POST", &path, &[], None)
    }

    pub fn set_merge_request_reviewers(
        &self,
        project_id: &str,
        merge_request_iid: i64,
        reviewer_ids: &[i64],
    ) -> Result<Option<Value>, GitLabClientError> {
        let path = format!(
            "{}/merge_requests/{merge_request_iid}",
            project_path(project_id)
        );
        let body = object(vec![("reviewer_ids", opt(Some(reviewer_ids.to_vec())))]);
        self.request("PUT", &path, &[], Some(body))
    }

    pub fn list_project_members(
        &self,
        project_id: &str,
        query: Option<&str>,
        page: Option<u32>,
    ) -> Result<Option<Value>, GitLabClientError> {
        let path = format!("{}/members/all", project_path(project_id));
        let request_query = [
            ("query", query.map(str::to_owned)),
            ("page", some(page.unwrap_or(1).to_string())),
            ("per_page", some(NOTES_PAGE_SIZE.to_string())),
        ];
        self.request("GET", &path, &request_query, None)
    }
}

fn some_value(value: impl Into<Value>) -> Option<Value> {
    Some(value.into())
}
