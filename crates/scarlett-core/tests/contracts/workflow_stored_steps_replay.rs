use scarlett_core::contracts::workflow_journal::WorkflowRunEntry;
use scarlett_core::contracts::workflow_stored_steps::{
    StoredWorkflowRunHeader, WorkflowRunSnapshot, load_workflow_run_step, load_workflow_run_steps,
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
    #[serde(default, rename = "stepIds")]
    step_ids: Vec<String>,
    #[serde(default, rename = "upToSeq")]
    up_to_seq: Option<u64>,
    #[serde(default, rename = "expectedLastSeq")]
    expected_last_seq: Option<u64>,
    #[serde(default, rename = "expectedRunToken")]
    expected_run_token: Option<String>,
    #[serde(default, rename = "stepId")]
    step_id: Option<String>,
    expected: Value,
    #[serde(rename = "expectedSerialized")]
    expected_serialized: String,
}

#[test]
fn stored_step_reads_match_pinned_inmemory_oracle() -> Result<(), Box<dyn std::error::Error>> {
    for line in include_str!("fixtures/workflow-stored-steps-cases.jsonl").lines() {
        let case: OracleCase = serde_json::from_str(line)?;
        let snapshot = WorkflowRunSnapshot {
            header: case.header.as_ref(),
            entries: &case.entries,
            state_base: None,
        };
        let actual = match case.operation.as_str() {
            "steps" => load_workflow_run_steps(
                snapshot,
                &case.step_ids,
                case.up_to_seq,
                case.expected_last_seq,
                case.expected_run_token.as_deref(),
            )?,
            "step" => load_workflow_run_step(
                snapshot,
                case.step_id
                    .as_deref()
                    .ok_or("single-step case has no stepId")?,
            )?,
            unsupported => {
                return Err(format!("unsupported stored-step operation: {unsupported}").into());
            }
        };
        let actual_json = match actual.as_ref() {
            Some(value) => serde_json::to_string(value)?,
            None => "null".to_owned(),
        };
        assert_eq!(actual_json, case.expected_serialized, "{}", case.scenario);
        if case.expected.is_null() {
            assert!(actual.is_none(), "{}", case.scenario);
        } else {
            assert_eq!(actual.as_ref(), Some(&case.expected), "{}", case.scenario);
        }
    }
    Ok(())
}
