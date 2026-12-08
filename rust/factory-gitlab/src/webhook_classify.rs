//! Classification of a GitLab delivery into a notification, and the instance
//! host it came from.
//!
//! Pinned source: `@mastra/factory/dist/integrations/gitlab/webhook-dispatch.js`
//! (`gitlabWebhookHost`, `classifyGitLabWebhook`). Dispatch to subscriptions is
//! not ported here; see `rust/MAP.md`.

use mastra_contracts::gitlab_webhook_request::ParsedGitLabWebhook;
use serde::{Serialize, Serializer};
use serde_json::{Map, Value};
use url::Url;

use crate::subscriptions::normalize_subscription_host;

/// Delivery priority, lowercase on the wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Priority {
    Urgent,
    High,
    Medium,
    Low,
}

/// Notification kind, kebab-case on the wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum NotificationKind {
    ReviewApproved,
    ReviewDismissed,
    PullRequestMerged,
    PullRequestClosed,
    PullRequestReopened,
    PullRequestSynchronize,
    PullRequestEdited,
    ReviewCommentCreated,
    IssueCommentCreated,
}

/// Routing metadata for a classified delivery.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NotificationMetadata {
    pub event: String,
    pub action: String,
    pub host: String,
    #[serde(serialize_with = "js_number")]
    pub project_id: f64,
    pub project_path: String,
    #[serde(serialize_with = "js_number")]
    pub merge_request_iid: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sender: Option<String>,
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "js_number_opt"
    )]
    pub sender_id: Option<f64>,
    pub delivery_id: String,
}

/// A classified GitLab delivery, ready to dispatch.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GitLabNotification {
    pub action: String,
    pub kind: NotificationKind,
    pub priority: Priority,
    pub summary: String,
    pub terminal: bool,
    pub metadata: NotificationMetadata,
    pub payload: Value,
}

/// JS `Number` serialization: integral values as integers, others as floats.
fn js_number<S: Serializer>(value: &f64, serializer: S) -> Result<S::Ok, S::Error> {
    if value.fract() == 0.0 && value.abs() < 9.0e15 {
        serializer.serialize_i64(*value as i64)
    } else {
        serializer.serialize_f64(*value)
    }
}

fn js_number_opt<S: Serializer>(value: &Option<f64>, serializer: S) -> Result<S::Ok, S::Error> {
    match value {
        Some(number) => js_number(number, serializer),
        None => serializer.serialize_none(),
    }
}

/// JS `String(number)` for the summary text and dispatch targets.
pub(crate) fn js_text(value: f64) -> String {
    if value.fract() == 0.0 && value.abs() < 9.0e15 {
        (value as i64).to_string()
    } else {
        value.to_string()
    }
}

/// A JS number as a JSON value: integral numbers stay integers.
pub(crate) fn js_number_value(value: f64) -> Value {
    if value.fract() == 0.0 && value.abs() < 9.0e15 {
        Value::from(value as i64)
    } else {
        Value::from(value)
    }
}

/// JS `getString`: a non-empty string, otherwise absent.
fn string(value: Option<&Value>) -> Option<&str> {
    value
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
}

/// JS `getNumber`: a number, otherwise absent.
fn number(value: Option<&Value>) -> Option<f64> {
    value.and_then(Value::as_f64)
}

fn child<'a>(map: Option<&'a Map<String, Value>>, key: &str) -> Option<&'a Map<String, Value>> {
    map?.get(key)?.as_object()
}

fn field<'a>(map: Option<&'a Map<String, Value>>, key: &str) -> Option<&'a Value> {
    map?.get(key)
}

/// `host[:port]` of a parsed URL, as the WHATWG `URL.host` getter reports it.
fn url_host(url: &Url) -> String {
    let host = url.host_str().unwrap_or("");
    match url.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_owned(),
    }
}

/// The GitLab instance a delivery came from: the project's `web_url` host, which
/// must agree with the declared instance header when one was sent. A mismatch
/// or an unparseable `web_url` yields `None`. An empty string can be returned
/// for a declared host that normalizes to nothing, as in the original.
pub fn gitlab_webhook_host(parsed: &ParsedGitLabWebhook) -> Option<String> {
    let declared = parsed
        .instance_host
        .as_deref()
        .map(normalize_subscription_host);
    let payload = parsed.payload.as_object();
    let project = child(payload, "project");
    let Some(project_url) = string(field(project, "web_url")) else {
        return declared;
    };
    let Ok(url) = Url::parse(project_url) else {
        return None;
    };
    let payload_host = normalize_subscription_host(&url_host(&url));
    if declared
        .as_deref()
        .is_some_and(|host| !host.is_empty() && host != payload_host)
    {
        return None;
    }
    Some(payload_host)
}

