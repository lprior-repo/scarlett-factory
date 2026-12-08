//! Port of `eventName` (`rules.js` 126–146).

use mastra_contracts::gitlab_webhook_request::ParsedGitLabWebhook;
use serde_json::Value;

/// The factory event a GitLab delivery maps to, `None` when it maps to none.
pub fn event_name(parsed: &ParsedGitLabWebhook) -> Option<&'static str> {
    let attributes = parsed
        .payload
        .get("object_attributes")
        .and_then(Value::as_object);
    let action = attributes
        .and_then(|attributes| attributes.get("action"))
        .and_then(Value::as_str)
        .filter(|action| !action.is_empty())
        .map(str::to_lowercase);
    let action = action.as_deref();
    match parsed.event.as_str() {
        "Issue Hook" => Some(match action {
            Some("open") => "issueOpened",
            Some("reopen") => "issueReopened",
            Some("close") => "issueClosed",
            _ => "issueUpdated",
        }),
        "Note Hook" => {
            let noteable_type = attributes
                .and_then(|attributes| attributes.get("noteable_type"))
                .and_then(Value::as_str)
                .filter(|kind| !kind.is_empty());
            match noteable_type {
                Some("Issue") => Some("issueCommented"),
                Some("MergeRequest") => Some("mergeRequestCommented"),
                _ => None,
            }
        }
        "Merge Request Hook" => Some(match action {
            Some("open" | "reopen") => "mergeRequestOpened",
            Some("merge") => "mergeRequestMerged",
            Some("close") => "mergeRequestClosed",
            _ => "mergeRequestUpdated",
        }),
        _ => None,
    }
}
