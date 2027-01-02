use rig_reqwest::reqwest;
use scarlett_runtime::integration_core::Failure;
#[path = "gitlab-config.rs"]
mod configuration;
pub(in crate::units) use configuration::validated_base_url;
#[path = "gitlab-installation-store.rs"]
mod installation_store;
#[path = "gitlab-issue-read.rs"]
mod issue_read;
#[path = "gitlab-issue-result.rs"]
mod issue_result;
#[path = "gitlab-mr-read.rs"]
mod mr_read;
#[path = "gitlab-mr-actions.rs"]
mod mr_actions;
pub(in crate::units) use mr_actions::handle as handle_merge_request_action;
pub(crate) use mr_actions::ensure_schema as ensure_action_schema;
#[path = "gitlab-mr-result.rs"]
mod mr_result;
#[path = "gitlab-notes.rs"]
mod notes;
#[path = "gitlab-projects.rs"]
mod projects;
#[path = "gitlab-registration.rs"]
mod registration;
#[path = "gitlab-status-result.rs"]
mod result;
#[path = "gitlab-subscriptions-read.rs"]
mod subscriptions_read;
#[path = "gitlab-subscriptions-result.rs"]
mod subscriptions_result;

pub(super) async fn handle_issue(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    request: Request,
) -> Response {
    let head = native_head(&request);
    let response = issue_read::handle(State(original), Extension(storage), request).await;
    if head {
        head_without_body(response)
    } else {
        response
    }
}

pub(super) async fn handle_merge_request(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    request: Request,
) -> Response {
    let head = native_head(&request);
    let response = mr_read::handle(State(original), Extension(storage), request).await;
    if head {
        head_without_body(response)
    } else {
        response
    }
}

pub(super) async fn handle_subscriptions(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    request: Request,
) -> Response {
    let head = native_head(&request);
    let response = subscriptions_read::handle(State(original), Extension(storage), request).await;
    if head {
        head_without_body(response)
    } else {
        response
    }
}

pub(super) use projects::handle as handle_projects;
pub(super) use registration::handle as handle_registration;

fn native_head(request: &Request) -> bool {
    request.method() == Method::HEAD
}

fn head_without_body(response: Response) -> Response {
    let (mut parts, _) = response.into_parts();
    parts.headers.remove(header::CONTENT_LENGTH);
    Response::from_parts(
        parts,
        Body::from_stream(futures_util::stream::empty::<Result<Bytes, Infallible>>()),
    )
}

use std::borrow::Cow;
use std::convert::Infallible;
use std::error::Error;
use std::time::Duration;

use axum::Extension;
use axum::body::{Body, Bytes};
use axum::extract::{Request, State};
use axum::http::{HeaderMap, Method, StatusCode, header};
use axum::response::Response;
use reqwest::header::{ACCEPT, HeaderValue};
use reqwest::{Client, Url};
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio::sync::OnceCell;

use scarlett_core::contracts::{
    gitlab_reference::normalize_gitlab_host, js_json::write_js_value,
    v8_json_diagnostic::json_parse_error,
};

use self::configuration::parse_gitlab_config;
use self::result::{
    StatusResponse, TransportOutcome, extract_error, fetch_failure, fetch_json_text, map_status,
    redact,
};
use super::request_auth::{RequestAuthError, resolve_request_auth};
use super::{
    Original, ProjectReads, factory_js_text, native_json, native_raw_json,
};

const RESPONSE_BYTES: usize = 8 * 1024 * 1024;
const ERROR_BYTES: usize = 64 * 1024;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
const LOCAL: &str = "local";
type ReadResult = Result<Option<Value>, StatusResponse>;

pub(crate) struct DirectGitLab {
    client: Client,
    user_url: Url,
    projects_url: Url,
    #[cfg(target_os = "linux")]
    base_url: Url,
    endpoint_host: String,
    token: HeaderValue,
    oauth: bool,
    oauth_connection_id: Option<uuid::Uuid>,
    current_username: OnceCell<String>,
}

