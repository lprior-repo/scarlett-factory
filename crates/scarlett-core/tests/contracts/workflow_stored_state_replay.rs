use std::borrow::Cow;

use scarlett_core::contracts::workflow_journal::{StateRef, WorkflowRunEntry};
use scarlett_core::contracts::workflow_stored_steps::{
    StoredWorkflowRunHeader, WorkflowRunSnapshot, load_workflow_run_state,
};
use serde::Deserialize;
use serde_json::Value;

#[derive(Deserialize)]
struct OracleCase {
    scenario: String,
    #[serde(default)]
    header: Option<StoredWorkflowRunHeader>,
    #[serde(default)]
    entries: Vec<WorkflowRunEntry>,
    #[serde(default)]
    seq: Option<u64>,
    #[serde(default)]
    keys: Option<Vec<String>>,
    #[serde(default, rename = "stateBaseRef")]
    state_base_ref: Option<StateRef>,
    #[serde(default, rename = "stateBase")]
    state_base: Option<Value>,
    expected: Value,
    #[serde(rename = "expectedSerialized")]
    expected_serialized: String,
}

#[test]
fn stored_state_reads_match_pinned_inmemory_oracle() -> Result<(), Box<dyn std::error::Error>> {
    for line in include_str!("fixtures/workflow-stored-state-cases.jsonl").lines() {
        let case: OracleCase = serde_json::from_str(line)?;
        let snapshot = WorkflowRunSnapshot {
            header: case.header.as_ref(),
            entries: &case.entries,
            state_base: None,
        };
        let mut requested_base = None;
        let actual =
            load_workflow_run_state(snapshot, case.seq, case.keys.as_deref(), |reference| {
                requested_base = Some(reference.clone());
                case.state_base.map(Cow::Owned)
            })?;
        assert_eq!(
            requested_base, case.state_base_ref,
            "{}: requested historical reference",
            case.scenario
        );
        let serialized = actual
            .as_ref()
            .map(serde_json::to_string)
            .transpose()?
            .unwrap_or_else(|| "null".to_owned());
        assert_eq!(serialized, case.expected_serialized, "{}", case.scenario);
        if case.expected.is_null() {
            assert!(actual.is_none(), "{}", case.scenario);
        } else {
            assert_eq!(actual.as_ref(), Some(&case.expected), "{}", case.scenario);
        }
    }
    Ok(())
}
