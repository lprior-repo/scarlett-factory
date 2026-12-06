//! Pure response mapping for the direct `/web/gitlab/status` route.
//! Transport performs `GET /api/v4/user`; this module consumes that outcome.

use std::borrow::Cow;

use axum::http::StatusCode;
use mastra_contracts::v8_json_diagnostic::json_parse_error;
use serde_json::{Value, json};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TransportOutcome<'a> {
    Response { status: StatusCode, body: &'a [u8] },
    Failure { message: &'a str },
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct StatusResponse {
    pub(super) status: StatusCode,
    pub(super) body: Value,
}

/// Map the direct SDK's transport result to the route's JSON response.
/// `access_token` is supplied by the caller; no configuration or I/O occurs here.
pub(super) fn map_status(
    endpoint_host: &str,
    outcome: TransportOutcome<'_>,
    access_token: &str,
) -> StatusResponse {
    match outcome {
        TransportOutcome::Failure { message } => fetch_failure(message),
        TransportOutcome::Response { status, body } if !status.is_success() => {
            let message = extract_error(status, body);
            let message = redact(message, access_token);
            if matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN) {
                StatusResponse {
                    status: StatusCode::CONFLICT,
                    body: json!({ "error": "gitlab_auth_failed", "message": message }),
                }
            } else {
                fetch_failure(message)
            }
        }
        TransportOutcome::Response {
            status: StatusCode::NO_CONTENT,
            ..
        } => ready(endpoint_host),
        TransportOutcome::Response { body, .. } => {
            let text = fetch_json_text(body);
            match json_parse_error(text.strip_prefix('\u{feff}').unwrap_or(&text)) {
                None => ready(endpoint_host),
                Some(error) => fetch_failure(redact(error, access_token)),
            }
        }
    }
}

fn ready(endpoint_host: &str) -> StatusResponse {
    StatusResponse {
        status: StatusCode::OK,
        body: json!({
            "enabled": true,
            "configured": true,
            "mode": "direct",
            "accounts": [endpoint_host],
            "reauthRequired": false,
            "reason": "ready"
        }),
    }
}

pub(super) fn fetch_failure(message: impl serde::Serialize) -> StatusResponse {
    StatusResponse {
        status: StatusCode::BAD_GATEWAY,
        body: json!({ "error": "gitlab_fetch_failed", "message": message }),
    }
}

pub(super) fn extract_error(status: StatusCode, body: &[u8]) -> String {
    let text = fetch_json_text(body);
    let parsed = serde_json::from_str::<Value>(text.strip_prefix('\u{feff}').unwrap_or(&text));
    let message = parsed.ok().and_then(|value| {
        value
            .get("message")
            .and_then(Value::as_str)
            .filter(|message| !message.is_empty())
            .or_else(|| {
                value
                    .get("error")
                    .and_then(Value::as_str)
                    .filter(|message| !message.is_empty())
            })
            .map(str::to_owned)
    });
    match message {
        Some(message) => message,
        None => format!("GitLab API request failed ({})", status.as_u16()),
    }
}

pub(super) fn fetch_json_text(bytes: &[u8]) -> Cow<'_, str> {
    // Fetch decodes UTF-8 with replacement, rather than rejecting invalid bytes.
    String::from_utf8_lossy(bytes)
}

pub(super) fn redact(message: String, access_token: &str) -> String {
    if message.contains(access_token) {
        message.replace(access_token, "[REDACTED]")
    } else {
        message
    }
}

#[cfg(test)]
mod tests {
    use super::{StatusCode, TransportOutcome, map_status};
    use serde_json::json;

    #[test]
    fn success_and_no_content_report_direct_endpoint_host() {
        let outcomes = [
            TransportOutcome::Response {
                status: StatusCode::OK,
                body: br#"{"id":17,"username":"fixture-user"}"#,
            },
            TransportOutcome::Response {
                status: StatusCode::NO_CONTENT,
                body: b"",
            },
        ];
        outcomes.into_iter().for_each(|outcome| {
            let response = map_status("gitlab.example:8443", outcome, "token");
            assert_eq!(response.status, StatusCode::OK);
            assert_eq!(response.body["accounts"], json!(["gitlab.example:8443"]));
            assert_eq!(response.body["mode"], "direct");
            assert_eq!(response.body["reason"], "ready");
        });
    }

    #[test]
    fn auth_status_is_conflict_and_redacts_sdk_error_text() {
        let response = map_status(
            "gitlab.example",
            TransportOutcome::Response {
                status: StatusCode::UNAUTHORIZED,
                body: br#"{"message":"invalid token token"}"#,
            },
            "token",
        );
        assert_eq!(response.status, StatusCode::CONFLICT);
        assert_eq!(
            response.body,
            json!({
                "error": "gitlab_auth_failed",
                "message": "invalid [REDACTED] [REDACTED]"
            })
        );
    }

    #[test]
    fn other_upstream_status_preserves_message_and_malformed_success_fails() {
        let upstream = map_status(
            "gitlab.example",
            TransportOutcome::Response {
                status: StatusCode::SERVICE_UNAVAILABLE,
                body: br#"{"message":"fixture upstream failure"}"#,
            },
            "token",
        );
        assert_eq!(upstream.status, StatusCode::BAD_GATEWAY);
        assert_eq!(upstream.body["message"], "fixture upstream failure");

        let malformed = map_status(
            "gitlab.example",
            TransportOutcome::Response {
                status: StatusCode::OK,
                body: b"\xef\xbb\xbf{\n  unquoted: true}",
            },
            "token",
        );
        assert_eq!(malformed.status, StatusCode::BAD_GATEWAY);
        assert_eq!(malformed.body["error"], "gitlab_fetch_failed");
        assert_eq!(
            malformed.body["message"],
            "Expected property name or '}' in JSON at position 4 (line 2 column 3)"
        );
    }

    #[test]
    fn errors_without_string_details_use_pinned_sdk_fallback() {
        let response = map_status(
            "gitlab.example",
            TransportOutcome::Response {
                status: StatusCode::IM_A_TEAPOT,
                body: br#"{"error":{"message":"nested"}}"#,
            },
            "token",
        );
        assert_eq!(response.status, StatusCode::BAD_GATEWAY);
        assert_eq!(response.body["message"], "GitLab API request failed (418)");
    }
}
