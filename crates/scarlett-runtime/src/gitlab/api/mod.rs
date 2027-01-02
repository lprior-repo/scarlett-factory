mod encode;
mod endpoints;
mod url;

pub use endpoints::{
    CommitStatus, CommitStatusState, CreateDiscussion, CreateMergeRequest, IssueStateEvent,
    MergeOptions, MergeRequestStateEvent, UpdateMergeRequest,
};

use std::fmt;
use std::time::Duration;

use serde_json::Value;

use encode::query_suffix;

pub const DIRECT_REQUEST_TIMEOUT: Duration = Duration::from_secs(15);

const REDACTED: &str = "[REDACTED]";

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

pub trait HttpTransport {
    fn send(&self, request: &HttpRequest) -> Result<HttpResponse, String>;
}

#[derive(Debug, Clone, PartialEq)]
pub struct ProxyRequest {
    pub method: &'static str,
    pub path: String,
    pub body: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProxyError {
    pub status: Option<u16>,
    pub detail: Option<String>,
    pub message: String,
}

pub trait PlatformProxy {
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

pub(crate) type Query<'q> = &'q [(&'q str, Option<String>)];

pub struct GitLabApiClient<'a> {
    backend: Backend<'a>,
}

impl<'a> GitLabApiClient<'a> {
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
            } => platform_request(*proxy, connection_id, method, api_path, body),
            Backend::Direct {
                base_url,
                access_token,
                transport,
            } => direct_request(*transport, base_url, access_token, method, api_path, body),
        }
    }
}

fn platform_request(
    proxy: &dyn PlatformProxy,
    connection_id: &str,
    method: &'static str,
    api_path: String,
    body: Option<Value>,
) -> Result<Option<Value>, GitLabClientError> {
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
                    match error.detail {
                        Some(detail) => detail,
                        None => error.message,
                    },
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

fn direct_request(
    transport: &dyn HttpTransport,
    base_url: &str,
    access_token: &str,
    method: &'static str,
    api_path: String,
    body: Option<Value>,
) -> Result<Option<Value>, GitLabClientError> {
    let mut headers = vec![
        ("accept", "application/json".to_owned()),
        ("private-token", access_token.to_owned()),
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
        GitLabClientError::Api(GitLabApiError::new(redact(&message, access_token), None))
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
