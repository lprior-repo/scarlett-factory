//! Pure projection of GitLab merge-request webhook deliveries into notifications.
//!
//! Pinned source: `@mastra/factory/dist/integrations/gitlab/webhook-dispatch.js`,
//! `classifyGitLabWebhook` (38–122) and `notificationTargetUrl` (123–127).

use serde_json::{Map, Value, json};

use crate::gitlab_subscription_key::merge_request_url;
use crate::gitlab_webhook_host::gitlab_webhook_host;

/// Classifies synthetic parsed GitLab event data, returning `None` for unsupported events/actions.
pub fn classify_gitlab_webhook(parsed: &Value) -> Option<Value> {
    let event = parsed.get("event")?.as_str()?;
    let payload = parsed.get("payload")?.as_object()?;
    let project = payload.get("project").and_then(Value::as_object);
    let attributes = payload
        .get("object_attributes")
        .and_then(Value::as_object)?;
    let user = payload.get("user").and_then(Value::as_object);

    let host = gitlab_webhook_host(parsed).filter(|host| !host.is_empty())?;

    let project_id = project?
        .get("id")
        .and_then(finite_number)
        .filter(|number| *number != 0.0)?;
    let project_path = project?
        .get("path_with_namespace")
        .and_then(nonempty_string)?;
    let sender = payload
        .get("user_username")
        .and_then(nonempty_string)
        .or_else(|| {
            user.and_then(|user| user.get("username"))
                .and_then(nonempty_string)
        });
    let sender_id = user
        .and_then(|user| user.get("id"))
        .and_then(finite_number)
        .or_else(|| payload.get("user_id").and_then(finite_number));

    let action;
    let mut terminal = false;
    let (kind, priority, label, merge_request_iid) = if event == "Merge Request Hook" {
        action = attributes
            .get("action")
            .and_then(Value::as_str)
            .map(str::to_lowercase)
            .unwrap_or_default();
        let iid = attributes
            .get("iid")
            .and_then(finite_number)
            .filter(|number| *number != 0.0)?;
        let projection = match action.as_str() {
            "approved" => ("review-approved", "urgent", "approved the merge request"),
            "unapproved" => ("review-dismissed", "high", "revoked an approval"),
            "merge" => {
                terminal = true;
                ("pull-request-merged", "urgent", "merged the merge request")
            }
            "close" => {
                terminal = true;
                ("pull-request-closed", "urgent", "closed the merge request")
            }
            "reopen" => (
                "pull-request-reopened",
                "high",
                "reopened the merge request",
            ),
            "update" if attributes.get("oldrev").and_then(nonempty_string).is_some() => {
                ("pull-request-synchronize", "medium", "pushed new commits")
            }
            "update" => ("pull-request-edited", "low", "edited the merge request"),
            _ => return None,
        };
        (projection.0, projection.1, projection.2, iid)
    } else if event == "Note Hook"
        && attributes.get("noteable_type").and_then(nonempty_string) == Some("MergeRequest")
    {
        action = "created".to_owned();
        let iid = payload
            .get("merge_request")
            .and_then(Value::as_object)
            .and_then(|merge_request| merge_request.get("iid"))
            .and_then(finite_number)
            .filter(|number| *number != 0.0)?;
        if attributes.get("type").and_then(nonempty_string) == Some("DiffNote") {
            (
                "review-comment-created",
                "high",
                "left a review comment",
                iid,
            )
        } else {
            ("issue-comment-created", "high", "commented", iid)
        }
    } else {
        return None;
    };

    let actor = sender.map_or_else(String::new, |sender| format!("{sender} "));
    let mut metadata = Map::new();
    metadata.insert("event".into(), json!(event));
    metadata.insert("action".into(), json!(action));
    metadata.insert("host".into(), json!(host));
    metadata.insert("projectId".into(), json!(project_id));
    metadata.insert("projectPath".into(), json!(project_path));
    metadata.insert("mergeRequestIid".into(), json!(merge_request_iid));
    if let Some(sender) = sender {
        metadata.insert("sender".into(), json!(sender));
    }
    if let Some(sender_id) = sender_id {
        metadata.insert("senderId".into(), json!(sender_id));
    }
    if let Some(delivery_id) = parsed.get("deliveryId") {
        metadata.insert("deliveryId".into(), delivery_id.clone());
    }
    Some(json!({
        "action": action,
        "kind": kind,
        "priority": priority,
        "summary": format!("{actor}{label} on {project_path}!{}", js_number_string(merge_request_iid)),
        "terminal": terminal,
        "metadata": Value::Object(metadata),
        "payload": Value::Object(payload.clone()),
    }))
}

