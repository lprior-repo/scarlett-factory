//! The four GitHub reads the shipped integration performs: `fetchIssueState`,
//! `listOpenIssueStates`, `#listPullRequests` and `#getPullRequest`, with their
//! JavaScript coercions and error translation.

use serde_json::{Map, Value};

use super::error::{Body, GithubError};
use super::value::{js_string, truthy};
use super::{API_BASE, GithubTransport, get_body};
use crate::js::js_trim;
use crate::rest::{RepoParts, encode_path_segment, split_repo_full_name};

/// `OPEN_ISSUE_DISCOVERY_PAGE_SIZE`.
const OPEN_ISSUE_PAGE_SIZE: usize = 100;
/// `OPEN_ISSUE_DISCOVERY_MAX_PAGES`.
const OPEN_ISSUE_MAX_PAGES: u64 = 5;
/// `per_page` for `pulls.list`.
const PULL_PAGE_SIZE: usize = 30;
/// `Number.MAX_SAFE_INTEGER`.
const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;

/// Installation the caller resolved, with the token the adapter sends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Auth<'a> {
    pub installation_id: u64,
    pub token: &'a str,
}

/// The connection a pull-request call runs under.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Connection<'a> {
    AppInstallation(Auth<'a>),
    Other,
}

/// One page of parsed pull requests and the cursor for the next page.
#[derive(Debug, Clone, PartialEq)]
pub struct PullRequestPage {
    pub pull_requests: Vec<Value>,
    pub next_cursor: Option<String>,
}

/// The shipped GitHub reads over a [`GithubTransport`].
#[derive(Debug)]
pub struct GithubRest<T> {
    transport: T,
    api_base: String,
}

impl<T: GithubTransport> GithubRest<T> {
    pub fn new(transport: T) -> Self {
        Self::with_api_base(transport, API_BASE)
    }

    /// Same as [`Self::new`], sending requests under `api_base` instead of [`API_BASE`].
    pub fn with_api_base(transport: T, api_base: impl Into<String>) -> Self {
        Self {
            transport,
            api_base: api_base.into(),
        }
    }

    pub fn into_transport(self) -> T {
        self.transport
    }

    /// `fetchIssueState`. `None` is JavaScript `undefined`: the repository is malformed,
    /// the issue is a pull request, or any step throws.
    pub async fn fetch_issue_state(
        &mut self,
        auth: Auth<'_>,
        repository: &str,
        number: u64,
    ) -> Option<Value> {
        let parts = split_repo_full_name(repository)?;
        let body = self
            .get(
                auth.token,
                repo_url(&self.api_base, &parts, &format!("issues/{number}")),
            )
            .await
            .ok()?;
        issue_state(&body.into_value()).ok().flatten()
    }

    /// `listOpenIssueStates`: up to five pages of 100, pull requests excluded. A malformed
    /// repository yields no entries without a request.
    pub async fn list_open_issue_states(
        &mut self,
        auth: Auth<'_>,
        repository: &str,
    ) -> Result<Vec<Value>, GithubError> {
        let Some(parts) = split_repo_full_name(repository) else {
            return Ok(Vec::new());
        };
        let mut issues = Vec::new();
        for page in 1..=OPEN_ISSUE_MAX_PAGES {
            let path = format!("issues?state=open&per_page={OPEN_ISSUE_PAGE_SIZE}&page={page}");
            let data = self
                .get(auth.token, repo_url(&self.api_base, &parts, &path))
                .await?
                .into_value();
            let Value::Array(items) = &data else {
                return Err(GithubError::type_error("data is not iterable"));
            };
            for issue in items {
                if truthy(member(Some(issue), "pull_request")?) {
                    continue;
                }
                issues.push(Value::Object(issue_record(issue, "open", true, false)?));
            }
            if items.len() < OPEN_ISSUE_PAGE_SIZE {
                break;
            }
        }
        Ok(issues)
    }

