//! Pure verification and parsing contract for direct GitLab webhook ingress.
//!
//! Pinned source: `@mastra/factory/dist/integrations/gitlab/webhook.js`,
//! `parseGitLabWebhook` (40–99).

use serde_json::Value;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use url::Url;

use crate::{gitlab_url, js_whitespace};

/// The request headers consulted by the pinned ingress parser.
#[derive(Clone, Copy, Default)]
pub struct GitLabWebhookHeaders<'a> {
    pub event: Option<&'a str>,
    pub token: Option<&'a str>,
    pub webhook_id: Option<&'a str>,
    pub idempotency_key: Option<&'a str>,
    pub gitlab_webhook_uuid: Option<&'a str>,
    pub gitlab_event_uuid: Option<&'a str>,
    pub instance: Option<&'a str>,
}

/// Normalized GitLab delivery from authenticated HTTP or the Platform event log.
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedGitLabWebhook {
    pub event: String,
    pub delivery_id: String,
    pub instance_host: Option<String>,
    pub payload: Value,
}

/// A stable, data-free refusal from webhook request parsing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GitLabWebhookRequestError {
    SecretNotConfigured,
    MissingEvent,
    MissingToken,
    InvalidToken,
    MalformedJson,
    PayloadNotObject,
}

impl GitLabWebhookRequestError {
    /// HTTP status selected by the pinned ingress parser.
    pub const fn status(self) -> u16 {
        match self {
            Self::SecretNotConfigured | Self::MissingToken | Self::InvalidToken => 401,
            Self::MissingEvent | Self::MalformedJson | Self::PayloadNotObject => 400,
        }
    }

    /// Pinned public error code, without incorporating request or secret data.
    pub const fn code(self) -> &'static str {
        match self {
            Self::SecretNotConfigured | Self::MissingToken | Self::InvalidToken => "unauthorized",
            Self::MissingEvent | Self::MalformedJson | Self::PayloadNotObject => "bad_request",
        }
    }

    /// Pinned public message, without incorporating request or secret data.
    pub const fn message(self) -> &'static str {
        match self {
            Self::SecretNotConfigured => "GitLab webhook secret is not configured",
            Self::MissingEvent => "Missing x-gitlab-event header",
            Self::MissingToken => "Missing x-gitlab-token header",
            Self::InvalidToken => "Invalid GitLab webhook token",
            Self::MalformedJson => "Malformed JSON payload",
            Self::PayloadNotObject => "Payload must be a JSON object",
        }
    }
}

/// Authenticates and parses an already-bounded raw request body.
///
/// Validation order matches the pinned route: configured secret, normalized
/// event, normalized token, token verification, JSON syntax, then object shape.
pub fn parse_gitlab_webhook(
    secret: &str,
    headers: GitLabWebhookHeaders<'_>,
    raw_body: &[u8],
) -> Result<ParsedGitLabWebhook, GitLabWebhookRequestError> {
    if secret.is_empty() {
        return Err(GitLabWebhookRequestError::SecretNotConfigured);
    }
    let event = normalized_header(headers.event).ok_or(GitLabWebhookRequestError::MissingEvent)?;
    let token = normalized_header(headers.token).ok_or(GitLabWebhookRequestError::MissingToken)?;
    if !verify_gitlab_token(token, secret) {
        return Err(GitLabWebhookRequestError::InvalidToken);
    }
    // Request.text() removes a UTF-8 BOM and substitutes invalid UTF-8 before
    // both JSON parsing and hashing the delivery ID.
    let raw_body = raw_body.strip_prefix(b"\xef\xbb\xbf").unwrap_or(raw_body);
    let body_text = String::from_utf8_lossy(raw_body);
    let payload: Value =
        serde_json::from_str(&body_text).map_err(|_| GitLabWebhookRequestError::MalformedJson)?;
    if !payload.is_object() {
        return Err(GitLabWebhookRequestError::PayloadNotObject);
    }
    let delivery_id = match normalized_header(headers.webhook_id)
        .or_else(|| normalized_header(headers.idempotency_key))
        .or_else(|| normalized_header(headers.gitlab_webhook_uuid))
        .or_else(|| normalized_header(headers.gitlab_event_uuid))
    {
        Some(id) => id.to_owned(),
        None => delivery_digest(event, &body_text),
    };
    Ok(ParsedGitLabWebhook {
        event: event.to_owned(),
        delivery_id,
        instance_host: headers.instance.and_then(normalize_instance_host),
        payload,
    })
}

