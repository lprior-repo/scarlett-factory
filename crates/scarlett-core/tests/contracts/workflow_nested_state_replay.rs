use scarlett_core::contracts::workflow_nested_state::{
    rebase_nested_state, without_nested_run_start_state,
};
use serde::Deserialize;
use serde_json::Value;

#[derive(Deserialize)]
struct RebaseCase {
    scenario: String,
    target: Value,
    base: Value,
    #[serde(rename = "final")]
    final_state: Value,
    expected: Value,
}

#[derive(Deserialize)]
struct StripCase {
    scenario: String,
    input: Value,
    expected: Value,
}

#[test]
fn nested_state_rebase_matches_pinned_core_replay_cases() -> Result<(), Box<dyn std::error::Error>>
{
    for line in include_str!("fixtures/workflow-nested-state-cases.jsonl").lines() {
        let case: Value = serde_json::from_str(line)?;
        if case.get("input").is_some() {
            let strip: StripCase = serde_json::from_value(case)?;
            assert_eq!(
                without_nested_run_start_state(&strip.input),
                strip.expected,
                "{}",
                strip.scenario
            );
        } else {
            let rebase: RebaseCase = serde_json::from_value(case)?;
            assert_eq!(
                rebase_nested_state(&rebase.target, &rebase.base, &rebase.final_state),
                rebase.expected,
                "{}",
                rebase.scenario
            );
        }
    }
    Ok(())
}

#[test]
fn nested_state_rebase_keeps_null_and_missing_members_distinct() {
    let target = serde_json::json!({"field":"parent"});
    let absent_base = serde_json::json!({});
    let explicit_null_base = serde_json::json!({"field":null});
    let final_state = serde_json::json!({"field":null});

    assert_eq!(
        rebase_nested_state(&target, &absent_base, &final_state),
        serde_json::json!({"field":null})
    );
    assert_eq!(
        rebase_nested_state(&target, &explicit_null_base, &final_state),
        serde_json::json!({"field":"parent"})
    );
}
