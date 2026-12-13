use rig_reqwest::reqwest;
use std::time::Duration;

use factory_github::js::js_number_string;
use mastra_contracts::gitlab_api_issue_normalization::normalize_issue;
use mastra_contracts::gitlab_page_cursor::{decode_page_cursor, encode_page_cursor};
use mastra_contracts::gitlab_reference::{
    SourceReference, decode_source_id, encode_canonical_source_id, encode_issue_reference,
    normalize_gitlab_host,
};
use serde_json::{Map, Value, json};
use url::Url;

use super::{Page, ordered};

const PROJECTS_PAGE_SIZE: usize = 100;
const ISSUES_PAGE_SIZE: usize = 30;

struct GitLab {
    client: reqwest::Client,
    base_url: String,
    token: String,
}

enum GitLabRead {
    Ok(Option<Value>),
    Conflict,
}

impl GitLab {
    fn get(&self, path: &str) -> Result<Option<Value>, String> {
        match self.read(path)? {
            GitLabRead::Ok(value) => Ok(value),
            GitLabRead::Conflict => Err("GitLab API request failed (409)".to_owned()),
        }
    }

    fn read(&self, path: &str) -> Result<GitLabRead, String> {
        let client = self.client.clone();
        let url = format!("{}{path}", self.base_url);
        let token = self.token.clone();
        block_on(async move {
            let response = client
                .get(&url)
                .header("accept", "application/json")
                .header("private-token", &token)
                .send()
                .await
                .map_err(|error| error.to_string())?;
            let status = response.status().as_u16();
            let body = response.text().await.map_err(|error| error.to_string())?;
            if status == 409 {
                return Ok(GitLabRead::Conflict);
            }
            if !(200..300).contains(&status) {
                let message = extract_error(&body, status);
                return Err(redact(&message, &token));
            }
            if status == 204 {
                return Ok(GitLabRead::Ok(None));
            }
            serde_json::from_str(&body)
                .map(GitLabRead::Ok)
                .map_err(|error| error.to_string())
        })
    }
}

fn extract_error(body: &str, status: u16) -> String {
    if let Ok(Value::Object(fields)) = serde_json::from_str::<Value>(body) {
        for key in ["message", "error"] {
            if let Some(Value::String(text)) = fields.get(key)
                && !text.is_empty()
            {
                return text.clone();
            }
        }
    }
    format!("GitLab API request failed ({status})")
}

fn client() -> Result<(GitLab, String), String> {
    let base_url =
        std::env::var("GITLAB_BASE_URL").unwrap_or_else(|_| "https://gitlab.com".to_owned());
    let access_token = std::env::var("GITLAB_ACCESS_TOKEN").unwrap_or_default();
    let url = Url::parse(&base_url).map_err(|_| "Invalid GitLab base URL".to_owned())?;
    let label = url
        .host_str()
        .map(|host| match url.port() {
            Some(port) => format!("{host}:{port}"),
            None => host.to_owned(),
        })
        .unwrap_or_default();
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .build()
        .map_err(|error| error.to_string())?;
    Ok((
        GitLab {
            client,
            base_url: base_url.trim_end_matches('/').to_owned(),
            token: access_token.trim().to_owned(),
        },
        normalize_gitlab_host(&label),
    ))
}

fn block_on<F: Future>(future: F) -> F::Output {
    tokio::task::block_in_place(|| tokio::runtime::Handle::current().block_on(future))
}

