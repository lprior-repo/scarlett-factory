//! Native direct GitLab transport and routes for the disposable loopback profile.

#[path = "factory-gitlab-direct-config.rs"]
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

pub(super) async fn handle_issue(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    request: Request,
) -> Response {
    let head = native_head(&storage, &request);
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
    let head = native_head(&storage, &request);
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
    let head = native_head(&storage, &request);
    let response = subscriptions_read::handle(State(original), Extension(storage), request).await;
    if head {
        head_without_body(response)
    } else {
        response
    }
}

pub(super) use projects::handle as handle_projects;
pub(super) use registration::handle as handle_registration;

/// The native read gate passes HEAD exactly when GitLab is configured.
fn native_head(storage: &ProjectReads, request: &Request) -> bool {
    request.method() == Method::HEAD && storage.gitlab.is_some()
}

/// HEAD answers like the pinned Hono server: no body and no Content-Length (see factory-mcp-metadata.rs).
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

use mastra_contracts::{js_json::write_js_value, v8_json_diagnostic::json_parse_error};

use self::configuration::{parse_gitlab_direct_config, request_url};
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
    api_prefix: String,
    endpoint_host: String,
    /// The SDK-trimmed token, used to redact it from messages.
    access_token: String,
    /// `None` when fetch would reject the header; every request then fails, as the SDK's does.
    token: Option<HeaderValue>,
}

/// `HeaderValue` for `private-token`. The SDK passes the JS string to fetch, which converts it to a
/// ByteString (each code unit <= 0xFF) and rejects bytes outside tab, 0x20-0x7E and 0x80-0xFF.
fn private_token_header(access_token: &str) -> Option<HeaderValue> {
    let bytes = access_token
        .chars()
        .map(|character| u8::try_from(u32::from(character)).ok())
        .collect::<Option<Vec<u8>>>()?;
    let mut token = HeaderValue::from_bytes(&bytes).ok()?;
    token.set_sensitive(true);
    Some(token)
}

impl LoopbackGitLab {
    pub(crate) fn new(base_url: &str, access_token: &str) -> Result<Self, Box<dyn Error>> {
        let config = parse_gitlab_direct_config(base_url)
            .ok_or("GitLab base URL must be HTTPS, or HTTP on a loopback host, without credentials, query, or fragment")?;
        let access_token = access_token.trim_matches(factory_js_text::is_whitespace);
        if access_token.is_empty() {
            return Err("GitLab access token is empty".into());
        }
        let token = private_token_header(access_token);
        let client = Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .timeout(REQUEST_TIMEOUT)
            .build()?;
        Ok(Self {
            client,
            api_prefix: config.api_prefix,
            endpoint_host: config.endpoint_host,
            access_token: access_token.to_owned(),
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
        let mut target = format!("/api/v4/projects/{}", encode_uri_component(project_id));
        for segment in segments {
            target.push('/');
            target.push_str(segment);
        }
        if !query.is_empty() {
            target.push('?');
            target.push_str(&form_urlencoded::Serializer::new(String::new()).extend_pairs(query.iter().copied()).finish());
        }
        let token = self.access_token.as_str();
        let (status, body) = self.request(&target).await.map_err(fetch_failure)?;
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

    async fn request(&self, target: &str) -> Result<(StatusCode, Vec<u8>), &'static str> {
        let token = self.token.clone().ok_or("fetch failed")?;
        let mut current = request_url(&self.api_prefix, target).ok_or("fetch failed")?;
        let mut hops = 0_u8;
        let mut response = loop {
            let response = self
                .client
                .get(current.clone())
                .header(ACCEPT, "application/json")
                .header("private-token", token.clone())
                .send()
                .await
                .map_err(|error| fetch_message(&error, "fetch failed"))?;
            let Some(next) = redirect_target(&current, &response)? else {
                break response;
            };
            if hops == MAX_REDIRECTS {
                return Err("fetch failed");
            }
            hops += 1;
            current = next;
        };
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

/// The SDK's `fetch` follows these statuses; `Location` is resolved against the current URL.
const MAX_REDIRECTS: u8 = 20;

/// Returns the next same-origin hop. A cross-origin target is never followed, so the
/// private token cannot leave the configured origin; the 3xx response is returned instead.
fn redirect_target(current: &Url, response: &reqwest::Response) -> Result<Option<Url>, &'static str> {
    if !matches!(response.status().as_u16(), 301 | 302 | 303 | 307 | 308) {
        return Ok(None);
    }
    let Some(location) = response.headers().get(reqwest::header::LOCATION) else {
        return Ok(None);
    };
    // The SDK's header decoding is latin1; the URL resolver then percent-encodes it.
    let location: String = location.as_bytes().iter().map(|&byte| char::from(byte)).collect();
    let next = current.join(&location).map_err(|_| "fetch failed")?;
    if !matches!(next.scheme(), "http" | "https") {
        return Err("fetch failed");
    }
    Ok((next.origin() == current.origin()).then_some(next))
}

/// JavaScript `encodeURIComponent`: UTF-8 percent-encoding that keeps `A-Za-z0-9-_.!~*'()`.
fn encode_uri_component(value: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
            out.push(char::from(byte));
        } else {
            out.push('%');
            out.push(char::from(HEX[usize::from(byte >> 4)]));
            out.push(char::from(HEX[usize::from(byte & 0x0F)]));
        }
    }
    out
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

/// Percent-decodes one route segment like Hono's `tryDecodeURIComponent`: each maximal run of
/// `%XX` escapes decodes on its own, and a run whose bytes are not UTF-8 stays raw.
fn path_segment(raw: &str) -> String {
    let mut decoded = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(start) = rest.find('%') {
        let (literal, escaped) = rest.split_at(start);
        decoded.push_str(literal);
        let run = escape_run_len(escaped.as_bytes());
        if run == 0 {
            // A `%` without two hex digits is literal.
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

/// Byte length of the maximal leading run of `%XX` escapes.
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

/// Decodes a run of `%XX` escapes; `None` when the decoded bytes are not UTF-8.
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
    let result = status.request("/api/v4/user").await;
    let outcome = match &result {
        Ok((status, body)) => TransportOutcome::Response {
            status: *status,
            body,
        },
        Err(message) => TransportOutcome::Failure { message },
    };
    let mapped = map_status(&status.endpoint_host, outcome, &status.access_token);
    native_json(mapped.status, mapped.body, request.headers())
}

#[cfg(test)]
mod tests {
    use super::path_segment;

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
