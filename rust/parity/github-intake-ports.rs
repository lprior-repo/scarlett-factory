//! The GitHub reads behind the intake check: linked connections from the store, and live issue,
//! pull request, and collaborator reads through the GitHub App. A failed live read resolves to
//! `None`, as the original's `try/catch` does.

use factory_github::intake_lookup::{Failure, GitHubIntakePorts, Read};
use factory_github::js::{js_number_string, js_to_string, js_truthy};
use factory_github::rest::{encode_path_segment, split_repo_full_name};
use indexmap::IndexMap;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use sqlx::PgPool;

use super::github_collaborator::GithubAppAuth;

/// The org's GitHub connections for the project, each with its linked repositories. A link only
/// counts when both its installation and the repository's installation belong to the org.
const LINKED_SQL: &str = "SELECT c.id::text AS connection_id, i.external_id AS installation_external_id, \
    r.slug AS repository_slug, r.external_id AS repository_external_id \
    FROM factory_project_source_control_connections c \
    JOIN source_control_installations i ON i.id::text = c.installation_id \
      AND i.integration_id = c.integration_id AND i.org_id = $1 \
    JOIN factory_project_repositories pr ON pr.connection_id = c.id::text \
    JOIN source_control_repositories r ON r.id::text = pr.repository_id \
    JOIN source_control_installations ri ON ri.id::text = r.installation_id \
      AND ri.org_id = $1 AND ri.integration_id = 'github' \
    WHERE c.factory_project_id = $2 AND c.integration_id = 'github' \
    ORDER BY c.created_at, c.id, pr.created_at, pr.id";

/// The GitHub reads for one intake check. Without an App, live reads and collaborator lookups
/// resolve to nothing, as an unconfigured integration does.
pub(crate) struct GithubIntake<'a> {
    pub(crate) pool: &'a PgPool,
    pub(crate) auth: Option<&'a GithubAppAuth>,
}

#[derive(sqlx::FromRow)]
struct LinkRow {
    connection_id: String,
    installation_external_id: String,
    repository_slug: String,
    repository_external_id: String,
}

#[derive(Deserialize)]
struct Login {
    login: Option<String>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Label {
    Text(String),
    Named { name: Option<String> },
}

#[derive(Deserialize)]
struct Branch {
    #[serde(rename = "ref")]
    name: String,
}

#[derive(Deserialize)]
struct IssueBody {
    title: String,
    html_url: String,
    state: String,
    state_reason: Option<String>,
    assignees: Option<Vec<Login>>,
    labels: Option<Vec<Label>>,
    user: Option<Login>,
    created_at: String,
    updated_at: String,
    pull_request: Option<Value>,
}

#[derive(Deserialize)]
struct PullBody {
    title: String,
    html_url: String,
    state: String,
    draft: Option<bool>,
    merged: Option<bool>,
    merged_at: Option<String>,
    user: Option<Login>,
    assignees: Option<Vec<Login>>,
    requested_reviewers: Option<Vec<Login>>,
    labels: Option<Vec<Label>>,
    head: Branch,
    base: Branch,
    created_at: String,
}

impl GithubIntake<'_> {
    /// `GET /repos/{repo}/{kind}/{number}` as the read's installation; any failure is `None`.
    async fn read_item<T: DeserializeOwned>(&self, read: &Read, kind: &str) -> Option<T> {
        let auth = self.auth?;
        let parts = split_repo_full_name(&read.repository)?;
        let path = format!(
            "/repos/{}/{}/{kind}/{}",
            encode_path_segment(parts.owner),
            encode_path_segment(parts.repo),
            js_number_string(read.number),
        );
        auth.installation_get(read.installation_id, &path).await
    }
}

