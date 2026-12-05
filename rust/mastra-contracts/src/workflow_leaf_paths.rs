//! Pure projection of validated serialized workflow graphs to leaf addresses.
//!
//! Caller boundary: `graph` must already satisfy the pinned Mastra
//! `ValidatableStepFlowEntry` contract. Unknown or malformed entries are
//! outside this function's precondition; this helper does not validate graph
//! shapes or execute steps.
//!
//! This emits the dotted addresses used by workflow-definition validation.
//! A `workflow` entry is emitted at its reference path, but its inlined
//! `serializedStepFlow` (if present) is not traversed; nested workflows'
//! definitions are validated separately. The behavior matches
//! `forEachSingleStepEntryWithPath` in Mastra at
//! `f342fd8c07f68339b254d15efa4ce91028efb116`.

use serde_json::Value;

/// Return addresses for single-step entries in graph order.
///
/// Leaf steps use `graph.<index>`. `parallel` and `conditional` children use
/// `.steps.<index>`, while `loop` and `foreach` bodies use `.step`. Sleep
/// entries are omitted.
pub fn workflow_leaf_paths(graph: &[Value]) -> Vec<String> {
    let mut paths = Vec::new();
    visit_workflow_leaves(graph, |_, path, _| paths.push(path));
    paths
}

pub(crate) fn visit_workflow_leaves<'a>(
    graph: &'a [Value],
    mut visit: impl FnMut(&'a Value, String, bool),
) {
    for (index, entry) in graph.iter().enumerate() {
        match entry.get("type").and_then(Value::as_str) {
            Some("step" | "agent" | "tool" | "classifier" | "mapping" | "workflow") => {
                visit(entry, format!("graph.{index}"), true);
            }
            Some("parallel" | "conditional") => {
                if let Some(steps) = entry.get("steps").and_then(Value::as_array) {
                    for (child_index, child) in steps.iter().enumerate() {
                        visit(child, format!("graph.{index}.steps.{child_index}"), false);
                    }
                }
            }
            Some("loop" | "foreach") => {
                if let Some(child) = entry.get("step") {
                    visit(child, format!("graph.{index}.step"), false);
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::Value;
    use std::io;

    use super::workflow_leaf_paths;

    #[test]
    fn matches_pinned_mastra_recordings() -> Result<(), Box<dyn std::error::Error>> {
        for (line_number, line) in include_str!("../parity/workflow_leaf_paths.jsonl")
            .lines()
            .enumerate()
        {
            let case: Value = serde_json::from_str(line)?;
            let graph = case.get("graph").and_then(Value::as_array).ok_or_else(|| {
                io::Error::other(format!("case {} has no graph", line_number + 1))
            })?;
            let expected = case
                .get("leafPaths")
                .and_then(Value::as_array)
                .ok_or_else(|| {
                    io::Error::other(format!("case {} has no leafPaths", line_number + 1))
                })?;
            let actual = workflow_leaf_paths(graph);
            let expected = expected
                .iter()
                .map(|path| {
                    path.as_str().ok_or_else(|| {
                        io::Error::other(format!("case {} has a non-string path", line_number + 1))
                    })
                })
                .collect::<Result<Vec<_>, _>>()?;
            assert_eq!(actual, expected, "recorded case {}", line_number + 1);
        }
        Ok(())
    }
}
