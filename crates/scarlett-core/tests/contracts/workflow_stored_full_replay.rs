use scarlett_core::contracts::workflow_journal::WorkflowRunEntry;
use scarlett_core::contracts::workflow_stored_steps::{
    StoredWorkflowRunHeader, SuccessfulSteps, WorkflowRunSnapshot, load_workflow_run,
    load_workflow_run_header,
};
use serde::Deserialize;
use serde_json::Value;

#[derive(Deserialize)]
struct OracleCase {
    scenario: String,
    operation: String,
    #[serde(default)]
    header: Option<StoredWorkflowRunHeader>,
    #[serde(default)]
    entries: Vec<WorkflowRunEntry>,
    #[serde(default, rename = "stateBase")]
    state_base: Option<Value>,
    #[serde(default, rename = "successfulSteps")]
    successful_steps: Option<String>,
    expected: Value,
    #[serde(rename = "expectedSerialized")]
    expected_serialized: String,
}

#[test]
fn stored_full_run_and_header_reads_match_pinned_inmemory_oracle()
-> Result<(), Box<dyn std::error::Error>> {
    for line in include_str!("fixtures/workflow-stored-full-cases.jsonl").lines() {
        let case: OracleCase = serde_json::from_str(line)?;
        let snapshot = WorkflowRunSnapshot {
            header: case.header.as_ref(),
            entries: &case.entries,
            state_base: case.state_base.as_ref(),
        };
        let actual = match case.operation.as_str() {
            "header" => load_workflow_run_header(snapshot),
            "run-full" => load_workflow_run(snapshot, SuccessfulSteps::Full)?,
            "run-summary" => {
                if case.successful_steps.as_deref() != Some("summary") {
                    return Err(format!("{}: summary mode is absent", case.scenario).into());
                }
                load_workflow_run(snapshot, SuccessfulSteps::Summary)?
            }
            unsupported => {
                return Err(format!("unsupported stored-run operation: {unsupported}").into());
            }
        };
        let actual_serialized = match actual.as_ref() {
            Some(value) => serde_json::to_string(value)?,
            None => "null".to_owned(),
        };
        assert_eq!(
            actual_serialized, case.expected_serialized,
            "{}",
            case.scenario
        );
        if case.expected.is_null() {
            assert!(actual.is_none(), "{}", case.scenario);
        } else {
            assert_eq!(actual.as_ref(), Some(&case.expected), "{}", case.scenario);
        }
    }
    Ok(())
}