pub(super) async fn list_sources() -> Result<Vec<Map<String, Value>>, String> {
    let (client, host) = client()?;
    let mut sources: Vec<Map<String, Value>> = Vec::new();
    let mut page: i64 = 1;
    loop {
        let projects = match client.read(&format!(
            "/api/v4/projects?membership=true&simple=true&with_issues_enabled=true&min_access_level=20&order_by=last_activity_at&sort=desc&page={page}&per_page={PROJECTS_PAGE_SIZE}"
        ))? {
            GitLabRead::Ok(Some(Value::Array(projects))) => projects,
            GitLabRead::Conflict => break,
            _ => return Err("Cannot read properties of undefined (reading 'map')".to_owned()),
        };
        for project in &projects {
            let project_id = js_to_string(project.get("id"));
            let path = js_to_string(project.get("path_with_namespace"));
            let source_id = encode_canonical_source_id(&host, &project_id);
            if sources.iter().any(|source| source["id"] == source_id) {
                continue;
            }
            sources.push(ordered(&[
                ("id", Value::String(source_id)),
                ("name", Value::String(path.clone())),
                ("type", json!("project")),
                (
                    "metadata",
                    Value::Object(ordered(&[
                        ("projectId", Value::String(project_id)),
                        ("projectPath", Value::String(path)),
                        (
                            "defaultBranch",
                            project
                                .get("default_branch")
                                .cloned()
                                .unwrap_or(Value::Null),
                        ),
                        ("connectionId", json!("direct")),
                        ("accountLabel", Value::String(host.clone())),
                        (
                            "url",
                            project.get("web_url").cloned().unwrap_or(Value::Null),
                        ),
                    ])),
                ),
            ]));
        }
        if projects.len() < PROJECTS_PAGE_SIZE {
            break;
        }
        page += 1;
    }
    Ok(sources)
}

fn js_to_string(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Number(number)) => js_number_string(number.as_f64().unwrap_or(f64::NAN)),
        Some(Value::Null) | None => "null".to_owned(),
        Some(Value::Bool(flag)) => flag.to_string(),
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| match item {
                Value::Null => String::new(),
                other => js_to_string(Some(other)),
            })
            .collect::<Vec<_>>()
            .join(","),
        Some(Value::Object(_)) => "[object Object]".to_owned(),
    }
}

