use scarlett_core::contracts::gitlab_webhook_request::ParsedGitLabWebhook;
use serde::{Serialize, Serializer};
use serde_json::{Map, Value};
use url::Url;

use crate::gitlab::subscriptions::normalize_subscription_host;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Priority {
    Urgent,
    High,
    Medium,
    Low,
}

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

pub(crate) fn js_text(value: f64) -> String {
    if value.fract() == 0.0 && value.abs() < 9.0e15 {
        (value as i64).to_string()
    } else {
        value.to_string()
    }
}

pub(crate) fn js_number_value(value: f64) -> Value {
    if value.fract() == 0.0 && value.abs() < 9.0e15 {
        Value::from(value as i64)
    } else {
        Value::from(value)
    }
}

fn string(value: Option<&Value>) -> Option<&str> {
    value
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
}

fn number(value: Option<&Value>) -> Option<f64> {
    value.and_then(Value::as_f64)
}

fn child<'a>(map: Option<&'a Map<String, Value>>, key: &str) -> Option<&'a Map<String, Value>> {
    map?.get(key)?.as_object()
}

fn field<'a>(map: Option<&'a Map<String, Value>>, key: &str) -> Option<&'a Value> {
    map?.get(key)
}

fn url_host(url: &Url) -> String {
    let host = match url.host_str() {
        Some(host) => host,
        None => "",
    };
    match url.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_owned(),
    }
}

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

type Classification = (NotificationKind, Priority, &'static str, bool);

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
        let action = match string(attributes.get("action")) {
            Some(action) => action.to_lowercase(),
            None => String::new(),
        };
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

    let actor = match sender {
        Some(sender) => format!("{sender} "),
        None => String::new(),
    };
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