    /// `#listPullRequests`: one page of `pulls.list`, drafts optionally dropped before parsing.
    pub async fn list_pull_requests(
        &mut self,
        connection: Connection<'_>,
        source: &str,
        cursor: Option<&str>,
        state: Option<&str>,
        include_drafts: Option<bool>,
    ) -> Result<PullRequestPage, GithubError> {
        let auth = installation(connection)?;
        let parts = repo_parts(source)?;
        let page = parse_cursor(cursor)?;
        let path = format!(
            "pulls?state={}&per_page={PULL_PAGE_SIZE}&page={page}",
            encode_path_segment(state.unwrap_or("open"))
        );
        let data = self
            .get(auth.token, repo_url(&self.api_base, &parts, &path))
            .await?
            .into_value();
        let Value::Array(items) = &data else {
            return Err(GithubError::type_error(
                "response.data.filter is not a function",
            ));
        };
        let mut pull_requests = Vec::with_capacity(items.len());
        for pr in items {
            if include_drafts == Some(false) && truthy(member(Some(pr), "draft")?) {
                continue;
            }
            pull_requests.push(pull_request_record(pr)?);
        }
        Ok(PullRequestPage {
            pull_requests,
            next_cursor: (items.len() == PULL_PAGE_SIZE).then(|| (page + 1).to_string()),
        })
    }

    /// `#getPullRequest`. A 404 is `None`; every other failure propagates.
    pub async fn get_pull_request(
        &mut self,
        connection: Connection<'_>,
        source: &str,
        id: &str,
    ) -> Result<Option<Value>, GithubError> {
        let auth = installation(connection)?;
        let parts = repo_parts(source)?;
        let number = positive_integer(id).ok_or_else(|| {
            GithubError::plain("GitHub pull request id must be a positive integer.")
        })?;
        match self
            .get(
                auth.token,
                repo_url(&self.api_base, &parts, &format!("pulls/{number}")),
            )
            .await
        {
            Ok(body) => pull_request_record(&body.into_value()).map(Some),
            Err(error) if error.status == Some(404) => Ok(None),
            Err(error) => Err(error),
        }
    }

    async fn get(&mut self, token: &str, url: String) -> Result<Body, GithubError> {
        get_body(&mut self.transport, token, url).await
    }
}

fn installation<'a>(connection: Connection<'a>) -> Result<Auth<'a>, GithubError> {
    match connection {
        Connection::AppInstallation(auth) => Ok(auth),
        Connection::Other => Err(GithubError::plain(
            "GitHub capabilities require an app-installation connection.",
        )),
    }
}

fn repo_parts(source: &str) -> Result<RepoParts<'_>, GithubError> {
    split_repo_full_name(source).ok_or_else(|| {
        GithubError::plain("GitHub pull requests require an owner/repository source.")
    })
}

fn repo_url(api_base: &str, parts: &RepoParts<'_>, path: &str) -> String {
    format!(
        "{api_base}/repos/{}/{}/{path}",
        encode_path_segment(parts.owner),
        encode_path_segment(parts.repo)
    )
}

/// `parsePositiveCursor`: an absent cursor is page 1.
fn parse_cursor(cursor: Option<&str>) -> Result<u64, GithubError> {
    match cursor {
        None => Ok(1),
        Some(text) => positive_integer(text)
            .ok_or_else(|| GithubError::plain("GitHub cursor must be a positive page number.")),
    }
}

/// `parsePositiveInteger`: digits only, a safe integer above zero.
fn positive_integer(text: &str) -> Option<u64> {
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let parsed: u64 = text.parse().ok()?;
    (parsed > 0 && parsed <= MAX_SAFE_INTEGER).then_some(parsed)
}

/// Property read `value.key` in JavaScript: a `null` or `undefined` base throws; a
/// primitive or array has no own properties this adapter reads.
fn member<'a>(value: Option<&'a Value>, key: &str) -> Result<Option<&'a Value>, GithubError> {
    match value {
        None => Err(GithubError::type_error(format!(
            "Cannot read properties of undefined (reading '{key}')"
        ))),
        Some(Value::Null) => Err(GithubError::type_error(format!(
            "Cannot read properties of null (reading '{key}')"
        ))),
        Some(Value::Object(map)) => Ok(map.get(key)),
        Some(_) => Ok(None),
    }
}

