use std::cell::RefCell;
use std::collections::HashMap;

use serde_json::{Map, Value, json};
use url::Url;

use crate::adf::adf_to_text;
use crate::api::{JiraApiClient, JiraConfig, SearchOptions, is_truthy};
use crate::error::JiraError;
use crate::intake::{
    SiteUrl, TransitionTarget, current_status_matches, is_issue_key, is_uuid, resolve_transition,
    to_intake_issue,
};
use crate::jql::{JqlScope, build_intake_jql, unfiltered_scopes};
use crate::transport::JiraTransport;

const ISSUE_COMMENTS_MAX_PAGES: u64 = 20;
const PROJECT_SEARCH_MAX_PAGES: u64 = 50;

pub fn deployment_connection() -> Value {
    json!({ "type": "oauth", "accessToken": "deployment-global" })
}

pub trait ProjectsDomain {
    fn ensure_ready(&self) -> Result<(), String>;
    fn get_org_id(&self, project_id: &str) -> Result<Option<String>, String>;
}

pub trait AuthSeam {
    fn enabled(&self) -> bool;
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IntegrationConfig {
    pub base_url: String,
    pub api_base_url: Option<String>,
    pub email: String,
    pub api_token: Option<String>,
    pub access_token: Option<String>,
    pub project_id: Option<String>,
}

struct IssuePage {
    issues: Vec<Map<String, Value>>,
    next_cursor: Value,
}

pub struct JiraIntegration<T> {
    site: SiteUrl,
    email: String,
    api: JiraApiClient<T>,
    projects: Option<Box<dyn ProjectsDomain>>,
    auth: Option<Box<dyn AuthSeam>>,
    org_id_by_resource: RefCell<HashMap<String, Option<String>>>,
}

impl<T: JiraTransport> JiraIntegration<T> {
    pub fn new(config: IntegrationConfig, transport: T) -> Result<Self, JiraError> {
        let site = normalize_site_base_url(&config.base_url)?;
        let api = JiraApiClient::new(
            JiraConfig {
                base_url: Some(
                    config
                        .api_base_url
                        .unwrap_or_else(|| config.base_url.clone()),
                ),
                access_token: config.access_token,
                project_id: config.project_id,
                email: Some(config.email.clone()),
                api_token: config.api_token,
            },
            transport,
        )?;
        Ok(Self {
            site,
            email: config.email,
            api,
            projects: None,
            auth: None,
            org_id_by_resource: RefCell::new(HashMap::new()),
        })
    }

    pub fn initialize(
        &mut self,
        projects: Box<dyn ProjectsDomain>,
        auth: Option<Box<dyn AuthSeam>>,
    ) {
        self.projects = Some(projects);
        self.auth = auth;
    }

    pub fn auth_enabled(&self) -> bool {
        self.auth.as_ref().is_some_and(|auth| auth.enabled())
    }

    pub fn base_url(&self) -> &str {
        &self.site.origin
    }

    pub fn resolve_org_id(&self, resource_id: &str) -> Option<String> {
        let cached = self.org_id_by_resource.borrow().get(resource_id).cloned();
        if let Some(cached) = cached {
            return cached;
        }
        if !is_uuid(resource_id) {
            self.org_id_by_resource
                .borrow_mut()
                .insert(resource_id.to_owned(), None);
            return None;
        }
        let projects = self.projects.as_deref()?;
        if projects.ensure_ready().is_err() {
            return None;
        }
        let org_id = projects.get_org_id(resource_id).ok()?;
        self.org_id_by_resource
            .borrow_mut()
            .insert(resource_id.to_owned(), org_id.clone());
        org_id
    }

    pub fn clear_caches(&self) {
        self.org_id_by_resource.borrow_mut().clear();
    }

    pub fn dispatch_for_source(external_type: &str, external_id: &str) -> Option<Value> {
        (external_type == "issue")
            .then(|| json!({ "connection": deployment_connection(), "issueId": external_id }))
    }

    pub fn list_sources(&self) -> Result<Vec<Value>, JiraError> {
        let mut sources = Vec::new();
        let mut start_at = 0u64;
        for _ in 0..PROJECT_SEARCH_MAX_PAGES {
            let page = self.api.list_projects(Some(start_at))?;
            let values = page
                .get("values")
                .and_then(Value::as_array)
                .ok_or_else(|| {
                    JiraError::Malformed(
                        "Jira project search response has no values array".to_owned(),
                    )
                })?;
            sources.extend(values.iter().map(project_source));
            if page.get("isLast").is_some_and(is_truthy) || values.is_empty() {
                break;
            }
            start_at += values.len() as u64;
        }
        Ok(sources)
    }

    pub fn list_items(
        &self,
        source_ids: &[String],
        cursor: Option<&str>,
    ) -> Result<Value, JiraError> {
        if source_ids.is_empty() {
            return Ok(json!({ "items": [], "nextCursor": null }));
        }
        let scopes = unfiltered_scopes(source_ids);
        let page = self.list_active_issues(cursor, Some(scopes.as_slice()), None)?;
        let items: Vec<Value> = page.issues.iter().map(poll_row).collect();
        Ok(json!({ "items": items, "nextCursor": page.next_cursor }))
    }