#[cfg(target_os = "linux")]
pub(in crate::units) async fn approved_push(pool: &PgPool, project: &str, link: &str, connection: &str, slug: &str) -> sqlx::Result<bool> {
    let target = mr_read::linked_target(pool, project, link).await?;
    Ok(target.is_some_and(|target| target.connection_id == connection && target.slug == slug
        && mr_read::supported_connection(&target)))
}

impl DirectGitLab {
    #[cfg(target_os = "linux")]
    pub(in crate::units) fn push_workspace(&self, dir: &std::path::Path, oid: &str, slug: &str, branch: &str) -> bool {
        use base64::{Engine as _, engine::general_purpose::STANDARD};
        if slug.len() > 1024 || !slug.contains('/') || !slug.split('/').all(|part| {
            !matches!(part, "" | "." | "..") && part.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.'))
        }) {
            return false;
        }
        let Ok(token) = self.token.to_str() else { return false };
        let mut remote = self.base_url.clone();
        remote.set_query(None);
        remote.set_fragment(None);
        let path = format!("{}/{slug}.git", remote.path().trim_end_matches('/'));
        remote.set_path(&path);
        let encoded = STANDARD.encode(format!("oauth2:{token}"));
        crate::units::github_collaborator::push_exact(dir, oid, remote.as_str(), &encoded, branch)
    }

    pub(crate) fn bind_oauth(mut self, id: uuid::Uuid) -> Self {
        self.oauth_connection_id = Some(id);
        self
    }

    pub(crate) fn oauth_connection_id(&self) -> Option<uuid::Uuid> {
        self.oauth_connection_id
    }

    pub(in crate::units) fn endpoint_host(&self) -> &str {
        &self.endpoint_host
    }

    pub(in crate::units) fn serves(&self, host: &str) -> bool {
        self.endpoint_host == host
    }

    pub(crate) fn new(base_url: &str, access_token: &str) -> Result<Self, Box<dyn Error>> {
        Self::with_auth(base_url, access_token, false)
    }

    pub(crate) fn with_oauth(base_url: &str, access_token: &str) -> Result<Self, Box<dyn Error>> {
        Self::with_auth(base_url, access_token, true)
    }

    fn with_auth(base_url: &str, access_token: &str, oauth: bool) -> Result<Self, Box<dyn Error>> {
        let config = parse_gitlab_config(base_url)
            .ok_or("GitLab requires an HTTPS URL or loopback HTTP URL without credentials, query or fragment")?;
        let access_token = access_token.trim_matches(factory_js_text::is_whitespace);
        if access_token.is_empty()
            || !access_token
                .bytes()
                .all(|byte| (b' '..=b'~').contains(&byte))
        {
            return Err("GitLab requires a nonempty printable ASCII token".into());
        }
        let mut token = HeaderValue::from_str(access_token)?;
        token.set_sensitive(true);
        let client = Client::builder()
            .no_hickory_dns()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .timeout(REQUEST_TIMEOUT)
            .build()?;
        Ok(Self {
            client,
            user_url: config.user_url,
            projects_url: config.projects_url,
            #[cfg(target_os = "linux")]
            base_url: config.base_url,
            endpoint_host: config.endpoint_host,
            token,
            oauth,
            oauth_connection_id: None,
            current_username: OnceCell::new(),
        })
    }

    pub(super) async fn webhook_actor(
        &self,
        host: &str,
        project: &str,
        username: &str,
    ) -> (bool, bool) {
        if normalize_gitlab_host(host) != self.endpoint_host || username.trim().is_empty() {
            return (false, false);
        }
        let (member, current_user) = tokio::join!(
            self.member_access(project, username),
            self.current_username()
        );
        let trusted = member
            .as_ref()
            .map(|access| access.is_some_and(|access_level| access_level >= 30))
            .unwrap_or(false);
        let factory_authored = current_user
            .as_deref()
            .is_some_and(|current| usernames_match(current, username));
        (trusted, factory_authored)
    }

    async fn member_access(&self, project: &str, username: &str) -> Result<Option<i64>, String> {
        tokio::time::timeout(Duration::from_secs(5), self.member_pages(project, username))
            .await
            .map_err(|_| "GitLab member lookup timed out".to_owned())?
    }