/// Returns the comment URL when present, otherwise the canonical merge-request URL.
pub fn notification_target_url(notification: &Value) -> Option<String> {
    let attributes = notification
        .get("payload")?
        .get("object_attributes")
        .and_then(Value::as_object);
    if let Some(url) = attributes
        .and_then(|attributes| attributes.get("url"))
        .and_then(nonempty_string)
    {
        return Some(url.to_owned());
    }
    let metadata = notification.get("metadata")?.as_object()?;
    let host = metadata.get("host").and_then(nonempty_string)?;
    let project_path = metadata.get("projectPath").and_then(nonempty_string)?;
    let iid = metadata.get("mergeRequestIid").and_then(finite_number)?;
    Some(merge_request_url(host, project_path, js_number_string(iid)))
}

fn nonempty_string(value: &Value) -> Option<&str> {
    value.as_str().filter(|value| !value.is_empty())
}

fn finite_number(value: &Value) -> Option<f64> {
    value
        .as_number()?
        .as_f64()
        .filter(|number| number.is_finite())
}

fn js_number_string(number: f64) -> String {
    ryu_js::Buffer::new().format(number).to_owned()
}

#[cfg(test)]
mod tests {
    use super::{classify_gitlab_webhook, notification_target_url};
    use serde_json::{Value, json};

    fn event(action: &str) -> Value {
        json!({
            "event": "Merge Request Hook",
            "instanceHost": "gitlab.example.com",
            "deliveryId": "delivery-1",
            "payload": {
                "project": {"id": 8, "path_with_namespace": "team/repo", "web_url": "https://gitlab.example.com/team/repo"},
                "object_attributes": {"action": action, "iid": 42},
                "user": {"id": 9, "username": "alice"}
            }
        })
    }

    #[test]
    fn classifies_supported_merge_request_actions() {
        for (action, kind, priority, terminal) in [
            ("APPROVED", "review-approved", "urgent", false),
            ("unapproved", "review-dismissed", "high", false),
            ("merge", "pull-request-merged", "urgent", true),
            ("close", "pull-request-closed", "urgent", true),
            ("reopen", "pull-request-reopened", "high", false),
            ("update", "pull-request-edited", "low", false),
        ] {
            let result = classify_gitlab_webhook(&event(action)).unwrap_or_default();
            assert_eq!(result["kind"], kind);
            assert_eq!(result["priority"], priority);
            assert_eq!(result["terminal"], terminal);
            assert_eq!(result["metadata"]["deliveryId"], "delivery-1");
        }
        let mut pushed = event("update");
        pushed["payload"]["object_attributes"]["oldrev"] = json!("abc");
        assert_eq!(
            classify_gitlab_webhook(&pushed).unwrap_or_default()["kind"],
            "pull-request-synchronize"
        );
    }

    #[test]
    fn classifies_merge_request_notes_and_prefers_comment_url() {
        let input = json!({
            "event": "Note Hook", "instanceHost": "gitlab.example.com",
            "payload": {
                "project": {"id": 8, "path_with_namespace": "team/repo"},
                "object_attributes": {"noteable_type": "MergeRequest", "type": "DiffNote", "url": "https://gitlab.example.com/comment/1"},
                "merge_request": {"iid": 42}, "user_username": "bob"
            }
        });
        let notification = classify_gitlab_webhook(&input).unwrap_or_default();
        assert_eq!(notification["kind"], "review-comment-created");
        assert_eq!(
            notification["summary"],
            "bob left a review comment on team/repo!42"
        );
        assert_eq!(
            notification_target_url(&notification).as_deref(),
            Some("https://gitlab.example.com/comment/1")
        );
    }

    #[test]
    fn rejects_ignored_actions_events_and_mismatched_hosts() {
        assert!(classify_gitlab_webhook(&event("opened")).is_none());
        let mut changed_event = event("update");
        changed_event["event"] = json!("Push Hook");
        assert!(classify_gitlab_webhook(&changed_event).is_none());
        let mut mismatched_host = event("update");
        mismatched_host["payload"]["project"]["web_url"] = json!("https://other.example/team/repo");
        assert!(classify_gitlab_webhook(&mismatched_host).is_none());
    }

    #[test]
    fn builds_canonical_merge_request_url_when_comment_url_is_absent() {
        let notification = classify_gitlab_webhook(&event("close")).unwrap_or_default();
        assert_eq!(
            notification_target_url(&notification).as_deref(),
            Some("https://gitlab.example.com/team/repo/-/merge_requests/42")
        );
    }
}
