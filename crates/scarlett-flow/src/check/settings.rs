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
        "process" => valid_process(settings),
        "model" => valid_required(settings, &["prompt", "input"], &["model", "system"]),
        "ask" => valid_required(settings, &["question"], &["prompt", "label"]),
        "judge" => {
            settings.len() == 1
                && settings.get("commit").is_some_and(|value| {
                    value.as_str().is_some_and(super::is_commit_id) || is_expression(value)
                })
        }
        "publish" => valid_required(settings, &["branch"], &["repository", "title", "body"]),
        "workflow" => valid_workflow(settings),
        "noop" => true,
        _ => false,
    }
}

fn valid_required(
    settings: &serde_json::Map<String, Value>,
    required: &[&str],
    optional: &[&str],
) -> bool {
    let mut found = false;
    for (key, value) in settings {
        if required.contains(&key.as_str()) {
            if !valid_string(value, true) {
                return false;
            }
            found = true;
        } else if optional.contains(&key.as_str()) {
            if !valid_string(value, false) {
                return false;
            }
        } else {
            return false;
        }
    }
    found
}

fn valid_process(settings: &serde_json::Map<String, Value>) -> bool {
    let mut found = false;
    for (key, value) in settings {
        match key.as_str() {
            "command" => {
                if !valid_string(value, true) {
                    return false;
                }
                found = true;
            }
            "shell" | "cwd" => {
                if !valid_string(value, false) {
                    return false;
                }
            }
            "args" => {
                if !value
                    .as_array()
                    .is_some_and(|args| args.iter().all(Value::is_string))
                {
                    return false;
                }
            }
            "env" => {
                if !value.as_object().is_some_and(|vars| {
                    vars.iter().all(|(name, value)| {
                        !name.is_empty() && !name.contains(['=', '\0']) && value.is_string()
                    })
                }) {
                    return false;
                }
            }
            _ => return false,
        }
    }
    found
}

fn valid_workflow(settings: &serde_json::Map<String, Value>) -> bool {
    const REFERENCES: [&str; 4] = ["workflow", "name", "graph_digest", "digest"];
    if REFERENCES
        .iter()
        .filter(|key| settings.contains_key(**key))
        .count()
        != 1
    {
        return false;
    }
    if settings.contains_key("input") && settings.contains_key("context") {
        return false;
    }
    for (key, value) in settings {
        match key.as_str() {
            "workflow" | "name" | "graph_digest" | "digest" => {
                if !valid_string(value, true) {
                    return false;
                }
            }
            "start_key" | "input" | "context" => {
                if !valid_string(value, false) {
                    return false;
                }
            }
            _ => return false,
        }
    }
    true
}

fn valid_string(value: &Value, required: bool) -> bool {
    match value {
        Value::String(text) => !required || !text.trim().is_empty(),
        Value::Object(reference) if reference.len() == 1 => is_secret_ref(value),
        _ => false,
    }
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
    object.len() == 1
        && object
            .get("$secret")
            .is_some_and(|name| name.as_str().is_some_and(|name| !name.trim().is_empty()))
}

fn valid_retry(retry: &crate::graph::Retry) -> bool {
    retry.attempts > 0 && retry.factor > 0 && retry.max_ms >= retry.initial_ms
}

fn payload_size(value: &Value) -> Option<usize> {
    serde_json::to_vec(value).ok().map(|bytes| bytes.len())
}

#[cfg(test)]
mod tests {
    use super::valid_settings;
    use crate::graph::Node;
    use serde_json::{json, Value};
    use std::rc::Rc;

    fn node_with(kind: &str, config: Value) -> Node {
        let mut node = Node::new("test");
        node.kind = kind.to_owned();
        node.config = Rc::new(config);
        node
    }

    fn valid(kind: &str, config: Value) -> bool {
        valid_settings(&node_with(kind, config))
    }

