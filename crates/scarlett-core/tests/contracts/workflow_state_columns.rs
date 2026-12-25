use scarlett_core::contracts::workflow_checkpoint::{
    StoredStateColumns, WorkflowStateWrite, apply_state_columns_write, is_state_checkpoint_due,
    state_columns_write,
};
use scarlett_core::contracts::workflow_journal::StateRef;
use scarlett_core::contracts::workflow_state::{OwnedPatchOp, OwnedSegment};
use serde::Deserialize;
use serde_json::Value;

#[derive(Deserialize)]
struct LengthCase {
    scenario: String,
    state: Value,
    #[serde(rename = "stateLength")]
    state_length: u64,
}

#[test]
fn state_size_matches_pinned_json_stringify_utf16_lengths() -> Result<(), Box<dyn std::error::Error>>
{
    for line in include_str!("fixtures/workflow-state-column-cases.jsonl").lines() {
        let case: LengthCase = serde_json::from_str(line)?;
        let write = state_columns_write(
            WorkflowStateWrite {
                state: Some(&case.state),
                ..WorkflowStateWrite::default()
            },
            false,
        );
        assert_eq!(
            write.map(|value| value.state_bytes),
            Some(Some(case.state_length)),
            "{}",
            case.scenario
        );
    }
    Ok(())
}

#[test]
fn state_write_reset_default_unchanged_and_threshold_contracts()
-> Result<(), Box<dyn std::error::Error>> {
    let empty = serde_json::json!({});
    let base = StateRef {
        seq: 4,
        draft: false,
        workflow_name: "w".into(),
        run_id: "r".into(),
    };
    assert_eq!(
        state_columns_write(WorkflowStateWrite::default(), false),
        None
    );
    assert_eq!(
        state_columns_write(WorkflowStateWrite::default(), true).map(|write| write.state_bytes),
        Some(Some(2))
    );
    let reset_from_base = state_columns_write(
        WorkflowStateWrite {
            state_base: Some(&base),
            ..WorkflowStateWrite::default()
        },
        false,
    );
    assert_eq!(reset_from_base.map(|write| write.state_bytes), Some(None));
    let state = state_columns_write(
        WorkflowStateWrite {
            state: Some(&empty),
            ..WorkflowStateWrite::default()
        },
        false,
    );
    assert_eq!(state.map(|write| write.state_bytes), Some(Some(2)));
    let prior = StoredStateColumns {
        state_seq: 7,
        state_patch_count: 99,
        state_patch_bytes: 5,
        state_bytes: Some(5),
    };
    assert_eq!(apply_state_columns_write(Some(prior), None, 99), prior);
    let append = state_columns_write(
        WorkflowStateWrite {
            state_patch: Some(&[]),
            ..WorkflowStateWrite::default()
        },
        false,
    );
    assert_eq!(
        append.map(|write| (write.reset, write.patch_count, write.patch_bytes)),
        Some((false, 1, 2))
    );
    let appended = apply_state_columns_write(Some(prior), append, 8);
    assert_eq!(
        appended,
        StoredStateColumns {
            state_seq: 8,
            state_patch_count: 100,
            state_patch_bytes: 7,
            state_bytes: Some(5)
        }
    );
    assert!(is_state_checkpoint_due(appended));
    assert!(!is_state_checkpoint_due(StoredStateColumns {
        state_seq: 0,
        state_patch_count: 99,
        state_patch_bytes: 5,
        state_bytes: Some(5)
    }));
    assert!(is_state_checkpoint_due(StoredStateColumns {
        state_seq: 0,
        state_patch_count: 0,
        state_patch_bytes: 6,
        state_bytes: Some(5)
    }));
    let overflow = apply_state_columns_write(
        Some(StoredStateColumns {
            state_seq: 0,
            state_patch_count: u64::MAX,
            state_patch_bytes: u64::MAX,
            state_bytes: Some(5),
        }),
        Some(
            scarlett_core::contracts::workflow_checkpoint::StateColumnsWrite {
                reset: false,
                state_bytes: None,
                patch_count: 1,
                patch_bytes: 1,
            },
        ),
        9,
    );
    assert_eq!(overflow.state_patch_count, u64::MAX);
    assert_eq!(overflow.state_patch_bytes, u64::MAX);
    assert!(is_state_checkpoint_due(overflow));
    assert!(!is_state_checkpoint_due(StoredStateColumns {
        state_seq: 0,
        state_patch_count: 0,
        state_patch_bytes: u64::MAX,
        state_bytes: None
    }));
    let op = OwnedPatchOp::Delete {
        path: vec![OwnedSegment::Key("x".into())],
    };
    let patch = state_columns_write(
        WorkflowStateWrite {
            state_patch: Some(std::slice::from_ref(&op)),
            ..WorkflowStateWrite::default()
        },
        false,
    );
    assert_eq!(patch.map(|write| write.patch_bytes), Some(30));
    let set_op = OwnedPatchOp::Set {
        path: vec![OwnedSegment::Key("x".into())],
        value: serde_json::json!(1),
    };
    let set_patch = state_columns_write(
        WorkflowStateWrite {
            state_patch: Some(std::slice::from_ref(&set_op)),
            ..WorkflowStateWrite::default()
        },
        false,
    );
    assert_eq!(set_patch.map(|write| write.patch_bytes), Some(37));
    assert!(is_state_checkpoint_due(StoredStateColumns {
        state_seq: 0,
        state_patch_count: 100,
        state_patch_bytes: 0,
        state_bytes: None
    }));
    Ok(())
}
