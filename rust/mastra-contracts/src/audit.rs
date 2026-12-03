//! Validation of the Factory audit-page response.

use serde_json::Value;

pub fn is_wire_audit_page(value: &Value) -> bool {
    value
        .get("events")
        .and_then(Value::as_array)
        .is_some_and(|events| events.iter().all(is_audit_event))
        && value
            .get("actors")
            .and_then(Value::as_object)
            .is_some_and(|actors| actors.values().all(is_audit_actor))
        && value.get("nextCursor").is_none_or(Value::is_string)
}

fn is_audit_event(value: &Value) -> bool {
    ["id", "actorId", "action", "occurredAt"]
        .into_iter()
        .all(|key| required_string(value, key))
        && matches!(
            value.get("actorType").and_then(Value::as_str),
            Some("human" | "agent" | "system")
        )
        && value
            .get("targets")
            .and_then(Value::as_array)
            .is_some_and(|targets| targets.iter().all(is_audit_target))
        && value.get("metadata").is_some_and(Value::is_object)
}

fn is_audit_target(value: &Value) -> bool {
    required_string(value, "type")
        && required_string(value, "id")
        && value.get("name").is_none_or(Value::is_string)
}

fn is_audit_actor(value: &Value) -> bool {
    required_string(value, "id")
        && required_string(value, "name")
        && value.get("avatarUrl").is_none_or(Value::is_string)
}

fn required_string(value: &Value, key: &str) -> bool {
    value.get(key).is_some_and(Value::is_string)
}