pub(super) async fn list_items(source_ids: &[Value], cursor: Option<&str>) -> Result<Page, String> {
    let sources: Vec<SourceReference> = source_ids
        .iter()
        .filter_map(|source_id| source_id.as_str().and_then(decode_source_id))
        .collect();
    if sources.is_empty() {
        return empty_page();
    }
    let Some(current) = decode_page_cursor(cursor) else {
        return empty_page();
    };
    let source_index = current.source as usize;
    if source_index >= sources.len() {
        return empty_page();
    }
    let (client, host) = client()?;
    let source = &sources[source_index];
    if source
        .connection_id
        .as_deref()
        .is_some_and(|connection| connection != "direct")
    {
        return Err("GitLab connection is unavailable.".to_owned());
    }
    let project_path = match &source.project_path {
        Some(path) => path.clone(),
        None => client
            .get(&format!(
                "/api/v4/projects/{}",
                project_path_segment(&source.project_id)
            ))
            .map_err(|message| redact(&message, &client.token))?
            .and_then(|project| {
                project
                    .get("path_with_namespace")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
            .ok_or_else(|| "404 Project Not Found".to_owned())?,
    };
    let page = if current.page > 0.0 {
        current.page as i64
    } else {
        1
    };
    let issues = client
        .get(&format!(
            "/api/v4/projects/{}/issues?state=opened&scope=all&order_by=updated_at&sort=desc&page={page}&per_page={ISSUES_PAGE_SIZE}&with_labels_details=true",
            project_path_segment(&source.project_id)
        ))
        .map_err(|message| redact(&message, &client.token))?
        .and_then(|value| match value {
            Value::Array(items) => Some(items),
            _ => None,
        })
        .ok_or_else(|| "GitLab issues response is not an array".to_owned())?;
    let issues: Vec<Map<String, Value>> = issues
        .into_iter()
        .map(normalize_issue)
        .collect::<Result<_, _>>()
        .map_err(str::to_owned)?;
    let next_cursor = if issues.len() == ISSUES_PAGE_SIZE {
        Some(cursor_token(source_index, page + 1))
    } else if source_index + 1 < sources.len() {
        Some(cursor_token(source_index + 1, 1))
    } else {
        None
    };
    let source_id = encode_canonical_source_id(&host, &source.project_id);
    let items = issues
        .iter()
        .map(|issue| {
            issue_item(
                issue,
                &host,
                &source.project_id,
                &project_path,
                &host,
                &source_id,
            )
        })
        .collect();
    Ok(Page { items, next_cursor })
}

pub(super) fn issue_item(
    issue: &Map<String, Value>,
    host: &str,
    project_id: &str,
    project_path: &str,
    label: &str,
    source_id: &str,
) -> Map<String, Value> {
    let iid = js_to_string(issue.get("iid"));
    let external_id = encode_issue_reference(&json!({
        "version": 2,
        "host": host,
        "projectId": project_id,
        "issueIid": issue.get("iid").cloned().unwrap_or(Value::Null),
    }))
    .unwrap_or_default();
    let mut label_colors = Map::new();
    if let Some(Value::Array(details)) = issue.get("labelDetails") {
        for detail in details {
            if let Some(name) = detail.get("name").and_then(Value::as_str) {
                label_colors.insert(
                    name.to_owned(),
                    detail.get("color").cloned().unwrap_or(Value::Null),
                );
            }
        }
    }
    ordered(&[
        (
            "source",
            Value::Object(ordered(&[
                ("type", json!("issue")),
                ("externalId", Value::String(external_id)),
                ("url", issue.get("web_url").cloned().unwrap_or(Value::Null)),
            ])),
        ),
        ("sourceId", Value::String(source_id.to_owned())),
        (
            "title",
            Value::String(format!(
                "{project_path}#{iid}: {}",
                js_to_string(issue.get("title"))
            )),
        ),
        ("status", issue.get("state").cloned().unwrap_or(Value::Null)),
        (
            "labels",
            issue
                .get("labels")
                .cloned()
                .unwrap_or_else(|| Value::Array(Vec::new())),
        ),
        ("assignee", display_name(issue.get("assignee"))),
        (
            "createdAt",
            issue.get("created_at").cloned().unwrap_or(Value::Null),
        ),
        (
            "updatedAt",
            issue.get("updated_at").cloned().unwrap_or(Value::Null),
        ),
        (
            "metadata",
            Value::Object(ordered(&[
                ("identifier", Value::String(format!("{project_path}#{iid}"))),
                ("projectId", Value::String(project_id.to_owned())),
                ("projectPath", Value::String(project_path.to_owned())),
                ("connectionId", json!("direct")),
                ("accountLabel", Value::String(label.to_owned())),
                ("labelColors", Value::Object(label_colors)),
            ])),
        ),
    ])
}

fn empty_page() -> Result<Page, String> {
    Ok(Page {
        items: Vec::new(),
        next_cursor: None,
    })
}

fn project_path_segment(project_id: &str) -> String {
    factory_github::rest::encode_path_segment(project_id)
}

fn redact(text: &str, token: &str) -> String {
    if token.is_empty() {
        return text.to_owned();
    }
    text.replace(token, "[REDACTED]")
}

fn cursor_token(source: usize, page: i64) -> String {
    encode_page_cursor(&json!({"source": source, "page": page}))
}

fn display_name(user: Option<&Value>) -> Value {
    let Some(user) = user else {
        return Value::Null;
    };
    let name = user
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty());
    name.or_else(|| user.get("username").and_then(Value::as_str))
        .map(|text| Value::String(text.to_owned()))
        .unwrap_or(Value::Null)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_name_follows_original() {
        assert_eq!(
            display_name(Some(&json!({"name": "  Git Lab  "}))),
            json!("Git Lab")
        );
        assert_eq!(
            display_name(Some(&json!({"name": "   ", "username": "nameless"}))),
            json!("nameless")
        );
        assert_eq!(display_name(None), Value::Null);
    }
}