/// A value that is neither `null` nor `undefined`.
fn nonnull(value: Option<&Value>) -> Option<&Value> {
    value.filter(|value| !value.is_null())
}

/// `(list ?? []).map(...)`: `null`/`undefined` is empty, a non-array throws.
fn list_items<'a>(value: Option<&'a Value>, method: &str) -> Result<&'a [Value], GithubError> {
    match nonnull(value) {
        None => Ok(&[]),
        Some(Value::Array(items)) => Ok(items),
        Some(_) => Err(GithubError::type_error(format!(
            "{method} is not a function"
        ))),
    }
}

/// Truthy `user.login` values from a user list (`assignees`, `requested_reviewers`).
fn logins(value: Option<&Value>, method: &str) -> Result<Vec<Value>, GithubError> {
    let mut out = Vec::new();
    for user in list_items(value, method)? {
        if let Some(login) = member(Some(user), "login")?.filter(|login| truthy(Some(*login))) {
            out.push(login.clone());
        }
    }
    Ok(out)
}

/// Issue labels: a string label or a truthy `name`.
fn issue_labels(value: Option<&Value>) -> Result<Vec<Value>, GithubError> {
    let mut out = Vec::new();
    for label in list_items(value, "map")? {
        let name = match label {
            Value::String(_) => Some(label),
            _ => member(Some(label), "name")?,
        };
        if let Some(name) = name.filter(|name| truthy(Some(*name))) {
            out.push(name.clone());
        }
    }
    Ok(out)
}

/// Pull-request labels: every string label (even empty) or a truthy `name`.
fn pr_labels(value: Option<&Value>) -> Result<Vec<Value>, GithubError> {
    let mut out = Vec::new();
    for label in list_items(value, "flatMap")? {
        match label {
            Value::String(_) => out.push(label.clone()),
            _ => {
                if let Some(name) = member(Some(label), "name")?.filter(|name| truthy(Some(*name)))
                {
                    out.push(name.clone());
                }
            }
        }
    }
    Ok(out)
}

/// `issue.user?.login` when truthy.
fn issue_author(issue: &Value) -> Result<Option<Value>, GithubError> {
    let Some(user) = nonnull(member(Some(issue), "user")?) else {
        return Ok(None);
    };
    Ok(member(Some(user), "login")?
        .filter(|login| truthy(Some(*login)))
        .cloned())
}

fn put(out: &mut Map<String, Value>, key: &str, value: Option<&Value>) {
    if let Some(value) = value {
        out.insert(key.to_owned(), value.clone());
    }
}

/// `issue.state === "closed" ? "closed" : "open"`.
fn state_name(value: Option<&Value>) -> &'static str {
    match value {
        Some(Value::String(text)) if text == "closed" => "closed",
        _ => "open",
    }
}

/// The issue record shared by `fetchIssueState` (`state_reason`, no `number`) and the
/// list entries (`number` first, no `state_reason`).
fn issue_record(
    issue: &Value,
    state: &str,
    include_number: bool,
    state_reason: bool,
) -> Result<Map<String, Value>, GithubError> {
    let mut out = Map::new();
    if include_number {
        put(&mut out, "number", member(Some(issue), "number")?);
    }
    put(&mut out, "title", member(Some(issue), "title")?);
    put(&mut out, "url", member(Some(issue), "html_url")?);
    out.insert("state".to_owned(), Value::String(state.to_owned()));
    let reason = match state_reason {
        true => member(Some(issue), "state_reason")?.filter(|reason| truthy(Some(*reason))),
        false => None,
    };
    if let Some(reason) = reason {
        out.insert("stateReason".to_owned(), reason.clone());
    }
    let assignees = logins(member(Some(issue), "assignees")?, "map")?;
    out.insert("assignees".to_owned(), Value::Array(assignees));
    let labels = issue_labels(member(Some(issue), "labels")?)?;
    out.insert("labels".to_owned(), Value::Array(labels));
    if let Some(author) = issue_author(issue)? {
        out.insert("author".to_owned(), author);
    }
    put(&mut out, "createdAt", member(Some(issue), "created_at")?);
    put(&mut out, "updatedAt", member(Some(issue), "updated_at")?);
    Ok(out)
}

