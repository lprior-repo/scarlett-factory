use std::collections::BTreeMap;

use serde_json::Value;

use crate::expr;
use crate::graph::{Edge, Graph, Node};
use crate::ids::NodeId;
use crate::program::Program;

use super::Issue;

const MAX_BYTES: usize = 262_144;
const MAX_SCAN_VISITS: usize = 262_144;
const MAX_CONFIG_SCAN_DEPTH: usize = 128;

struct ScanContext<'a> {
    node: Option<NodeId>,
    errors: &'a mut Vec<Issue>,
    programs: &'a mut BTreeMap<String, Program>,
    source_bytes: &'a mut usize,
}

impl ScanContext<'_> {
    fn push_invalid(&mut self) {
        self.errors.push(Issue::new("InvalidExpression", self.node));
    }

    fn compile(&mut self, source: &str) {
        assert!(*self.source_bytes <= MAX_BYTES);
        assert!(self.programs.len() <= MAX_SCAN_VISITS);
        if self.programs.contains_key(source) {
            return;
        }
        let Some(updated_source_bytes) = (*self.source_bytes).checked_add(source.len()) else {
            self.push_invalid();
            return;
        };
        assert!(*self.source_bytes <= MAX_BYTES);
        if source.len() > MAX_BYTES {
            self.push_invalid();
            return;
        }
        if updated_source_bytes > MAX_BYTES {
            self.push_invalid();
            return;
        }
        let parsed = match expr::parse(source) {
            Ok(parsed_expression) => parsed_expression,
            Err(_parse_error) => {
                self.push_invalid();
                return;
            }
        };
        match Program::compile(&parsed) {
            Ok(program) => {
                *self.source_bytes = updated_source_bytes;
                self.programs.insert(source.to_owned(), program);
            }
            Err(_compile_error) => self.push_invalid(),
        }
    }
}

pub(super) fn inspect(
    graph: &Graph,
    errors: &mut Vec<Issue>,
    _warnings: &mut Vec<Issue>,
    programs: &mut BTreeMap<String, Program>,
) {
    let mut source_bytes = match programs
        .keys()
        .try_fold(0usize, |total, key| total.checked_add(key.len()).ok_or(()))
    {
        Ok(total) => total,
        Err(()) => MAX_BYTES,
    };
    assert!(source_bytes <= MAX_BYTES);
    assert!(programs.len() <= MAX_SCAN_VISITS);
    let mut node_index = 0usize;
    while node_index < graph.nodes.len() {
        let node = match graph.nodes.get(node_index) {
            Some(node) => node,
            None => break,
        };
        let node_id = node_id_for_index(node_index);
        let mut context = ScanContext {
            node: node_id,
            errors: &mut *errors,
            programs: &mut *programs,
            source_bytes: &mut source_bytes,
        };
        inspect_node(node, graph.nodes.len(), &mut context);
        node_index = match node_index.checked_add(1) {
            Some(next_index) => next_index,
            None => break,
        };
    }
    assert!(node_index <= graph.nodes.len());
    let mut edge_index = 0usize;
    while edge_index < graph.edges.len() {
        let edge = match graph.edges.get(edge_index) {
            Some(edge) => edge,
            None => break,
        };
        let mut context = ScanContext {
            node: Some(edge.from),
            errors: &mut *errors,
            programs: &mut *programs,
            source_bytes: &mut source_bytes,
        };
        inspect_edge(edge, &mut context);
        edge_index = match edge_index.checked_add(1) {
            Some(next_index) => next_index,
            None => break,
        };
    }
    assert!(edge_index <= graph.edges.len());
}

fn inspect_node(node: &Node, node_count: usize, context: &mut ScanContext<'_>) {
    assert!(*context.source_bytes <= MAX_BYTES);
    assert!(context.programs.len() <= MAX_SCAN_VISITS);
    assert!(node_count <= MAX_SCAN_VISITS);
    if let Some(condition) = &node.condition {
        context.compile(condition);
    }
    match node.config.as_ref() {
        Value::Object(settings) => {
            let mut setting_index = 0usize;
            while setting_index < settings.len() {
                let entry = match settings.iter().nth(setting_index) {
                    Some(entry) => entry,
                    None => break,
                };
                let (name, value) = entry;
                if !node.literal_setting(name) {
                    scan_value(value, context);
                }
                setting_index = match setting_index.checked_add(1) {
                    Some(next_index) => next_index,
                    None => break,
                };
            }
        }
        Value::Array(_) => scan_value(&node.config, context),
        Value::String(text) => scan_text(text, context),
        Value::Number(_) => {}
        Value::Bool(_) => {}
        Value::Null => {}
    }
    if let Some(fanout) = &node.fanout {
        context.compile(&fanout.items);
        if fanout
            .until
            .is_some_and(|until| until.as_usize() >= node_count)
        {
            context.errors.push(Issue::new("UnknownNode", context.node));
        }
    }
}

fn inspect_edge(edge: &Edge, context: &mut ScanContext<'_>) {
    assert!(*context.source_bytes <= MAX_BYTES);
    assert!(context.programs.len() <= MAX_SCAN_VISITS);
    if let Some(when_source) = &edge.when {
        context.compile(when_source);
    }
    if let Some(map_source) = &edge.map {
        context.compile(map_source);
    }
    if let Some(rank_source) = &edge.rank {
        context.compile(rank_source);
    }
}

fn node_id_for_index(index: usize) -> Option<NodeId> {
    u32::try_from(index).ok().map(NodeId::new)
}

