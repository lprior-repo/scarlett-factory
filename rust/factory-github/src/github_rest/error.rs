//! GitHub REST errors and `@octokit/request` response-body decoding (`fetch-wrapper.js`).

use std::fmt;

use serde_json::Value;

use super::value::{js_string, json_string};

/// One HTTP response as the transport port returns it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GithubResponse {
    pub status: u16,
    pub content_type: Option<String>,
    pub body: String,
}

/// A failure below HTTP: DNS, TLS, socket. Octokit reports it as a status-500 `HttpError`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransportError {
    pub message: String,
}

/// Error values the shipped code surfaces: Octokit `HttpError`, or a plain `Error`/`TypeError`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GithubError {
    pub name: &'static str,
    pub message: String,
    pub status: Option<u16>,
    pub has_cause: bool,
}

impl GithubError {
    /// A plain `Error` with no HTTP status.
    pub fn plain(message: impl Into<String>) -> Self {
        Self {
            name: "Error",
            message: message.into(),
            status: None,
            has_cause: false,
        }
    }

    /// A JavaScript `TypeError` raised by an unexpected payload shape.
    pub fn type_error(message: impl Into<String>) -> Self {
        Self {
            name: "TypeError",
            message: message.into(),
            status: None,
            has_cause: false,
        }
    }

    /// An Octokit `HttpError` with the given status.
    pub fn http(status: u16, message: String, has_cause: bool) -> Self {
        Self {
            name: "HttpError",
            message,
            status: Some(status),
            has_cause,
        }
    }
}

impl fmt::Display for GithubError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for GithubError {}

/// Decoded response body, mirroring `getResponseData`.
#[derive(Debug, Clone, PartialEq)]
pub enum Body {
    Json(Value),
    Text(String),
    Binary,
}

impl Body {
    /// The value a successful call returns as `response.data`. Binary data has no
    /// JSON projection, so it becomes `null`.
    pub fn into_value(self) -> Value {
        match self {
            Self::Json(value) => value,
            Self::Text(text) => Value::String(text),
            Self::Binary => Value::Null,
        }
    }
}

/// Splits a `Content-Type` value into the lowercased media type and the lowercased
/// `charset` parameter (`content-type` package `parse`).
fn parse_media_type(content_type: &str) -> (String, Option<String>) {
    let mut parts = content_type.split(';');
    let media = parts.next().unwrap_or_default().trim().to_ascii_lowercase();
    let charset = parts.find_map(|param| {
        let (key, value) = param.split_once('=')?;
        key.trim()
            .eq_ignore_ascii_case("charset")
            .then(|| value.trim().trim_matches('"').to_ascii_lowercase())
    });
    (media, charset)
}

/// `getResponseData`: a missing or empty `Content-Type` is text; JSON media types parse
/// (falling back to text on a parse failure); `text/*` and `utf-8` charsets are text;
/// everything else is binary.
pub fn decode_body(response: GithubResponse) -> Body {
    let Some(content_type) = response.content_type.as_deref().filter(|v| !v.is_empty()) else {
        return Body::Text(response.body);
    };
    let (media, charset) = parse_media_type(content_type);
    if matches!(
        media.as_str(),
        "application/json" | "application/graphql-response+json" | "application/scim+json"
    ) {
        return match serde_json::from_str::<Value>(&response.body) {
            Ok(value) => Body::Json(value),
            Err(_) => Body::Text(response.body),
        };
    }
    let is_text = media.starts_with("text/")
        || (charset.as_deref() == Some("utf-8") && media != "application/octet-stream");
    if is_text {
        Body::Text(response.body)
    } else {
        Body::Binary
    }
}

/// `toErrorMessage`: the message Octokit gives an `HttpError` for a failed response body.
pub fn error_message(body: &Body) -> String {
    match body {
        Body::Text(text) => text.clone(),
        Body::Binary => "Unknown error".to_owned(),
        Body::Json(value) => json_error_message(value),
    }
}

fn json_error_message(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Object(map) => match map.get("message") {
            Some(message) => {
                let suffix = map
                    .get("documentation_url")
                    .map_or_else(String::new, |url| format!(" - {}", js_string(url)));
                match map.get("errors") {
                    Some(Value::Array(errors)) => {
                        let joined = errors
                            .iter()
                            .map(json_string)
                            .collect::<Vec<_>>()
                            .join(", ");
                        format!("{}: {joined}{suffix}", js_string(message))
                    }
                    _ => format!("{}{suffix}", js_string(message)),
                }
            }
            None => format!("Unknown error: {}", json_string(value)),
        },
        _ => format!("Unknown error: {}", json_string(value)),
    }
}
