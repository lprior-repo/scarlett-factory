//! Pure projection of the GitLab instance host for a parsed webhook.
//!
//! Pinned source: `@mastra/factory/dist/integrations/gitlab/webhook-dispatch.js`,
//! `gitlabWebhookHost` (19–29).

use serde_json::Value;
use url::Url;

use crate::gitlab_subscription_key::normalize_subscription_host;
use crate::gitlab_url::host;

/// Derives the delivery host from the project URL and optional instance header.
///
/// The project URL is authoritative when present: an invalid URL or a mismatch
/// with the normalized header yields `None`. If no non-empty project URL is
/// available, the normalized header is used on its own.
pub fn gitlab_webhook_host(parsed: &Value) -> Option<String> {
    let parsed = parsed.as_object()?;
    let declared_host = parsed
        .get("instanceHost")
        .and_then(Value::as_str)
        .filter(|host| !host.is_empty())
        .map(normalize_subscription_host);
    let project_url = parsed
        .get("payload")
        .and_then(Value::as_object)
        .and_then(|payload| payload.get("project"))
        .and_then(Value::as_object)
        .and_then(|project| project.get("web_url"))
        .and_then(Value::as_str)
        .filter(|url| !url.is_empty());

    let Some(project_url) = project_url else {
        return declared_host;
    };
    let parsed_url = Url::parse(project_url).ok()?;
    let payload_host = normalize_subscription_host(host(&parsed_url));
    if declared_host
        .as_deref()
        .is_some_and(|host| !host.is_empty() && host != payload_host)
    {
        return None;
    }
    Some(payload_host)
}

#[cfg(test)]
mod tests {
    use super::gitlab_webhook_host;
    use serde_json::json;

    #[test]
    fn includes_non_default_port_in_project_url_host() {
        let parsed = json!({
            "instanceHost": "gitlab.example:8080",
            "payload": { "project": { "web_url": "https://GITLAB.Example:8080/group/project" } }
        });
        assert_eq!(
            gitlab_webhook_host(&parsed).as_deref(),
            Some("gitlab.example:8080")
        );
    }

    #[test]
    fn removes_scheme_default_port_as_url_host_does() {
        let parsed = json!({
            "payload": { "project": { "web_url": "https://gitlab.example:443/group/project" } }
        });
        assert_eq!(
            gitlab_webhook_host(&parsed).as_deref(),
            Some("gitlab.example")
        );
    }

    #[test]
    fn header_is_fallback_only_when_project_url_is_absent() {
        let no_url = json!({ "instanceHost": " GITLAB.Example. ", "payload": { "project": {} } });
        let empty_url = json!({
            "instanceHost": "gitlab.example",
            "payload": { "project": { "web_url": "" } }
        });
        assert_eq!(
            gitlab_webhook_host(&no_url).as_deref(),
            Some("gitlab.example")
        );
        assert_eq!(
            gitlab_webhook_host(&empty_url).as_deref(),
            Some("gitlab.example")
        );
    }

    #[test]
    fn project_url_must_be_valid_and_agree_with_header() {
        let invalid = json!({
            "instanceHost": "gitlab.example",
            "payload": { "project": { "web_url": "not a URL" } }
        });
        let mismatch = json!({
            "instanceHost": "other.example",
            "payload": { "project": { "web_url": "https://gitlab.example/group/project" } }
        });
        let malformed_port = json!({
            "payload": { "project": { "web_url": "https://gitlab.example:65536/group/project" } }
        });
        assert_eq!(gitlab_webhook_host(&invalid), None);
        assert_eq!(gitlab_webhook_host(&mismatch), None);
        assert_eq!(gitlab_webhook_host(&malformed_port), None);
    }

    #[test]
    fn payload_url_host_is_used_when_header_matches_after_normalization() {
        let parsed = json!({
            "instanceHost": " GITLAB.EXAMPLE. ",
            "payload": { "project": { "web_url": "https://gitlab.example/group/project" } }
        });
        assert_eq!(
            gitlab_webhook_host(&parsed).as_deref(),
            Some("gitlab.example")
        );
    }
}
