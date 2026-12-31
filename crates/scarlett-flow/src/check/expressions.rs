use std::collections::BTreeMap;

use serde_json::Value;

use crate::expr;
use crate::graph::Graph;
use crate::ids::NodeId;
use crate::program::Program;

use super::Issue;

const MAX_BYTES: usize = 256 * 1024;

pub(super) fn inspect(
    graph: &Graph,
    errors: &mut Vec<Issue>,
    _warnings: &mut Vec<Issue>,
    programs: &mut BTreeMap<String, Program>,
) {
    let mut source_bytes = programs.keys().map(String::len).sum::<usize>();
    for (index, node) in graph.nodes.iter().enumerate() {
        let node_id = Some(NodeId::new(index as u32));
        if let Some(condition) = &node.condition {
            compile(condition, node_id, errors, programs, &mut source_bytes);
        }
        if let Value::Object(settings) = node.config.as_ref() {
            for (name, value) in settings {
                if !node.literal_setting(name) {
                    scan_value(value, node_id, errors, programs, &mut source_bytes);
                }
            }
        } else {
            scan_value(&node.config, node_id, errors, programs, &mut source_bytes);
        }
        if let Some(fanout) = &node.fanout {
            compile(&fanout.items, node_id, errors, programs, &mut source_bytes);
            if let Some(until) = fanout.until {
                if until.as_usize() >= graph.nodes.len() {
                    errors.push(Issue::new("UnknownNode", node_id));
                }
            }
        }
    }
    for edge in &graph.edges {
        let node_id = Some(edge.from);
        if let Some(source) = &edge.when {
            compile(source, node_id, errors, programs, &mut source_bytes);
        }
        if let Some(source) = &edge.map {
            compile(source, node_id, errors, programs, &mut source_bytes);
        }
        if let Some(source) = &edge.rank {
            compile(source, node_id, errors, programs, &mut source_bytes);
        }
    }
}

fn scan_value(
    value: &Value,
    node: Option<NodeId>,
    errors: &mut Vec<Issue>,
    programs: &mut BTreeMap<String, Program>,
    source_bytes: &mut usize,
) {
    match value {
        Value::String(text) => scan_text(text, node, errors, programs, source_bytes),
        Value::Array(values) => {
            for value in values {
                scan_value(value, node, errors, programs, source_bytes);
            }
        }
        Value::Object(values) => {
            if is_secret_ref(values) {
                return;
            }
            for value in values.values() {
                scan_value(value, node, errors, programs, source_bytes);
            }
        }
        _ => {}
    }
}

fn is_secret_ref(values: &serde_json::Map<String, Value>) -> bool {
    values.len() == 1 && values.get("$secret").is_some_and(Value::is_string)
}

fn scan_text(
    text: &str,
    node: Option<NodeId>,
    errors: &mut Vec<Issue>,
    programs: &mut BTreeMap<String, Program>,
    source_bytes: &mut usize,
) {
    if text.len() > MAX_BYTES {
        errors.push(Issue::new("InvalidExpression", node));
        return;
    }
    let bytes = text.as_bytes();
    let mut cursor = 0;
    while cursor < bytes.len() {
        if bytes[cursor] == b'\\' {
            cursor = cursor.saturating_add(2);
            continue;
        }
        if cursor + 2 <= bytes.len() && &bytes[cursor..cursor + 2] == b"${" {
            if cursor + 3 > bytes.len() || bytes[cursor + 2] != b'{' {
                errors.push(Issue::new("InvalidExpression", node));
                return;
            }
            let start = cursor;
            cursor += 3;
            let mut braces = 0usize;
            let mut quote = None;
            let mut closed = false;
            while cursor < bytes.len() {
                let byte = bytes[cursor];
                if byte == b'\\' {
                    cursor = cursor.saturating_add(2);
                    continue;
                }
                if let Some(mark) = quote {
                    if byte == mark {
                        quote = None;
                    }
                    cursor += 1;
                    continue;
                }
                if byte == b'\'' || byte == b'"' {
                    quote = Some(byte);
                    cursor += 1;
                    continue;
                }
                if byte == b'{' {
                    braces = braces.saturating_add(1);
                    cursor += 1;
                    continue;
                }
                if byte == b'}' {
                    if braces > 0 {
                        braces -= 1;
                        cursor += 1;
                        continue;
                    }
                    if cursor + 1 < bytes.len() && bytes[cursor + 1] == b'}' {
                        cursor += 2;
                        compile(&text[start..cursor], node, errors, programs, source_bytes);
                        closed = true;
                        break;
                    }
                }
                cursor += 1;
            }
            if !closed {
                errors.push(Issue::new("InvalidExpression", node));
                return;
            }
            continue;
        }
        if cursor + 2 <= bytes.len() && &bytes[cursor..cursor + 2] == b"}}" {
            errors.push(Issue::new("InvalidExpression", node));
            return;
        }
        cursor += 1;
    }
}

fn compile(
    source: &str,
    node: Option<NodeId>,
    errors: &mut Vec<Issue>,
    programs: &mut BTreeMap<String, Program>,
    source_bytes: &mut usize,
) {
    if programs.contains_key(source) {
        return;
    }
    if source.len() > MAX_BYTES || source_bytes.saturating_add(source.len()) > MAX_BYTES {
        errors.push(Issue::new("InvalidExpression", node));
        return;
    }
    let parsed = match expr::parse(source) {
        Ok(expr) => expr,
        Err(_) => {
            errors.push(Issue::new("InvalidExpression", node));
            return;
        }
    };
    match Program::compile(&parsed) {
        Ok(program) => {
            *source_bytes = source_bytes.saturating_add(source.len());
            programs.insert(source.to_owned(), program);
        }
        Err(_) => errors.push(Issue::new("InvalidExpression", node)),
    }
}
