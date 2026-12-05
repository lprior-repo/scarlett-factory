use mastra_contracts::workflow_state::diff_state;
use serde_json::{Value, json};

#[test]
fn journal_diff_matches_the_pinned_core_recording() -> Result<(), Box<dyn std::error::Error>> {
    let count = include_str!("../parity/workflow-state-diff-cases.jsonl")
        .lines()
        .enumerate()
        .try_fold(
            0,
            |count, (index, line)| -> Result<_, Box<dyn std::error::Error>> {
                let case: Value = serde_json::from_str(line)?;
                assert_eq!(case["fn"], "diffState");
                let [previous, next] = case["args"]
                    .as_array()
                    .ok_or("missing arguments")?
                    .as_slice()
                else {
                    return Err("expected two full states".into());
                };
                let actual = serde_json::to_value(diff_state(previous, next))?;
                assert_eq!(
                    &actual,
                    case.get("ok").ok_or("missing original result")?,
                    "case {}",
                    index + 1
                );
                Ok(count + 1)
            },
        )?;
    assert_eq!(count, 20);
    Ok(())
}

#[test]
fn journal_orders_index_like_object_keys_independently_of_json_input_order()
-> Result<(), serde_json::Error> {
    let previous: Value = serde_json::from_str(r#"{"stale":true,"10":0,"1":0,"tail":{"old":0}}"#)?;
    let next: Value = serde_json::from_str(r#"{"tail":{"new":1},"10":20,"01":"text","1":2}"#)?;
    assert_eq!(
        serde_json::to_value(diff_state(&previous, &next))?,
        json!([
            {"op":"delete","path":["stale"]},
            {"op":"set","path":["1"],"value":2},
            {"op":"set","path":["10"],"value":20},
            {"op":"delete","path":["tail","old"]},
            {"op":"set","path":["tail","new"],"value":1},
            {"op":"set","path":["01"],"value":"text"}
        ])
    );
    Ok(())
}
