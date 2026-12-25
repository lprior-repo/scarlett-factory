use scarlett_core::contracts::workflow_state::diff_state;
use serde_json::{Value, json};

#[test]
fn journal_diff_matches_the_pinned_core_recording() -> Result<(), Box<dyn std::error::Error>> {
    let count = include_str!("fixtures/workflow-state-diff-cases.jsonl")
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

#[test]
fn applying_original_journal_diffs_reconstructs_the_next_json_state()
-> Result<(), Box<dyn std::error::Error>> {
    use scarlett_core::contracts::workflow_state::{OwnedPatchOp, apply_state_patch};

    let count = include_str!("fixtures/workflow-state-diff-cases.jsonl")
        .lines()
        .try_fold(0, |count, line| -> Result<_, Box<dyn std::error::Error>> {
            let case: Value = serde_json::from_str(line)?;
            let [previous, next] = case["args"]
                .as_array()
                .ok_or("missing arguments")?
                .as_slice()
            else {
                return Err("expected two full states".into());
            };
            let ops: Vec<OwnedPatchOp> = serde_json::from_value(case["ok"].clone())?;
            let applied = apply_state_patch(previous.clone(), ops)
                .map_err(|error| format!("diff case {}: {error}", count + 1))?;
            assert_eq!(applied, *next);
            Ok(count + 1)
        })?;
    assert_eq!(count, 20);
    Ok(())
}

#[test]
fn applying_recorded_operations_matches_the_original_json_output()
-> Result<(), Box<dyn std::error::Error>> {
    use scarlett_core::contracts::workflow_state::{OwnedPatchOp, apply_state_patch};

    let oracle_count = include_str!("fixtures/workflow-state-apply-cases.jsonl")
        .lines()
        .try_fold(0, |count, line| -> Result<_, Box<dyn std::error::Error>> {
            let case: Value = serde_json::from_str(line)?;
            let ops: Vec<OwnedPatchOp> = serde_json::from_value(case["ops"].clone())?;
            let applied = apply_state_patch(case["initial"].clone(), ops)
                .map_err(|error| format!("pinned apply case {}: {error}", count + 1))?;
            assert_eq!(
                serde_json::to_string(&applied)?,
                serde_json::to_string(&case["expected"])?,
                "pinned apply case {}",
                count + 1
            );
            Ok(count + 1)
        })?;
    assert_eq!(oracle_count, 7);

    Ok(())
}

#[test]
fn applying_written_journals_distinguishes_numeric_from_literal_segments()
-> Result<(), Box<dyn std::error::Error>> {
    use scarlett_core::contracts::workflow_state::{OwnedPatchOp, apply_state_patch};

    let scalar_ops: Vec<OwnedPatchOp> = serde_json::from_value(json!([
        {"op":"set","path":["replace","created",0],"value":true}
    ]))?;
    assert_eq!(
        apply_state_patch(json!({"replace":7}), scalar_ops)?,
        json!({"replace":{"created":[true]}})
    );

    let string_index: Vec<OwnedPatchOp> = serde_json::from_value(json!([
        {"op":"set","path":["array","0"],"value":9},
        {"op":"set","path":["object","0"],"value":8}
    ]))?;
    assert_eq!(
        apply_state_patch(json!({"array":[1]}), string_index)?,
        json!({"array":[9],"object":{"0":8}})
    );
    Ok(())
}

#[test]
fn nonportable_journals_return_typed_errors() -> Result<(), Box<dyn std::error::Error>> {
    use scarlett_core::contracts::workflow_state::{
        OwnedPatchOp, PatchApplyError, apply_state_patch,
    };

    let invalid_key: Vec<OwnedPatchOp> =
        serde_json::from_value(json!([{"op":"set","path":["+1"],"value":9}]))?;
    assert_eq!(
        apply_state_patch(json!([1]), invalid_key),
        Err(PatchApplyError::NonPortableArrayPath)
    );
    let sparse: Vec<OwnedPatchOp> =
        serde_json::from_value(json!([{"op":"set","path":[2],"value":9}]))?;
    assert_eq!(
        apply_state_patch(json!([1]), sparse),
        Err(PatchApplyError::SparseArrayPath)
    );
    let scalar: Vec<OwnedPatchOp> =
        serde_json::from_value(json!([{"op":"set","path":["root","name"],"value":9}]))?;
    assert_eq!(
        apply_state_patch(Value::Null, scalar),
        Err(PatchApplyError::InvalidContainerPath)
    );
    Ok(())
}
