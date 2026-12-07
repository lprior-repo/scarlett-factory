//! Port of `integrations/jira/integration.js` (`JiraIntegration`): constructor
//! config normalization, the deployment-credential intake methods, the org-id
//! cache and diagnostics. Routes, workers, agent tools and rule overrides are
//! not ported here (see rust/MAP.md).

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

/// Hard stop for comment pagination so a misbehaving `total` can't loop forever.
const ISSUE_COMMENTS_MAX_PAGES: u64 = 20;
/// Hard stop for project pagination so a misbehaving `isLast` can't loop forever.
const PROJECT_SEARCH_MAX_PAGES: u64 = 50;

/// The inert connection placeholder the intake contract requires
/// (`DEPLOYMENT_CONNECTION`). Credentials stay on the integration instance.
pub fn deployment_connection() -> Value {
    json!({ "type": "oauth", "accessToken": "deployment-global" })
}

/// The projects domain the host binds through `initialize()`.
pub trait ProjectsDomain {
    /// `ensureReady()`: an error means the domain is not usable yet.
    fn ensure_ready(&self) -> Result<(), String>;
    /// `getById({ id })?.orgId ?? null`: `Ok(None)` when no project row exists.
    fn get_org_id(&self, project_id: &str) -> Result<Option<String>, String>;
}

/// The host auth seam (`auth.enabled()`).
pub trait AuthSeam {
    fn enabled(&self) -> bool;
}

/// Constructor config (`JiraIntegrationConfig`). `api_base_url` overrides the
/// REST base only; `base_url` is the site used for browse links.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IntegrationConfig {
    pub base_url: String,
    pub api_base_url: Option<String>,
    pub email: String,
    pub api_token: Option<String>,
    pub access_token: Option<String>,
    pub project_id: Option<String>,
}

/// One `listActiveIssues` page: intake issues plus Jira's opaque next token.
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
    /// `new JiraIntegration(config)`: normalizes the site URL, then builds the
    /// REST client against `apiBaseUrl ?? baseUrl`.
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

    /// `initialize({ projects, auth })`: bind the host seams before any surface
    /// is used.
    pub fn initialize(
        &mut self,
        projects: Box<dyn ProjectsDomain>,
        auth: Option<Box<dyn AuthSeam>>,
    ) {
        self.projects = Some(projects);
        self.auth = auth;
    }

    /// `authEnabled`: whether the host runs with web auth.
    pub fn auth_enabled(&self) -> bool {
        self.auth.as_ref().is_some_and(|auth| auth.enabled())
    }

    /// Normalized site base URL (no trailing slash, path kept).
    pub fn base_url(&self) -> &str {
        &self.site.origin
    }

    /// `resolveOrgId(resourceId)`. Non-UUIDs and definitive misses are cached;
    /// an unbound domain or a failing store is not.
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

    /// `clearCaches()`: drop the org-id cache.
    pub fn clear_caches(&self) {
        self.org_id_by_resource.borrow_mut().clear();
    }

    /// `#resolveIntakeDispatch` for an issue source; `None` for other types.
    pub fn dispatch_for_source(external_type: &str, external_id: &str) -> Option<Value> {
        (external_type == "issue")
            .then(|| json!({ "connection": deployment_connection(), "issueId": external_id }))
    }

    /// `intake.listSources()`: every project, following `isLast` paging.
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

    /// `intake.listItems({ sourceIds, cursor })`: `{ items, nextCursor }`.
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

    /// `intake.listIssues({ cursor, sourceIds, labels })`: `{ issues, nextCursor }`.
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

    /// `intake.getIssue({ issueId })`: the issue with its full comment history,
    /// or `None` when Jira answers 404.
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

    /// `intake.createComment({ issueId, body })`: `{ id, url }`, or `None` when
    /// the issue does not exist.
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

    /// `intake.updateIssue({ issueId, state })`: the issue in the target state,
    /// or `None` when no legal transition reaches it.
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

    /// Non-secret config snapshot (`diagnostics()`).
    pub fn diagnostics(&self) -> Value {
        json!({
            "configured": true,
            "site": self.site.host,
            "email": mask_email(&self.email),
        })
    }

    /// `#listActiveIssues`: one page of issues not in the Done category.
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

    /// Every comment on the issue, oldest first, bounded by
    /// [`ISSUE_COMMENTS_MAX_PAGES`]. Returns the last `total` as Jira reported it.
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

    /// `#toIntakeIssue`: the intake view of a Jira issue with this site's origin.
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

/// `normalizeSiteBaseUrl`: an absolute http(s) URL, with trailing slashes
/// stripped. No scheme is assumed (unlike the platform `normalizeSiteUrl`).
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

/// `projects` → intake source: `{ id, name, type: "project", metadata: { key } }`.
/// Absent fields are omitted, as the JS object spread would leave them undefined.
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

/// One `listItems` row from an intake issue (`status` omitted when no state).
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

/// One comment as the intake view: `{ author, body, createdAt }`.
fn comment_view(comment: &Value) -> Value {
    json!({
        "author": comment.pointer("/author/displayName").cloned().unwrap_or(Value::Null),
        "body": adf_to_text(comment.get("body").unwrap_or(&Value::Null)),
        "createdAt": comment.get("created").cloned().unwrap_or(Value::Null),
    })
}

/// JS `comments.length >= total`: an absent `total` compares false, a `null`
/// total compares as zero.
fn len_at_least(len: usize, total: Option<&Value>) -> bool {
    match total {
        None => false,
        Some(value) => match value.as_f64() {
            Some(number) => len as f64 >= number,
            None => value.is_null(),
        },
    }
}

/// `maskEmail`: `ops@acme.test` → `o***@acme.test`; anything without a local part is `***`.
fn mask_email(email: &str) -> String {
    match email.find('@') {
        Some(at) if at > 0 => {
            let first = email.chars().next().unwrap_or_default();
            format!("{first}***{}", &email[at..])
        }
        _ => "***".to_owned(),
    }
}

/// JS template-literal text of a JSON value (`null` for null, bare for strings).
fn value_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

fn is_not_found(err: &JiraError) -> bool {
    matches!(err, JiraError::Api(api) if api.status == 404)
}
