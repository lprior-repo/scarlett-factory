//! Native direct GitLab transport and routes for the disposable loopback profile.

#[path = "factory-gitlab-loopback-config.rs"]
mod configuration;
#[path = "factory-gitlab-installation-store.rs"]
mod installation_store;
#[path = "factory-gitlab-issue-read.rs"]
mod issue_read;
#[path = "factory-gitlab-issue-result.rs"]
mod issue_result;
#[path = "factory-gitlab-mr-read.rs"]
mod mr_read;
#[path = "factory-gitlab-mr-result.rs"]
mod mr_result;
#[path = "factory-gitlab-projects.rs"]
mod projects;
#[path = "factory-gitlab-registration.rs"]
mod registration;
#[path = "factory-gitlab-status-result.rs"]
mod result;
#[path = "factory-gitlab-subscriptions-read.rs"]
mod subscriptions_read;
#[path = "factory-gitlab-subscriptions-result.rs"]
mod subscriptions_result;

pub(super) use issue_read::handle as handle_issue;
pub(super) use mr_read::handle as handle_merge_request;
pub(super) use projects::handle as handle_projects;
pub(super) use registration::handle as handle_registration;
pub(super) use subscriptions_read::handle as handle_subscriptions;

use std::borrow::Cow;
use std::error::Error;
use std::time::Duration;

use axum::Extension;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::Response;
use reqwest::header::{ACCEPT, HeaderValue};
use reqwest::{Client, Url};
use serde_json::{Value, json};
use sqlx::PgPool;

use mastra_contracts::{js_json::write_js_value, v8_json_diagnostic::json_parse_error};

use self::configuration::parse_gitlab_loopback_config;
use self::result::{
    StatusResponse, TransportOutcome, extract_error, fetch_failure, fetch_json_text, map_status,
    redact,
};
use super::{
    Original, ProjectReads, factory_js_text, factory_projects, native_json, native_raw_json,
    original, plain_loopback_request,
};

const RESPONSE_BYTES: usize = 64 * 1024;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
const LOCAL: &str = "local";
type ReadResult = Result<Option<Value>, StatusResponse>;

pub(crate) struct LoopbackGitLab {
    client: Client,
    user_url: Url,
    projects_url: Url,
    endpoint_host: String,
    token: HeaderValue,
}

impl LoopbackGitLab {
    pub(crate) fn new(base_url: &str, access_token: &str) -> Result<Self, Box<dyn Error>> {
        let config = parse_gitlab_loopback_config(base_url)
            .ok_or("GitLab parity requires a plain HTTP 127.0.0.1 URL")?;
        let access_token = access_token.trim_matches(factory_js_text::is_whitespace);
        if access_token.is_empty()
            || !access_token
                .bytes()
                .all(|byte| (b' '..=b'~').contains(&byte))
        {
            return Err("GitLab parity requires a nonempty printable ASCII token".into());
        }
        let mut token = HeaderValue::from_str(access_token)?;
        token.set_sensitive(true);
        let client = Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .timeout(REQUEST_TIMEOUT)
            .build()?;
        Ok(Self {
            client,
            user_url: config.user_url,
            projects_url: config.projects_url,
            endpoint_host: config.endpoint_host,
            token,
        })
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

    async fn request(&self, url: Url) -> Result<(StatusCode, Vec<u8>), &'static str> {
        let mut response = self
            .client
            .get(url)
            .header(ACCEPT, "application/json")
            .header("private-token", self.token.clone())
            .send()
            .await
            .map_err(|error| fetch_message(&error, "fetch failed"))?;
        let status = response.status();
        if status == StatusCode::NO_CONTENT {
            return Ok((status, Vec::new()));
        }
        let body = match bounded_body(&mut response).await {
            Ok(body) => body,
            // The SDK keeps the HTTP status when the error body can't be decoded.
            Err(_) if !status.is_success() => Vec::new(),
            Err(message) => return Err(message),
        };
        Ok((status, body))
    }
}

async fn owns_project(pool: &PgPool, id: &str) -> Result<bool, sqlx::Error> {
    if !factory_projects::is_uuid(id) {
        return Ok(false);
    }
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM factory_projects WHERE org_id = $1 AND id = $2::uuid)",
    )
    .bind(LOCAL)
    .bind(id)
    .fetch_one(pool)
    .await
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
    eprintln!("{context} failed: {store_error}");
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

/// One percent-decoded route segment; the raw segment stays when the decoded bytes are not UTF-8.
fn path_segment(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        let escape = match bytes[index..] {
            [b'%', high, low, ..] => hex_digit(high).zip(hex_digit(low)),
            _ => None,
        };
        match escape {
            Some((high, low)) => {
                decoded.push((high << 4) | low);
                index += 3;
            }
            None => {
                decoded.push(bytes[index]);
                index += 1;
            }
        }
    }
    String::from_utf8(decoded).unwrap_or_else(|_| raw.to_owned())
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
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|error| fetch_message(&error, "terminated"))?
    {
        if chunk.len() > RESPONSE_BYTES - body.len() {
            return Err("GitLab API response exceeded the parity body limit");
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

pub(super) async fn handle(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    request: Request,
) -> Response {
    let Some(status) = storage
        .gitlab
        .as_ref()
        .filter(|_| request.method() == Method::GET && plain_loopback_request(&request))
    else {
        return original::proxy(State(original), request).await;
    };
    let result = status.request(status.user_url.clone()).await;
    let outcome = match &result {
        Ok((status, body)) => TransportOutcome::Response {
            status: *status,
            body,
        },
        Err(message) => TransportOutcome::Failure { message },
    };
    // The header was validated as printable ASCII before it could enter the client.
    let token = String::from_utf8_lossy(status.token.as_bytes());
    let mapped = map_status(&status.endpoint_host, outcome, &token);
    native_json(mapped.status, mapped.body, request.headers())
}
