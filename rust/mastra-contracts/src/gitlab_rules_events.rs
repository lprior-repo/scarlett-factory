//! Pure projections of GitLab deliveries into board and activity event facts.
//!
//! Pinned source: `@mastra/factory/dist/integrations/gitlab/rules.js`
//! (`activitySignalFor` 84–98, `boardEventFor` 100–110, `updateEventFor` 116–125),
//! plus `factory-contract/dist/index.js` (`listChange` 399–406,
//! `updateEventFacts` 434–444, `closeReason` 509–511).

use serde_json::{Map, Value, json};

const FACTORY_MANAGED_LABELS: [&str; 2] = ["status: needs approval", "status: auto-triaged"];

/// Projects issue-comment and issue-edit deliveries into persistent activity signals.
/// Missing optional context fields and ineligible actors produce no signal.
pub fn activity_signal_for(context: &Value, delivery: &Value) -> Option<Value> {
    let event_name = context.get("event").and_then(Value::as_str)?;
    let event = match (event_name, truthy(delivery.get("noteEdited"))) {
        ("issueCommented", false) => "work_item.commented",
        ("issueUpdated", _) if truthy(delivery.get("edited")) => "work_item.edited",
        _ => return None,
    };
    if !truthy(context.get("item")) || !truthy(context.get("issue")) {
        return None;
    }
    let actor = context.get("actor")?;
    if actor.get("type").and_then(Value::as_str) != Some("gitlab")
        || truthy(actor.get("factoryAuthored"))
    {
        return None;
    }
    let ingress_id = js_interpolation(context.get("ingress").and_then(|v| v.get("id")));
    let repository = context
        .get("repository")
        .and_then(|value| value.get("fullName"))
        .and_then(Value::as_str)?;
    let issue = context.get("issue")?;
    let issue_number = js_interpolation(issue.get("number"));
    let issue_url = issue.get("url")?;
    let url = if event == "work_item.commented" {
        context
            .get("note")
            .and_then(|note| note.get("url"))
            .filter(|value| !value.is_null())
            .unwrap_or(issue_url)
    } else {
        issue_url
    };
    let mut result = Map::new();
    result.insert("type".into(), json!("signalActivity"));
    result.insert(
        "idempotencyKey".into(),
        json!(format!("{ingress_id}:activity")),
    );
    result.insert("event".into(), json!(event));
    result.insert(
        "reference".into(),
        json!(format!("{repository}#{issue_number}")),
    );
    result.insert("url".into(), url.clone());
    if let Some(username) = actor.get("username").filter(|value| truthy(Some(value))) {
        result.insert("author".into(), username.clone());
    }
    result.insert(
        "authorTrusted".into(),
        actor.get("trusted").map_or(Value::Null, Clone::clone),
    );
    result.insert("idleBehavior".into(), json!("persist"));
    Some(Value::Object(result))
}

/// Projects the delivery's reported issue status transition; every close is completed.
pub fn board_event_for(context: &Value) -> Option<Value> {
    let event = context.get("event")?.as_str()?;
    match event {
        "issueOpened" => Some(json!({"type": "work_item.opened"})),
        "issueReopened" => Some(json!({"type": "work_item.reopened"})),
        "issueClosed" => Some(json!({"type": "work_item.closed", "reason": "completed"})),
        _ => None,
    }
}

/// Projects changed labels and assignees on an issue or merge request update.
pub fn update_event_for(context: &Value, changes: Option<&Value>) -> Option<Value> {
    if !truthy(context.get("item")) {
        return None;
    }
    let event = context.get("event")?.as_str()?;
    let event_type = match event {
        "issueUpdated" => "work_item.updated",
        "mergeRequestUpdated" => "pull_request.updated",
        _ => return None,
    };
    let labels = changes
        .and_then(|value| value.get("labels"))
        .filter(|value| value.is_object())
        .map(|change| {
            list_change(
                &label_names(change.get("previous")),
                &label_names(change.get("current")),
            )
        })
        .map(without_managed_labels);
    let assignees = changes
        .and_then(|value| value.get("assignees"))
        .filter(|value| value.is_object())
        .map(|change| {
            list_change(
                &usernames(change.get("previous")),
                &usernames(change.get("current")),
            )
        });
    let mut result = Map::new();
    result.insert("type".into(), json!(event_type));
    if let Some(labels) = labels.filter(change_present) {
        result.insert("labels".into(), labels);
    }
    if let Some(assignees) = assignees.filter(change_present) {
        result.insert("assignees".into(), assignees);
    }
    (result.len() > 1).then_some(Value::Object(result))
}

fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) | Some(Value::Bool(false)) => false,
        Some(Value::Number(number)) => number.as_f64().is_some_and(|value| value != 0.0),
        Some(Value::String(value)) => !value.is_empty(),
        Some(Value::Array(_)) | Some(Value::Object(_)) | Some(Value::Bool(true)) => true,
    }
}

fn js_interpolation(value: Option<&Value>) -> String {
    match value {
        None => "undefined".to_owned(),
        Some(Value::Null) => "null".to_owned(),
        Some(Value::String(value)) => value.clone(),
        Some(Value::Bool(value)) => value.to_string(),
        Some(Value::Number(value)) => value.to_string(),
        Some(Value::Array(values)) => values
            .iter()
            .map(js_interpolation_value)
            .collect::<Vec<_>>()
            .join(","),
        Some(Value::Object(_)) => "[object Object]".to_owned(),
    }
}

fn js_interpolation_value(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        _ => js_interpolation(Some(value)),
    }
}

fn usernames(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|entry| entry.get("username").and_then(nonempty_string))
        .map(str::to_owned)
        .collect()
}

fn label_names(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            entry.as_str().filter(|name| !name.is_empty()).or_else(|| {
                entry
                    .get("title")
                    .and_then(nonempty_string)
                    .or_else(|| entry.get("name").and_then(nonempty_string))
            })
        })
        .map(str::to_owned)
        .collect()
}

fn nonempty_string(value: &Value) -> Option<&str> {
    value.as_str().filter(|text| !text.is_empty())
}

fn list_change(before: &[String], after: &[String]) -> Value {
    let before_keys = before
        .iter()
        .map(|name| name.to_lowercase())
        .collect::<Vec<_>>();
    let after_keys = after
        .iter()
        .map(|name| name.to_lowercase())
        .collect::<Vec<_>>();
    json!({
        "added": after.iter().zip(after_keys.iter()).filter(|(_, key)| !before_keys.contains(key)).map(|(name, _)| name).collect::<Vec<_>>(),
        "removed": before.iter().zip(before_keys.iter()).filter(|(_, key)| !after_keys.contains(key)).map(|(name, _)| name).collect::<Vec<_>>()
    })
}

fn without_managed_labels(change: Value) -> Value {
    let is_managed = |value: &Value| {
        value.as_str().is_some_and(|name| {
            let lowered = name.to_lowercase();
            FACTORY_MANAGED_LABELS.contains(&lowered.as_str())
        })
    };
    let kept = |field: &str| {
        change
            .get(field)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|value| !is_managed(value))
            .cloned()
            .collect::<Vec<_>>()
    };
    json!({"added": kept("added"), "removed": kept("removed")})
}

fn change_present(change: &Value) -> bool {
    ["added", "removed"].into_iter().any(|field| {
        change
            .get(field)
            .and_then(Value::as_array)
            .is_some_and(|values| !values.is_empty())
    })
}

#[cfg(test)]
mod tests {
    use super::{activity_signal_for, board_event_for, update_event_for};
    use serde_json::json;

    fn activity_context(event: &str) -> serde_json::Value {
        json!({
            "event": event,
            "item": {},
            "actor": {"type": "gitlab", "username": "maintainer", "trusted": true, "factoryAuthored": false},
            "ingress": {"id": "delivery-7"},
            "repository": {"fullName": "team/project"},
            "issue": {"number": 12, "url": "https://gitlab.example/team/project/-/issues/12"},
            "note": {"url": "https://gitlab.example/team/project/-/issues/12#note_8"}
        })
    }

