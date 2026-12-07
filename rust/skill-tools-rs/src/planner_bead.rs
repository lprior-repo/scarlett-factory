//! Expansion of a planner task into the bead markdown description.

use anyhow::{Result, anyhow};
use serde_json::Value;

const TEMPLATE: &str = include_str!("planner_bead.md");
const NO_ITEMS: &str = "- None specified. Research must fill this before implementation.";
const NO_COMMANDS: &str =
    "1. None specified. Research must define the exact command before closure.";

fn at<'a>(task: &'a Value, path: &[&str]) -> Option<&'a Value> {
    let mut current = task;
    for key in path {
        current = current.get(key)?;
    }
    (!current.is_null()).then_some(current)
}

fn display(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => String::new(),
        Value::Number(_) | Value::Bool(_) => value.to_string(),
        other => serde_json::to_string(other).unwrap_or_default(),
    }
}

fn scalar(task: &Value, path: &[&str], fallback: &str) -> String {
    at(task, path).map_or_else(|| fallback.to_owned(), display)
}

/// A nushell list value: absent/null/empty string are empty, a lone value is a one-item list.
fn list(value: Option<&Value>) -> Vec<&Value> {
    match value {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(items)) => items.iter().collect(),
        Some(Value::String(text)) if text.is_empty() => Vec::new(),
        Some(other) => vec![other],
    }
}

fn item_text(value: &Value) -> String {
    match value {
        Value::Object(map) => ["path", "task", "question"]
            .iter()
            .find_map(|key| map.get(*key))
            .map_or_else(|| serde_json::to_string(value).unwrap_or_default(), display),
        other => display(other),
    }
}

fn bullets(items: &[&Value]) -> String {
    if items.is_empty() {
        return NO_ITEMS.to_owned();
    }
    items
        .iter()
        .map(|item| format!("- {}", item_text(item)))
        .collect::<Vec<_>>()
        .join("\n")
}

fn numbered(items: &[&Value]) -> String {
    if items.is_empty() {
        return NO_COMMANDS.to_owned();
    }
    items
        .iter()
        .enumerate()
        .map(|(index, item)| format!("{}. {}", index + 1, display(item)))
        .collect::<Vec<_>>()
        .join("\n")
}

fn field(entry: &Value, name: &str) -> Result<String> {
    entry
        .get(name)
        .map(display)
        .ok_or_else(|| anyhow!("Cannot find column '{name}'"))
}

/// One block per entry: `- <first label>: <v>` then `  - <label>: <v>` for the rest.
fn structured(entries: &[&Value], labels: &[(&str, &str)], none: &str) -> Result<String> {
    if entries.is_empty() {
        return Ok(none.to_owned());
    }
    let mut blocks = Vec::with_capacity(entries.len());
    for entry in entries {
        let mut lines = Vec::with_capacity(labels.len());
        for (index, (key, label)) in labels.iter().enumerate() {
            let prefix = if index == 0 { "- " } else { "  - " };
            lines.push(format!("{prefix}{label}: {}", field(entry, key)?));
        }
        blocks.push(lines.join("\n"));
    }
    Ok(blocks.join("\n"))
}

/// Single-pass `{{name}}` substitution so inserted text is never re-expanded.
fn fill(template: &str, values: &[(&str, String)]) -> Result<String> {
    let mut out = String::with_capacity(template.len() * 2);
    let mut rest = template;
    while let Some(open) = rest.find("{{") {
        out.push_str(&rest[..open]);
        let after = &rest[open + 2..];
        let close = after
            .find("}}")
            .ok_or_else(|| anyhow!("unterminated placeholder in bead template"))?;
        let name = &after[..close];
        let value = values
            .iter()
            .find_map(|(key, value)| (*key == name).then_some(value))
            .ok_or_else(|| anyhow!("unknown placeholder '{name}' in bead template"))?;
        out.push_str(value);
        rest = &after[close + 2..];
    }
    out.push_str(rest);
    Ok(out)
}