impl GitHubIntakePorts for GithubIntake<'_> {
    async fn connections_with_repositories(
        &self,
        org_id: &str,
        factory_project_id: &str,
    ) -> Result<Option<Vec<Value>>, Failure> {
        let rows = sqlx::query_as::<_, LinkRow>(LINKED_SQL)
            .bind(org_id)
            .bind(factory_project_id)
            .fetch_all(self.pool)
            .await
            .map_err(|error| Failure(error.to_string()))?;
        let mut connections: IndexMap<String, (String, Vec<Value>)> = IndexMap::new();
        for row in rows {
            let LinkRow {
                connection_id,
                installation_external_id,
                repository_slug,
                repository_external_id,
            } = row;
            let (_, repositories) = connections
                .entry(connection_id)
                .or_insert_with(|| (installation_external_id, Vec::new()));
            repositories.push(json!({
                "repository": {"slug": repository_slug, "externalId": repository_external_id}
            }));
        }
        Ok(Some(
            connections
                .into_values()
                .map(|(installation, repositories)| {
                    json!({
                        "installation": {"externalId": installation},
                        "repositories": repositories,
                    })
                })
                .collect(),
        ))
    }

    async fn fetch_issue_state(&self, read: &Read) -> Result<Option<Value>, Failure> {
        Ok(self
            .read_item::<IssueBody>(read, "issues")
            .await
            .and_then(issue_state))
    }

    async fn fetch_pull_request_state(&self, read: &Read) -> Result<Option<Value>, Failure> {
        Ok(self
            .read_item::<PullBody>(read, "pulls")
            .await
            .map(pull_request_state))
    }

    async fn collaborator_permission(
        &self,
        installation_id: f64,
        repository: &str,
        login: &Value,
    ) -> Result<Option<String>, Failure> {
        let Some(auth) = self.auth else {
            return Ok(None);
        };
        Ok(auth
            .collaborator_permission(installation_id, repository, &js_to_string(Some(login)))
            .await)
    }
}

/// The issue's live state, or `None` when it is a pull request (`issue.pull_request` truthy).
fn issue_state(issue: IssueBody) -> Option<Value> {
    if issue
        .pull_request
        .as_ref()
        .is_some_and(|pull| js_truthy(Some(pull)))
    {
        return None;
    }
    let mut state = json!({
        "title": issue.title,
        "url": issue.html_url,
        "state": open_or_closed(&issue.state),
        "assignees": logins(issue.assignees),
        "labels": label_names(issue.labels),
        "createdAt": issue.created_at,
        "updatedAt": issue.updated_at,
    });
    if let Some(reason) = issue.state_reason.filter(|reason| !reason.is_empty()) {
        state["stateReason"] = json!(reason);
    }
    if let Some(author) = author(issue.user) {
        state["author"] = json!(author);
    }
    Some(state)
}

fn pull_request_state(pull: PullBody) -> Value {
    let merged = pull
        .merged
        .unwrap_or_else(|| pull.merged_at.is_some_and(|at| !at.is_empty()));
    let mut state = json!({
        "title": pull.title,
        "url": pull.html_url,
        "state": open_or_closed(&pull.state),
        "draft": pull.draft.unwrap_or(false),
        "merged": merged,
        "assignees": logins(pull.assignees),
        "requestedReviewers": logins(pull.requested_reviewers),
        "labels": label_names(pull.labels),
        "headBranch": pull.head.name,
        "baseBranch": pull.base.name,
        "createdAt": pull.created_at,
    });
    if let Some(author) = author(pull.user) {
        state["author"] = json!(author);
    }
    state
}

fn open_or_closed(state: &str) -> &'static str {
    if state == "closed" { "closed" } else { "open" }
}

fn logins(users: Option<Vec<Login>>) -> Vec<String> {
    users
        .unwrap_or_default()
        .into_iter()
        .filter_map(|user| user.login)
        .filter(|login| !login.is_empty())
        .collect()
}

fn author(user: Option<Login>) -> Option<String> {
    user.and_then(|user| user.login)
        .filter(|login| !login.is_empty())
}

fn label_names(labels: Option<Vec<Label>>) -> Vec<String> {
    labels
        .unwrap_or_default()
        .into_iter()
        .filter_map(|label| match label {
            Label::Text(name) => Some(name),
            Label::Named { name } => name,
        })
        .filter(|name| !name.is_empty())
        .collect()
}
