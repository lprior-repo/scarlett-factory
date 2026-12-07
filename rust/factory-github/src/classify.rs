//! Notification classification (`classifyGithubWebhook`): which deliveries wake a session, and how urgently.

use serde_json::{Map, Value};

use crate::js::js_number_string;
use crate::metadata::{Metadata, get_object, get_string, normalize};
use crate::request::ParsedWebhook;

/// Notification priority, matching the original string values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Priority {
    Urgent,
    High,
    Medium,
    Low,
}

impl Priority {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Urgent => "urgent",
            Self::High => "high",
            Self::Medium => "medium",
            Self::Low => "low",
        }
    }
}

/// The pull request a notification targets, with the required identifiers present.
#[derive(Debug, Clone, PartialEq)]
pub struct Target {
    pub repository: String,
    pub repository_id: f64,
    pub installation_id: f64,
    pub pull_request_number: f64,
}

/// A classified delivery, borrowing the parsed payload.
#[derive(Debug, Clone, PartialEq)]
pub struct Notification<'a> {
    pub action: String,
    pub kind: String,
    pub priority: Priority,
    pub summary: String,
    pub terminal: bool,
    pub metadata: Metadata,
    pub target: Target,
    pub payload: &'a Map<String, Value>,
}

fn notification_summary(metadata: &Metadata, target: &Target, label: &str) -> String {
    let sender = metadata
        .sender
        .as_deref()
        .map(|sender| format!("{sender} "))
        .unwrap_or_default();
    format!(
        "{sender}{label} on {}#{}",
        target.repository,
        js_number_string(target.pull_request_number)
    )
}

/// Classifies a delivery into a notification, or `None` when no rule covers it.
pub fn classify(parsed: &ParsedWebhook) -> Option<Notification<'_>> {
    let payload = &parsed.payload;
    let metadata = normalize(&parsed.event, &parsed.delivery_id, payload);
    let action = metadata.action.clone()?;
    let target = Target {
        repository: metadata.repository.clone()?,
        repository_id: nonzero(metadata.repository_id)?,
        installation_id: nonzero(metadata.installation_id)?,
        pull_request_number: nonzero(metadata.pull_request_number)?,
    };
    let event = parsed.event.as_str();

    let (priority, kind, label, terminal) = if event == "pull_request_review"
        && action == "submitted"
    {
        let state =
            get_string(get_object(payload.get("review")).and_then(|review| review.get("state")))
                .map(|state| state.to_lowercase().replace('_', "-"));
        let state = state.as_deref();
        let (kind, label) = match state {
            Some("approved") => ("review-approved", "approved the pull request"),
            Some("changes-requested") => ("review-changes-requested", "requested changes"),
            _ => ("review-submitted", "submitted a review"),
        };
        let label = label.to_owned();
        let priority = if matches!(state, Some("approved" | "changes-requested")) {
            Priority::Urgent
        } else {
            Priority::High
        };
        (priority, kind.to_owned(), label, false)
    } else if event == "pull_request" && action == "closed" {
        let merged = get_object(payload.get("pull_request"))
            .and_then(|pr| pr.get("merged"))
            .and_then(Value::as_bool)
            == Some(true);
        let (kind, label) = if merged {
            ("pull-request-merged", "merged the pull request")
        } else {
            ("pull-request-closed", "closed the pull request")
        };
        let label = label.to_owned();
        (Priority::Urgent, kind.to_owned(), label, true)
    } else if event == "issue_comment" && action == "created" {
        (
            Priority::High,
            "issue-comment-created".to_owned(),
            "commented".to_owned(),
            false,
        )
    } else if event == "pull_request_review_comment" && action == "created" {
        (
            Priority::High,
            "review-comment-created".to_owned(),
            "left a review comment".to_owned(),
            false,
        )
    } else if event == "pull_request" && action == "reopened" {
        (
            Priority::High,
            "pull-request-reopened".to_owned(),
            "reopened the pull request".to_owned(),
            false,
        )
    } else if event == "pull_request_review" && action == "dismissed" {
        (
            Priority::High,
            "review-dismissed".to_owned(),
            "dismissed a review".to_owned(),
            false,
        )
    } else if event == "pull_request"
        && matches!(
            action.as_str(),
            "synchronize"
                | "ready_for_review"
                | "converted_to_draft"
                | "assigned"
                | "unassigned"
                | "review_requested"
                | "review_request_removed"
        )
    {
        (
            Priority::Medium,
            format!("pull-request-{}", action.replace('_', "-")),
            action.replace('_', " "),
            false,
        )
    } else if event == "pull_request"
        && matches!(
            action.as_str(),
            "edited" | "labeled" | "unlabeled" | "milestoned" | "demilestoned"
        )
    {
        (
            Priority::Low,
            format!("pull-request-{}", action.replace('_', "-")),
            action.replace('_', " "),
            false,
        )
    } else {
        return None;
    };

    let summary = notification_summary(&metadata, &target, &label);
    Some(Notification {
        action,
        kind,
        priority,
        summary,
        terminal,
        metadata,
        target,
        payload,
    })
}

/// `Some(value)` when truthy in JavaScript: present and non-zero.
fn nonzero(value: Option<f64>) -> Option<f64> {
    value.filter(|number| *number != 0.0)
}