    pub fn list_issues(
        &self,
        cursor: Option<&str>,
        source_ids: Option<&[String]>,
        labels: Option<&[String]>,
    ) -> Result<Value, JiraError> {
        let scopes = source_ids.map(unfiltered_scopes);
        let page = self.list_active_issues(cursor, scopes.as_deref(), labels)?;
        let issues: Vec<Value> = page.issues.into_iter().map(Value::Object).collect();
        Ok(json!({ "issues": issues, "nextCursor": page.next_cursor }))
    }

    pub fn get_issue(&self, issue_id: &str) -> Result<Option<Value>, JiraError> {
        let issue = match self.api.get_issue(issue_id) {
            Ok(issue) => issue,
            Err(err) if is_not_found(&err) => return Ok(None),
            Err(err) => return Err(err),
        };
        let key = value_text(&issue["key"]);
        let (comments, total) = self.list_all_comments(&key)?;
        let mut out = self.to_intake(&issue);
        match total {
            Some(total) => out.insert("commentCount".to_owned(), total),
            None => out.remove("commentCount"),
        };
        let description = issue
            .pointer("/fields/description")
            .filter(|d| is_truthy(d));
        let description = match description.map(adf_to_text) {
            Some(text) if !text.is_empty() => json!(text),
            _ => Value::Null,
        };
        out.insert("description".to_owned(), description);
        let comments: Vec<Value> = comments.iter().map(comment_view).collect();
        out.insert("comments".to_owned(), Value::Array(comments));
        Ok(Some(Value::Object(out)))
    }

    pub fn create_comment(&self, issue_id: &str, body: &str) -> Result<Option<Value>, JiraError> {
        let key = if is_issue_key(issue_id) {
            issue_id.to_owned()
        } else {
            match self.api.get_issue(issue_id) {
                Ok(issue) => value_text(&issue["key"]),
                Err(err) if is_not_found(&err) => return Ok(None),
                Err(err) => return Err(err),
            }
        };
        let comment = match self.api.create_comment(&key, body) {
            Ok(comment) => comment,
            Err(err) if is_not_found(&err) => return Ok(None),
            Err(err) => return Err(err),
        };
        let id = comment.get("id").cloned().unwrap_or(Value::Null);
        let url = format!(
            "{}/browse/{key}?focusedCommentId={}",
            self.site.origin,
            value_text(&id)
        );
        Ok(Some(json!({ "id": id, "url": url })))
    }

    pub fn update_issue(
        &self,
        issue_id: &str,
        target: &TransitionTarget,
    ) -> Result<Option<Value>, JiraError> {
        let issue = match self.api.get_issue(issue_id) {
            Ok(issue) => issue,
            Err(err) if is_not_found(&err) => return Ok(None),
            Err(err) => return Err(err),
        };
        if current_status_matches(&issue, target) {
            return Ok(Some(Value::Object(self.to_intake(&issue))));
        }
        let key = value_text(&issue["key"]);
        let transitions = self.api.list_transitions(&key)?;
        let Some(transition) = resolve_transition(&transitions, target) else {
            return Ok(None);
        };
        self.api
            .apply_transition(&key, &value_text(&transition["id"]))?;
        let fresh = self.api.get_issue(&key)?;
        Ok(Some(Value::Object(self.to_intake(&fresh))))
    }

    pub fn diagnostics(&self) -> Value {
        json!({
            "configured": true,
            "site": self.site.host,
            "email": mask_email(&self.email),
        })
    }

    fn list_active_issues(
        &self,
        cursor: Option<&str>,
        scopes: Option<&[JqlScope]>,
        labels: Option<&[String]>,
    ) -> Result<IssuePage, JiraError> {
        let Some(jql) = build_intake_jql(scopes, labels) else {
            return Ok(IssuePage {
                issues: Vec::new(),
                next_cursor: Value::Null,
            });
        };
        let page = self.api.search_issues(&SearchOptions {
            jql,
            fields: None,
            max_results: None,
            next_page_token: cursor.filter(|c| !c.is_empty()).map(str::to_owned),
        })?;
        let raw = page
            .get("issues")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                JiraError::Malformed("Jira search response has no issues array".to_owned())
            })?;
        let issues = raw
            .iter()
            .map(|issue| {
                let mut intake = self.to_intake(issue);
                let project_id = issue
                    .pointer("/fields/project/id")
                    .filter(|id| !id.is_null());
                intake.insert(
                    "sourceId".to_owned(),
                    project_id.cloned().unwrap_or_else(|| json!("")),
                );
                intake
            })
            .collect();
        Ok(IssuePage {
            issues,
            next_cursor: page.get("nextPageToken").cloned().unwrap_or(Value::Null),
        })
    }

    fn list_all_comments(&self, key: &str) -> Result<(Vec<Value>, Option<Value>), JiraError> {
        let mut comments: Vec<Value> = Vec::new();
        let mut total: Option<Value> = None;
        for _ in 0..ISSUE_COMMENTS_MAX_PAGES {
            let start_at = comments.len() as u64;
            let result = self.api.list_comments(key, Some(start_at))?;
            let page = result
                .get("comments")
                .and_then(Value::as_array)
                .ok_or_else(|| {
                    JiraError::Malformed("Jira comments response has no comments array".to_owned())
                })?;
            comments.extend(page.iter().cloned());
            total = result.get("total").cloned();
            if page.is_empty() || len_at_least(comments.len(), total.as_ref()) {
                break;
            }
        }
        Ok((comments, total))
    }

    fn to_intake(&self, issue: &Value) -> Map<String, Value> {
        let mut intake = to_intake_issue(issue, &self.site);
        let project_id = issue
            .pointer("/fields/project/id")
            .cloned()
            .unwrap_or(Value::Null);
        intake.insert("sourceId".to_owned(), project_id);
        intake
    }
}

