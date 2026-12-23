use std::collections::HashSet;

use serde_json::Value;

pub fn for_each_single_step_entry<'a>(entries: &'a [Value], mut visit: impl FnMut(&'a Value)) {
    walk(entries, false, &mut |entry, _path| visit(entry));
}

pub fn for_each_single_step_entry_with_path<'a>(
    entries: &'a [Value],
    mut visit: impl FnMut(&'a Value, &str),
) {
    walk(entries, true, &mut |entry, path| {
        if let Some(path) = path.as_deref() {
            visit(entry, path);
        }
    });
}

#[must_use]
pub fn collect_nested_workflow_ids(entries: &[Value]) -> Vec<&str> {
    let mut seen = HashSet::new();
    let mut ids = Vec::new();
    for_each_single_step_entry(entries, |entry| {
        if let Some(id) = entry.get("workflowId").and_then(Value::as_str)
            && entry.get("type").and_then(Value::as_str) == Some("workflow")
            && seen.insert(id)
        {
            ids.push(id);
        }
    });
    ids
}

fn walk<'a>(
    entries: &'a [Value],
    include_paths: bool,
    visit: &mut impl FnMut(&'a Value, Option<String>),
) {
    entries.iter().enumerate().for_each(|(index, entry)| {
        let entry_type = entry.get("type").and_then(Value::as_str);
        match entry_type {
            Some("step" | "agent" | "tool" | "classifier" | "mapping" | "workflow") => {
                visit(entry, include_paths.then(|| format!("graph.{index}")));
            }
            Some("parallel" | "conditional") => {
                if let Some(children) = entry.get("steps").and_then(Value::as_array) {
                    children
                        .iter()
                        .enumerate()
                        .for_each(|(child_index, child)| {
                            if is_single_step(child) {
                                let path = include_paths
                                    .then(|| format!("graph.{index}.steps.{child_index}"));
                                visit(child, path);
                            }
                        });
                }
            }
            Some("loop" | "foreach") => {
                if let Some(child) = entry.get("step")
                    && is_single_step(child)
                {
                    let path = include_paths.then(|| format!("graph.{index}.step"));
                    visit(child, path);
                }
            }
            Some("sleep" | "sleepUntil") | None | Some(_) => {}
        }
    });
}

pub(crate) fn is_single_step(entry: &Value) -> bool {
    matches!(
        entry.get("type").and_then(Value::as_str),
        Some("step" | "agent" | "tool" | "classifier" | "mapping" | "workflow")
    )
}

#[cfg(test)]
mod tests {
    use super::is_single_step;
    use serde_json::json;

    #[test]
    fn shared_single_step_classification_covers_dynamic_and_persisted_steps() {
        for kind in ["step", "agent", "tool", "classifier", "mapping", "workflow"] {
            assert!(is_single_step(&json!({"type": kind})), "{kind}");
        }
        for kind in [
            "parallel",
            "conditional",
            "loop",
            "foreach",
            "sleep",
            "unknown",
        ] {
            assert!(!is_single_step(&json!({"type": kind})), "{kind}");
        }
        assert!(!is_single_step(&json!({"type": 7})));
        assert!(!is_single_step(&json!(null)));
    }
}