    async fn member_pages(&self, project: &str, username: &str) -> Result<Option<i64>, String> {
        for page in 1..=4 {
            let page = page.to_string();
            let query = [("query", username), ("page", page.as_str()), ("per_page", "100")];
            let Some(members) = self.read_project(project, &["members", "all"], &query)
                .await.map_err(StatusResponse::message)?
            else { return Ok(None) };
            let count = members.as_array().ok_or("GitLab members response is not an array")?.len();
            let access = matching_member_access(&members, username);
            if access.is_some() || count < 100 {
                return Ok(access);
            }
        }
        Err("GitLab member lookup exceeded the pagination limit".to_owned())
    }

    async fn work_item(&self, project: &str, merge: bool, iid: u64) -> Option<Value> {
        if merge {
            self.read_project(project, &["merge_requests", &iid.to_string()], &[])
                .await
                .ok()?
        } else {
            issue_read::get_issue(self, project, iid).await.ok()?
        }
    }

    pub(super) async fn webhook_author(
        &self,
        host: &str,
        project: &str,
        kind: &str,
        iid: u64,
    ) -> Option<String> {
        if normalize_gitlab_host(host) != self.endpoint_host
            || !matches!(kind, "issues" | "merge_requests")
        {
            return None;
        }
        let item = self
            .work_item(project, kind == "merge_requests", iid)
            .await?;
        item["author"]["username"]
            .as_str()
            .filter(|name| !name.is_empty())
            .map(str::to_owned)
    }

    async fn current_username(&self) -> Option<String> {
        self.current_username
            .get_or_try_init(|| async { self.read_current_username().await.ok_or(()) })
            .await
            .ok()
            .cloned()
    }

    pub(super) async fn read_current_username(&self) -> Option<String> {
        let (status, body) = self.request(self.user_url.clone()).await.ok()?;
        if !status.is_success() || status == StatusCode::NO_CONTENT {
            return None;
        }
        let user: Value = serde_json::from_slice(&body).ok()?;
        user.get("username")?.as_str().map(str::to_owned)
    }

    pub(super) async fn intake_issues(
        &self,
        source: &scarlett_core::contracts::gitlab_reference::SourceReference,
        page: i64,
        per_page: usize,
    ) -> Result<(&str, String, Vec<Value>), String> {
        issue_read::check_direct_reference(self, source)?;
        let path = match &source.project_path {
            Some(path) => path.clone(),
            None => self
                .read_required_project(&source.project_id, &[], &[])
                .await
                .map_err(StatusResponse::message)?
                .and_then(|project| project["path_with_namespace"].as_str().map(str::to_owned))
                .ok_or("404 Project Not Found")?,
        };
        let issues = self
            .read_required_project(
                &source.project_id,
                &["issues"],
                &[
                    ("state", "opened"),
                    ("scope", "all"),
                    ("order_by", "updated_at"),
                    ("sort", "desc"),
                    ("page", &page.to_string()),
                    ("per_page", &per_page.to_string()),
                    ("with_labels_details", "true"),
                ],
            )
            .await
            .map_err(StatusResponse::message)?;
        let Some(Value::Array(issues)) = issues else {
            return Err("GitLab issues response is not an array".to_owned());
        };
        Ok((&self.endpoint_host, path, issues))
    }

    pub(super) async fn open_merge_requests(
        &self,
        project_id: &str,
        page: u32,
        per_page: usize,
    ) -> Result<Vec<Value>, String> {
        let listed = self
            .read_required_project(
                project_id,
                &["merge_requests"],
                &[
                    ("state", "opened"),
                    ("scope", "all"),
                    ("order_by", "created_at"),
                    ("sort", "asc"),
                    ("page", &page.to_string()),
                    ("per_page", &per_page.to_string()),
                ],
            )
            .await
            .map_err(StatusResponse::message)?;
        let Some(Value::Array(listed)) = listed else {
            return Err("GitLab merge requests response is not an array".to_owned());
        };
        Ok(listed)
    }