fn scan_value(value: &Value, context: &mut ScanContext<'_>) {
    assert!(*context.source_bytes <= MAX_BYTES);
    assert!(context.programs.len() <= MAX_SCAN_VISITS);
    let mut pending: Vec<(&Value, usize)> = Vec::new();
    pending.push((value, 0));
    let mut visited = 0usize;
    while visited < MAX_SCAN_VISITS {
        let Some((current, depth)) = pending.pop() else {
            break;
        };
        assert!(depth <= MAX_CONFIG_SCAN_DEPTH);
        visited = match visited.checked_add(1) {
            Some(next_visited) => next_visited,
            None => break,
        };
        assert!(visited <= MAX_SCAN_VISITS);
        match current {
            Value::String(text) => scan_text(text, context),
            Value::Array(values) => {
                if !push_children(values.iter(), depth, &mut pending, context) {
                    return;
                }
            }
            Value::Object(values) if !is_secret_ref(values) => {
                if !push_children(values.values(), depth, &mut pending, context) {
                    return;
                }
            }
            Value::Object(_) => {}
            Value::Number(_) => {}
            Value::Bool(_) => {}
            Value::Null => {}
        }
    }
    if !pending.is_empty() {
        context.push_invalid();
    }
}

fn push_children<'a, I>(
    children: I,
    depth: usize,
    pending: &mut Vec<(&'a Value, usize)>,
    context: &mut ScanContext<'_>,
) -> bool
where
    I: Iterator<Item = &'a Value>,
{
    if depth >= MAX_CONFIG_SCAN_DEPTH {
        context.push_invalid();
        return false;
    }
    push_reversed_values(children, depth, pending);
    true
}

fn push_reversed_values<'a, I>(children: I, depth: usize, pending: &mut Vec<(&'a Value, usize)>)
where
    I: Iterator<Item = &'a Value>,
{
    let ordered: Vec<&'a Value> = children.collect();
    let mut cursor = ordered.len();
    while cursor > 0 {
        cursor -= 1;
        if let Some(child) = ordered.get(cursor).copied() {
            pending.push((child, depth + 1));
        }
    }
}

fn is_secret_ref(values: &serde_json::Map<String, Value>) -> bool {
    if values.len() != 1 {
        return false;
    }
    let Some(secret) = values.get("$secret") else {
        return false;
    };
    secret.is_string()
}

fn scan_text(text: &str, context: &mut ScanContext<'_>) {
    assert!(*context.source_bytes <= MAX_BYTES);
    assert!(context.programs.len() <= MAX_SCAN_VISITS);
    if text.len() > MAX_BYTES {
        context.push_invalid();
        return;
    }
    let bytes = text.as_bytes();
    let mut cursor = 0usize;
    while cursor < bytes.len() {
        let Some(byte) = byte_at(bytes, cursor) else {
            break;
        };
        if byte == b'\\' {
            cursor = match cursor.checked_add(2) {
                Some(next_cursor) => next_cursor,
                None => break,
            };
            continue;
        }
        if bytes_start_with(bytes, cursor, b"${") {
            let Some(expression_end) = scan_expression(text, cursor, context) else {
                context.push_invalid();
                return;
            };
            cursor = expression_end;
            continue;
        }
        if bytes_start_with(bytes, cursor, b"}}") {
            context.push_invalid();
            return;
        }
        cursor = match cursor.checked_add(1) {
            Some(next_cursor) => next_cursor,
            None => break,
        };
    }
    let Some(limit) = bytes.len().checked_add(1) else {
        context.push_invalid();
        return;
    };
    assert!(cursor <= limit);
}

fn scan_expression(text: &str, start: usize, context: &mut ScanContext<'_>) -> Option<usize> {
    assert!(start < text.len());
    assert!(*context.source_bytes <= MAX_BYTES);
    let bytes = text.as_bytes();
    let header_end = start.checked_add(3)?;
    if !bytes_start_with(bytes, start, b"${") {
        return None;
    }
    let third_index = header_end.checked_sub(1)?;
    let third = byte_at(bytes, third_index)?;
    if third != b'{' {
        return None;
    }
    let mut cursor = header_end;
    let mut braces = 0usize;
    let mut quote: Option<u8> = None;
    while cursor < bytes.len() {
        let Some(byte) = byte_at(bytes, cursor) else {
            break;
        };
        if byte == b'\\' {
            cursor = cursor.checked_add(2)?;
            continue;
        }
        if let Some(mark) = quote {
            if byte == mark {
                quote = None;
            }
            cursor = cursor.checked_add(1)?;
            continue;
        }
        if byte == b'\'' || byte == b'"' {
            quote = Some(byte);
            cursor = cursor.checked_add(1)?;
            continue;
        }
        if byte == b'{' {
            braces = braces.checked_add(1)?;
            cursor = cursor.checked_add(1)?;
            continue;
        }
        if byte == b'}' {
            if braces > 0 {
                braces = braces.checked_sub(1)?;
                cursor = cursor.checked_add(1)?;
                continue;
            }
            if bytes_start_with(bytes, cursor, b"}}") {
                let next_cursor = cursor.checked_add(1)?;
                let end = next_cursor.checked_add(1)?;
                let expression = text.get(start..end)?;
                context.compile(expression);
                return Some(end);
            }
        }
        cursor = cursor.checked_add(1)?;
    }
    let limit = bytes.len().checked_add(1)?;
    assert!(cursor <= limit);
    None
}

fn byte_at(bytes: &[u8], cursor: usize) -> Option<u8> {
    bytes.get(cursor).copied()
}

fn bytes_start_with(bytes: &[u8], cursor: usize, needle: &[u8; 2]) -> bool {
    let Some(end) = cursor.checked_add(2) else {
        return false;
    };
    bytes.get(cursor..end).is_some_and(|slice| slice == needle)
}
