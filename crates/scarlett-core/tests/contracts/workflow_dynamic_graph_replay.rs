use scarlett_core::contracts::workflow_dynamic_graph::{
    collect_nested_workflow_ids, for_each_single_step_entry, for_each_single_step_entry_with_path,
};
use serde_json::{Value, json};

#[test]
fn mixed_graph_preserves_leaf_order_paths_and_nested_dependency_order()
-> Result<(), Box<dyn std::error::Error>> {
    let graph = json!([
        {"type":"step","step":{"id":"plain"}},
        {"type":"parallel","steps":[
            {"type":"tool","id":"shared","toolId":"tool-a"},
            {"type":"workflow","id":"nested-a","workflowId":"wf-z","serializedStepFlow":[
                {"type":"workflow","id":"owned","workflowId":"must-not-appear"}
            ]}
        ]},
        {"type":"sleep","id":"pause"},
        {"type":"conditional","steps":[
            {"type":"agent","id":"agent","agentId":"agent-a"},
            {"type":"classifier","id":"classifier","classifierId":"class-a"}
        ],"serializedConditions":[]},
        {"type":"loop","step":{"type":"mapping","id":"mapping","mapConfig":"{}"}},
        {"type":"foreach","step":{"type":"workflow","id":"nested-b","workflowId":"wf-a"}},
        {"type":"workflow","id":"nested-c","workflowId":"wf-z","serializedStepFlow":[
            {"type":"tool","id":"also-owned","toolId":"tool-b"}
        ]},
        {"type":"sleepUntil","id":"wake","date":"2030-01-01T00:00:00.000Z"}
    ]);
    let entries = graph.as_array().ok_or("fixture graph is an array")?;

    let mut leaves = Vec::new();
    for_each_single_step_entry(entries, |entry| leaves.push(leaf_id(entry)));
    assert_eq!(
        leaves,
        [
            "plain",
            "shared",
            "nested-a",
            "agent",
            "classifier",
            "mapping",
            "nested-b",
            "nested-c"
        ]
    );

    let mut paths = Vec::new();
    for_each_single_step_entry_with_path(entries, |entry, path| {
        paths.push((leaf_id(entry), path.to_owned()));
    });
    assert_eq!(
        paths
            .iter()
            .map(|(id, path)| (*id, path.as_str()))
            .collect::<Vec<_>>(),
        [
            ("plain", "graph.0"),
            ("shared", "graph.1.steps.0"),
            ("nested-a", "graph.1.steps.1"),
            ("agent", "graph.3.steps.0"),
            ("classifier", "graph.3.steps.1"),
            ("mapping", "graph.4.step"),
            ("nested-b", "graph.5.step"),
            ("nested-c", "graph.6"),
        ]
    );

    assert_eq!(collect_nested_workflow_ids(entries), ["wf-z", "wf-a"]);
    Ok(())
}

#[test]
fn original_duplicate_child_path_is_graph_two_steps_zero() -> Result<(), Box<dyn std::error::Error>>
{
    let graph = json!([
        {"type":"tool","id":"dup","toolId":"a"},
        {"type":"agent","id":"","agentId":"b"},
        {"type":"parallel","steps":[{"type":"tool","id":"dup","toolId":"c"}]}
    ]);
    let entries = graph.as_array().ok_or("fixture graph is an array")?;
    let mut paths = Vec::new();
    for_each_single_step_entry_with_path(entries, |entry, path| {
        paths.push((leaf_id(entry), path.to_owned()));
    });
    assert_eq!(
        paths
            .iter()
            .map(|(id, path)| (*id, path.as_str()))
            .collect::<Vec<_>>(),
        [
            ("dup", "graph.0"),
            ("", "graph.1"),
            ("dup", "graph.2.steps.0"),
        ]
    );
    Ok(())
}

fn leaf_id(entry: &Value) -> &str {
    match entry.get("type").and_then(Value::as_str) {
        Some("step") => entry["step"]["id"].as_str().unwrap_or(""),
        Some("tool" | "workflow" | "agent" | "classifier" | "mapping") => {
            entry["id"].as_str().unwrap_or("")
        }
        _ => "unexpected",
    }
}