    async fn read_project(
        &self,
        project_id: &str,
        segments: &[&str],
        query: &[(&str, &str)],
    ) -> ReadResult {
        self.read_project_resource(project_id, segments, query, true)
            .await
    }

    async fn read_required_project(
        &self,
        project_id: &str,
        segments: &[&str],
        query: &[(&str, &str)],
    ) -> ReadResult {
        self.read_project_resource(project_id, segments, query, false)
            .await
    }

    async fn read_project_resource(
        &self,
        project_id: &str,
        segments: &[&str],
        query: &[(&str, &str)],
        permit_missing: bool,
    ) -> ReadResult {
        let project_id = project_id
            .split_once(':')
            .filter(|(id, path)| {
                !id.is_empty()
                    && id.bytes().all(|byte| byte.is_ascii_digit())
                    && !path.is_empty()
                    && !path.contains(['\n', '\r', '\u{2028}', '\u{2029}'])
            })
            .map_or(project_id, |(id, _)| id);
        let mut url = self.projects_url.clone();
        url.path_segments_mut()
            .map_err(|()| fetch_failure("GitLab project API URL is invalid"))?
            .push(project_id)
            .extend(segments.iter().copied());
        if !query.is_empty() {
            url.query_pairs_mut().extend_pairs(query.iter().copied());
        }
        let token = String::from_utf8_lossy(self.token.as_bytes());
        let (status, body) = self.request(url).await.map_err(fetch_failure)?;
        if status == StatusCode::NOT_FOUND && permit_missing {
            return Ok(None);
        }
        if !status.is_success() {
            let message = redact(extract_error(status, &body), &token);
            return Err(
                if matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN) {
                    auth_failure(&message)
                } else {
                    fetch_failure(message)
                },
            );
        }
        if status == StatusCode::NO_CONTENT {
            return Ok(Some(Value::Null));
        }
        let text = fetch_json_text(&body);
        let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
        serde_json::from_str(text).map(Some).map_err(|_| {
            fetch_failure(redact(
                json_parse_error(text)
                    .unwrap_or_else(|| "GitLab JSON exceeds the supported depth".into()),
                &token,
            ))
        })
    }

    pub(in crate::units) async fn board_merge_request(&self, project: i64, number: i64) -> Result<Value, String> {
        self.read_required_project(&project.to_string(), &["merge_requests", &number.to_string()], &[])
            .await.map_err(StatusResponse::message)?.ok_or_else(|| "Missing merge request".to_owned())
    }

    pub(in crate::units) async fn close_board_issue(&self, project: i64, issue: u64, key: uuid::Uuid) -> Result<(), String> {
        let project = project.to_string();
        let issue = issue.to_string();
        let current = self.read_required_project(&project, &["issues", &issue], &[])
            .await.map_err(StatusResponse::message)?.ok_or_else(|| "Missing issue".to_owned())?;
        if current["iid"].as_u64() != issue.parse().ok() || current["project_id"].as_i64() != project.parse().ok() {
            return Err("Wrong issue".to_owned());
        }
        if current["state"] == "closed" { return Ok(()); }
        let mut url = self.projects_url.clone();
        url.path_segments_mut().map_err(|_| "Invalid project URL")?.extend([project.as_str(), "issues", issue.as_str()]);
        let mut permit = crate::gitlab_pacing::acquire(&self.endpoint_host).await?;
        let mut response = self.authenticate(self.client.put(url)).header("idempotency-key", key.to_string())
            .json(&serde_json::json!({"state_event":"close"})).send().await.map_err(|_| "Issue update unconfirmed")?;
        let status = response.status();
        permit.observe(status.as_u16(), response.headers().get(header::RETRY_AFTER).and_then(|v| v.to_str().ok()));
        if !status.is_success() { return Err("Issue update rejected".to_owned()); }
        let body: Value = serde_json::from_slice(&bounded_body(&mut response).await?).map_err(|_| "Invalid issue response")?;
        if body["state"] != "closed" || body["iid"] != current["iid"] || body["project_id"] != current["project_id"] {
            return Err("Issue closure unconfirmed".to_owned());
        }
        Ok(())
    }

    fn authenticate(&self, request: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        if self.oauth {
            request.bearer_auth(String::from_utf8_lossy(self.token.as_bytes()))
        } else {
            request.header("private-token", self.token.clone())
        }
    }

    async fn request(&self, url: Url) -> Result<(StatusCode, Vec<u8>), &'static str> {
        let mut permit = crate::gitlab_pacing::acquire(&self.endpoint_host).await?;
        let mut response = self
            .authenticate(self.client.get(url).header(ACCEPT, "application/json"))
            .send()
            .await
            .map_err(|error| fetch_message(&error, "fetch failed"))?;
        let status = response.status();
        permit.observe(
            status.as_u16(),
            response
                .headers()
                .get(header::RETRY_AFTER)
                .and_then(|value| value.to_str().ok()),
        );
        if status == StatusCode::NO_CONTENT {
            return Ok((status, Vec::new()));
        }
        let body = match bounded_body(&mut response).await {
            Ok(body) => body,
            Err(_) if !status.is_success() => Vec::new(),
            Err(message) => return Err(message),
        };
        Ok((status, body))
    }
}

