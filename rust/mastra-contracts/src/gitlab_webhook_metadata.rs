//! Pure projection of parsed GitLab webhook metadata.
//!
//! Pinned source: `@mastra/factory/dist/integrations/gitlab/webhook.js`,
//! `normalizeGitLabWebhookMetadata` (109–126).

use serde_json::{Map, Value};

/// Projects the metadata fields used by Factory from a parsed webhook.
///
/// Missing JavaScript `undefined` properties are omitted from the JSON value;
/// explicit `null` is retained for `event`, and optional metadata is omitted.
pub fn normalize_gitlab_webhook_metadata(parsed: &Value) -> Value {
    let payload = parsed.get("payload");
    let project = payload
        .and_then(|value| value.get("project"))
        .and_then(as_object);
    let attributes = payload
        .and_then(|value| value.get("object_attributes"))
        .and_then(as_object);
    let issue = payload
        .and_then(|value| value.get("issue"))
        .and_then(as_object);
    let merge_request = payload
        .and_then(|value| value.get("merge_request"))
        .and_then(as_object);
    let user = payload
        .and_then(|value| value.get("user"))
        .and_then(as_object);
    let event = parsed.get("event");
    let object_iid = attributes
        .and_then(|object| object.get("iid"))
        .and_then(finite_number);
    let noteable_type = attributes
        .and_then(|object| object.get("noteable_type"))
        .and_then(nonempty_string);

    let issue_iid = if event.is_some_and(|value| value == "Issue Hook") {
        object_iid
    } else if noteable_type == Some("Issue") {
        issue
            .and_then(|object| object.get("iid"))
            .and_then(finite_number)
            .or(object_iid)
    } else {
        None
    };
    let merge_request_iid = if event.is_some_and(|value| value == "Merge Request Hook") {
        object_iid
    } else if noteable_type == Some("MergeRequest") {
        merge_request
            .and_then(|object| object.get("iid"))
            .and_then(finite_number)
            .or(object_iid)
    } else {
        None
    };
    let sender = payload
        .and_then(|value| value.get("user_username"))
        .and_then(nonempty_string)
        .or_else(|| {
            user.and_then(|object| object.get("username"))
                .and_then(nonempty_string)
        })
        .or_else(|| {
            user.and_then(|object| object.get("name"))
                .and_then(nonempty_string)
        });

    let mut metadata = Map::new();
    if let Some(event) = event {
        metadata.insert("event".to_owned(), event.clone());
    }
    insert_optional(
        &mut metadata,
        "projectId",
        project
            .and_then(|object| object.get("id"))
            .and_then(finite_number)
            .cloned(),
    );
    insert_optional(
        &mut metadata,
        "projectPath",
        project
            .and_then(|object| object.get("path_with_namespace"))
            .and_then(nonempty_string),
    );
    insert_optional(&mut metadata, "issueIid", issue_iid.cloned());
    insert_optional(&mut metadata, "mergeRequestIid", merge_request_iid.cloned());
    insert_optional(&mut metadata, "noteableType", noteable_type);
    insert_optional(&mut metadata, "sender", sender);
    Value::Object(metadata)
}

fn as_object(value: &Value) -> Option<&Map<String, Value>> {
    value.as_object()
}

fn nonempty_string(value: &Value) -> Option<&str> {
    value.as_str().filter(|string| !string.is_empty())
}

fn finite_number(value: &Value) -> Option<&Value> {
    value
        .as_number()
        .filter(|number| number.as_f64().is_some_and(f64::is_finite))
        .map(|_| value)
}

fn insert_optional<T>(metadata: &mut Map<String, Value>, key: &str, value: Option<T>)
where
    T: Into<Value>,
{
    if let Some(value) = value {
        metadata.insert(key.to_owned(), value.into());
    }
}

#[cfg(test)]
mod tests {
    use super::normalize_gitlab_webhook_metadata;
    use serde_json::json;

    #[test]
    fn issue_hook_uses_object_attributes_and_preserves_metadata_order() {
        let parsed = json!({
            "event": "Issue Hook",
            "payload": {
                "project": {"id": 42, "path_with_namespace": "group/project"},
                "object_attributes": {"iid": 7, "noteable_type": "Issue"},
                "issue": {"iid": 99},
                "user_username": "sender",
                "user": {"username": "fallback", "name": "Sender Name"}
            }
        });

        assert_eq!(
            normalize_gitlab_webhook_metadata(&parsed).to_string(),
            r#"{"event":"Issue Hook","projectId":42,"projectPath":"group/project","issueIid":7,"noteableType":"Issue","sender":"sender"}"#
        );
    }

    #[test]
    fn note_hook_uses_noteable_resource_iid_before_object_attributes() {
        let issue_note = json!({
            "event": "Note Hook",
            "payload": {
                "object_attributes": {"iid": 5, "noteable_type": "Issue"},
                "issue": {"iid": 8},
                "user": {"username": "", "name": "User Name"}
            }
        });
        let merge_request_note = json!({
            "event": "Note Hook",
            "payload": {
                "object_attributes": {"iid": 5, "noteable_type": "MergeRequest"},
                "merge_request": {"iid": 11},
                "user_username": ""
            }
        });

        assert_eq!(
            normalize_gitlab_webhook_metadata(&issue_note),
            json!({"event":"Note Hook", "issueIid":8, "noteableType":"Issue", "sender":"User Name"})
        );
        assert_eq!(
            normalize_gitlab_webhook_metadata(&merge_request_note),
            json!({"event":"Note Hook", "mergeRequestIid":11, "noteableType":"MergeRequest"})
        );
    }

    #[test]
    fn merge_request_hook_uses_attributes_and_filters_empty_or_invalid_metadata() {
        let parsed = json!({
            "event": "Merge Request Hook",
            "payload": {
                "project": [],
                "object_attributes": {"iid": "12", "noteable_type": ""},
                "merge_request": {"iid": 13},
                "user": ["not", "an", "object"]
            }
        });

        assert_eq!(
            normalize_gitlab_webhook_metadata(&parsed),
            json!({"event":"Merge Request Hook"})
        );
    }

    #[test]
    fn non_matching_events_keep_only_matching_note_metadata_and_event_null_is_preserved() {
        let parsed = json!({
            "event": "Push Hook",
            "payload": {
                "object_attributes": {"iid": 5, "noteable_type": "Issue"},
                "issue": {"iid": null},
                "user_username": null,
                "user": {"username": "name"}
            }
        });
        let null_event = json!({"event": null, "payload": {"project": {"id": null}}});

        assert_eq!(
            normalize_gitlab_webhook_metadata(&parsed),
            json!({"event":"Push Hook", "issueIid":5, "noteableType":"Issue", "sender":"name"})
        );
        assert_eq!(
            normalize_gitlab_webhook_metadata(&null_event).to_string(),
            r#"{"event":null}"#
        );
    }
}