    #[test]
    fn board_events_keep_the_exact_status_fields_and_ignore_unknown_events() {
        assert_eq!(
            board_event_for(&json!({"event": "issueOpened"})),
            Some(json!({"type": "work_item.opened"}))
        );
        assert_eq!(
            board_event_for(&json!({"event": "issueReopened"})),
            Some(json!({"type": "work_item.reopened"}))
        );
        assert_eq!(
            board_event_for(&json!({"event": "issueClosed"})),
            Some(json!({"type": "work_item.closed", "reason": "completed"}))
        );
        assert_eq!(
            board_event_for(&json!({"event": "mergeRequestClosed"})),
            None
        );
        assert_eq!(board_event_for(&json!({})), None);
    }

    #[test]
    fn activity_signal_selects_comment_url_and_keeps_persistent_signal_fields() {
        let signal = activity_signal_for(
            &activity_context("issueCommented"),
            &json!({"edited": false, "noteEdited": false}),
        );
        assert_eq!(
            signal,
            Some(json!({
                "type": "signalActivity",
                "idempotencyKey": "delivery-7:activity",
                "event": "work_item.commented",
                "reference": "team/project#12",
                "url": "https://gitlab.example/team/project/-/issues/12#note_8",
                "author": "maintainer",
                "authorTrusted": true,
                "idleBehavior": "persist"
            }))
        );
    }

    #[test]
    fn activity_signal_obeys_edit_and_eligibility_ordering() {
        assert_eq!(
            activity_signal_for(
                &activity_context("issueCommented"),
                &json!({"noteEdited": true})
            ),
            None
        );
        assert_eq!(
            activity_signal_for(&activity_context("issueUpdated"), &json!({"edited": true}))
                .and_then(|v| v.get("event").cloned()),
            Some(json!("work_item.edited"))
        );
        assert_eq!(
            activity_signal_for(&activity_context("issueUpdated"), &json!({"edited": false})),
            None
        );
        let mut missing_item = activity_context("issueCommented");
        if let Some(context) = missing_item.as_object_mut() {
            let removed = context.remove("item");
            assert!(removed.is_some());
        }
        assert_eq!(
            activity_signal_for(&missing_item, &json!({"noteEdited": false})),
            None
        );
        let mut factory_actor = activity_context("issueCommented");
        factory_actor["actor"]["factoryAuthored"] = json!(true);
        assert_eq!(
            activity_signal_for(&factory_actor, &json!({"noteEdited": false})),
            None
        );
    }

    #[test]
    fn update_events_ignore_unchanged_and_managed_labels_but_keep_real_changes() {
        let changes = json!({
            "labels": {
                "previous": [{"title": "Keep", "color": "red"}, {"name": "status: needs approval"}],
                "current": [{"title": "KEEP", "color": "blue"}, {"title": "New"}, {"title": "STATUS: AUTO-TRIAGED"}]
            },
            "assignees": {
                "previous": [{"username": "Alice"}],
                "current": [{"username": "ALICE"}, {"username": "Bob"}]
            }
        });
        assert_eq!(
            update_event_for(
                &json!({"event": "issueUpdated", "item": {}}),
                Some(&changes)
            ),
            Some(json!({
                "type": "work_item.updated",
                "labels": {"added": ["New"], "removed": []},
                "assignees": {"added": ["Bob"], "removed": []}
            }))
        );
        let unchanged = json!({"labels": {"previous": ["status: needs approval"], "current": ["STATUS: NEEDS APPROVAL"]}});
        assert_eq!(
            update_event_for(
                &json!({"event": "issueUpdated", "item": {}}),
                Some(&unchanged)
            ),
            None
        );
    }

    #[test]
    fn update_event_type_depends_on_hook_and_absent_item_or_change_suppresses_it() {
        let changes = json!({"assignees": {"previous": [], "current": [{"username": "new"}]}});
        assert_eq!(
            update_event_for(
                &json!({"event": "mergeRequestUpdated", "item": {}}),
                Some(&changes)
            )
            .and_then(|v| v.get("type").cloned()),
            Some(json!("pull_request.updated"))
        );
        assert_eq!(
            update_event_for(&json!({"event": "issueUpdated"}), Some(&changes)),
            None
        );
        assert_eq!(
            update_event_for(&json!({"event": "issueOpened", "item": {}}), Some(&changes)),
            None
        );
        assert_eq!(
            update_event_for(&json!({"event": "issueUpdated", "item": {}}), None),
            None
        );
    }
}
