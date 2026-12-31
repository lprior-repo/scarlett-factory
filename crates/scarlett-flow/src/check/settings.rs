use crate::graph::{Graph, Node};
use crate::limits::MAX_PAYLOAD_BYTES;
use serde_json::Value;

use super::Issue;

pub(super) fn inspect(graph: &Graph, errors: &mut Vec<Issue>, accepts: fn(&Node) -> bool) {
    for (index, node) in graph.nodes.iter().enumerate() {
        let id = crate::ids::NodeId::new(index as u32);
        if known_kind(&node.kind) {
            if !valid_settings(node) {
                errors.push(Issue::new("InvalidSettings", Some(id)));
            }
        } else if !accepts(node) {
            errors.push(Issue::new("UnknownKind", Some(id)));
            continue;
        }
        if payload_size(&node.config).is_some_and(|size| size > MAX_PAYLOAD_BYTES) {
            errors.push(Issue::new("PayloadLimit", Some(id)));
        }
        if node.max_firings == 0 {
            errors.push(Issue::new("InvalidSettings", Some(id)));
        }
        if node.timeout_ms == Some(0) {
            errors.push(Issue::new("InvalidSettings", Some(id)));
        }
        if !valid_retry(&node.retry) {
            errors.push(Issue::new("InvalidSettings", Some(id)));
        }
        if let Some(fanout) = &node.fanout {
            if fanout.items.trim().is_empty() || fanout.max_parallel == 0 {
                errors.push(Issue::new("InvalidSettings", Some(id)));
            }
        }
        if node
            .cancel_group
            .as_ref()
            .is_some_and(|group| group.trim().is_empty())
        {
            errors.push(Issue::new("InvalidSettings", Some(id)));
        }
    }
}

fn known_kind(kind: &str) -> bool {
    matches!(
        kind,
        "process" | "model" | "ask" | "judge" | "workflow" | "publish" | "noop"
    )
}

fn valid_settings(node: &Node) -> bool {
    let settings = match &*node.config {
        Value::Object(settings) => settings,
        Value::Null if node.kind == "noop" => return true,
        value if node.kind == "noop" && is_expression(value) => return true,
        _ => return false,
    };
    if settings.keys().any(|key| key.trim().is_empty()) {
        return false;
    }
    match node.kind.as_str() {
        "process" => valid_optional_string(settings, &["command", "cmd", "shell", "cwd"]),
        "model" => valid_optional_string(settings, &["model", "prompt", "system", "input"]),
        "ask" => valid_optional_string(settings, &["question", "prompt", "label"]),
        "judge" => {
            settings.len() == 1
                && settings.get("commit").is_some_and(|value| {
                    value.as_str().is_some_and(super::is_commit_id) || is_expression(value)
                })
        }
        "workflow" => valid_optional_string(settings, &["workflow", "name", "start_key"]),
        "publish" => {
            valid_optional_string(settings, &["branch", "repository", "repo", "title", "body"])
        }
        "noop" => true,
        _ => false,
    }
}

fn valid_optional_string(settings: &serde_json::Map<String, Value>, names: &[&str]) -> bool {
    names.iter().all(|name| {
        settings
            .get(*name)
            .is_none_or(|value| value.is_string() || is_expression(value) || is_secret_ref(value))
    })
}

fn is_expression(value: &Value) -> bool {
    value.as_str().is_some_and(|text| {
        let trimmed = text.trim();
        trimmed.starts_with("${{") && trimmed.ends_with("}}")
    })
}

fn is_secret_ref(value: &Value) -> bool {
    let Value::Object(object) = value else {
        return false;
    };
    object.len() == 1 && object.get("$secret").is_some_and(Value::is_string)
}

fn valid_retry(retry: &crate::graph::Retry) -> bool {
    retry.attempts > 0 && retry.factor > 0 && retry.max_ms >= retry.initial_ms
}

fn payload_size(value: &Value) -> Option<usize> {
    serde_json::to_vec(value).ok().map(|bytes| bytes.len())
}