/// Projects deliveries from the Platform event log, which have a stable ID
/// and a body but no original HTTP headers. Returns only supported events;
/// this does not authenticate a direct webhook request.
pub fn parse_gitlab_platform_event(body: Value, delivery_id: &str) -> Option<ParsedGitLabWebhook> {
    let event = match body.as_object()?.get("object_kind")?.as_str()? {
        "issue" => "Issue Hook",
        "note" => "Note Hook",
        "merge_request" => "Merge Request Hook",
        "push" => "Push Hook",
        _ => return None,
    };
    let delivery_id = normalized_header(Some(delivery_id))?;
    Some(ParsedGitLabWebhook {
        event: event.to_owned(),
        delivery_id: delivery_id.to_owned(),
        instance_host: None,
        payload: body,
    })
}

fn verify_gitlab_token(received_token: &str, secret: &str) -> bool {
    let received = received_token.as_bytes();
    let expected = secret.as_bytes();
    received.len() == expected.len() && bool::from(received.ct_eq(expected))
}

fn normalized_header(value: Option<&str>) -> Option<&str> {
    let trimmed = value?.trim_matches(js_whitespace);
    (!trimmed.is_empty()).then_some(trimmed)
}

fn normalize_instance_host(value: &str) -> Option<String> {
    if value.is_empty() {
        return None;
    }
    let url = if value.contains("://") {
        Url::parse(value)
    } else {
        Url::parse(&format!("https://{value}"))
    }
    .ok()?;
    let host = gitlab_url::host(&url);
    (!host.is_empty()).then(|| host.to_ascii_lowercase())
}

fn delivery_digest(event: &str, body_text: &str) -> String {
    let mut digest = Sha256::new();
    digest.update(event.as_bytes());
    digest.update([0]);
    digest.update(body_text.as_bytes());
    format!("{:x}", digest.finalize())
}

#[cfg(test)]
mod tests {
    use super::{
        GitLabWebhookHeaders, GitLabWebhookRequestError, normalize_instance_host,
        parse_gitlab_platform_event, parse_gitlab_webhook,
    };
    use serde_json::json;

    #[test]
    fn projects_platform_events_with_only_the_recorded_event_kind_and_id() {
        let body = json!({"object_kind":"note","custom":{"trusted":false}});
        let parsed = parse_gitlab_platform_event(body.clone(), "\u{feff} delivery-1 \u{00a0}");
        assert_eq!(
            parsed.map(|delivery| (
                delivery.event,
                delivery.delivery_id,
                delivery.instance_host,
                delivery.payload,
            )),
            Some(("Note Hook".into(), "delivery-1".into(), None, body)),
        );
        for (body, delivery_id) in [
            (json!({"object_kind":"pipeline"}), "delivery-1"),
            (json!({"object_kind":7}), "delivery-1"),
            (json!([]), "delivery-1"),
            (json!({"object_kind":"push"}), "\u{2003}"),
        ] {
            assert_eq!(parse_gitlab_platform_event(body, delivery_id), None);
        }
    }