impl scarlett_runtime::gitlab::intake_lookup::GitLabIntakePorts for ProjectReads {
    async fn connections_with_repositories(
        &self,
        org: &str,
        project: &str,
    ) -> Result<Vec<Value>, Failure> {
        super::source_control_reads::intake_connections(&self.pool, org, project, "gitlab")
            .await
    }

    async fn resolve_connection(
        &self,
        _external_id: &Value,
        host: &str,
    ) -> Result<String, Failure> {
        Ok(host.to_owned())
    }

    async fn read_work_item(
        &self,
        host: &str,
        project: &Value,
        kind: &str,
        iid: f64,
    ) -> Result<Option<Value>, Failure> {
        let (Some(client), Some(project)) = (
            self.live_gitlab(LOCAL).await.map_err(|cause| Failure(cause.to_string()))?.filter(|c| c.serves(host)),
            project.as_str(),
        ) else {
            return Ok(None);
        };
        if !(1.0..=9_007_199_254_740_991.0).contains(&iid) {
            return Ok(None);
        }
        Ok(client
            .work_item(project, kind == "merge_request", iid as u64)
            .await)
    }

    async fn member_access_level(
        &self,
        host: &str,
        project: &Value,
        username: &Value,
    ) -> Result<Option<f64>, Failure> {
        let (Some(client), Some(project), Some(user)) = (
            self.live_gitlab(LOCAL).await.map_err(|cause| Failure(cause.to_string()))?.filter(|c| c.serves(host)),
            project.as_str(),
            username.as_str(),
        ) else {
            return Ok(None);
        };
        client
            .member_access(project, user)
            .await
            .map(|level| level.map(|level| level as f64))
            .map_err(Failure)
    }
}

fn matching_member_access(members: &Value, username: &str) -> Option<i64> {
    let normalized = username.trim().to_lowercase();
    if normalized.is_empty() {
        return None;
    }
    members.as_array()?.iter().find_map(|member| {
        let candidate = member.get("username")?.as_str()?;
        if candidate.to_lowercase() == normalized
            && member.get("state").and_then(Value::as_str) != Some("blocked")
        {
            member.get("access_level")?.as_i64()
        } else {
            None
        }
    })
}

fn usernames_match(left: &str, right: &str) -> bool {
    left.trim().to_lowercase() == right.trim().to_lowercase()
}

async fn owns_project(pool: &PgPool, id: &str) -> Result<bool, sqlx::Error> {
    if !super::projects::is_uuid(id) {
        return Ok(false);
    }
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM projects WHERE org_id = $1 AND id = $2::uuid)",
    )
    .bind(LOCAL)
    .bind(id)
    .fetch_one(pool)
    .await
}

fn project_allowed(request: &Request, project: uuid::Uuid) -> bool {
    resolve_request_auth(request).is_ok_and(|auth| auth.project_id.is_none_or(|scope| scope == project))
        && request.extensions().get::<crate::units::contract::principal::ApiPrincipal>()
            .is_none_or(|principal| principal.allows_project(project))
}

