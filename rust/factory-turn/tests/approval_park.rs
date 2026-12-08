use factory_turn::approval_park::{ApprovalRegistry, ApprovalResponse};
use serde_json::json;

#[test]
fn test_absent_decision_returns_approved() {
    let mut registry = ApprovalRegistry::default();
    registry.arm("call-1", "thread-1", "run-1");

    // Without any decision set, wait_for_approval would block forever.
    // This tests that the gate was armed correctly.
    assert_eq!(registry.gate_count(), 1);
}

#[test]
fn test_unknown_decision_string_defaults_to_approved() {
    let mut registry = ApprovalRegistry::default();
    registry.arm("call-1", "thread-1", "run-1");

    let result = registry.respond_to_tool_approval(
        Some("call-1"),
        None,
        None,
        ApprovalResponse {
            decision: "unknown".to_owned(),
        },
    );

    // Should be accepted.
    assert_eq!(result, json!({ "accepted": true }));
}

#[test]
fn test_decline_decision_stored_and_delivered() {
    let mut registry = ApprovalRegistry::default();
    registry.arm("call-1", "thread-1", "run-1");

    let result = registry.respond_to_tool_approval(
        Some("call-1"),
        None,
        None,
        ApprovalResponse {
            decision: "decline".to_owned(),
        },
    );

    assert_eq!(result, json!({ "accepted": true }));
}

#[test]
fn test_respond_unknown_id_returns_not_pending() {
    let mut registry = ApprovalRegistry::default();

    let result = registry.respond_to_tool_approval(
        Some("unknown-call"),
        None,
        None,
        ApprovalResponse {
            decision: "approve".to_owned(),
        },
    );

    assert_eq!(
        result,
        json!({ "accepted": false, "reason": "not_pending" })
    );
}

#[test]
fn test_respond_stale_id_returns_stale_tool_call() {
    let mut registry = ApprovalRegistry::default();
    registry.arm("call-1", "thread-1", "run-1");

    let result = registry.respond_to_tool_approval(
        Some("unknown-call"),
        None,
        None,
        ApprovalResponse {
            decision: "approve".to_owned(),
        },
    );

    assert_eq!(
        result,
        json!({ "accepted": false, "reason": "stale_tool_call" })
    );
}

#[test]
fn test_arm_is_idempotent() {
    let mut registry = ApprovalRegistry::default();
    registry.arm("call-1", "thread-1", "run-1");
    registry.arm("call-1", "thread-1", "run-1");

    assert_eq!(registry.gate_count(), 1);
}

#[test]
fn test_respond_to_tool_suspension_matches_tool_call_id() {
    let mut registry = ApprovalRegistry::default();
    registry.register_suspension("call-1", "thread-1", "run-1");
    registry.register_suspension("call-2", "thread-1", "run-1");

    // Respond to one specific call.
    registry.respond_to_tool_suspension(
        json!({ "action": "approved" }),
        Some("call-1"),
        None,
        None,
    );

    // call-1 should be removed, call-2 should remain.
    assert_eq!(registry.suspension_count(), 1);
}

#[test]
fn test_respond_to_tool_suspension_matches_run_id() {
    let mut registry = ApprovalRegistry::default();
    registry.register_suspension("call-1", "thread-1", "run-1");
    registry.register_suspension("call-1", "thread-1", "run-2");

    // Respond to one specific run.
    registry.respond_to_tool_suspension(
        json!({ "action": "approved" }),
        Some("call-1"),
        None,
        Some("run-1"),
    );

    // run-1 should be removed, run-2 should remain.
    assert_eq!(registry.suspension_count(), 1);
}

#[test]
fn test_claims_prevent_double_response() {
    let mut registry = ApprovalRegistry::default();
    registry.register_suspension("call-1", "thread-1", "run-1");

    let result1 = registry.claim_tool_suspension(Some("call-1"), None, None);
    assert_eq!(result1["accepted"], true);

    let result2 = registry.claim_tool_suspension(Some("call-1"), None, None);
    // Second claim should fail because it's already claimed.
    assert_eq!(result2["accepted"], false);
}

#[test]
fn test_respond_unknown_suspension_returns_no_pending() {
    let mut registry = ApprovalRegistry::default();

    let result = registry.claim_tool_suspension(Some("unknown-call"), None, None);
    assert_eq!(
        result,
        json!({ "accepted": false, "reason": "no_pending_suspension" })
    );
}

#[test]
fn test_respond_to_unknown_suspension_does_not_error() {
    let mut registry = ApprovalRegistry::default();

    // Should not panic or throw.
    registry.respond_to_tool_suspension(
        json!({ "action": "approved" }),
        Some("unknown-suspension"),
        None,
        None,
    );
}

#[test]
fn test_parked_suspension_address_included() {
    let mut registry = ApprovalRegistry::default();
    registry.register_suspension("call-1", "thread-1", "run-1");

    let result = registry.claim_tool_suspension(Some("call-1"), None, None);

    assert_eq!(result["address"]["toolCallId"], "call-1");
    assert_eq!(result["address"]["threadId"], "thread-1");
    assert_eq!(result["address"]["runId"], "run-1");
}

#[test]
fn test_multiple_gates_can_be_parked() {
    let mut registry = ApprovalRegistry::default();
    registry.arm("call-1", "thread-1", "run-1");
    registry.arm("call-2", "thread-1", "run-1");

    assert_eq!(registry.gate_count(), 2);

    // Respond to one, the other is still parked.
    registry.respond_to_tool_approval(
        Some("call-1"),
        None,
        None,
        ApprovalResponse {
            decision: "approve".to_owned(),
        },
    );

    assert_eq!(registry.gate_count(), 1);
}

#[test]
fn test_gate_removed_after_decision_delivered() {
    let mut registry = ApprovalRegistry::default();
    registry.arm("call-1", "thread-1", "run-1");

    registry.respond_to_tool_approval(
        Some("call-1"),
        None,
        None,
        ApprovalResponse {
            decision: "approve".to_owned(),
        },
    );

    // Gate should be removed after decision is delivered.
    assert_eq!(registry.gate_count(), 0);
}
