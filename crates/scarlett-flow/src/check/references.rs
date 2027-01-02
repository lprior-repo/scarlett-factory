use std::collections::BTreeSet;

use serde_json::Value;

use crate::expr::{self, Expr};
use crate::graph::{Graph, Permission};
use crate::ids::NodeId;

use super::Issue;

const MAX_SOURCE_BYTES: usize = 262_144;
const MAX_VISITS: usize = 262_144;
const RESULT_FIELDS: [&str; 4] = ["status", "output", "generation", "attempts"];
const CODE: &str = "UnknownNodeReference";

pub(super) fn inspect(graph: &Graph, errors: &mut Vec<Issue>) {
    assert!(graph.nodes.len() <= MAX_VISITS);
    let names: BTreeSet<&str> = graph.nodes.iter().map(|node| node.name.as_str()).collect();
    let copied = copied_names(graph);
    let open = graph
        .nodes
        .iter()
        .any(|node| node.splice != Permission::Deny);
    let known = Known {
        names: &names,
        copied: &copied,
        open,
    };
    for (index, node) in graph.nodes.iter().enumerate() {
        let id = match u32::try_from(index) {
            Ok(raw) => Some(NodeId::new(raw)),
            Err(_) => None,
        };
        let mut sources: Vec<&str> = Vec::new();
        if let Some(condition) = &node.condition {
            sources.push(condition);
        }
        if let Some(fanout) = &node.fanout {
            sources.push(&fanout.items);
        }
        match node.config.as_ref() {
            Value::Object(settings) => {
                for (name, value) in settings {
                    if !node.literal_setting(name) {
                        collect_value(value, &mut sources);
                    }
                }
            }
            other => collect_value(other, &mut sources),
        }
        if sources.iter().any(|source| unknown(source, &known)) {
            errors.push(Issue::new(CODE, id));
        }
    }
    for edge in &graph.edges {
        let sources = [&edge.when, &edge.map, &edge.rank];
        if sources
            .into_iter()
            .flatten()
            .any(|source| unknown(source, &known))
        {
            errors.push(Issue::new(CODE, Some(edge.from)));
        }
    }
}

fn collect_value<'a>(value: &'a Value, sources: &mut Vec<&'a str>) {
    let mut pending: Vec<&Value> = Vec::new();
    pending.push(value);
    let mut visits = 0usize;
    while let Some(current) = pending.pop() {
        visits += 1;
        if visits > MAX_VISITS {
            return;
        }
        match current {
            Value::String(text) => collect_text(text, sources),
            Value::Array(values) => pending.extend(values),
            Value::Object(fields) if !is_secret(fields) => pending.extend(fields.values()),
            Value::Object(_) | Value::Null | Value::Bool(_) | Value::Number(_) => {}
        }
    }
}

fn is_secret(fields: &serde_json::Map<String, Value>) -> bool {
    fields.len() == 1 && fields.get("$secret").is_some_and(Value::is_string)
}

fn collect_text<'a>(text: &'a str, sources: &mut Vec<&'a str>) {
    if text.len() > MAX_SOURCE_BYTES {
        return;
    }
    let mut from = 0usize;
    while let Some(found) = text.get(from..).and_then(|rest| rest.find("${{")) {
        let start = from + found;
        let Some(end) = expression_end(text, start + 3) else {
            return;
        };
        if let Some(slice) = text.get(start..end) {
            sources.push(slice);
        }
        from = end;
    }
}

fn expression_end(text: &str, body: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut cursor = body;
    let mut braces = 0usize;
    let mut quote: Option<u8> = None;
    while let Some(&byte) = bytes.get(cursor) {
        cursor += 1;
        if byte == b'\\' {
            cursor += 1;
        } else if let Some(mark) = quote {
            if byte == mark {
                quote = None;
            }
        } else if byte == b'\'' || byte == b'"' {
            quote = Some(byte);
        } else if byte == b'{' {
            braces += 1;
        } else if byte == b'}' {
            if braces > 0 {
                braces -= 1;
            } else if bytes.get(cursor) == Some(&b'}') {
                return Some(cursor + 1);
            }
        }
    }
    None
}

fn copied_names(graph: &Graph) -> BTreeSet<&str> {
    let mut seen: BTreeSet<usize> = BTreeSet::new();
    let mut pending: Vec<usize> = Vec::new();
    for (index, node) in graph.nodes.iter().enumerate() {
        if node.fanout.is_some() && seen.insert(index) {
            pending.push(index);
        }
    }
    while let Some(current) = pending.pop() {
        for edge in graph
            .edges
            .iter()
            .filter(|edge| edge.from.as_usize() == current)
        {
            if seen.insert(edge.to.as_usize()) {
                pending.push(edge.to.as_usize());
            }
        }
    }
    graph
        .nodes
        .iter()
        .enumerate()
        .filter(|(index, _)| seen.contains(index))
        .map(|(_, node)| node.name.as_str())
        .collect()
}

struct Known<'a> {
    names: &'a BTreeSet<&'a str>,
    copied: &'a BTreeSet<&'a str>,
    open: bool,
}

impl Known<'_> {
    fn missing(&self, name: &str) -> bool {
        if self.open || self.names.contains(name) {
            return false;
        }
        match name.rsplit_once('#') {
            Some((base, _)) => !self.copied.contains(base),
            None => true,
        }
    }
}

fn unknown(source: &str, known: &Known<'_>) -> bool {
    if source.len() > MAX_SOURCE_BYTES {
        return false;
    }
    let Ok(parsed) = expr::parse(source) else {
        return false;
    };
    let mut pending: Vec<&Expr> = Vec::new();
    pending.push(&parsed);
    let mut visits = 0usize;
    while let Some(current) = pending.pop() {
        visits += 1;
        if visits > MAX_VISITS {
            return false;
        }
        match current {
            Expr::Field(base, field)
                if RESULT_FIELDS.contains(&field.as_str())
                    && static_node(base).is_some_and(|name| known.missing(name)) =>
            {
                return true;
            }
            Expr::Field(base, _) | Expr::Unary(_, base) => pending.push(base),
            Expr::Index(base, index) | Expr::Binary(_, base, index) => {
                pending.push(base);
                pending.push(index);
            }
            Expr::Call(_, arguments) | Expr::List(arguments) => pending.extend(arguments),
            Expr::Object(entries) => pending.extend(entries.iter().map(|(_, value)| value)),
            Expr::Literal(_) | Expr::Name(_) => {}
        }
    }
    false
}

fn static_node(expression: &Expr) -> Option<&str> {
    match expression {
        Expr::Field(base, name) if is_nodes(base) => Some(name),
        Expr::Index(base, index) if is_nodes(base) => match index.as_ref() {
            Expr::Literal(Value::String(name)) => Some(name),
            _ => None,
        },
        _ => None,
    }
}

fn is_nodes(expression: &Expr) -> bool {
    matches!(expression, Expr::Name(name) if name == "nodes")
}
