use scarlett_core::contracts::workflow_foreach::{ForeachProgressPatch, foreach_progress_patch};
use scarlett_core::contracts::workflow_state::{OwnedPatchOp, OwnedSegment, apply_state_patch};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OracleCase {
    scenario: String,
    prior_json: Value,
    prior_bytes: u64,
    result_json: Value,
    indices: Vec<usize>,
    expected_patch: Value,
    expected_reads: Option<Value>,
}

#[test]
fn foreach_progress_patch_matches_pinned_core_and_materializes_expected_reads()
-> Result<(), Box<dyn std::error::Error>> {
    for line in include_str!("fixtures/workflow-foreach-cases.jsonl").lines() {
        let case: OracleCase = serde_json::from_str(line)?;
        let prior_before = case.prior_json.clone();
        let actual = foreach_progress_patch(
            &case.prior_json,
            case.prior_bytes,
            &case.result_json,
            &case.indices,
        );
        assert_eq!(
            patch_value(&actual),
            case.expected_patch,
            "{}",
            case.scenario
        );
        match actual {
            ForeachProgressPatch::Patch { ops, written, .. } => {
                assert_eq!(written, &prior_before["metadata"]["foreachProgress"]);
                let reads = apply_state_patch(case.prior_json.clone(), ops)?;
                assert_eq!(Some(reads), case.expected_reads, "{}", case.scenario);
            }
            ForeachProgressPatch::NotApplicable | ForeachProgressPatch::Unchanged => {
                assert!(case.expected_reads.is_none(), "{}", case.scenario);
            }
        }
        assert_eq!(case.prior_json, prior_before, "{}", case.scenario);
    }
    Ok(())
}

fn patch_value(patch: &ForeachProgressPatch<'_>) -> Value {
    match patch {
        ForeachProgressPatch::NotApplicable => json!({"kind":"notApplicable"}),
        ForeachProgressPatch::Unchanged => json!({"kind":"unchanged"}),
        ForeachProgressPatch::Patch {
            ops,
            entries,
            written,
            bytes,
        } => json!({
            "kind":"patch",
            "ops":ops.iter().map(op_value).collect::<Vec<_>>(),
            "entries":entries,
            "written":written,
            "bytes":bytes,
        }),
    }
}

fn op_value(op: &OwnedPatchOp) -> Value {
    match op {
        OwnedPatchOp::Set { path, value } => json!({
            "op":"set",
            "path":path.iter().map(segment_value).collect::<Vec<_>>(),
            "value":value,
        }),
        OwnedPatchOp::Delete { path } => json!({
            "op":"delete",
            "path":path.iter().map(segment_value).collect::<Vec<_>>(),
        }),
    }
}

fn segment_value(segment: &OwnedSegment) -> Value {
    match segment {
        OwnedSegment::Key(key) => json!(key),
        OwnedSegment::Index(index) => json!(index),
    }
}
