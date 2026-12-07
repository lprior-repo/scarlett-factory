//! Port of `integrations/gitlab/api.js` (`GitLabApiClient`).
//!
//! Direct mode speaks HTTP through [`HttpTransport`]; platform mode routes
//! through [`PlatformProxy`]. Both share one request core, so paths, query
//! strings, bodies and error mapping match in either mode.

mod encode;
mod endpoints;
mod url;

pub use endpoints::{
    CommitStatus, CommitStatusState, CreateDiscussion, CreateMergeRequest, IssueStateEvent,
    MergeOptions, MergeRequestListState, MergeRequestStateEvent, UpdateMergeRequest,
};

use std::fmt;
use std::time::Duration;

use serde_json::Value;

use encode::query_suffix;

/// Direct-mode request timeout (`AbortSignal.timeout(15e3)`).
pub const DIRECT_REQUEST_TIMEOUT: Duration = Duration::from_secs(15);

const REDACTED: &str = "[REDACTED]";

/// `GitLabApiError`. `code` follows the original constructor: 401/403 map to
/// `gitlab_auth_failed`, everything else to `gitlab_request_failed`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitLabApiError {
    pub status: Option<u16>,
    pub code: &'static str,
    pub message: String,
}

impl GitLabApiError {
    #[must_use]
    pub fn new(message: impl Into<String>, status: Option<u16>) -> Self {
        let code = match status {
            Some(401 | 403) => "gitlab_auth_failed",
            _ => "gitlab_request_failed",
        };
        Self {
            status,
            code,
            message: message.into(),
        }
    }
}

/// Everything `api.js` can throw.
///
/// * `Config`: constructor validation (plain `Error` in the original).
/// * `Api`: `GitLabApiError`, including the 404 raised by `getIssue`.
/// * `MalformedResponse`: a 2xx body that is not JSON, or a body whose shape the
///   original then dereferences (`.map` / `.find` on a non-array, or a `null` element).
/// * `Confirm`: a `confirmInstance` failure, propagated unchanged.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GitLabClientError {
    Config(String),
    Api(GitLabApiError),
    MalformedResponse(String),
    Confirm(String),
}

impl fmt::Display for GitLabClientError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Config(message) | Self::MalformedResponse(message) | Self::Confirm(message) => {
                f.write_str(message)
            }
            Self::Api(error) => f.write_str(&error.message),
        }
    }
}

impl std::error::Error for GitLabClientError {}

/// One outbound HTTP request in direct mode. Headers are fixed by the client:
/// `accept`, `private-token`, and `content-type` when a body is present.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpRequest {
    pub method: &'static str,
    pub url: String,
    pub headers: Vec<(&'static str, String)>,
    pub body: Option<String>,
    pub timeout: Duration,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpResponse {
    pub status: u16,
    pub body: String,
}

/// Network I/O for direct mode. `Err` is a transport failure (connection
/// refused, timeout, ...). HTTP status failures are `Ok` responses.
pub trait HttpTransport {
    fn send(&self, request: &HttpRequest) -> Result<HttpResponse, String>;
}

/// One call through a platform connection proxy. `path` already includes the query string.
#[derive(Debug, Clone, PartialEq)]
pub struct ProxyRequest {
    pub method: &'static str,
    pub path: String,
    /// `None` when the original passed no body (`undefined`).
    pub body: Option<Value>,
}

/// Failure reported by the connection proxy.
///
/// `status` is set for HTTP-level failures. `detail` is set only when the
/// adapter received a `MastraConnectError`; the original prefers it over
/// `message` in that case and ignores it otherwise.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProxyError {
    pub status: Option<u16>,
    pub detail: Option<String>,
    pub message: String,
}

/// Platform connection proxy. `confirm_instance` is optional in the original,
/// so the default is a no-op.
pub trait PlatformProxy {
    /// `Ok(None)` is `undefined` in the original, which a null payload also maps to.
    fn proxy(
        &self,
        connection_id: &str,
        request: &ProxyRequest,
    ) -> Result<Option<Value>, ProxyError>;

    fn confirm_instance(&self) -> Result<(), String> {
        Ok(())
    }
}

enum Backend<'a> {
    Direct {
        base_url: String,
        access_token: String,
        transport: &'a dyn HttpTransport,
    },
    Platform {
        connection_id: String,
        proxy: &'a dyn PlatformProxy,
    },
}

