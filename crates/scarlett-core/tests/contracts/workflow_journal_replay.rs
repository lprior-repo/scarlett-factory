use scarlett_core::contracts::workflow_journal::{
    StateRef, StateVersion, WorkflowJournalError, WorkflowRunEntry, materialize_state,
    state_base_of,
};
use serde::Deserialize;
use serde_json::Value;

#[derive(Deserialize)]
struct OracleCase {
    scenario: String,
    entries: Vec<WorkflowRunEntry>,
    options: ReplayOptions,
    #[serde(flatten)]
    outcome: Outcome,
}

#[derive(Deserialize)]
struct ReplayOptions {
    at: Option<StateVersion>,
    base: Option<Value>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Outcome {
    State {
        expected: Value,
        reference: Option<StateRef>,
    },
    Error {
        error: String,
    },
}

#[test]
fn playback_and_base_resolution_match_the_pinned_core() -> Result<(), Box<dyn std::error::Error>> {
    for line in include_str!("fixtures/workflow-journal-materialize-cases.jsonl").lines() {
        let case: OracleCase = serde_json::from_str(line)?;
        let before = case.entries.clone();
        let actual = materialize_state(
            &case.entries,
            case.options.at.as_ref(),
            case.options.base.as_ref(),
        );
        let reference = state_base_of(&case.entries, case.options.at.as_ref());
        match case.outcome {
            Outcome::State {
                expected,
                reference: expected_reference,
            } => {
                assert_eq!(actual?, expected, "{}", case.scenario);
                assert_eq!(reference?, expected_reference.as_ref(), "{}", case.scenario);
            }
            Outcome::Error { error } => {
                assert_eq!(
                    actual.err().map(|actual| actual.to_string()).as_deref(),
                    Some(error.as_str()),
                    "{}",
                    case.scenario
                );
                assert_eq!(
                    reference.err().map(|actual| actual.to_string()).as_deref(),
                    Some(error.as_str()),
                    "{}",
                    case.scenario
                );
            }
        }
        assert_eq!(case.entries, before, "journal changed: {}", case.scenario);
    }
    Ok(())
}

#[test]
fn cyclic_draft_references_terminate() -> Result<(), serde_json::Error> {
    let entries: Vec<WorkflowRunEntry> = serde_json::from_str(
        r#"[
            {"seq":1,"kind":"state-draft","on":{"seq":2,"draft":true},"ops":[]},
            {"seq":2,"kind":"state-draft","on":{"seq":1,"draft":true},"ops":[]}
        ]"#,
    )?;
    let at = StateVersion {
        seq: 1,
        draft: true,
    };
    assert_eq!(
        materialize_state(&entries, Some(&at), None),
        Err(WorkflowJournalError::DraftCycle(1))
    );
    assert_eq!(
        state_base_of(&entries, Some(&at)),
        Err(WorkflowJournalError::DraftCycle(1))
    );
    Ok(())
}
