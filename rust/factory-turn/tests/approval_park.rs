//! Edge case tests for the approval parking flow: resume with different call
//! id/tool/args, duplicate approval, approval for unknown call. Each must fail.

#![allow(clippy::unwrap_used)]

use factory_turn::approval_park::{ParkStore, ParkedCall, RecordingParkStore};
use factory_turn::controller_turn::ApprovalDecision;

#[test]
fn duplicate_park_fails() {
    let mut store = RecordingParkStore::default();

    let call1 = ParkedCall {
        call_id: "call-1".to_owned(),
        tool_name: "echo".to_owned(),
        args: serde_json::json!({ "text": "hi" }),
        thread_id: "thread-1".to_owned(),
    };

    // First park should succeed.
    assert!(store.park(call1).is_ok());

    // Duplicate park should fail.
    let call1_dup = ParkedCall {
        call_id: "call-1".to_owned(),
        tool_name: "echo".to_owned(),
        args: serde_json::json!({ "text": "hi" }),
        thread_id: "thread-1".to_owned(),
    };
    let result = store.park(call1_dup);
    assert!(result.is_err(), "duplicate park should fail");
    assert!(
        result.unwrap_err().to_string().contains("already parked"),
        "error should mention already parked"
    );
}

#[test]
fn resume_unknown_call_fails() {
    let mut store = RecordingParkStore::default();

    let result = store.resume("unknown-call", ApprovalDecision::Approved);
    assert!(result.is_err(), "resume unknown call should fail");
    assert!(
        result.unwrap_err().to_string().contains("not parked"),
        "error should mention not parked"
    );
}

#[test]
fn approve_then_approve_same_call_fails() {
    let mut store = RecordingParkStore::default();

    let call1 = ParkedCall {
        call_id: "call-1".to_owned(),
        tool_name: "echo".to_owned(),
        args: serde_json::json!({ "text": "hi" }),
        thread_id: "thread-1".to_owned(),
    };
    store.park(call1).unwrap();

    // First resume should succeed.
    assert!(store.resume("call-1", ApprovalDecision::Approved).is_ok());

    // Second resume should fail (call no longer parked).
    let result = store.resume("call-1", ApprovalDecision::Approved);
    assert!(result.is_err(), "second resume of same call should fail");
}

#[test]
fn parking_store_tracks_save_order() {
    let mut store = RecordingParkStore::default();

    let call1 = ParkedCall {
        call_id: "call-1".to_owned(),
        tool_name: "echo".to_owned(),
        args: serde_json::json!({ "text": "hi" }),
        thread_id: "thread-1".to_owned(),
    };
    store.park(call1).unwrap();

    let call2 = ParkedCall {
        call_id: "call-2".to_owned(),
        tool_name: "list".to_owned(),
        args: serde_json::json!({ "dir": "." }),
        thread_id: "thread-1".to_owned(),
    };
    store.park(call2).unwrap();

    store.resume("call-1", ApprovalDecision::Approved).unwrap();
    store.resume("call-2", ApprovalDecision::Approved).unwrap();

    let rows = store.rows();
    assert_eq!(rows.len(), 4);
    // Park rows first, then resume rows.
    assert_eq!(rows[0]["role"], serde_json::json!("call"));
    assert_eq!(rows[1]["role"], serde_json::json!("call"));
    assert_eq!(rows[2]["role"], serde_json::json!("tool"));
    assert_eq!(rows[3]["role"], serde_json::json!("tool"));
}