fn local_project_id(request: &Request) -> Option<Cow<'_, str>> {
    let query = request.uri().query()?;
    let (_, value) =
        form_urlencoded::parse(query.as_bytes()).find(|(key, _)| key == "factoryProjectId")?;
    match value {
        Cow::Borrowed(value) => {
            let value = value.trim_matches(factory_js_text::is_whitespace);
            (!value.is_empty()).then_some(Cow::Borrowed(value))
        }
        Cow::Owned(mut value) => {
            let end = value.trim_end_matches(factory_js_text::is_whitespace).len();
            value.truncate(end);
            let begin = value.len()
                - value
                    .trim_start_matches(factory_js_text::is_whitespace)
                    .len();
            value.drain(..begin);
            (!value.is_empty()).then_some(Cow::Owned(value))
        }
    }
}

fn check_linked_host(target: Option<&str>, endpoint: &str) -> Result<(), String> {
    let Some(target) = target else { return Ok(()) };
    let target = target.trim_matches(factory_js_text::is_whitespace);
    if target == endpoint {
        return Ok(());
    }
    let valid = !target.is_empty()
        && !target.contains(['/', '@'])
        && Url::parse(&format!("https://{target}")).is_ok_and(|url| {
            url.host_str().is_some_and(|host| {
                url.port()
                    .map_or_else(|| host == target, |port| format!("{host}:{port}") == target)
            })
        });
    if valid {
        Err(format!(
            "This repository was linked on {target}, but its GitLab connection now points at {endpoint}. Link it again from the new instance."
        ))
    } else {
        Err("GitLab host is invalid.".to_owned())
    }
}

fn error(status: StatusCode, code: &str) -> StatusResponse {
    StatusResponse {
        status,
        body: json!({"error": code}),
    }
}

fn store_failure(context: &str, store_error: &sqlx::Error) -> StatusResponse {
    tracing::error!("{context} failed: {store_error}");
    let message = match store_error {
        sqlx::Error::Database(database) => database.message().to_owned(),
        other => other.to_string(),
    };
    StatusResponse {
        status: StatusCode::INTERNAL_SERVER_ERROR,
        body: json!({"error": "internal_error", "message": message}),
    }
}

fn auth_failure(message: &str) -> StatusResponse {
    StatusResponse {
        status: StatusCode::CONFLICT,
        body: json!({"error": "gitlab_auth_failed", "message": message}),
    }
}

fn tenant_refusal(request: &Request) -> Option<StatusResponse> {
    match resolve_request_auth(request) {
        Ok(auth) if auth.org_id == LOCAL => None,
        Ok(_) => Some(error(StatusCode::FORBIDDEN, "gitlab_local_connection_required")),
        Err(RequestAuthError::AuthRequired) => Some(StatusResponse {
            status: StatusCode::UNAUTHORIZED,
            body: json!({"error": "unauthorized", "reason": "auth_required"}),
        }),
        Err(RequestAuthError::OrgRequired) => Some(StatusResponse {
            status: StatusCode::FORBIDDEN,
            body: json!({
                "error": "organization_required",
                "message": "GitLab intake requires an organization. Personal accounts cannot use GitLab intake."
            }),
        }),
    }
}

fn path_segment(raw: &str) -> String {
    let mut decoded = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(start) = rest.find('%') {
        let (literal, escaped) = rest.split_at(start);
        decoded.push_str(literal);
        let run = escape_run_len(escaped.as_bytes());
        if run == 0 {
            let (percent, tail) = escaped.split_at(1);
            decoded.push_str(percent);
            rest = tail;
            continue;
        }
        let (run_text, tail) = escaped.split_at(run);
        match decode_escape_run(run_text) {
            Some(text) => decoded.push_str(&text),
            None => decoded.push_str(run_text),
        }
        rest = tail;
    }
    decoded.push_str(rest);
    decoded
}

fn escape_run_len(bytes: &[u8]) -> usize {
    bytes
        .chunks_exact(3)
        .take_while(|&escape| match *escape {
            [b'%', high, low] => hex_digit(high).is_some() && hex_digit(low).is_some(),
            _ => false,
        })
        .count()
        * 3
}

