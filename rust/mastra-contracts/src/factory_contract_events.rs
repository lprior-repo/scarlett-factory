use serde_json::{Map, Value, json};

const FACTORY_MANAGED_LABELS: [&str; 2] = ["status: needs approval", "status: auto-triaged"];
const UPDATE_EVENTS: [&str; 2] = ["work_item.updated", "pull_request.updated"];

pub fn list_change(before: &[String], after: &[String]) -> Value {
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

pub fn without_managed_labels(change: Value) -> Value {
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

pub fn change_present(change: &Value) -> bool {
    ["added", "removed"].into_iter().any(|field| {
        change
            .get(field)
            .and_then(Value::as_array)
            .is_some_and(|values| !values.is_empty())
    })
}

pub fn is_update_event(event_type: &str) -> bool {
    UPDATE_EVENTS.contains(&event_type)
}

pub fn is_pull_request_event(event_type: &str) -> bool {
    event_type.starts_with("pull_request.")
}

pub fn event_moves_card(event_type: &str, finished: bool) -> bool {
    match event_type {
        "work_item.reopened" => finished,
        "work_item.closed" | "pull_request.merged" | "pull_request.closed" => !finished,
        _ => true,
    }
}

pub fn close_reason(canceled: bool) -> &'static str {
    if canceled { "canceled" } else { "completed" }
}

pub fn is_pull_request_card(item: &Value) -> bool {
    matches!(
        item.get("source").and_then(Value::as_str),
        Some("github-pr" | "gitlab-pr")
    )
}

pub fn update_event_facts(event_type: &str, labels: Value, assignees: Value) -> Option<Value> {
    let labels = without_managed_labels(labels);
    let labels_changed = change_present(&labels);
    let assignees_changed = change_present(&assignees);
    if !labels_changed && !assignees_changed {
        return None;
    }
    let mut event = Map::new();
    event.insert("type".into(), json!(event_type));
    if labels_changed {
        event.insert("labels".into(), labels);
    }
    if assignees_changed {
        event.insert("assignees".into(), assignees);
    }
    Some(Value::Object(event))
}
