//! Port of `integrations/jira/api.js`: the Jira Cloud REST client.
//!
//! Auth is either a bearer token (with an optional project header) or Basic
//! email + API token (refused over plain http unless loopback). Responses are
//! returned as JSON values; typed issue shapes belong to the intake layer.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Value, json};
use url::Url;

use crate::adf::text_to_adf;
use crate::error::{JiraApiError, JiraError};
use crate::transport::{JiraTransport, RawResponse, Request};

/// Per-request timeout the JS client applies through `AbortSignal.timeout`.
pub const TIMEOUT_MS: u64 = 15_000;
pub const ISSUES_PAGE_SIZE: u64 = 30;
pub const COMMENTS_PAGE_SIZE: u64 = 50;
pub const PROJECTS_PAGE_SIZE: u64 = 50;
/// Fields requested from issue reads; `search/jql` returns ids only without them.
pub const ISSUE_FIELDS: [&str; 11] = [
    "summary",
    "description",
    "status",
    "assignee",
    "reporter",
    "labels",
    "priority",
    "issuetype",
    "project",
    "created",
    "updated",
];
const LOOPBACK_HOSTS: [&str; 4] = ["localhost", "127.0.0.1", "[::1]", "::1"];
const JSON_ACCEPT: &str = "application/json";

/// Client configuration. `None` and `Some("")` both count as absent for the
/// required fields; `access_token: Some(..)` selects bearer auth.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct JiraConfig {
    pub base_url: Option<String>,
    pub access_token: Option<String>,
    pub project_id: Option<String>,
    pub email: Option<String>,
    pub api_token: Option<String>,
}

/// Options for one `search/jql` page.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SearchOptions {
    pub jql: String,
    pub fields: Option<Vec<String>>,
    pub max_results: Option<u64>,
    pub next_page_token: Option<String>,
}

pub struct JiraApiClient<T> {
    base_url: String,
    authorization: String,
    project_id: Option<String>,
    transport: T,
}

fn config_error(message: &str) -> JiraError {
    JiraError::Config(message.to_owned())
}

fn present(value: &Option<String>) -> Option<&str> {
    value.as_deref().filter(|v| !v.is_empty())
}

impl<T: JiraTransport> JiraApiClient<T> {
    pub fn new(config: JiraConfig, transport: T) -> Result<Self, JiraError> {
        let base = present(&config.base_url)
            .ok_or_else(|| config_error("JiraApiClient is missing required config: baseUrl."))?
            .to_owned();
        let parsed = Url::parse(&base).map_err(|_| {
            config_error(&format!(
                "JiraApiClient baseUrl is not an absolute URL: \"{base}\"."
            ))
        })?;
        if parsed.scheme() != "https" && parsed.scheme() != "http" {
            return Err(config_error(&format!(
                "JiraApiClient baseUrl must be an http(s) URL: \"{base}\"."
            )));
        }
        let (authorization, project_id) = match config.access_token {
            Some(token) => {
                if token.is_empty() {
                    return Err(config_error(
                        "JiraApiClient is missing required config: accessToken.",
                    ));
                }
                let project_id = config
                    .project_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|p| !p.is_empty())
                    .map(str::to_owned);
                (format!("Bearer {token}"), project_id)
            }
            None => {
                let (email, token) = match (present(&config.email), present(&config.api_token)) {
                    (Some(email), Some(token)) => (email, token),
                    (email, token) => {
                        let mut missing = Vec::new();
                        if email.is_none() {
                            missing.push("email");
                        }
                        if token.is_none() {
                            missing.push("apiToken");
                        }
                        return Err(config_error(&format!(
                            "JiraApiClient is missing required config: {}.",
                            missing.join(", ")
                        )));
                    }
                };
                let loopback = parsed
                    .host_str()
                    .is_some_and(|host| LOOPBACK_HOSTS.contains(&host));
                if parsed.scheme() == "http" && !loopback {
                    return Err(config_error(
                        "JiraApiClient baseUrl must use https when Basic credentials are configured.",
                    ));
                }
                let encoded = STANDARD.encode(format!("{email}:{token}"));
                (format!("Basic {encoded}"), None)
            }
        };
        Ok(Self {
            base_url: base.trim_end_matches('/').to_owned(),
            authorization,
            project_id,
            transport,
        })
    }

    /// Normalized API base URL (no trailing slash).
    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    fn request(
        &self,
        method: &'static str,
        path: &str,
        query: &[(&str, String)],
        body: Option<Value>,
    ) -> Result<Value, JiraError> {
        let mut url = Url::parse(&format!("{}{path}", self.base_url))
            .map_err(|e| JiraError::Transport(e.to_string()))?;
        if !query.is_empty() {
            let mut pairs = url.query_pairs_mut();
            for (key, value) in query {
                pairs.append_pair(key, value);
            }
        }
        let mut extra_headers = Vec::new();
        if let Some(project) = &self.project_id {
            extra_headers.push(("x-mastra-project-id", project.clone()));
        }
        if body.is_some() {
            extra_headers.push(("content-type", "application/json".to_owned()));
        }
        let request = Request {
            method,
            url: url.to_string(),
            authorization: self.authorization.clone(),
            accept: JSON_ACCEPT,
            extra_headers,
            body,
            timeout_ms: TIMEOUT_MS,
        };
        let response = self
            .transport
            .send(&request)
            .map_err(JiraError::Transport)?;
        read_response(response)
    }

    pub fn get_server_info(&self) -> Result<Value, JiraError> {
        self.request("GET", "/rest/api/3/serverInfo", &[], None)
    }

    /// One page of the site's projects (Settings intake-source picker).
    pub fn list_projects(&self, start_at: Option<u64>) -> Result<Value, JiraError> {
        self.request(
            "GET",
            "/rest/api/3/project/search",
            &[
                ("startAt", start_at.unwrap_or(0).to_string()),
                ("maxResults", PROJECTS_PAGE_SIZE.to_string()),
            ],
            None,
        )
    }

    /// One page of a JQL search with explicitly requested fields.
    pub fn search_issues(&self, options: &SearchOptions) -> Result<Value, JiraError> {
        let fields: Vec<String> = match &options.fields {
            Some(fields) => fields.clone(),
            None => ISSUE_FIELDS.iter().map(|f| (*f).to_owned()).collect(),
        };
        let mut body = json!({
            "jql": options.jql,
            "fields": fields,
            "maxResults": options.max_results.unwrap_or(ISSUES_PAGE_SIZE),
        });
        if let Some(token) = options.next_page_token.as_deref().filter(|t| !t.is_empty()) {
            body["nextPageToken"] = json!(token);
        }
        self.request("POST", "/rest/api/3/search/jql", &[], Some(body))
    }

    /// Full issue detail by key (`ENG-42`) or id.
    pub fn get_issue(&self, key_or_id: &str) -> Result<Value, JiraError> {
        self.request(
            "GET",
            &issue_path(key_or_id, ""),
            &[("fields", ISSUE_FIELDS.join(","))],
            None,
        )
    }

    /// One page of an issue's comments (oldest first, Jira default order).
    pub fn list_comments(
        &self,
        key_or_id: &str,
        start_at: Option<u64>,
    ) -> Result<Value, JiraError> {
        self.request(
            "GET",
            &issue_path(key_or_id, "/comment"),
            &[
                ("startAt", start_at.unwrap_or(0).to_string()),
                ("maxResults", COMMENTS_PAGE_SIZE.to_string()),
            ],
            None,
        )
    }

    /// Post a plain-text comment (wrapped into a minimal ADF document).
    pub fn create_comment(&self, key_or_id: &str, body: &str) -> Result<Value, JiraError> {
        self.request(
            "POST",
            &issue_path(key_or_id, "/comment"),
            &[],
            Some(json!({ "body": text_to_adf(body) })),
        )
    }

    /// Transitions currently legal for the issue (workflow-dependent).
    pub fn list_transitions(&self, key_or_id: &str) -> Result<Vec<Value>, JiraError> {
        let response = self.request("GET", &issue_path(key_or_id, "/transitions"), &[], None)?;
        if response.is_null() {
            return Err(JiraError::Malformed(
                "Jira transitions response is empty".to_owned(),
            ));
        }
        match response.get("transitions") {
            None | Some(Value::Null) => Ok(Vec::new()),
            Some(Value::Array(items)) => Ok(items.clone()),
            Some(_) => Err(JiraError::Malformed(
                "Jira transitions field is not an array".to_owned(),
            )),
        }
    }

    /// Apply a transition by id (Jira responds 204 on success).
    pub fn apply_transition(&self, key_or_id: &str, transition_id: &str) -> Result<(), JiraError> {
        self.request(
            "POST",
            &issue_path(key_or_id, "/transitions"),
            &[],
            Some(json!({ "transition": { "id": transition_id } })),
        )
        .map(|_| ())
    }
}