/// One request query pair. `None` is skipped, as `undefined` is in the original.
pub(crate) type Query<'q> = &'q [(&'q str, Option<String>)];

pub struct GitLabApiClient<'a> {
    backend: Backend<'a>,
}

impl<'a> GitLabApiClient<'a> {
    /// Direct-mode constructor (`GitLabApiClientConfig`).
    pub fn direct(
        base_url: &str,
        access_token: &str,
        transport: &'a dyn HttpTransport,
    ) -> Result<Self, GitLabClientError> {
        let access_token = access_token.trim();
        if access_token.is_empty() {
            return Err(GitLabClientError::Config(
                "GitLabApiClient is missing required config: accessToken.".to_owned(),
            ));
        }
        url::validate_base_url(base_url)
            .map_err(|message| GitLabClientError::Config(message.to_owned()))?;
        Ok(Self {
            backend: Backend::Direct {
                base_url: base_url.trim_end_matches('/').to_owned(),
                access_token: access_token.to_owned(),
                transport,
            },
        })
    }

    /// Platform-mode constructor (`PlatformGitLabApiClientConfig`).
    pub fn platform(
        connection_id: &str,
        proxy: &'a dyn PlatformProxy,
    ) -> Result<Self, GitLabClientError> {
        if connection_id.trim().is_empty() {
            return Err(GitLabClientError::Config(
                "GitLabApiClient is missing required config: connectionId.".to_owned(),
            ));
        }
        Ok(Self {
            backend: Backend::Platform {
                connection_id: connection_id.to_owned(),
                proxy,
            },
        })
    }

    /// Shared request core (`#request`). Returns `None` for `undefined` (204, or a
    /// null platform payload); a direct 2xx JSON `null` stays `Some(Value::Null)`.
    pub(crate) fn request(
        &self,
        method: &'static str,
        path: &str,
        query: Query<'_>,
        body: Option<Value>,
    ) -> Result<Option<Value>, GitLabClientError> {
        let api_path = format!("{path}{}", query_suffix(query));
        match &self.backend {
            Backend::Platform {
                connection_id,
                proxy,
            } => {
                if method != "GET" {
                    proxy
                        .confirm_instance()
                        .map_err(GitLabClientError::Confirm)?;
                }
                let request = ProxyRequest {
                    method,
                    path: api_path,
                    body,
                };
                let data = proxy
                    .proxy(connection_id, &request)
                    .map_err(|error| {
                        GitLabClientError::Api(match error.status {
                            Some(status) => GitLabApiError::new(
                                error.detail.unwrap_or(error.message),
                                Some(status),
                            ),
                            None => GitLabApiError::new(error.message, None),
                        })
                    })?
                    .filter(|value| !value.is_null());
                if method == "GET" {
                    proxy
                        .confirm_instance()
                        .map_err(GitLabClientError::Confirm)?;
                }
                Ok(data)
            }
            Backend::Direct {
                base_url,
                access_token,
                transport,
            } => {
                let mut headers = vec![
                    ("accept", "application/json".to_owned()),
                    ("private-token", access_token.clone()),
                ];
                let body_text = body.map(|value| {
                    headers.push(("content-type", "application/json".to_owned()));
                    value.to_string()
                });
                let request = HttpRequest {
                    method,
                    url: format!("{base_url}{api_path}"),
                    headers,
                    body: body_text,
                    timeout: DIRECT_REQUEST_TIMEOUT,
                };
                let response = transport.send(&request).map_err(|message| {
                    GitLabClientError::Api(GitLabApiError::new(
                        redact(&message, access_token),
                        None,
                    ))
                })?;
                if !(200..300).contains(&response.status) {
                    let message = extract_error(&response.body, response.status);
                    return Err(GitLabClientError::Api(GitLabApiError::new(
                        redact(&message, access_token),
                        Some(response.status),
                    )));
                }
                if response.status == 204 {
                    return Ok(None);
                }
                serde_json::from_str::<Value>(&response.body)
                    .map(Some)
                    .map_err(|error| GitLabClientError::MalformedResponse(error.to_string()))
            }
        }
    }
}

/// `extractError`: the first non-empty string `message`, then `error`, else a
/// status fallback. Non-object JSON falls through to the fallback, as in the original.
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

/// `split(token).join("[REDACTED]")`: replaces every occurrence of the token.
fn redact(text: &str, access_token: &str) -> String {
    text.replace(access_token, REDACTED)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_follows_status_class() {
        assert_eq!(
            GitLabApiError::new("x", Some(401)).code,
            "gitlab_auth_failed"
        );
        assert_eq!(
            GitLabApiError::new("x", Some(403)).code,
            "gitlab_auth_failed"
        );
        assert_eq!(
            GitLabApiError::new("x", Some(404)).code,
            "gitlab_request_failed"
        );
        assert_eq!(GitLabApiError::new("x", None).code, "gitlab_request_failed");
    }
}
