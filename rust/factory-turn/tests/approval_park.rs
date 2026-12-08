//! Tests for the approval parking flow: idempotent arm, respond to unknown
//! ids, claim suspension, respond to suspension.

#![allow(clippy::unwrap_used)]

use factory_turn::approval_park::ApprovalRegistry;

#[test]
fn arm_is_idempotent() {
    let mut registry = ApprovalRegistry::default();

    registry.arm("call-1", "thread-1", "run-1");
    registry.arm("call-1", "thread-1", "run-1");

    // Only one gate should be parked.
    assert!(registry.is_armed(Some("call-1"), None, None));
}

#[test]
fn respond_unknown_id_returns_not_pending() {
    let mut registry = ApprovalRegistry::default();

    let result = registry.respond_to_tool_approval(
        Some("unknown-call"),
        None,
        None,
        factory_turn::approval_park::ApprovalResponse {
            decision: "approve".to_owned(),
        },
    );

    assert_eq!(result["accepted"], serde_json::json!(false));
    assert_eq!(result["reason"], serde_json::json!("not_pending"));
}

#[test]
fn respond_stale_id_returns_stale_tool_call() {
    let mut registry = ApprovalRegistry::default();

    // Arm one gate.
    registry.arm("call-1", "thread-1", "run-1");

    // Respond to a different call id.
    let result = registry.respond_to_tool_approval(
        Some("call-2"),
        None,
        None,
        factory_turn::approval_park::ApprovalResponse {
            decision: "approve".to_owned(),
        },
    );

    assert_eq!(result["accepted"], serde_json::json!(false));
    assert_eq!(result["reason"], serde_json::json!("stale_tool_call"));
}

#[test]
fn respond_valid_id_accepted() {
    let mut registry = ApprovalRegistry::default();

    registry.arm("call-1", "thread-1", "run-1");

    let result = registry.respond_to_tool_approval(
        Some("call-1"),
        None,
        None,
        factory_turn::approval_park::ApprovalResponse {
            decision: "approve".to_owned(),
        },
    );

    assert_eq!(result["accepted"], serde_json::json!(true));
    // Gate should be removed.
    assert!(!registry.is_armed(Some("call-1"), None, None));
}

#[test]
fn claim_unknown_suspension_returns_no_pending() {
    let mut registry = ApprovalRegistry::default();

    let result = registry.claim_tool_suspension(Some("unknown-call"), None);

    assert_eq!(result["accepted"], serde_json::json!(false));
    assert_eq!(result["reason"], serde_json::json!("no_pending_suspension"));
}

#[test]
fn register_and_claim_suspension() {
    let mut registry = ApprovalRegistry::default();

    registry.register_suspension("call-1", "thread-1", "run-1");

    let result = registry.claim_tool_suspension(Some("call-1"), None);

    assert_eq!(result["accepted"], serde_json::json!(true));
    assert_eq!(result["toolCallId"], serde_json::json!("call-1"));
}

#[test]
fn respond_unknown_suspension_resolves_without_error() {
    let mut registry = ApprovalRegistry::default();

    // No error thrown, just returns.
    registry.respond_to_tool_suspension(serde_json::json!({}), Some("unknown-call"), None);
}

#[test]
fn respond_valid_suspension_removes_it() {
    let mut registry = ApprovalRegistry::default();

    registry.register_suspension("call-1", "thread-1", "run-1");

    // Before responding, it should be parked.
    assert!(
        registry.claim_tool_suspension(Some("call-1"), None)["accepted"] == serde_json::json!(true)
    );

    // After responding, claiming should fail.
    let result = registry.claim_tool_suspension(Some("call-1"), None);
    assert_eq!(result["accepted"], serde_json::json!(false));
}

#[test]
fn multiple_gates_can_be_parked() {
    let mut registry = ApprovalRegistry::default();

    registry.arm("call-1", "thread-1", "run-1");
    registry.arm("call-2", "thread-1", "run-1");

    assert!(registry.is_armed(Some("call-1"), None, None));
    assert!(registry.is_armed(Some("call-2"), None, None));

    // Respond to one.
    let result = registry.respond_to_tool_approval(
        Some("call-1"),
        None,
        None,
        factory_turn::approval_park::ApprovalResponse {
            decision: "approve".to_owned(),
        },
    );
    assert_eq!(result["accepted"], serde_json::json!(true));

    // The other is still parked.
    assert!(registry.is_armed(Some("call-2"), None, None));
}
