//! Structural validation of a serialized dynamic-workflow graph.
//!
//! Ported from pinned Mastra Core `packages/core/src/workflows/dynamic/validate/structure.ts`
//! (`validateWorkflowStructure`; source revision f342fd8c07f68339b254d15efa4ce91028efb116).
//! The caller provides the graph and ID from a `WorkflowValidationInput`.

use serde_json::{Value, json};
use std::collections::HashSet;

use crate::workflow_leaf_paths::visit_workflow_leaves;

/// Returns structural issues in the same order and shape as Mastra's validator.
pub fn validate_workflow_structure(workflow_id: &str, graph: &[Value]) -> Vec<Value> {
    let mut issues = Vec::new();
    if graph.is_empty() {
        issues.push(issue(
            "empty-graph",
            "graph",
            "Workflow graph must contain at least one step.",
        ));
    }

    let mut seen_ids = HashSet::<&str>::new();
    visit_workflow_leaves(graph, |entry, path, is_top_level| {
        visit_leaf(
            entry,
            &path,
            is_top_level,
            workflow_id,
            &mut seen_ids,
            &mut issues,
        );
    });

    // Legacy sleep ids are reserved but do not themselves create duplicate-id issues.
    for entry in graph {
        if matches!(entry["type"].as_str(), Some("sleep" | "sleepUntil"))
            && let Some(id) = entry["id"].as_str().filter(|id| !id.is_empty())
        {
            seen_ids.insert(id);
        }
    }

    for (index, entry) in graph.iter().enumerate() {
        let is_parallel = entry["type"] == "parallel";
        let is_conditional = entry["type"] == "conditional";
        let is_loop = entry["type"] == "loop";
        let is_foreach = entry["type"] == "foreach";
        if (is_parallel || is_conditional || is_loop || is_foreach)
            && let Some(id) = entry["id"].as_str()
        {
            if id.is_empty() {
                issues.push(issue(
                    "missing-step-id",
                    &format!("graph.{index}.id"),
                    "Entry id must not be empty when supplied.",
                ));
            } else if !seen_ids.insert(id) {
                issues.push(issue(
                    "duplicate-step-id",
                    &format!("graph.{index}.id"),
                    &format!("Entry id \"{id}\" is duplicated."),
                ));
            }
        }
        if is_parallel || is_conditional {
            let steps = entry["steps"].as_array();
            if steps.is_some_and(|steps| steps.is_empty()) {
                let (code, message) = if is_parallel {
                    ("invalid-parallel", "parallel steps cannot be empty.")
                } else {
                    ("invalid-conditional", "conditional steps cannot be empty.")
                };
                issues.push(issue(code, &format!("graph.{index}.steps"), message));
            }
            if is_conditional {
                let predicates = entry.get("predicates");
                if predicates.is_none_or(is_js_falsy) {
                    issues.push(issue(
                        "invalid-conditional",
                        &format!("graph.{index}"),
                        "Conditional entries must use declarative predicates.",
                    ));
                } else if let Some(predicates) = predicates.and_then(Value::as_array) {
                    let step_count = steps.map_or(0, Vec::len);
                    if step_count != predicates.len() {
                        issues.push(issue(
                            "invalid-conditional",
                            &format!("graph.{index}"),
                            "Conditional steps and predicates must be aligned.",
                        ));
                    }
                    for (predicate_index, predicate) in predicates.iter().enumerate() {
                        if predicate.is_null() {
                            issues.push(issue(
                                "invalid-conditional",
                                &format!("graph.{index}.predicates.{predicate_index}"),
                                "Conditional entries must use declarative predicates.",
                            ));
                        }
                    }
                }
            }
        }
        if is_loop && entry.get("predicate").is_none_or(is_js_falsy) {
            issues.push(issue(
                "invalid-loop",
                &format!("graph.{index}"),
                "Loop entries must use a declarative predicate.",
            ));
        }
        if is_foreach
            && entry["opts"]["concurrency"]
                .as_f64()
                .is_some_and(|n| n < 1.0)
        {
            issues.push(issue(
                "invalid-foreach",
                &format!("graph.{index}.opts.concurrency"),
                "Concurrency must be positive.",
            ));
        }
    }
    issues
}

fn visit_leaf<'a>(
    entry: &'a Value,
    path: &str,
    is_top_level: bool,
    workflow_id: &str,
    seen: &mut HashSet<&'a str>,
    issues: &mut Vec<Value>,
) {
    let is_step = entry["type"] == "step";
    let id = if is_step {
        entry["step"]["id"].as_str()
    } else {
        entry["id"].as_str()
    };
    match id {
        None | Some("") => {
            let id_path = if is_step {
                format!("{path}.step.id")
            } else {
                format!("{path}.id")
            };
            issues.push(issue("missing-step-id", &id_path, "Step id is required."));
        }
        Some(id) if !seen.insert(id) => {
            let id_path = if is_step {
                format!("{path}.step.id")
            } else {
                format!("{path}.id")
            };
            issues.push(issue(
                "duplicate-step-id",
                &id_path,
                &format!("Step id \"{id}\" is duplicated."),
            ));
        }
        Some(_) => {}
    }
    if entry["type"] == "mapping" && !is_top_level {
        issues.push(issue(
            "invalid-map-placement",
            path,
            "Persisted mapping steps must be top-level workflow entries.",
        ));
    }
    if entry["type"] == "workflow" && entry["workflowId"].as_str() == Some(workflow_id) {
        let id = entry["id"].as_str().unwrap_or("");
        issues.push(issue("self-reference", &format!("{path}.workflowId"), &format!("Step \"{id}\" declares {{ type: \"workflow\", workflowId: \"{workflow_id}\" }} which refers to itself. Nested workflow cycles are not allowed.")));
    }
}

fn is_js_falsy(value: &Value) -> bool {
    value.is_null()
        || value == &Value::Bool(false)
        || value.as_str() == Some("")
        || value.as_f64().is_some_and(|number| number == 0.0)
}

fn issue(code: &str, path: &str, message: &str) -> Value {
    json!({"code": code, "path": path, "message": message})
}

#[cfg(test)]
mod tests {
    use super::validate_workflow_structure;
    use serde_json::Value;
    use std::io;

    #[test]
    fn returns_pinned_structural_diagnostics_in_graph_order()
    -> Result<(), Box<dyn std::error::Error>> {
        let inputs = include_str!("../parity/workflow_structure_inputs.jsonl");
        let expected = include_str!("../parity/workflow_structure_original.jsonl");
        assert_eq!(inputs.lines().count(), expected.lines().count());
        for (index, (input, original)) in inputs.lines().zip(expected.lines()).enumerate() {
            let input: Value = serde_json::from_str(input)?;
            let id = input["id"]
                .as_str()
                .ok_or_else(|| io::Error::other("missing workflow ID"))?;
            let graph = input["graph"]
                .as_array()
                .ok_or_else(|| io::Error::other("missing workflow graph"))?;
            let original: Vec<Value> = serde_json::from_str(original)?;
            assert_eq!(
                validate_workflow_structure(id, graph),
                original,
                "case {}",
                index + 1
            );
        }
        Ok(())
    }
}
