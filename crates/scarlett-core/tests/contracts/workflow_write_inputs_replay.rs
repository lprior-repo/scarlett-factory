use scarlett_core::contracts::workflow_write_inputs::{
    JournalWriteEntry, WorkflowWriteState, journal_entries, merge_step_result,
};
use serde_json::Value;

#[test]
fn original_journal_and_core_merge_cases_match_exact_fixtures()
-> Result<(), Box<dyn std::error::Error>> {
    for line in include_str!("fixtures/workflow-write-inputs-original-cases.jsonl").lines() {
        let case: Value = serde_json::from_str(line)?;
        let object = case.as_object().ok_or("fixture case must be an object")?;
        let scenario = object
            .get("scenario")
            .and_then(Value::as_str)
            .ok_or("scenario missing")?;
        let oracle = object
            .get("oracle")
            .and_then(Value::as_str)
            .ok_or("oracle provenance missing")?;
        assert!(!oracle.is_empty(), "{scenario}");
        let expected = object.get("expected").ok_or("expected output missing")?;
        let actual = match object.get("mode").and_then(Value::as_str) {
            Some("journal") => {
                let steps = object
                    .get("steps")
                    .and_then(Value::as_object)
                    .ok_or("steps must be an object")?;
                let patches = object
                    .get("stepPatches")
                    .and_then(Value::as_object)
                    .ok_or("stepPatches must be an object")?;
                let checkpoint = object
                    .get("checkpoint")
                    .and_then(Value::as_bool)
                    .ok_or("checkpoint must be boolean")?;
                let state = WorkflowWriteState {
                    state: object.get("state"),
                    state_base: object.get("stateBase"),
                    state_patch: object.get("statePatch"),
                };
                serde_json::to_value(journal_entries(steps, state, checkpoint, patches))?
            }
            Some("merge") => merge_step_result(
                object.get("existing"),
                object.get("result").ok_or("result missing")?,
            ),
            _ => return Err("unknown fixture mode".into()),
        };
        assert_eq!(actual, *expected, "{scenario}");
    }
    Ok(())
}

#[test]
fn pending_merge_retains_new_nested_run_ids() {
    let existing = serde_json::json!({
        "status": "running",
        "output": [{"__scarlett_foreach_queued__": true, "nestedRunId": "run-child-old"}],
        "metadata": {"foreachNestedRunIds": {"old": "run-old", "same": "run-before"}}
    });
    let result = serde_json::json!({
        "status": "success",
        "output": [{"__scarlett_pending__": true}],
        "metadata": {"foreachNestedRunIds": {"new": "run-new", "same": "run-after"}}
    });

    assert_eq!(
        merge_step_result(Some(&existing), &result),
        serde_json::json!({
            "status": "running",
            "output": [null],
            "metadata": {"foreachNestedRunIds": {
                "old": "run-old",
                "same": "run-after",
                "new": "run-new"
            }}
        })
    );
}

#[test]
fn journal_entry_serialization_distinguishes_missing_payload_from_json_null()
-> Result<(), Box<dyn std::error::Error>> {
    let missing = serde_json::to_value(JournalWriteEntry {
        kind: "step",
        step_id: Some("undefined-result"),
        payload: None,
    })?;
    let null = Value::Null;
    let explicit_null = serde_json::to_value(JournalWriteEntry {
        kind: "step",
        step_id: Some("null-result"),
        payload: Some(std::borrow::Cow::Borrowed(&null)),
    })?;
    assert_eq!(
        missing,
        serde_json::json!({"kind":"step","step_id":"undefined-result"})
    );
    assert_eq!(
        explicit_null,
        serde_json::json!({"kind":"step","step_id":"null-result","payload":null})
    );
    Ok(())
}