/// Kind, priority, label and terminal flag of a classified delivery.
type Classification = (NotificationKind, Priority, &'static str, bool);

/// Classification of a merge request hook by its `object_attributes.action`.
fn merge_request_classification(
    action: &str,
    attributes: &Map<String, Value>,
) -> Option<Classification> {
    Some(match action {
        "approved" => (
            NotificationKind::ReviewApproved,
            Priority::Urgent,
            "approved the merge request",
            false,
        ),
        "unapproved" => (
            NotificationKind::ReviewDismissed,
            Priority::High,
            "revoked an approval",
            false,
        ),
        "merge" => (
            NotificationKind::PullRequestMerged,
            Priority::Urgent,
            "merged the merge request",
            true,
        ),
        "close" => (
            NotificationKind::PullRequestClosed,
            Priority::Urgent,
            "closed the merge request",
            true,
        ),
        "reopen" => (
            NotificationKind::PullRequestReopened,
            Priority::High,
            "reopened the merge request",
            false,
        ),
        "update" if string(attributes.get("oldrev")).is_some() => (
            NotificationKind::PullRequestSynchronize,
            Priority::Medium,
            "pushed new commits",
            false,
        ),
        "update" => (
            NotificationKind::PullRequestEdited,
            Priority::Low,
            "edited the merge request",
            false,
        ),
        _ => return None,
    })
}

/// Kind and label of a merge request note: a diff note is a review comment.
fn note_kind_and_label(attributes: &Map<String, Value>) -> (NotificationKind, &'static str) {
    if string(attributes.get("type")) == Some("DiffNote") {
        (
            NotificationKind::ReviewCommentCreated,
            "left a review comment",
        )
    } else {
        (NotificationKind::IssueCommentCreated, "commented")
    }
}

/// Classifies a delivery into a notification, or `None` when it is not one the
/// integration acts on.
pub fn classify_gitlab_webhook(parsed: &ParsedGitLabWebhook) -> Option<GitLabNotification> {
    let payload = parsed.payload.as_object()?;
    let project = child(Some(payload), "project");
    let attributes = child(Some(payload), "object_attributes")?;
    let user = child(Some(payload), "user");

    let host = gitlab_webhook_host(parsed).filter(|host| !host.is_empty())?;
    let project_id = number(field(project, "id")).filter(|id| *id != 0.0)?;
    let project_path = string(field(project, "path_with_namespace"))?;
    let sender = string(payload.get("user_username")).or(string(field(user, "username")));
    let sender_id = number(field(user, "id")).or(number(payload.get("user_id")));

    let event = parsed.event.as_str();
    let (action, iid, (kind, priority, label, terminal)) = if event == "Merge Request Hook" {
        let action = string(attributes.get("action"))
            .map(str::to_lowercase)
            .unwrap_or_default();
        let classification = merge_request_classification(&action, attributes)?;
        (action, number(attributes.get("iid")), classification)
    } else if event == "Note Hook"
        && string(attributes.get("noteable_type")) == Some("MergeRequest")
    {
        let iid = number(field(child(Some(payload), "merge_request"), "iid"));
        let (kind, label) = note_kind_and_label(attributes);
        (
            "created".to_owned(),
            iid,
            (kind, Priority::High, label, false),
        )
    } else {
        return None;
    };
    let iid = iid.filter(|iid| *iid != 0.0)?;

    let actor = sender
        .map(|sender| format!("{sender} "))
        .unwrap_or_default();
    let summary = format!("{actor}{label} on {project_path}!{}", js_text(iid));
    Some(GitLabNotification {
        action: action.clone(),
        kind,
        priority,
        summary,
        terminal,
        metadata: NotificationMetadata {
            event: parsed.event.clone(),
            action,
            host,
            project_id,
            project_path: project_path.to_owned(),
            merge_request_iid: iid,
            sender: sender.map(str::to_owned),
            sender_id,
            delivery_id: parsed.delivery_id.clone(),
        },
        payload: parsed.payload.clone(),
    })
}
