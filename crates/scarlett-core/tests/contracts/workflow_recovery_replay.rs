use scarlett_core::contracts::workflow_recovery::{
    DEFAULT_LEASE_RENEW_INTERVAL_MS, DEFAULT_LEASE_TTL_MS, LeaseAfterTakeover, MAX_TIMER_DELAY_MS,
    MAX_WORKFLOW_RUN_LEASE_MS, MAX_WORKFLOW_RUN_LEASE_TTL_MS, MIN_WORKFLOW_RUN_LEASE_TTL_MS,
    NestedRunRecoveryAction, PriorLease, lease_after_takeover, nested_run_parent_of,
    nested_run_parent_of_json, nested_run_recovery_action, nested_run_status_of,
    nested_run_status_of_json, normalize_lease_ttl_ms, renew_interval_ms,
};
use serde_json::{Value, json};

#[test]
fn nested_run_recovery_actions_match_pinned_status_contract() {
    [
        (None, NestedRunRecoveryAction::Restart),
        (Some(json!("suspended")), NestedRunRecoveryAction::Restart),
        (Some(json!("success")), NestedRunRecoveryAction::Cancel),
        (Some(json!("failed")), NestedRunRecoveryAction::Cancel),
        (Some(json!("tripwire")), NestedRunRecoveryAction::Cancel),
        (Some(json!("canceled")), NestedRunRecoveryAction::Cancel),
        (Some(json!("bailed")), NestedRunRecoveryAction::Cancel),
        (Some(json!("skipped")), NestedRunRecoveryAction::Cancel),
        (Some(json!("running")), NestedRunRecoveryAction::Skip),
        (Some(json!("waiting")), NestedRunRecoveryAction::Skip),
        (Some(json!("pending")), NestedRunRecoveryAction::Skip),
        (Some(json!("paused")), NestedRunRecoveryAction::Skip),
        (Some(json!("unknown")), NestedRunRecoveryAction::Skip),
        (Some(json!(17)), NestedRunRecoveryAction::Skip),
    ]
    .into_iter()
    .for_each(|(status, expected)| {
        assert_eq!(nested_run_recovery_action(status.as_ref()), expected);
    });
}

#[test]
fn nested_snapshot_fields_are_parsed_like_core() -> Result<(), Box<dyn std::error::Error>> {
    let snapshot = json!({"parentWorkflow":{"workflowId":"child-flow","runId":"parent-run"},"status":"running"});
    let parent = nested_run_parent_of(&snapshot).ok_or("parent missing")?;
    assert_eq!(parent.workflow_name, "child-flow");
    assert_eq!(parent.run_id, "parent-run");
    assert_eq!(nested_run_status_of(&snapshot), Some(&json!("running")));

    let parsed_parent =
        nested_run_parent_of_json(r#"{"parentWorkflow":{"workflowId":"encoded","runId":"run-2"}}"#)
            .ok_or("encoded parent missing")?;
    assert_eq!(parsed_parent.workflow_name, "encoded");
    assert_eq!(parsed_parent.run_id, "run-2");
    assert_eq!(nested_run_parent_of_json("not-json"), None);
    assert_eq!(
        nested_run_parent_of(&json!({"parentWorkflow":{"workflowId":"","runId":"r"}})),
        None
    );
    assert_eq!(
        nested_run_parent_of(&json!({"parentWorkflow":{"workflowId":"w"}})),
        None
    );
    assert_eq!(
        nested_run_status_of_json(r#"{"status":17}"#),
        Some(json!(17))
    );
    assert_eq!(nested_run_status_of_json("not-json"), None);
    Ok(())
}

#[test]
fn ttl_normalization_rounds_clamps_and_uses_fallback_for_nonnumbers() {
    assert_eq!(
        normalize_lease_ttl_ms(Some(1.0), DEFAULT_LEASE_TTL_MS),
        MIN_WORKFLOW_RUN_LEASE_TTL_MS
    );
    assert_eq!(normalize_lease_ttl_ms(Some(1_000.01), 15_000), 1_001);
    assert_eq!(normalize_lease_ttl_ms(Some(15_000.0), 15_000), 15_000);
    assert_eq!(
        normalize_lease_ttl_ms(Some(f64::MAX), 15_000),
        MAX_WORKFLOW_RUN_LEASE_TTL_MS
    );
    assert_eq!(normalize_lease_ttl_ms(None, 300), 300);
    assert_eq!(normalize_lease_ttl_ms(Some(-5.0), 300), 300);
    assert_eq!(normalize_lease_ttl_ms(Some(0.0), 300), 300);
    assert_eq!(normalize_lease_ttl_ms(Some(f64::NAN), 300), 300);
    assert_eq!(normalize_lease_ttl_ms(Some(f64::INFINITY), 300), 300);
}

#[test]
fn renew_interval_uses_default_and_clamps_derived_values() {
    assert_eq!(
        renew_interval_ms(DEFAULT_LEASE_TTL_MS),
        DEFAULT_LEASE_RENEW_INTERVAL_MS
    );
    assert_eq!(renew_interval_ms(2_999), 999);
    assert_eq!(renew_interval_ms(2), 1);
    assert_eq!(renew_interval_ms(i64::MAX), MAX_TIMER_DELAY_MS);
}

fn lapsed(lease_ms: i64) -> PriorLease {
    PriorLease {
        expires_at: Some(lease_ms),
        updated_at: 0,
        live: false,
    }
}

#[test]
fn takeover_matches_pinned_released_lapsed_live_and_cap_cases() {
    let cases = [
        (1_000, None, 1_000, None),
        (
            1_000,
            Some(PriorLease {
                expires_at: None,
                ..lapsed(1_000)
            }),
            1_000,
            None,
        ),
        (
            1_000,
            Some(PriorLease {
                live: true,
                ..lapsed(1_000)
            }),
            1_000,
            None,
        ),
        (1_000, Some(lapsed(1_000)), 2_000, Some(1_000)),
        (1_000, Some(lapsed(4_000)), 8_000, Some(4_000)),
        (1_000, Some(lapsed(8_000)), 8_000, Some(8_000)),
        (1_000, Some(lapsed(20_000)), 20_000, Some(20_000)),
        (1_000, Some(lapsed(300)), 1_000, Some(300)),
        (1_990, Some(lapsed(995)), 1_990, Some(995)),
        (8_000, Some(lapsed(7_995)), 15_990, Some(7_995)),
    ];
    cases
        .into_iter()
        .for_each(|(base, previous, lease, prior)| {
            assert_eq!(
                lease_after_takeover(base, previous),
                LeaseAfterTakeover {
                    lease_ms: lease,
                    previous_lease_ms: prior
                }
            );
        });
    let oversized = lease_after_takeover(1_000, Some(lapsed(4_000_000_000_000_000)));
    assert_eq!(oversized.lease_ms, MAX_WORKFLOW_RUN_LEASE_MS);
    assert!(oversized.lease_ms / 3 <= MAX_TIMER_DELAY_MS);
    let longest = normalize_lease_ttl_ms(Some(f64::MAX), 1_000);
    let capped = lease_after_takeover(longest, Some(lapsed(longest * 4)));
    assert!(capped.lease_ms / 3 <= MAX_TIMER_DELAY_MS);
}

#[test]
fn json_status_can_remain_a_borrowed_value() {
    let snapshot = json!({"status": null});
    let status: Option<&Value> = nested_run_status_of(&snapshot);
    assert_eq!(status, Some(&Value::Null));
    assert_eq!(
        nested_run_recovery_action(status),
        NestedRunRecoveryAction::Restart
    );
}
