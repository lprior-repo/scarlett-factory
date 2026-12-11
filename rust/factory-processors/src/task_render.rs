//! `renderTaskList` and `renderDelta`: the `<current-task-list>` and `<task-list-update>` bodies.

use crate::js::{TypeError, prop, to_js_string};
use crate::task_ops::DeltaOp;
use serde_json::Value;

/// `✓` completed, `▸` in progress, `○` otherwise.
fn status_icon(task: &Value) -> Result<&'static str, TypeError> {
    let status = prop(Some(task), "status")?;
    Ok(match status {
        Some(Value::String(text)) if text == "completed" => "\u{2713}",
        Some(Value::String(text)) if text == "in_progress" => "\u{25B8}",
        _ => "\u{25CB}",
    })
}

/// The full `<current-task-list>` body (`renderTaskList`).
pub fn render_task_list(tasks: &[Value]) -> Result<String, TypeError> {
    if tasks.is_empty() {
        return Ok(String::new());
    }
    let mut lines = Vec::with_capacity(tasks.len());
    for task in tasks {
        let icon = status_icon(task)?;
        let status = to_js_string(prop(Some(task), "status")?);
        let id = to_js_string(prop(Some(task), "id")?);
        let content = to_js_string(prop(Some(task), "content")?);
        lines.push(format!("  {icon} [{status}] {{id: {id}}} {content}"));
    }
    Ok(format!("\n{}\n", lines.join("\n")))
}

/// The `<task-list-update>` body (`renderDelta`).
pub fn render_delta(ops: &[DeltaOp]) -> Result<String, TypeError> {
    let mut lines = Vec::with_capacity(ops.len());
    for op in ops {
        let line = match op {
            DeltaOp::Remove { id } => {
                format!("  \u{2212} removed {{id: {}}}", to_js_string(id.as_ref()))
            }
            DeltaOp::Add { task } | DeltaOp::Update { task } => {
                let icon = status_icon(task)?;
                let marker = if matches!(op, DeltaOp::Add { .. }) {
                    "+"
                } else {
                    icon
                };
                let status = to_js_string(prop(Some(task), "status")?);
                let id = to_js_string(prop(Some(task), "id")?);
                let content = to_js_string(prop(Some(task), "content")?);
                format!("  {marker} {{id: {id}}} [{status}] {content}")
            }
        };
        lines.push(line);
    }
    Ok(format!("\n{}\n", lines.join("\n")))
}