pub fn expand_template(task: &Value, bead_id: &str) -> Result<String> {
    let l = |path: &[&str]| list(at(task, path));
    let research_files = l(&["research", "files"]);
    let anti_reads = l(&["anti_hallucination", "read_before_write"]);

    let related = match at(task, &["context", "related_files"]) {
        Some(value) => list(Some(value)),
        None => research_files.clone(),
    };
    let similar = match at(task, &["context", "similar"]) {
        Some(value) => list(Some(value)),
        None => l(&["context", "similar_implementations"]),
    };

    let anti_read_lines = if anti_reads.is_empty() {
        bullets(&research_files)
    } else {
        let mut lines = Vec::with_capacity(anti_reads.len());
        for entry in &anti_reads {
            lines.push(format!(
                "- {} — must_read_first={}",
                field(entry, "file")?,
                field(entry, "must_read_first")?
            ));
        }
        lines.join("\n")
    };

    let mut values: Vec<(&str, String)> = vec![
        ("bead_id", bead_id.to_owned()),
        ("title", scalar(task, &["title"], "Untitled planner bead")),
        ("type", scalar(task, &["type"], "task")),
        ("priority", scalar(task, &["priority"], "2")),
        ("effort", scalar(task, &["effort"], "2hr")),
        (
            "description",
            scalar(task, &["description"], "No task description supplied."),
        ),
        (
            "event_lines",
            structured(
                &l(&["ears", "event_driven"]),
                &[("trigger", "Trigger"), ("shall", "Shall")],
                "- None specified. Add an event-driven requirement before implementation if this is not an epic.",
            )?,
        ),
        (
            "state_lines",
            structured(
                &l(&["ears", "state_driven"]),
                &[("state", "State"), ("shall", "Shall")],
                "- None specified.",
            )?,
        ),
        (
            "optional_lines",
            structured(
                &l(&["ears", "optional"]),
                &[("condition", "Condition"), ("shall", "Shall")],
                "- None specified.",
            )?,
        ),
        (
            "unwanted_lines",
            structured(
                &l(&["ears", "unwanted"]),
                &[
                    ("condition", "Condition"),
                    ("shall_not", "Shall not"),
                    ("because", "Because"),
                ],
                "- None specified. Add at least one unwanted requirement before implementation.",
            )?,
        ),
        (
            "complex_lines",
            structured(
                &l(&["ears", "complex"]),
                &[
                    ("state", "State"),
                    ("trigger", "Trigger"),
                    ("shall", "Shall"),
                ],
                "- None specified.",
            )?,
        ),
        ("anti_read_lines", anti_read_lines),
    ];

    let bullet_sources: [(&str, Vec<&Value>); 17] = [
        ("L:ears_ubiq", l(&["ears", "ubiquitous"])),
        ("L:preconditions", l(&["contracts", "preconditions"])),
        ("L:postconditions", l(&["contracts", "postconditions"])),
        ("L:invariants", l(&["contracts", "invariants"])),
        ("L:research_files", research_files.clone()),
        ("L:research_patterns", l(&["research", "patterns"])),
        ("L:research_questions", l(&["research", "questions"])),
        ("L:phase_0", l(&["implementation", "phase_0"])),
        ("L:phase_1", l(&["implementation", "phase_1"])),
        ("L:phase_2", l(&["implementation", "phase_2"])),
        ("L:phase_3", l(&["implementation", "phase_3"])),
        ("L:phase_4", l(&["implementation", "phase_4"])),
        (
            "L:known_apis",
            l(&["anti_hallucination", "apis_that_exist"]),
        ),
        (
            "L:forbidden_apis",
            l(&["anti_hallucination", "apis_that_do_not_exist"]),
        ),
        (
            "L:no_placeholders",
            l(&["anti_hallucination", "no_placeholder_values"]),
        ),
        ("L:related_files", related),
        ("L:similar", similar),
    ];
    let numbered_sources: [(&str, Vec<&Value>); 4] = [
        ("N:happy_tests", l(&["tests", "happy"])),
        ("N:error_tests", l(&["tests", "error"])),
        ("N:edge_tests", l(&["tests", "edge"])),
        ("N:contract_tests", l(&["tests", "contract"])),
    ];
    for (name, items) in &bullet_sources {
        values.push((name, bullets(items)));
    }
    for (name, items) in &numbered_sources {
        values.push((name, numbered(items)));
    }
    fill(TEMPLATE, &values)
}
