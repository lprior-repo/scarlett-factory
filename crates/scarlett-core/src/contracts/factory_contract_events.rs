use serde_json::Value;

const UPDATE_EVENTS: [&str; 2] = ["work_item.updated", "pull_request.updated"];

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