fn decode_escape_run(run: &str) -> Option<String> {
    let bytes = run
        .as_bytes()
        .chunks_exact(3)
        .map(|escape| match *escape {
            [b'%', high, low] => Some((hex_digit(high)? << 4) | hex_digit(low)?),
            _ => None,
        })
        .collect::<Option<Vec<u8>>>()?;
    String::from_utf8(bytes).ok()
}

fn hex_digit(byte: u8) -> Option<u8> {
    char::from(byte)
        .to_digit(16)
        .and_then(|value| u8::try_from(value).ok())
}

fn respond(response: StatusResponse, headers: &HeaderMap) -> Response {
    let mut json = String::new();
    write_js_value(&response.body, &mut json);
    native_raw_json(response.status, json, headers)
}

async fn bounded_body(response: &mut reqwest::Response) -> Result<Vec<u8>, &'static str> {
    let limit = if response.status().is_success() {
        RESPONSE_BYTES
    } else {
        ERROR_BYTES
    };
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|error| fetch_message(&error, "terminated"))?
    {
        if chunk.len() > limit - body.len() {
            return Err("GitLab API response exceeded the body limit");
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

fn fetch_message(error: &reqwest::Error, fallback: &'static str) -> &'static str {
    if error.is_timeout() {
        "The operation was aborted due to timeout"
    } else {
        fallback
    }
}

pub(in crate::units) async fn linked_client(
    storage: &ProjectReads,
    org: &str,
    project: &str,
    host: &str,
    repository: &str,
) -> sqlx::Result<Option<std::sync::Arc<DirectGitLab>>> {
    let rows: Vec<(String, String)> = sqlx::query_as("SELECT DISTINCT c.id::text, i.provider_metadata->>'host'
        FROM factory_project_source_control_connections c
        JOIN factory_project_repositories pr ON pr.connection_id=c.id::text
        JOIN source_control_repositories r ON r.id::text=pr.repository_id AND r.installation_id=c.installation_id
        JOIN source_control_installations i ON i.id::text=c.installation_id AND i.org_id=$1 AND i.integration_id='gitlab'
        WHERE c.factory_project_id=$2 AND c.integration_id='gitlab' AND r.external_id=$3
          AND lower(i.provider_metadata->>'host')=$4 LIMIT 2")
        .bind(org).bind(project).bind(repository).bind(host).fetch_all(&storage.pool).await?;
    let [(connection, _)] = rows.as_slice() else {
        return Ok(None);
    };
    storage.gitlab_for(org, project, connection).await
}

pub(super) async fn handle(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    request: Request,
) -> Response {
    if request.method() != Method::GET {
        return crate::units::route_registry_api::fallback(State(original), request).await;
    }
    if let Some(refusal) = tenant_refusal(&request) {
        return respond(refusal, request.headers());
    }
    let status = match storage.live_gitlab(LOCAL).await {
        Ok(Some(client)) => client,
        Ok(None) => return crate::units::route_registry_api::fallback(State(original), request).await,
        Err(cause) => return respond(store_failure("GitLab credential lookup", &cause), request.headers()),
    };
    let result = status.request(status.user_url.clone()).await;
    let outcome = match &result {
        Ok((status, body)) => TransportOutcome::Response {
            status: *status,
            body,
        },
        Err(message) => TransportOutcome::Failure { message },
    };
    let token = String::from_utf8_lossy(status.token.as_bytes());
    let mapped = map_status(&status.endpoint_host, outcome, &token);
    native_json(mapped.status, mapped.body, request.headers())
}

#[cfg(test)]
mod tests {
    use super::{
        DirectGitLab, ERROR_BYTES, RESPONSE_BYTES, bounded_body, matching_member_access,
        path_segment, reqwest, usernames_match,
    };
    use serde_json::json;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[test]
    fn member_access_matches_exact_unblocked_usernames() {
        let members = json!([
            {"username":"alice","state":"blocked","access_level":50},
            {"username":"alice-smith","state":"active","access_level":50},
            {"username":"ALICE","state":"active","access_level":30}
        ]);
        assert_eq!(matching_member_access(&members, " Alice "), Some(30));
        assert_eq!(matching_member_access(&members, "alice-smith"), Some(50));
        assert_eq!(matching_member_access(&members, "ali"), None);
        assert_eq!(matching_member_access(&members, "   "), None);
    }

    #[tokio::test]
    async fn failed_member_lookup_is_an_error_not_a_miss() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut chunk = [0u8; 1024];
            let mut headers = Vec::new();
            while !headers.windows(4).any(|window| window == b"\r\n\r\n") {
                let read = stream.read(&mut chunk).await.unwrap();
                assert!(read > 0);
                headers.extend_from_slice(&chunk[..read]);
            }
            stream
                .write_all(
                    b"HTTP/1.1 500 Internal Server Error\r\nContent-Type: application/json\r\nContent-Length: 17\r\nConnection: close\r\n\r\n{\"message\":\"boom\"}\r\n",
                )
                .await
                .unwrap();
        });
        let base_url = format!("http://{address}");
        let gitlab = DirectGitLab::new(&base_url, "test-token").unwrap();
        let result = gitlab.member_access("1", "alice").await;
        assert!(result.is_err());
        server.await.unwrap();
    }

    #[test]
    fn current_user_match_trims_and_ignores_case() {
        assert!(usernames_match(" Alice ", "alice"));
        assert!(!usernames_match("alice", "alice-smith"));
    }

    #[tokio::test]
    async fn retry_after_429_prevents_a_second_request() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let hits = Arc::new(AtomicUsize::new(0));
        let server_hits = Arc::clone(&hits);
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            server_hits.fetch_add(1, Ordering::SeqCst);
            let mut headers = Vec::new();
            let mut chunk = [0u8; 1024];
            while !headers.windows(4).any(|window| window == b"\r\n\r\n") {
                let read = stream.read(&mut chunk).await.unwrap();
                assert!(read > 0);
                headers.extend_from_slice(&chunk[..read]);
            }
            stream
                .write_all(
                    b"HTTP/1.1 429 Too Many Requests\r\nRetry-After: 300\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .await
                .unwrap();
        });

        let base_url = format!("http://{address}");
        let gitlab = DirectGitLab::new(&base_url, "test-token").unwrap();
        let url = reqwest::Url::parse(&format!("{base_url}/api/v4/user")).unwrap();

        let first = gitlab.request(url.clone()).await.unwrap();
        assert_eq!(first.0, reqwest::StatusCode::TOO_MANY_REQUESTS);
        assert!(first.1.is_empty());

        let second = gitlab.request(url).await;
        assert_eq!(second, Err("GitLab host is cooling down"));
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        server.await.unwrap();
    }

    #[tokio::test]
    async fn response_limits_allow_full_pages_and_bound_error_details() {
        for (status, limit) in [(200, RESPONSE_BYTES), (503, ERROR_BYTES)] {
            for size in [limit, limit + 1] {
                let mut response = reqwest::Response::from(
                    axum::http::Response::builder()
                        .status(status)
                        .body(vec![0u8; size])
                        .unwrap(),
                );
                let result = bounded_body(&mut response).await.map(|body| body.len());
                if size == limit {
                    assert_eq!(result, Ok(limit));
                } else {
                    assert_eq!(result, Err("GitLab API response exceeded the body limit"));
                }
            }
        }
    }

    #[test]
    fn invalid_escape_runs_stay_raw_while_other_runs_decode() {
        assert_eq!(path_segment("gitlab-issue%FFx%20"), "gitlab-issue%FFx ");
        assert_eq!(path_segment("%E3%81%82"), "あ");
        assert_eq!(path_segment("%E3%81"), "%E3%81");
        assert_eq!(path_segment("%41%FF%42"), "%41%FF%42");
    }

    #[test]
    fn bare_percent_signs_stay_literal() {
        assert_eq!(path_segment("%ZZ%41"), "%ZZA");
        assert_eq!(path_segment("a%20b%2"), "a b%2");
        assert_eq!(path_segment("100%"), "100%");
    }
}
