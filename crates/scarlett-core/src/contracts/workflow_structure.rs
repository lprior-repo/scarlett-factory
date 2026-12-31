use serde_json::{Value, json};
use std::collections::HashSet;

use crate::contracts::workflow_leaf_paths::visit_workflow_leaves;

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

    for (index, entry) in graph.iter().enumerate() {
        let is_parallel = entry["type"] == "parallel";
        let is_conditional = entry["type"] == "conditional";
        let is_loop = entry["type"] == "loop";
        let is_foreach = entry["type"] == "foreach";
        if is_parallel || is_conditional || is_loop || is_foreach {
            let id = entry["id"].as_str();
            if id.is_some_and(str::is_empty) {
                issues.push(issue(
                    "missing-step-id",
                    &format!("graph.{index}.id"),
                    "Entry id must not be empty when supplied.",
                ));
            } else if let Some(id) = id
                && !seen_ids.insert(id)
            {
                issues.push(issue(
                    "duplicate-step-id",
                    &format!("graph.{index}.id"),
                    &format!("Entry id \"{id}\" is duplicated."),
                ));
            }
        }
        if is_parallel || is_conditional {
            let steps = entry["steps"].as_array();
            if !matches!(entry.get("steps"), Some(Value::Array(steps)) if !steps.is_empty()) {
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
    let is_timer = matches!(entry["type"].as_str(), Some("sleep" | "sleepUntil"));
    let id = if is_step {
        entry["step"]["id"].as_str()
    } else {
        entry["id"].as_str()
    };
    match id {
        None if !is_timer => {
            let id_path = if is_step {
                format!("{path}.step.id")
            } else {
                format!("{path}.id")
            };
            issues.push(issue("missing-step-id", &id_path, "Step id is required."));
        }
        Some("") => {
            let id_path = if is_step {
                format!("{path}.step.id")
            } else {
                format!("{path}.id")
            };
            let message = if is_step {
                "Step id is required."
            } else {
                "Entry id must not be empty when supplied."
            };
            issues.push(issue("missing-step-id", &id_path, message));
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
        _ => {}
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
    !crate::domain::js_text::js_truthy(value)
}

#[cfg(test)]
mod truthiness_tests {
    use super::validate_workflow_structure;
    use serde_json::{Map, Value, json};

    use crate::contracts::workflow_write_inputs::{WorkflowWriteState, journal_entries};

    fn has_diagnostic(graph: Value, code: &str) -> bool {
        let graph = graph.as_array().expect("test graph array");
        validate_workflow_structure("wf", graph)
            .iter()
            .any(|issue| issue.get("code").and_then(Value::as_str) == Some(code))
    }

    #[test]
    fn object_and_array_predicates_are_truthy_but_zero_and_empty_string_are_falsy() {
        let empty = Map::new();
        for falsy in [Value::Null, json!(false), json!(0), json!("")] {
            let entries = journal_entries(
                &empty,
                WorkflowWriteState {
                    state: None,
                    state_base: Some(&falsy),
                    state_patch: None,
                },
                false,
                &empty,
            );
            assert!(entries.is_empty());
        }
        let absent = journal_entries(
            &empty,
            WorkflowWriteState {
                state: None,
                state_base: None,
                state_patch: None,
            },
            true,
            &empty,
        );
        assert_eq!(absent.len(), 1);
        assert_eq!(absent[0].kind, "state");
        for truthy in [json!(1), json!("x"), json!([]), json!({})] {
            let entries = journal_entries(
                &empty,
                WorkflowWriteState {
                    state: None,
                    state_base: Some(&truthy),
                    state_patch: None,
                },
                false,
                &empty,
            );
            assert_eq!(entries.len(), 1);
            assert_eq!(entries[0].kind, "state-base");
        }
        for predicate in [json!({"x": 1}), json!([])] {
            assert!(!has_diagnostic(
                json!([{"type":"loop","id":"l","predicate":predicate.clone()}]),
                "invalid-loop"
            ));
        }
        assert!(!has_diagnostic(
            json!([{"type":"conditional","steps":[{"type":"agent","id":"s","agentId":"a"}],"predicates":{"x":1}}]),
            "invalid-conditional"
        ));
        assert!(!has_diagnostic(
            json!([{"type":"conditional","steps":[{"type":"agent","id":"s","agentId":"a"}],"predicates":["always"]}]),
            "invalid-conditional"
        ));
        for predicate in [json!(0), json!(""), Value::Null, json!(false)] {
            assert!(has_diagnostic(
                json!([{"type":"conditional","steps":[{"type":"agent","id":"s","agentId":"a"}],"predicates":predicate.clone()}]),
                "invalid-conditional"
            ));
            assert!(has_diagnostic(
                json!([{"type":"loop","id":"l","predicate":predicate.clone()}]),
                "invalid-loop"
            ));
        }
    }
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
        let inputs = include_str!("../../tests/contracts/fixtures/workflow_structure_inputs.jsonl");
        let expected =
            include_str!("../../tests/contracts/fixtures/workflow_structure_original.jsonl");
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
