//! Native direct GitLab transport and routes for the disposable loopback profile.

#[path = "factory-gitlab-loopback-config.rs"]
mod configuration;
#[path = "factory-gitlab-projects.rs"]
mod projects;
#[path = "factory-gitlab-status-result.rs"]
mod result;

pub(super) use projects::handle as handle_projects;

use std::error::Error;
use std::time::Duration;

use axum::Extension;
use axum::extract::{Request, State};
use axum::http::{Method, StatusCode};
use axum::response::Response;
use reqwest::header::{ACCEPT, HeaderValue};
use reqwest::{Client, Url};

use self::configuration::parse_gitlab_loopback_config;
use self::result::{TransportOutcome, map_status};
use super::{
    Original, ProjectReads, factory_js_text, native_json, original, plain_loopback_request,
};

const RESPONSE_BYTES: usize = 64 * 1024;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);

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
