//! Event metadata extracted from a webhook payload (`normalizeGithubWebhookMetadata`).

use serde_json::{Map, Value};

/// Non-empty string, as the original `getString`.
pub fn get_string(value: Option<&Value>) -> Option<&str> {
    value
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
}

/// Finite number, as the original `getNumber`.
pub fn get_number(value: Option<&Value>) -> Option<f64> {
    value
        .and_then(Value::as_f64)
        .filter(|number| number.is_finite())
}

/// Object (non-array), as the original `getObject`.
pub fn get_object(value: Option<&Value>) -> Option<&Map<String, Value>> {
    value.and_then(Value::as_object)
}

/// Metadata shared by every notification, derived from the payload.
#[derive(Debug, Clone, PartialEq)]
pub struct Metadata {
    pub event: String,
    pub action: Option<String>,
    pub delivery_id: String,
    pub repository: Option<String>,
    pub repository_id: Option<f64>,
    pub issue_number: Option<f64>,
    pub pull_request_number: Option<f64>,
    pub sender: Option<String>,
    pub sender_type: Option<String>,
    pub installation_id: Option<f64>,
}

/// Builds the metadata record, including the issue-comment fallback for pull request numbers.
pub fn normalize(event: &str, delivery_id: &str, payload: &Map<String, Value>) -> Metadata {
    let repository = get_object(payload.get("repository"));
    let issue = get_object(payload.get("issue"));
    let pull_request = get_object(payload.get("pull_request"));
    let sender = get_object(payload.get("sender"));
    let installation = get_object(payload.get("installation"));
    let issue_pull_request = issue.and_then(|issue| issue.get("pull_request"));

    let issue_number = get_number(issue.and_then(|issue| issue.get("number")));
    let pull_request_number =
        get_number(pull_request.and_then(|pr| pr.get("number"))).or_else(|| {
            if event == "issue_comment" && get_object(issue_pull_request).is_some() {
                issue_number
            } else {
                None
            }
        });

    Metadata {
        event: event.to_owned(),
        action: get_string(payload.get("action")).map(str::to_owned),
        delivery_id: delivery_id.to_owned(),
        repository: get_string(repository.and_then(|repo| repo.get("full_name")))
            .map(str::to_owned),
        repository_id: get_number(repository.and_then(|repo| repo.get("id"))),
        issue_number,
        pull_request_number,
        sender: get_string(sender.and_then(|sender| sender.get("login"))).map(str::to_owned),
        sender_type: get_string(sender.and_then(|sender| sender.get("type"))).map(str::to_owned),
        installation_id: get_number(installation.and_then(|installation| installation.get("id"))),
    }
}
