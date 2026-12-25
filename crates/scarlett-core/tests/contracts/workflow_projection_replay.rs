use scarlett_core::contracts::workflow_journal::WorkflowRunEntry;
use scarlett_core::contracts::workflow_projection::{
    materialize_workflow_run, pick_state_keys, summarize_step_result,
};
use serde::Deserialize;
use serde_json::{Map, Value};
use std::borrow::Cow;

#[derive(Deserialize)]
struct OracleCase {
    scenario: String,
    operation: String,
    #[serde(default)]
    input: Option<Value>,
    #[serde(default)]
    header: Option<Map<String, Value>>,
    #[serde(default)]
    base: Option<Value>,
    #[serde(default)]
    entries: Vec<WorkflowRunEntry>,
    #[serde(default)]
    state: Option<Value>,
    #[serde(default)]
    keys: Option<Vec<String>>,
    #[serde(default)]
    expected: Option<Value>,
    #[serde(default, rename = "expectedSerialized")]
    expected_serialized: Option<String>,
    #[serde(default)]
    borrowed: Option<bool>,
}

#[test]
fn projections_match_the_pinned_journal_oracle_cases() -> Result<(), Box<dyn std::error::Error>> {
    for line in include_str!("fixtures/workflow-projection-cases.jsonl").lines() {
        let case: OracleCase = serde_json::from_str(line)?;
        match case.operation.as_str() {
            "summary" => {
                let actual = summarize_step_result(case.input.as_ref().ok_or("missing input")?);
                assert_eq!(
                    actual,
                    case.expected.ok_or("missing expected summary")?,
                    "{}",
                    case.scenario
                );
            }
            "run" => {
                let actual = materialize_workflow_run(
                    case.header.ok_or("missing header")?,
                    &case.entries,
                    case.base.as_ref(),
                )?;
                assert_eq!(
                    serde_json::to_string(&actual)?,
                    case.expected_serialized
                        .ok_or("missing serialized expectation")?,
                    "{}",
                    case.scenario
                );
            }
            "pick" => {
                let state = case.state.as_ref().ok_or("missing state")?;
                let actual = pick_state_keys(state, case.keys.as_deref());
                assert_eq!(
                    serde_json::to_string(actual.as_ref())?,
                    case.expected_serialized
                        .ok_or("missing serialized expectation")?,
                    "{}",
                    case.scenario
                );
                assert_eq!(
                    matches!(actual, Cow::Borrowed(_)),
                    case.borrowed.ok_or("missing borrow expectation")?,
                    "{}",
                    case.scenario
                );
            }
            unsupported => {
                return Err(format!("unsupported fixture operation: {unsupported}").into());
            }
        }
    }
    Ok(())
}

#[test]
fn pick_with_empty_keys_is_an_empty_owned_object() {
    let state = serde_json::json!({"keep": true});
    let actual = pick_state_keys(&state, Some(&[]));
    assert_eq!(actual.as_ref(), &serde_json::json!({}));
    assert!(matches!(actual, Cow::Owned(_)));
}
