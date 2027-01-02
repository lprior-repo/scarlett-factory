use crate::graph::{Graph, Node};
use crate::limits::MAX_PAYLOAD_BYTES;
use crate::question::{QUESTION_SETTING_KEYS, QuestionSpec};
use serde_json::Value;

use super::Issue;

const KNOWN_KINDS: [&str; 7] = [
    "process", "model", "ask", "judge", "workflow", "publish", "noop",
];

const WORKFLOW_REFERENCE_KEYS: [&str; 4] = ["workflow", "name", "graph_digest", "digest"];

pub(super) fn inspect(graph: &Graph, errors: &mut Vec<Issue>, accepts: fn(&Node) -> bool) {
    for (index, node) in graph.nodes.iter().enumerate() {
        let index = match u32::try_from(index) {
            Ok(index) => index,
            Err(_) => u32::MAX,
        };
        let id = crate::ids::NodeId::new(index);
        let mut skip_remaining = false;
        if known_kind(&node.kind) {
            if !valid_settings(node) {
                errors.push(Issue::new("InvalidSettings", Some(id)));
            }
        } else if !accepts(node) {
            errors.push(Issue::new("UnknownKind", Some(id)));
            skip_remaining = true;
        }
        if !skip_remaining {
            if payload_size(&node.config).is_some_and(|size| size > MAX_PAYLOAD_BYTES) {
                errors.push(Issue::new("PayloadLimit", Some(id)));
            }
            if node.max_firings == 0 {
                errors.push(Issue::new("InvalidSettings", Some(id)));
            }
            if node.timeout_ms == Some(0)
                || node.stall_ms.is_some_and(|ms| ms > 31_536_000_000)
                || node.run_stall_ms.is_some_and(|ms| ms > 31_536_000_000)
            {
                errors.push(Issue::new("InvalidSettings", Some(id)));
            }
            if !valid_retry(&node.retry) {
                errors.push(Issue::new("InvalidSettings", Some(id)));
            }
            if !valid_fanout(node) {
                errors.push(Issue::new("InvalidSettings", Some(id)));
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
}

fn valid_fanout(node: &Node) -> bool {
    let Some(fanout) = &node.fanout else {
        return true;
    };
    !fanout.items.trim().is_empty() && fanout.max_parallel != 0
}

fn known_kind(kind: &str) -> bool {
    KNOWN_KINDS.contains(&kind)
}

fn valid_settings(node: &Node) -> bool {
    match &*node.config {
        Value::Object(settings) => {
            if settings.keys().any(|key| key.trim().is_empty()) {
                false
            } else {
                match node.kind.as_str() {
                    "process" => valid_process(settings),
                    "model" => valid_model(settings),
                    "ask" => {
                        let text_settings: serde_json::Map<String, Value> = settings
                            .iter()
                            .filter(|(key, _)| !QUESTION_SETTING_KEYS.contains(&key.as_str()))
                            .map(|(key, value)| (key.clone(), value.clone()))
                            .collect();
                        valid_required(&text_settings, &["question"], &["prompt", "label"])
                            && QuestionSpec::from_settings(settings).is_ok()
                    }
                    "judge" => {
                        settings.len() == 1 && settings.get("commit").is_some_and(valid_commit)
                    }
                    "publish" => {
                        valid_required(settings, &["branch"], &["repository", "title", "body"])
                    }
                    "workflow" => valid_workflow(settings),
                    "noop" => true,
                    _ => false,
                }
            }
        }
        Value::Null if node.kind == "noop" => true,
        Value::Null => false,
        Value::String(_) if node.kind == "noop" => is_expression(&node.config),
        Value::String(_) => false,
        Value::Bool(_) | Value::Number(_) | Value::Array(_) => false,
    }
}

fn valid_model(settings: &serde_json::Map<String, Value>) -> bool {
    let mut ordinary = settings.clone();
    let skills = ordinary.remove("skills");
    ordinary.remove("output_schema");
    if let Some(skills) = skills {
        let Some(skills) = skills.as_object() else { return false; };
        if skills.len() > 128 || skills.iter().any(|(name, value)| {
            name.is_empty() || name.len() > 64 || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
                || !value.as_str().is_some_and(|text| !text.trim().is_empty())
        }) { return false; }
    }
    valid_required(&ordinary, &["prompt", "input"], &["model", "system", "stream", "output_format"])
}

fn valid_commit(value: &Value) -> bool {
    value.as_str().is_some_and(super::is_commit_id) || is_expression(value)
}

fn valid_required(
    settings: &serde_json::Map<String, Value>,
    required: &[&str],
    optional: &[&str],
) -> bool {
    let mut valid = true;
    let mut found = false;
    for (key, value) in settings.iter() {
        if required.contains(&key.as_str()) {
            if valid_string(value, true) {
                found = true;
            } else {
                valid = false;
            }
        } else if key == "stream" && optional.contains(&"stream") {
            valid &= value.is_boolean();
        } else if optional.contains(&key.as_str()) {
            if !valid_string(value, false) {
                valid = false;
            }
        } else {
            valid = false;
        }
    }
    valid && found
}

fn valid_process(settings: &serde_json::Map<String, Value>) -> bool {
    let mut valid = true;
    let mut found = false;
    for (key, value) in settings.iter() {
        match key.as_str() {
            "command" => {
                if valid_string(value, true) {
                    found = true;
                } else {
                    valid = false;
                }
            }
            "shell" | "cwd" => {
                if !valid_string(value, false) {
                    valid = false;
                }
            }
            "args" => {
                if !value
                    .as_array()
                    .is_some_and(|args| args.iter().all(|arg| {
                        arg.as_str().is_some_and(|text| !text.contains('\0'))
                    }))
                {
                    valid = false;
                }
            }
            "secrets" => {
                if !valid_secrets(value) {
                    valid = false;
                }
            }
            "env" => {
                if !value.as_object().is_some_and(|vars| {
                    vars.iter().all(|(name, value)| {
                        !name.is_empty() && !name.contains(['=', '\0']) && (value.is_string() || is_secret_ref(value))
                    })
                }) {
                    valid = false;
                }
            }
            _ => valid = false,
        }
    }
    valid && found
}

fn valid_secrets(value: &Value) -> bool {
    fn name(value: &str) -> bool {
        !value.is_empty() && value.len() <= 255
            && value.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
    }
    match value {
        Value::Array(items) => items.len() <= 256 && items.iter().all(|v| v.as_str().is_some_and(name)),
        Value::Object(items) => items.len() <= 256 && items.iter().all(|(key, value)| name(key) && value.as_str().is_some_and(name)),
        _ => false,
    }
}

fn valid_workflow(settings: &serde_json::Map<String, Value>) -> bool {
    let references = WORKFLOW_REFERENCE_KEYS
        .iter()
        .filter(|key| settings.get(**key).is_some())
        .count();
    if references != 1 {
        return false;
    }
    if settings.contains_key("input") && settings.contains_key("context") {
        return false;
    }
    let mut valid = true;
    for (key, value) in settings.iter() {
        match key.as_str() {
            "workflow" | "name" | "graph_digest" | "digest" => {
                if !valid_string(value, true) {
                    valid = false;
                }
            }
            "start_key" => {
                if !valid_string(value, false) {
                    valid = false;
                }
            }
            "input" | "context" => {}
            _ => valid = false,
        }
    }
    valid
}

fn valid_string(value: &Value, required: bool) -> bool {
    match value {
        Value::String(text) => {
            if required {
                !text.trim().is_empty()
            } else {
                true
            }
        }
        Value::Object(reference) if reference.len() == 1 => is_secret_ref(value),
        Value::Object(_) => false,
        Value::Bool(_) | Value::Number(_) | Value::Array(_) | Value::Null => false,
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
    if object.len() != 1 {
        return false;
    }
    object.get("$secret").is_some_and(|secret_value| {
        secret_value
            .as_str()
            .is_some_and(|secret_name| !secret_name.trim().is_empty())
    })
}

fn valid_retry(retry: &crate::graph::Retry) -> bool {
    retry.attempts != 0 && retry.factor != 0 && retry.max_ms >= retry.initial_ms
}

fn payload_size(value: &Value) -> Option<usize> {
    match serde_json::to_vec(value) {
        Ok(bytes) => Some(bytes.len()),
        Err(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::valid_settings;
    use crate::graph::Node;
    use serde_json::{Value, json};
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
        assert!(valid(
            "process",
            json!({ "command": "make", "shell": "bash" })
        ));
        assert!(valid(
            "process",
            json!({ "command": { "$secret": "**redacted**" } })
        ));
        assert!(valid(
            "process",
            json!({ "command": "make", "args": ["-j", "4"] })
        ));
        assert!(valid(
            "process",
            json!({ "command": "make", "env": { "CC": "gcc" } })
        ));
        assert!(!valid("process", json!({})));
        assert!(!valid("process", json!({ "cmd": "make" })));
        assert!(!valid("process", json!({ "command": "   " })));
        assert!(!valid("process", json!({ "command": 42 })));
        assert!(!valid("process", json!({ "command": { "$secret": " " } })));
        assert!(!valid(
            "process",
            json!({ "command": "make", "args": ["-j", 4] })
        ));
        assert!(!valid(
            "process",
            json!({ "command": "make", "env": { "CC": 1 } })
        ));
        assert!(!valid(
            "process",
            json!({ "command": "make", "bogus": "x" })
        ));
    }

    #[test]
    fn model_requires_prompt_or_input() {
        assert!(valid("model", json!({ "prompt": "hi" })));
        assert!(valid("model", json!({ "input": "hi" })));
        assert!(valid(
            "model",
            json!({ "prompt": "hi", "model": "m", "system": "s" })
        ));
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
        assert!(valid(
            "judge",
            json!({ "commit": "0123456789abcdef0123456789abcdef01234567" })
        ));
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
        assert!(valid(
            "publish",
            json!({ "branch": "main", "repository": "r", "title": "t" })
        ));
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
        assert!(valid(
            "workflow",
            json!({ "workflow": "w", "start_key": "k" })
        ));
        assert!(valid("workflow", json!({ "workflow": "w", "input": "i" })));
        assert!(valid(
            "workflow",
            json!({ "workflow": "w", "context": "c" })
        ));
        assert!(!valid("workflow", json!({})));
        assert!(!valid("workflow", json!({ "start_key": "k" })));
        assert!(!valid("workflow", json!({ "workflow": "w", "name": "n" })));
        assert!(!valid("workflow", json!({ "workflow": " " })));
        assert!(!valid(
            "workflow",
            json!({ "workflow": "w", "input": "i", "context": "c" })
        ));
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
        assert!(!valid("mystery", json!({})));
    }
}
