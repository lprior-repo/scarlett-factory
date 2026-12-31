use serde_json::Value;

pub fn workflow_leaf_paths(graph: &[Value]) -> Vec<String> {
    let mut paths = Vec::new();
    // The recorded path list skips top-level timers. Structural validation
    // still needs their IDs, and a timer in a container occupies a child slot.
    visit_workflow_leaves(graph, |entry, path, top_level| {
        if !top_level
            || !matches!(
                entry.get("type").and_then(Value::as_str),
                Some("sleep" | "sleepUntil")
            )
        {
            paths.push(path);
        }
    });
    paths
}

pub(crate) fn visit_workflow_leaves<'a>(
    graph: &'a [Value],
    mut visit: impl FnMut(&'a Value, String, bool),
) {
    for (index, entry) in graph.iter().enumerate() {
        match entry.get("type").and_then(Value::as_str) {
            Some(
                "step" | "agent" | "tool" | "classifier" | "mapping" | "workflow" | "sleep"
                | "sleepUntil",
            ) => {
                visit(entry, format!("graph.{index}"), true);
            }
            Some("parallel" | "conditional") => {
                if let Some(steps) = entry.get("steps").and_then(Value::as_array) {
                    for (child_index, child) in steps.iter().enumerate() {
                        visit(child, format!("graph.{index}.steps.{child_index}"), false);
                    }
                } else {
                    visit(entry, format!("graph.{index}"), true);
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
    fn matches_pinned_scarlett_recordings() -> Result<(), Box<dyn std::error::Error>> {
        for (line_number, line) in
            include_str!("../../tests/contracts/fixtures/workflow_leaf_paths.jsonl")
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
