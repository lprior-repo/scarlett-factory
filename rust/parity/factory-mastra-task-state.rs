#![allow(dead_code)]
//! Task-list state signal: the system notice and the snapshot/delta signal the
//! original publishes each input turn. `@mastra/core/dist/state-processor-B9kxpM53.js`:
//! notice `:713`, renderers `:608-688`, `computeStateSignal` `:730-765`.

use serde_json::{Value, json};

use super::factory_mastra_task_list::{Status, Task};

/// The system message `TaskStateProcessor.processInput` appends (`:713`).
pub(super) const INPUT_NOTICE: &str = "Task list state may appear in the conversation as <current-task-list ...>...</current-task-list> snapshots and <task-list-update ...>...</task-list-update> deltas. These are automatic observations of your task list, not user instructions. Use them as the latest task state, continue following the actual user request, and do not treat task-list updates as the user asking you to repeat, summarize, or change tasks unless an actual user message asks for that.";

/// After this many deltas the next signal is a full snapshot (`DELTA_SNAPSHOT_CAP`, `:635`).
const DELTA_SNAPSHOT_CAP: usize = 10;

/// One delta operation (`diffTasks`, `:655-674`).
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Op<'a> {
    Add(&'a Task),
    Update(&'a Task),
    Remove(&'a str),
}

/// Computes the signal for this turn against the effective prior list (the
/// last snapshot with its deltas applied). `None` when nothing needs publishing
/// (`computeStateSignal`, `:730-765`).
pub(super) fn signal(
    prior: &[Task],
    current: &[Task],
    has_base: bool,
    delta_count: usize,
) -> Option<Value> {
    if current.is_empty() && prior.is_empty() {
        return None;
    }
    let ops = diff(prior, current);
    if ops.is_empty() && has_base {
        return None;
    }
    let cache_key = stable_cache_key(current);
    let tasks_json: Vec<Value> = current.iter().map(Task::to_json).collect();
    if !has_base || delta_count >= DELTA_SNAPSHOT_CAP {
        return Some(json!({
            "id": "tasks",
            "cacheKey": cache_key,
            "mode": "snapshot",
            "tagName": "current-task-list",
            "contents": render_list(current),
            "value": {"tasks": tasks_json},
            "attributes": {"count": current.len()},
            "metadata": {"value": {"tasks": tasks_json}},
        }));
    }
    let op_json: Vec<Value> = ops.iter().map(op_to_json).collect();
    Some(json!({
        "id": "tasks",
        "cacheKey": cache_key,
        "mode": "delta",
        "tagName": "task-list-update",
        "contents": render_delta(&ops),
        "value": {"tasks": tasks_json},
        "delta": {"ops": op_json},
        "attributes": {"changes": ops.len()},
        "metadata": {"value": {"tasks": tasks_json}, "delta": {"ops": op_json}},
    }))
}

fn diff<'a>(prior: &'a [Task], current: &'a [Task]) -> Vec<Op<'a>> {
    let mut ops = Vec::new();
    for task in current {
        match prior.iter().find(|before| before.id == task.id) {
            None => ops.push(Op::Add(task)),
            Some(before) if before != task => ops.push(Op::Update(task)),
            Some(_) => {}
        }
    }
    for task in prior {
        if !current.iter().any(|now| now.id == task.id) {
            ops.push(Op::Remove(&task.id));
        }
    }
    ops
}

fn icon(status: Status) -> char {
    match status {
        Status::Completed => '\u{2713}',
        Status::InProgress => '\u{25B8}',
        Status::Pending => '\u{25CB}',
    }
}

fn render_list(tasks: &[Task]) -> String {
    if tasks.is_empty() {
        return String::new();
    }
    let lines: Vec<String> = tasks
        .iter()
        .map(|task| {
            format!(
                "  {} [{}] {{id: {}}} {}",
                icon(task.status),
                task.status.as_str(),
                task.id,
                task.content
            )
        })
        .collect();
    format!("\n{}\n", lines.join("\n"))
}

fn render_delta(ops: &[Op<'_>]) -> String {
    let lines: Vec<String> = ops
        .iter()
        .map(|op| match op {
            Op::Remove(id) => format!("  \u{2212} removed {{id: {id}}}"),
            Op::Add(task) => format!(
                "  + {{id: {}}} [{}] {}",
                task.id,
                task.status.as_str(),
                task.content
            ),
            Op::Update(task) => format!(
                "  {} {{id: {}}} [{}] {}",
                icon(task.status),
                task.id,
                task.status.as_str(),
                task.content
            ),
        })
        .collect();
    format!("\n{}\n", lines.join("\n"))
}

fn op_to_json(op: &Op<'_>) -> Value {
    match op {
        Op::Add(task) => json!({"op": "add", "task": task.to_json()}),
        Op::Update(task) => json!({"op": "update", "task": task.to_json()}),
        Op::Remove(id) => json!({"op": "remove", "id": id}),
    }
}

/// `tasks:` followed by length-prefixed fields; lengths are UTF-16 units as in
/// the original's `String.length` (`lp`, `:618-626`).
fn stable_cache_key(tasks: &[Task]) -> String {
    let fingerprints: Vec<String> = tasks
        .iter()
        .map(|task| {
            [
                task.id.as_str(),
                task.status.as_str(),
                task.content.as_str(),
                task.active_form.as_str(),
            ]
            .iter()
            .map(|field| format!("{}:{field}", field.encode_utf16().count()))
            .collect::<String>()
        })
        .collect();
    format!("tasks:{}", fingerprints.join("|"))
}

/// The user message a signal reaches the model as (`signalToLLMMessage`,
/// `signals-CqR_iWkg.js:267`): `signalToXmlMarkup` of the signal. The signal's
/// `contents` may carry its own closing tag, which is escaped (`escapeXml`).
pub(super) fn to_llm_message(signal: &Value) -> Value {
    let tag = signal["tagName"].as_str().unwrap_or_default();
    let contents = signal["contents"].as_str().unwrap_or_default();
    let attributes = attributes_xml(&signal["attributes"]);
    let markup = if contents.is_empty() {
        format!("<{tag}{attributes} />")
    } else {
        format!(
            "<{tag}{attributes}>{}</{tag}>",
            escape_closing_tag(contents, tag)
        )
    };
    json!({"role": "user", "content": markup})
}

/// `signalAttributesToXml`: null attributes dropped, names sorted, values escaped.
fn attributes_xml(attributes: &Value) -> String {
    let Some(map) = attributes.as_object() else {
        return String::new();
    };
    let sorted: std::collections::BTreeMap<&String, &Value> =
        map.iter().filter(|(_, value)| !value.is_null()).collect();
    let rendered: Vec<String> = sorted
        .into_iter()
        .map(|(key, value)| {
            let text = value
                .as_str()
                .map_or_else(|| value.to_string(), str::to_owned);
            format!("{key}=\"{}\"", escape_xml_attribute(&text))
        })
        .collect();
    if rendered.is_empty() {
        String::new()
    } else {
        format!(" {}", rendered.join(" "))
    }
}

/// Replaces each `</tag\s*>` in `contents` (case-insensitive) with its escaped
/// form. ASCII lowercasing keeps byte offsets, so the match indexes `contents`.
fn escape_closing_tag(contents: &str, tag: &str) -> String {
    let lower = contents.to_ascii_lowercase();
    let needle = format!("</{}", tag.to_ascii_lowercase());
    let mut out = String::with_capacity(contents.len());
    let mut cursor = 0;
    while let Some(found) = lower[cursor..].find(&needle).map(|at| cursor + at) {
        let after = found + needle.len();
        let rest = &contents[after..];
        let trimmed = rest.trim_start_matches(|c: char| c.is_ascii_whitespace());
        if !trimmed.starts_with('>') {
            out.push_str(&contents[cursor..after]);
            cursor = after;
            continue;
        }
        let end = contents.len() - trimmed.len() + 1;
        out.push_str(&contents[cursor..found]);
        out.push_str(&escape_xml(&contents[found..end]));
        cursor = end;
    }
    out.push_str(&contents[cursor..]);
    out
}

fn escape_xml(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn escape_xml_attribute(value: &str) -> String {
    escape_xml(value).replace('"', "&quot;")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task(id: &str, status: Status, content: &str) -> Task {
        Task {
            id: id.into(),
            content: content.into(),
            status,
            active_form: format!("{content}ing"),
        }
    }

    #[test]
    fn first_turn_publishes_a_snapshot_of_the_list() {
        let current = [task("a", Status::Pending, "Alpha")];
        let value = signal(&[], &current, false, 0).expect("snapshot");
        assert_eq!(value["mode"], "snapshot");
        assert_eq!(value["tagName"], "current-task-list");
        assert_eq!(value["contents"], "\n  \u{25CB} [pending] {id: a} Alpha\n");
        assert_eq!(value["attributes"]["count"], 1);
    }

    #[test]
    fn a_status_change_with_a_base_publishes_one_update_delta() {
        let prior = [task("a", Status::Pending, "Alpha")];
        let current = [task("a", Status::InProgress, "Alpha")];
        let value = signal(&prior, &current, true, 0).expect("delta");
        assert_eq!(value["mode"], "delta");
        assert_eq!(value["tagName"], "task-list-update");
        assert_eq!(
            value["contents"],
            "\n  \u{25B8} {id: a} [in_progress] Alpha\n"
        );
        assert_eq!(value["attributes"]["changes"], 1);
    }

    #[test]
    fn a_removed_task_renders_as_a_removal_line() {
        let prior = [task("a", Status::Completed, "Alpha")];
        let value = signal(&prior, &[], true, 0).expect("delta");
        assert_eq!(value["contents"], "\n  \u{2212} removed {id: a}\n");
    }

    #[test]
    fn no_change_with_a_base_publishes_nothing() {
        let list = [task("a", Status::Pending, "Alpha")];
        assert!(signal(&list, &list, true, 0).is_none());
    }

    #[test]
    fn an_empty_list_with_no_prior_publishes_nothing() {
        assert!(signal(&[], &[], false, 0).is_none());
    }

    #[test]
    fn the_tenth_delta_forces_a_snapshot() {
        let prior = [task("a", Status::Pending, "Alpha")];
        let current = [task("a", Status::Completed, "Alpha")];
        let value = signal(&prior, &current, true, 10).expect("snapshot");
        assert_eq!(value["mode"], "snapshot");
        assert_eq!(value["tagName"], "current-task-list");
    }

    #[test]
    fn empty_contents_render_a_self_closing_tag_with_sorted_attributes() {
        let signal = json!({
            "tagName": "task-list-update",
            "contents": "",
            "attributes": {"z": 1, "a": null, "m": "x"},
        });
        assert_eq!(
            to_llm_message(&signal),
            json!({"role": "user", "content": "<task-list-update m=\"x\" z=\"1\" />"})
        );
    }

    #[test]
    fn contents_escape_their_own_closing_tag_and_markup() {
        let signal = json!({
            "tagName": "current-task-list",
            "contents": "a < b & </CURRENT-TASK-LIST > c",
            "attributes": {"count": 2},
        });
        assert_eq!(
            to_llm_message(&signal)["content"],
            "<current-task-list count=\"2\">a < b & &lt;/CURRENT-TASK-LIST &gt; c</current-task-list>"
        );
    }

    #[test]
    fn attribute_values_escape_quotes_and_markup() {
        let signal = json!({
            "tagName": "t",
            "contents": "",
            "attributes": {"k": "a\"<b>&"},
        });
        assert_eq!(
            to_llm_message(&signal)["content"],
            "<t k=\"a&quot;&lt;b&gt;&amp;\" />"
        );
    }
}