    #[test]
    fn parses_verified_payload_and_preserves_event_whitespace_rules() {
        let headers = GitLabWebhookHeaders {
            event: Some("\u{feff} Issue Hook \u{00a0}"),
            token: Some(" secret "),
            instance: Some("GitLab.Example:8443"),
            ..GitLabWebhookHeaders::default()
        };
        let parsed = parse_gitlab_webhook("secret", headers, br#"{"object_kind":"issue"}"#);
        assert_eq!(
            parsed.map(|value| (value.event, value.instance_host, value.payload)),
            Ok((
                "Issue Hook".into(),
                Some("gitlab.example:8443".into()),
                serde_json::json!({"object_kind": "issue"}),
            )),
        );
    }

    #[test]
    fn hashes_exact_original_body_text_and_normalized_event() {
        let headers = GitLabWebhookHeaders {
            event: Some(" Push Hook "),
            token: Some("secret"),
            ..GitLabWebhookHeaders::default()
        };
        let parsed = parse_gitlab_webhook("secret", headers, b"{ \"object_kind\" : \"push\" }\n");
        assert_eq!(
            parsed.map(|value| value.delivery_id).as_deref(),
            Ok("14a86ff514ed3fdd1c45d508a165e18ef3e57a8aa95d0a08ea366ee12acffdad"),
        );
    }

    #[test]
    fn body_bytes_follow_request_text_bom_and_replacement_semantics() {
        let headers = GitLabWebhookHeaders {
            event: Some("Issue Hook"),
            token: Some("secret"),
            ..GitLabWebhookHeaders::default()
        };
        let bom = b"\xef\xbb\xbf{\"object_kind\":\"issue\",\"message\":\"ok\"}";
        assert_eq!(
            parse_gitlab_webhook("secret", headers, bom)
                .map(|value| value.delivery_id)
                .as_deref(),
            Ok("9e423117cbe8d83b79209c85331edadaab2718aad5b301b39dd68ecb1df204fb"),
        );
        let invalid = b"{\"object_kind\":\"issue\",\"message\":\"before\xffafter\"}";
        assert_eq!(
            parse_gitlab_webhook("secret", headers, invalid)
                .map(|value| (value.delivery_id, value.payload)),
            Ok((
                "23aa9252e7fbc7b7bad15746e0a96504d0d3fbf6cd80ba766568bde789cbd3b6".into(),
                serde_json::json!({"object_kind": "issue", "message": "before�after"}),
            )),
        );
    }

    #[test]
    fn delivery_headers_use_normalized_pinned_precedence() {
        let headers = GitLabWebhookHeaders {
            event: Some("Push Hook"),
            token: Some("secret"),
            webhook_id: Some("  "),
            idempotency_key: Some(" retry-1 "),
            gitlab_webhook_uuid: Some("uuid-1"),
            ..GitLabWebhookHeaders::default()
        };
        let parsed = parse_gitlab_webhook("secret", headers, b"{}");
        assert_eq!(
            parsed.map(|value| value.delivery_id).as_deref(),
            Ok("retry-1")
        );
    }

    #[test]
    fn refusals_follow_secret_event_token_then_body_order() {
        let headers = GitLabWebhookHeaders::default();
        assert_eq!(
            parse_gitlab_webhook("", headers, b"not json"),
            Err(GitLabWebhookRequestError::SecretNotConfigured)
        );
        assert_eq!(
            parse_gitlab_webhook("secret", headers, b"not json"),
            Err(GitLabWebhookRequestError::MissingEvent)
        );
        let event_only = GitLabWebhookHeaders {
            event: Some("Issue Hook"),
            ..headers
        };
        assert_eq!(
            parse_gitlab_webhook("secret", event_only, b"not json"),
            Err(GitLabWebhookRequestError::MissingToken)
        );
        let bad_token = GitLabWebhookHeaders {
            event: Some("Issue Hook"),
            token: Some("wrong"),
            ..headers
        };
        assert_eq!(
            parse_gitlab_webhook("secret", bad_token, b"not json"),
            Err(GitLabWebhookRequestError::InvalidToken)
        );
    }

    #[test]
    fn malformed_json_and_non_object_payload_are_distinct_refusals() {
        let headers = GitLabWebhookHeaders {
            event: Some("Note Hook"),
            token: Some("secret"),
            ..GitLabWebhookHeaders::default()
        };
        assert_eq!(
            parse_gitlab_webhook("secret", headers, b"{"),
            Err(GitLabWebhookRequestError::MalformedJson)
        );
        assert_eq!(
            parse_gitlab_webhook("secret", headers, b"[]"),
            Err(GitLabWebhookRequestError::PayloadNotObject)
        );
    }

    #[test]
    fn instance_host_helper_accepts_bare_hosts_and_rejects_invalid_urls() {
        assert_eq!(
            normalize_instance_host("HTTPS://GitLab.Example:443/path").as_deref(),
            Some("gitlab.example")
        );
        assert_eq!(
            normalize_instance_host("gitlab.example:8443").as_deref(),
            Some("gitlab.example:8443")
        );
        assert_eq!(
            normalize_instance_host("http://[::1]:8080").as_deref(),
            Some("[::1]:8080")
        );
        assert_eq!(normalize_instance_host("https://"), None);
    }
}
