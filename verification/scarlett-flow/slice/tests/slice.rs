use scarlett_flow_slice::{candidate_pass, project, report_summary, recorded};

fn base() -> String { "a".repeat(40) }
fn head() -> String { "b".repeat(40) }

#[test]
fn recorded_clean_pass_binds_to_owner_shapes() {
    let bytes = recorded::clean_pass_bytes();
    assert!(candidate_pass(&bytes));
    let summary = report_summary(0, &bytes).expect("clean Pass validates");
    assert_eq!(summary["variant"], "Pass");
    assert_eq!(summary["per_lane"].as_array().unwrap().len(), 10);
    assert_eq!(summary["per_lane"][0]["outcome"], "Clean");
    let projected = project(&base(), &head(), 0, &bytes, b"").expect("project 0");
    assert_eq!(projected.summary["base"], "a".repeat(40).as_str());
    assert!(projected.class.is_none());
}

#[test]
fn candidate_binding_is_by_digest_not_shape() {
    // Mutate Test lane's evidence to a Compile command without rebinding: fails.
    let mut report = recorded::clean_pass();
    report["per_lane"][7]["outcome"]["Clean"]["evidence"]["command"]["argv"][1] = serde_json::json!("check");
    assert!(!candidate_pass(&serde_json::to_vec(&report).unwrap()));
    // Rebind the same lane to its new evidence: passes again.
    let mut rebound = recorded::clean_pass();
    recorded::rebind_lane(&mut rebound, 7, &["cargo".into(), "test".into(), "--workspace".into(), "--frozen".into(), "--".into(), "--test-threads=2".into()]);
    assert!(candidate_pass(&serde_json::to_vec(&rebound).unwrap()));
    // Swap two receipt proofs: fails.
    let mut swapped = recorded::clean_pass();
    let proof0 = swapped["receipt"]["lanes"][0].clone();
    swapped["receipt"]["lanes"][0] = swapped["receipt"]["lanes"][1].clone();
    swapped["receipt"]["lanes"][1] = proof0;
    assert!(!candidate_pass(&serde_json::to_vec(&swapped).unwrap()));
    // Flip one proof to unclean: fails.
    let mut unclean = recorded::clean_pass();
    unclean["receipt"]["lanes"][0]["clean"] = serde_json::json!(false);
    assert!(!candidate_pass(&serde_json::to_vec(&unclean).unwrap()));
}

#[test]
fn digest_shape_is_strict_and_never_panics() {
    for bad in ["deadbeef", "DEADBEEF", "g".repeat(64).as_str()] {
        let mut report = recorded::clean_pass();
        report["receipt"]["source_digest"] = serde_json::json!(bad);
        assert_eq!(report_summary(0, &serde_json::to_vec(&report).unwrap()), Err("judge_report"));
    }
    let mut empty_lane = recorded::clean_pass();
    empty_lane["per_lane"][0]["lane"] = serde_json::json!("");
    assert_eq!(report_summary(0, &serde_json::to_vec(&empty_lane).unwrap()), Err("judge_report"));
}

#[test]
fn oversized_and_oversized_argv_evidence_fail_without_panic() {
    let mut padded = recorded::clean_pass();
    padded["per_lane"][0]["outcome"]["Clean"]["evidence"]["tool_version"] = serde_json::json!("1".repeat(70_000));
    assert_eq!(report_summary(0, &serde_json::to_vec(&padded).unwrap()), Err("judge_report"));
    let mut many = recorded::clean_pass();
    let mut argv: Vec<serde_json::Value> = (0..4097).map(|i| serde_json::json!(format!("arg{i}"))).collect();
    argv[0] = serde_json::json!("cargo");
    many["per_lane"][0]["outcome"]["Clean"]["evidence"]["command"]["argv"] = serde_json::Value::Array(argv);
    assert_eq!(report_summary(0, &serde_json::to_vec(&many).unwrap()), Err("judge_report"));
}

#[test]
fn code_and_variant_must_agree() {
    let pass = recorded::clean_pass_bytes();
    assert_eq!(report_summary(1, &pass), Err("judge_report"));
    assert_eq!(report_summary(2, &pass), Err("judge_report"));
    assert_eq!(report_summary(5, &pass), Err("judge_report"));
    assert_eq!(report_summary(0, &recorded::reject_bytes()), Err("judge_report"));
    assert_eq!(report_summary(0, &recorded::policy_error_bytes()), Err("judge_report"));
    assert_eq!(report_summary(1, &recorded::policy_error_bytes()), Err("judge_report"));
}

#[test]
fn recorded_reject_and_policy_error_bind() {
    assert!(report_summary(1, &recorded::reject_bytes()).is_ok());
    assert!(report_summary(2, &recorded::policy_error_bytes()).is_ok());
    let mut reject = recorded::reject();
    reject["code_findings"] = serde_json::json!([]);
    reject["gate_failures"] = serde_json::json!([]);
    assert_eq!(report_summary(1, &serde_json::to_vec(&reject).unwrap()), Err("judge_report"));
    let mut policy = recorded::policy_error();
    policy["diagnostics"] = serde_json::json!([]);
    assert_eq!(report_summary(2, &serde_json::to_vec(&policy).unwrap()), Err("judge_report"));
}

#[test]
fn startup_failures_preserve_only_the_class() {
    assert_eq!(project(&base(), &head(), 3, b"", b"INTEGRITY_BASE_UNUSABLE: No space left on device").unwrap_err(), "judge_disk_full");
    assert_eq!(project(&base(), &head(), 3, b"", b"INTEGRITY_BASE_UNUSABLE").unwrap_err(), "judge_base_unusable");
    assert_eq!(project(&base(), &head(), 4, b"", b"toolchain digest probe failed").unwrap_err(), "judge_toolchain");
    assert_eq!(project(&base(), &head(), 4, b"", b"invalid execution").unwrap_err(), "judge_internal");
    assert_eq!(project(&base(), &head(), 3, b"", b"invalid ancestry").unwrap_err(), "judge_input");
}

#[test]
fn empty_and_truncated_bodies_fail() {
    assert_eq!(report_summary(0, b""), Err("judge_report"));
    assert_eq!(report_summary(0, br#"{"variant":"Pass"}"#), Err("judge_report"));
    assert_eq!(report_summary(0, br#"{"variant":"Pass""#), Err("judge_report"));
}
