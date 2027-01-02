use super::*;

#[test]
fn repeated_failure_requires_same_tree_and_diagnostic() {
    let args = json!({"package": "workspace"});
    let failure = Ok(json!({
        "status": "failed", "exit_code": 101,
        "stdout": "test failure", "stderr": ""
    }));
    let previous =
        checked_tree("tree-a", RUN_CARGO_TEST, &args, &failure).expect("completed failure");
    assert!(repeated_failure(
        Some(&previous),
        Some("tree-a"),
        RUN_CARGO_TEST,
        &args,
        &failure
    ));
    assert!(!repeated_failure(
        Some(&previous),
        Some("tree-b"),
        RUN_CARGO_TEST,
        &args,
        &failure
    ));
    let different = Ok(json!({
        "status": "failed", "exit_code": 101,
        "stdout": "another failure", "stderr": ""
    }));
    assert!(!repeated_failure(
        Some(&previous),
        Some("tree-a"),
        RUN_CARGO_TEST,
        &args,
        &different
    ));
    let interrupted = Ok(json!({"status": "timed_out", "exit_code": null}));
    assert!(!repeated_failure(
        Some(&previous),
        Some("tree-a"),
        RUN_CARGO_TEST,
        &args,
        &interrupted
    ));
}