fn normalize_site_base_url(base_url: &str) -> Result<SiteUrl, JiraError> {
    let parsed = Url::parse(base_url).map_err(|_| {
        JiraError::Config(format!(
            "JiraIntegration baseUrl is not an absolute URL: \"{base_url}\"."
        ))
    })?;
    if parsed.scheme() != "http" && parsed.scheme() != "https" {
        return Err(JiraError::Config(format!(
            "JiraIntegration baseUrl must be an http(s) URL: \"{base_url}\"."
        )));
    }
    let host = parsed.host_str().unwrap_or_default();
    let host = match parsed.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_owned(),
    };
    Ok(SiteUrl {
        origin: base_url.trim_end_matches('/').to_owned(),
        host,
    })
}

fn project_source(project: &Value) -> Value {
    let mut source = Map::new();
    copy_present(project, "id", &mut source, "id");
    copy_present(project, "name", &mut source, "name");
    source.insert("type".to_owned(), json!("project"));
    let mut metadata = Map::new();
    copy_present(project, "key", &mut metadata, "key");
    source.insert("metadata".to_owned(), Value::Object(metadata));
    Value::Object(source)
}

fn copy_present(from: &Value, key: &str, into: &mut Map<String, Value>, target: &str) {
    if let Some(value) = from.get(key) {
        into.insert(target.to_owned(), value.clone());
    }
}

fn poll_row(issue: &Map<String, Value>) -> Value {
    let field = |name: &str| issue.get(name).cloned().unwrap_or(Value::Null);
    let identifier = field("identifier");
    let state = field("state");
    let mut row = Map::new();
    row.insert(
        "source".to_owned(),
        json!({ "type": "issue", "externalId": identifier, "url": field("url") }),
    );
    row.insert("sourceId".to_owned(), field("sourceId"));
    row.insert(
        "title".to_owned(),
        json!(format!(
            "{}: {}",
            value_text(&identifier),
            value_text(&field("title"))
        )),
    );
    if !state.is_null() {
        row.insert("status".to_owned(), state.clone());
    }
    row.insert("labels".to_owned(), field("labels"));
    row.insert("assignee".to_owned(), field("assignee"));
    row.insert("createdAt".to_owned(), field("createdAt"));
    row.insert("updatedAt".to_owned(), field("updatedAt"));
    row.insert(
        "metadata".to_owned(),
        json!({
            "identifier": identifier,
            "issueRef": identifier,
            "state": state,
            "stateType": field("stateType"),
            "priority": field("priority"),
            "project": field("source"),
            "assignee": field("assignee"),
            "assignees": [],
            "creator": field("author"),
            "author": field("author"),
            "labels": field("labels"),
            "createdAt": field("createdAt"),
            "updatedAt": field("updatedAt"),
        }),
    );
    Value::Object(row)
}

fn comment_view(comment: &Value) -> Value {
    json!({
        "author": comment.pointer("/author/displayName").cloned().unwrap_or(Value::Null),
        "body": adf_to_text(comment.get("body").unwrap_or(&Value::Null)),
        "createdAt": comment.get("created").cloned().unwrap_or(Value::Null),
    })
}

fn len_at_least(len: usize, total: Option<&Value>) -> bool {
    match total {
        None => false,
        Some(value) => match value.as_f64() {
            Some(number) => len as f64 >= number,
            None => value.is_null(),
        },
    }
}

fn mask_email(email: &str) -> String {
    match email.find('@') {
        Some(at) if at > 0 => {
            let first = email.chars().next().unwrap_or_default();
            format!("{first}***{}", &email[at..])
        }
        _ => "***".to_owned(),
    }
}

fn value_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

fn is_not_found(err: &JiraError) -> bool {
    matches!(err, JiraError::Api(api) if api.status == 404)
}
