//! Port of `integrations/jira/adf.js`: Atlassian Document Format to plain text,
//! and plain text to a minimal ADF document for comment creation.

use serde_json::{Map, Value, json};

/// Flatten an ADF document (or fragment) to plain text.
pub fn adf_to_text(node: &Value) -> String {
    collapse_blank_runs(&render(node)).trim().to_owned()
}

/// Wrap plain text in a minimal ADF document. Each line becomes a paragraph;
/// blank lines produce empty paragraphs so spacing round-trips.
pub fn text_to_adf(text: &str) -> Value {
    let content: Vec<Value> = text
        .split('\n')
        .map(|line| {
            let content = if line.is_empty() {
                json!([])
            } else {
                json!([{ "type": "text", "text": line }])
            };
            json!({ "type": "paragraph", "content": content })
        })
        .collect();
    json!({ "type": "doc", "version": 1, "content": content })
}

/// Replace every run of three or more newlines with exactly two.
fn collapse_blank_runs(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut run = 0usize;
    for ch in text.chars() {
        if ch == '\n' {
            run += 1;
            if run <= 2 {
                out.push(ch);
            }
        } else {
            run = 0;
            out.push(ch);
        }
    }
    out
}

fn children(node: &Map<String, Value>) -> &[Value] {
    match node.get("content") {
        Some(Value::Array(items)) => items,
        _ => &[],
    }
}

/// Mirrors JS `String(value ?? "")` for the scalar attribute values ADF uses.
fn attr_string(attrs: Option<&Map<String, Value>>, keys: &[&str]) -> String {
    let Some(attrs) = attrs else {
        return String::new();
    };
    for key in keys {
        match attrs.get(*key) {
            None | Some(Value::Null) => continue,
            Some(Value::String(s)) => return s.clone(),
            Some(Value::Bool(b)) => return b.to_string(),
            Some(Value::Number(n)) => return n.to_string(),
            Some(_) => return String::new(),
        }
    }
    String::new()
}

fn render_inline(nodes: &[Value]) -> String {
    nodes.iter().map(render).collect()
}

fn render_blocks(nodes: &[Value], separator: &str) -> String {
    nodes
        .iter()
        .map(render)
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join(separator)
}

fn render(node: &Value) -> String {
    let Some(obj) = node.as_object() else {
        return String::new();
    };
    let kids = children(obj);
    let node_type = obj.get("type").and_then(Value::as_str);
    match node_type {
        Some("text") => match obj.get("text") {
            Some(Value::String(s)) => s.clone(),
            _ => String::new(),
        },
        Some("hardBreak") => "\n".to_owned(),
        Some("mention") => {
            let attrs = obj.get("attrs").and_then(Value::as_object);
            let label = attr_string(attrs, &["text", "displayName"]);
            let label = label.trim();
            if label.is_empty() {
                String::new()
            } else if label.starts_with('@') {
                label.to_owned()
            } else {
                format!("@{label}")
            }
        }
        Some("emoji") => attr_string(obj.get("attrs").and_then(Value::as_object), &["shortName"]),
        Some("inlineCard" | "blockCard" | "embedCard") => {
            attr_string(obj.get("attrs").and_then(Value::as_object), &["url"])
        }
        Some("doc") => render_blocks(kids, "\n\n"),
        Some("blockquote" | "panel" | "listItem" | "expand" | "nestedExpand") => {
            render_blocks(kids, "\n")
        }
        Some("paragraph" | "heading") => render_inline(kids),
        Some("codeBlock") => format!("```\n{}\n```", render_inline(kids)),
        Some("bulletList") => kids
            .iter()
            .map(|item| format!("- {}", render(item).replace('\n', "\n  ")))
            .collect::<Vec<_>>()
            .join("\n"),
        Some("orderedList") => kids
            .iter()
            .enumerate()
            .map(|(index, item)| {
                format!("{}. {}", index + 1, render(item).replace('\n', "\n   "))
            })
            .collect::<Vec<_>>()
            .join("\n"),
        Some("rule") => "---".to_owned(),
        _ => match obj.get("text") {
            Some(Value::String(s)) if !s.is_empty() => s.clone(),
            _ if !kids.is_empty() => render_blocks(kids, "\n"),
            _ => String::new(),
        },
    }
}