/// `fetchIssueState`'s record; `Ok(None)` when the issue is a pull request.
fn issue_state(issue: &Value) -> Result<Option<Value>, GithubError> {
    if truthy(member(Some(issue), "pull_request")?) {
        return Ok(None);
    }
    let state = state_name(member(Some(issue), "state")?);
    Ok(Some(Value::Object(issue_record(
        issue, state, false, true,
    )?)))
}

/// `parsePullRequest`, with the shipped key order and coercions.
fn pull_request_record(pr: &Value) -> Result<Value, GithubError> {
    let mut out = Map::new();
    let number = member(Some(pr), "number")?;
    let id = number.map_or_else(|| "undefined".to_owned(), js_string);
    out.insert("id".to_owned(), Value::String(id));
    put(&mut out, "title", member(Some(pr), "title")?);
    put(&mut out, "url", member(Some(pr), "html_url")?);
    let user = nonnull(member(Some(pr), "user")?);
    let author = match user {
        Some(user) => nonnull(member(Some(user), "login")?)
            .cloned()
            .unwrap_or(Value::Null),
        None => Value::Null,
    };
    out.insert("author".to_owned(), author);
    let assignees = logins(member(Some(pr), "assignees")?, "flatMap")?;
    out.insert("assignees".to_owned(), Value::Array(assignees));
    let reviewers = logins(member(Some(pr), "requested_reviewers")?, "flatMap")?;
    out.insert("requestedReviewers".to_owned(), Value::Array(reviewers));
    let labels = pr_labels(member(Some(pr), "labels")?)?;
    out.insert("labels".to_owned(), Value::Array(labels));
    out.insert("body".to_owned(), pr_body(member(Some(pr), "body")?)?);
    let state = state_name(member(Some(pr), "state")?);
    out.insert("state".to_owned(), Value::String(state.to_owned()));
    let draft = nonnull(member(Some(pr), "draft")?)
        .cloned()
        .unwrap_or(Value::Bool(false));
    out.insert("draft".to_owned(), draft);
    let merged = match nonnull(member(Some(pr), "merged")?) {
        Some(merged) => merged.clone(),
        None => Value::Bool(truthy(member(Some(pr), "merged_at")?)),
    };
    out.insert("merged".to_owned(), merged);
    let mergeable = match member(Some(pr), "mergeable")? {
        Some(Value::Bool(flag)) => Value::Bool(*flag),
        _ => Value::Null,
    };
    out.insert("mergeable".to_owned(), mergeable);
    let base = member(Some(pr), "base")?;
    put(&mut out, "baseBranch", member(base, "ref")?);
    let head = member(Some(pr), "head")?;
    put(&mut out, "headBranch", member(head, "ref")?);
    put(&mut out, "headSha", member(head, "sha")?);
    put(&mut out, "createdAt", member(Some(pr), "created_at")?);
    put(&mut out, "updatedAt", member(Some(pr), "updated_at")?);
    Ok(Value::Object(out))
}

/// `pr.body?.trim() ? pr.body : null`. A non-string body throws: its `trim` is not a function.
fn pr_body(body: Option<&Value>) -> Result<Value, GithubError> {
    match nonnull(body) {
        None => Ok(Value::Null),
        Some(Value::String(text)) if !js_trim(text).is_empty() => Ok(Value::String(text.clone())),
        Some(Value::String(_)) => Ok(Value::Null),
        Some(_) => Err(GithubError::type_error("pr.body?.trim is not a function")),
    }
}
