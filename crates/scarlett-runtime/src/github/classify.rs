use serde_json::{Map, Value};

use crate::github::js::js_number_string;
use crate::github::metadata::{Metadata, get_object, get_string, normalize};
use crate::github::request::ParsedWebhook;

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

#[derive(Debug, Clone, PartialEq)]
pub struct Target {
    pub repository: String,
    pub repository_id: f64,
    pub installation_id: f64,
    pub pull_request_number: f64,
}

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
    let sender = match metadata.sender.as_deref() {
        Some(sender) => format!("{sender} "),
        None => String::new(),
    };
    format!(
        "{sender}{label} on {}#{}",
        target.repository,
        js_number_string(target.pull_request_number)
    )
}

fn classify_event(
    event: &str,
    action: &str,
    payload: &Map<String, Value>,
) -> Option<(Priority, String, String, bool)> {
    let outcome = if event == "pull_request_review" && action == "submitted" {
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
    } else {
        return classify_simple_event(event, action);
    };
    Some(outcome)
}

fn classify_simple_event(event: &str, action: &str) -> Option<(Priority, String, String, bool)> {
    let simple = match (event, action) {
        ("issue_comment", "created") => (Priority::High, "issue-comment-created", "commented"),
        ("pull_request_review_comment", "created") => (
            Priority::High,
            "review-comment-created",
            "left a review comment",
        ),
        ("pull_request", "reopened") => (
            Priority::High,
            "pull-request-reopened",
            "reopened the pull request",
        ),
        ("pull_request_review", "dismissed") => {
            (Priority::High, "review-dismissed", "dismissed a review")
        }
        _ => {
            let priority = if event == "pull_request"
                && matches!(
                    action,
                    "synchronize"
                        | "ready_for_review"
                        | "converted_to_draft"
                        | "assigned"
                        | "unassigned"
                        | "review_requested"
                        | "review_request_removed"
                ) {
                Priority::Medium
            } else if event == "pull_request"
                && matches!(
                    action,
                    "edited" | "labeled" | "unlabeled" | "milestoned" | "demilestoned"
                )
            {
                Priority::Low
            } else {
                return None;
            };
            return Some((
                priority,
                format!("pull-request-{}", action.replace('_', "-")),
                action.replace('_', " "),
                false,
            ));
        }
    };
    Some((simple.0, simple.1.to_owned(), simple.2.to_owned(), false))
}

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
    let (priority, kind, label, terminal) =
        classify_event(parsed.event.as_str(), &action, payload)?;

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

fn nonzero(value: Option<f64>) -> Option<f64> {
    value.filter(|number| *number != 0.0)
}
