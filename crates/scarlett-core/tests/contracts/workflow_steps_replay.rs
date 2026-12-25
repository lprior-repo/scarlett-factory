use scarlett_core::contracts::workflow_journal::WorkflowRunEntry;
use scarlett_core::contracts::workflow_steps::latest_step_results;
use serde::Deserialize;
use serde_json::Value;
use std::borrow::Cow;
use std::collections::HashSet;

#[derive(Deserialize)]
struct OracleCase {
    scenario: String,
    entries: Vec<WorkflowRunEntry>,
    #[serde(rename = "stepIds")]
    step_ids: Option<Vec<String>>,
    expected: Vec<(String, Value)>,
}

#[test]
fn latest_results_match_pinned_core_and_borrow_unpatched_results()
-> Result<(), Box<dyn std::error::Error>> {
    for line in include_str!("fixtures/workflow-step-results-cases.jsonl").lines() {
        let case: OracleCase = serde_json::from_str(line)?;
        let before = case.entries.clone();
        let filter = case
            .step_ids
            .as_ref()
            .map(|ids| ids.iter().cloned().collect::<HashSet<_>>());
        let actual = latest_step_results(&case.entries, filter.as_ref())?;
        assert_eq!(
            actual
                .iter()
                .map(|(id, value)| ((*id).to_owned(), value.as_ref().clone()))
                .collect::<Vec<_>>(),
            case.expected,
            "{}",
            case.scenario
        );
        assert_eq!(case.entries, before, "journal changed: {}", case.scenario);
        if case.scenario == "selected-step-results-apply-patches-without-mutating-unpatched-entry" {
            assert!(matches!(
                actual.first().map(|(_, value)| value),
                Some(Cow::Owned(_))
            ));
            assert!(matches!(
                actual.get(1).map(|(_, value)| value),
                Some(Cow::Borrowed(_))
            ));
        }
    }
    Ok(())
}