fn issue_path(key_or_id: &str, suffix: &str) -> String {
    format!(
        "/rest/api/3/issue/{}{suffix}",
        encode_uri_component(key_or_id)
    )
}

/// Mirrors JS `encodeURIComponent`.
fn encode_uri_component(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for byte in raw.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// Non-2xx responses become `JiraApiError`; 204 is `null`; other 2xx bodies are JSON.
fn read_response(response: RawResponse) -> Result<Value, JiraError> {
    let status = response.status;
    if !(200..300).contains(&status) {
        let message = match error_detail(&response.body) {
            Some(detail) => format!("Jira API request failed ({status}): {detail}"),
            None => format!("Jira API request failed ({status})"),
        };
        let code = if status == 401 || status == 403 {
            "jira_auth_failed"
        } else {
            "jira_request_failed"
        };
        return Err(JiraError::Api(JiraApiError {
            message,
            status,
            code,
        }));
    }
    if status == 204 {
        return Ok(Value::Null);
    }
    serde_json::from_str(&response.body).map_err(|e| JiraError::Malformed(e.to_string()))
}

/// First usable Jira error detail: `errorMessages[0]`, the first `errors`
/// value, `detail`, `error`, `title`. Nullish values are skipped; the first
/// non-nullish value is used only when truthy. Non-JSON bodies have none.
fn error_detail(body: &str) -> Option<String> {
    let parsed: Value = serde_json::from_str(body).ok()?;
    let object = parsed.as_object()?;
    let first_message = object
        .get("errorMessages")
        .and_then(Value::as_array)
        .and_then(|items| items.first());
    let first_error = object
        .get("errors")
        .and_then(Value::as_object)
        .and_then(|fields| fields.values().next());
    [
        first_message,
        first_error,
        object.get("detail"),
        object.get("error"),
        object.get("title"),
    ]
    .into_iter()
    .flatten()
    .find(|value| !value.is_null())
    .filter(|value| is_truthy(value))
    .map(js_string)
}

pub(crate) fn is_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|n| n != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

/// Approximates JS template-literal conversion for JSON values.
fn js_string(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::Bool(flag) => flag.to_string(),
        Value::Number(number) => number.to_string(),
        Value::String(text) => text.clone(),
        Value::Array(items) => items
            .iter()
            .map(|item| {
                if item.is_null() {
                    String::new()
                } else {
                    js_string(item)
                }
            })
            .collect::<Vec<_>>()
            .join(","),
        Value::Object(_) => "[object Object]".to_owned(),
    }
}