    #[test]
    fn process_requires_command() {
        assert!(valid("process", json!({ "command": "make" })));
        assert!(valid("process", json!({ "command": "make", "shell": "bash" })));
        assert!(valid("process", json!({ "command": { "$secret": "**redacted**" } })));
        assert!(valid("process", json!({ "command": "make", "args": ["-j", "4"] })));
        assert!(valid("process", json!({ "command": "make", "env": { "CC": "gcc" } })));
        assert!(!valid("process", json!({})));
        assert!(!valid("process", json!({ "cmd": "make" })));
        assert!(!valid("process", json!({ "command": "   " })));
        assert!(!valid("process", json!({ "command": 42 })));
        assert!(!valid("process", json!({ "command": { "$secret": " " } })));
        assert!(!valid("process", json!({ "command": "make", "args": ["-j", 4] })));
        assert!(!valid("process", json!({ "command": "make", "env": { "CC": 1 } })));
        assert!(!valid("process", json!({ "command": "make", "bogus": "x" })));
    }

    #[test]
    fn model_requires_prompt_or_input() {
        assert!(valid("model", json!({ "prompt": "hi" })));
        assert!(valid("model", json!({ "input": "hi" })));
        assert!(valid("model", json!({ "prompt": "hi", "model": "m", "system": "s" })));
        assert!(!valid("model", json!({})));
        assert!(!valid("model", json!({ "model": "m" })));
        assert!(!valid("model", json!({ "prompt": "  " })));
        assert!(!valid("model", json!({ "prompt": "hi", "bogus": "x" })));
    }

    #[test]
    fn ask_requires_question() {
        assert!(valid("ask", json!({ "question": "?" })));
        assert!(valid("ask", json!({ "question": "?", "label": "L" })));
        assert!(!valid("ask", json!({})));
        assert!(!valid("ask", json!({ "prompt": "hi" })));
        assert!(!valid("ask", json!({ "question": " " })));
    }

    #[test]
    fn judge_requires_exactly_one_commit_id() {
        assert!(valid("judge", json!({ "commit": "0123456789abcdef0123456789abcdef01234567" })));
        assert!(valid("judge", json!({ "commit": "${{ x }}" })));
        assert!(!valid("judge", json!({})));
        assert!(!valid("judge", json!({ "commit": "abc" })));
        assert!(!valid(
            "judge",
            json!({ "commit": "0123456789abcdef0123456789abcdef01234567", "extra": "x" })
        ));
    }

    #[test]
    fn publish_requires_branch() {
        assert!(valid("publish", json!({ "branch": "main" })));
        assert!(valid("publish", json!({ "branch": "main", "repository": "r", "title": "t" })));
        assert!(!valid("publish", json!({})));
        assert!(!valid("publish", json!({ "repo": "r" })));
        assert!(!valid("publish", json!({ "branch": "  " })));
        assert!(!valid("publish", json!({ "branch": "main", "bogus": "x" })));
    }

    #[test]
    fn workflow_requires_exactly_one_child_reference() {
        assert!(valid("workflow", json!({ "workflow": "w" })));
        assert!(valid("workflow", json!({ "name": "w" })));
        assert!(valid("workflow", json!({ "graph_digest": "abc" })));
        assert!(valid("workflow", json!({ "digest": "abc" })));
        assert!(valid("workflow", json!({ "workflow": "w", "start_key": "k" })));
        assert!(valid("workflow", json!({ "workflow": "w", "input": "i" })));
        assert!(valid("workflow", json!({ "workflow": "w", "context": "c" })));
        assert!(!valid("workflow", json!({})));
        assert!(!valid("workflow", json!({ "start_key": "k" })));
        assert!(!valid("workflow", json!({ "workflow": "w", "name": "n" })));
        assert!(!valid("workflow", json!({ "workflow": " " })));
        assert!(!valid("workflow", json!({ "workflow": "w", "input": "i", "context": "c" })));
        assert!(!valid("workflow", json!({ "workflow": "w", "bogus": "x" })));
    }

    #[test]
    fn noop_accepts_any_object_or_null_or_expression() {
        assert!(valid("noop", json!({})));
        assert!(valid("noop", json!({ "anything": [1, 2] })));
        assert!(valid("noop", Value::Null));
        assert!(valid("noop", json!("${{ x }}")));
        assert!(!valid("noop", json!("plain")));
        assert!(!valid("noop", json!(42)));
    }

    #[test]
    fn unknown_kind_is_invalid() {
        assert!(!valid("mystery", json!({ "command": "make" })));
    }
}
