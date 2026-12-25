use scarlett_core::contracts::workflow_journal::{
    StateVersion, WorkflowJournalError, WorkflowRunEntry, materialize_state,
};
use scarlett_core::contracts::workflow_retention::{WorkflowEntryMetadata, unused_state_entries};
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OracleCase {
    scenario: String,
    entries: Vec<WorkflowEntryMetadata>,
    start_state_seq: Option<u64>,
    #[serde(default)]
    refs: Vec<StateVersion>,
    unused_seqs: Vec<u64>,
}

#[test]
fn unused_entries_match_the_pinned_core_contract() -> Result<(), Box<dyn std::error::Error>> {
    for line in include_str!("fixtures/workflow-retention-cases.jsonl").lines() {
        let case: OracleCase = serde_json::from_str(line)?;
        assert_eq!(
            unused_state_entries(&case.entries, case.start_state_seq, &case.refs),
            case.unused_seqs,
            "{}",
            case.scenario
        );
    }
    Ok(())
}

#[test]
fn live_versions_materialize_after_pruning_and_removed_draft_is_missing()
-> Result<(), Box<dyn std::error::Error>> {
    let journal = r#"[
        {"seq":1,"kind":"state","state":{"version":1}},
        {"seq":2,"kind":"state-patch","ops":[{"op":"set","path":["obsolete"],"value":true}]},
        {"seq":4,"kind":"state","state":{"version":4}},
        {"seq":5,"kind":"state-patch","ops":[{"op":"set","path":["live"],"value":true}]},
        {"seq":7,"kind":"state","state":{"version":7}},
        {"seq":8,"kind":"state-patch","ops":[{"op":"set","path":["latest"],"value":true}]},
        {"seq":9,"kind":"state-draft","state":{"discarded":true}},
        {"seq":10,"kind":"state-draft","on":{"seq":8},"ops":[{"op":"set","path":["draft"],"value":true}]}
    ]"#;
    let entries: Vec<WorkflowRunEntry> = serde_json::from_str(journal)?;
    let metadata: Vec<WorkflowEntryMetadata> = serde_json::from_str(journal)?;
    let refs = [
        StateVersion {
            seq: 6,
            draft: false,
        },
        StateVersion {
            seq: 10,
            draft: true,
        },
    ];
    let removed = unused_state_entries(&metadata, Some(6), &refs);
    assert_eq!(removed, [1, 2, 9]);
    let retained = entries
        .iter()
        .filter(|entry| !removed.contains(&entry_seq(entry)))
        .cloned()
        .collect::<Vec<_>>();
    assert_eq!(
        materialize_state(&retained, Some(&refs[0]), None)?,
        serde_json::json!({"version":4,"live":true})
    );
    assert_eq!(
        materialize_state(&retained, None, None)?,
        serde_json::json!({"version":7,"latest":true})
    );
    assert_eq!(
        materialize_state(&retained, Some(&refs[1]), None)?,
        serde_json::json!({"version":7,"latest":true,"draft":true})
    );
    assert_eq!(
        materialize_state(
            &retained,
            Some(&StateVersion {
                seq: 9,
                draft: true
            }),
            None
        ),
        Err(WorkflowJournalError::MissingDraft(9))
    );
    Ok(())
}

fn entry_seq(entry: &WorkflowRunEntry) -> u64 {
    match entry {
        WorkflowRunEntry::Step { seq, .. }
        | WorkflowRunEntry::StepPatch { seq, .. }
        | WorkflowRunEntry::State { seq, .. }
        | WorkflowRunEntry::StatePatch { seq, .. }
        | WorkflowRunEntry::StateBase { seq, .. }
        | WorkflowRunEntry::StateDraft { seq, .. } => *seq,
    }
}
