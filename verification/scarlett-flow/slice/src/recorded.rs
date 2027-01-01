//! Recorded outputs in the owner output shapes.
//!
//! Builders emit exactly the shapes the owner validator consumes:
//! `variant` / `per_lane` / `receipt` / `code_findings` / `gate_failures` /
//! `diagnostics`, `Evaluation::Clean { evidence }` with blake3-bound
//! `Proof` digests. All digests and versions are synthetic; no secrets.

use serde_json::{Value, json};

use crate::RELEASE;

const DIGEST_D: &str = "dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd";
const TOOL_VERSION: &str = "1.97.1";

pub fn evidence_json(lane: &str, argv: &[String]) -> Value {
    json!({
        "command": {
            "executable": argv.first().cloned().unwrap_or_default(),
            "argv": argv
        },
        "tool_version": TOOL_VERSION,
        "exit_status": {"Exited": {"code": 0}},
        "parsed_result_digest": DIGEST_D
    })
}

fn proof_for(lane: &str, evidence: &Value) -> Value {
    let digest = blake3::hash(&serde_json::to_vec(evidence).expect("evidence serializes"))
        .to_hex()
        .to_string();
    json!({"lane": lane, "clean": true, "evidence_digest": digest})
}

fn lane_commands() -> Vec<(&'static str, Vec<String>)> {
    vec![
        ("Fmt", split("cargo fmt --all --check")),
        ("Compile", split("cargo check --workspace --all-targets --all-features --frozen")),
        ("Clippy", split("cargo clippy --workspace --lib --bins --examples --all-features --frozen -- -D warnings")),
        ("AstGrep", split("titania-check run-lane ast-grep")),
        ("Dylint", split("titania-check run-lane dylint")),
        ("PanicScan", split("titania-check run-lane panic-scan")),
        ("PolicyScan", split("titania-check run-lane policy-scan")),
        ("Test", split("cargo test --workspace --frozen -- --test-threads=1")),
        ("Deny", split("titania-check run-lane deny")),
        ("Build", split("cargo build --workspace --release --frozen")),
    ]
}

fn split(command: &str) -> Vec<String> {
    command.split_whitespace().map(str::to_string).collect()
}

pub fn clean_pass() -> Value {
    let mut lanes = Vec::new();
    let mut statuses = Vec::new();
    for (lane, argv) in lane_commands() {
        let evidence = evidence_json(lane, &argv);
        lanes.push(proof_for(lane, &evidence));
        statuses.push(json!({"lane": lane, "outcome": {"Clean": {"evidence": evidence}}}));
    }
    json!({
        "variant": "Pass",
        "per_lane": statuses,
        "receipt": {
            "schema_version": 1,
            "scope": "Release",
            "source_digest": DIGEST_D,
            "cargo_lock_digest": DIGEST_D,
            "policy_digest": DIGEST_D,
            "toolchain_digest": DIGEST_D,
            "lanes": lanes
        }
    })
}

pub fn clean_pass_bytes() -> Vec<u8> {
    serde_json::to_vec(&clean_pass()).expect("clean Pass serializes")
}

/// A Reject whose Dylint lane finds a rule and whose Deny lane is skipped,
/// bound to a matching gate failure. No receipt.
pub fn reject() -> Value {
    let mut report = clean_pass();
    let finding = json!({"lane": "Dylint", "rule_id": "TIGERSTYLE_ASSERTION_DENSITY", "effect": "Reject"});
    let failure = json!({"InfraFailure": {"tool": "Deny", "reason": "required lane skipped: ToolUnavailable(CargoDeny)"}});
    report["variant"] = json!("Reject");
    report["per_lane"][4]["outcome"] = json!({"Findings": [finding.clone()]});
    report["per_lane"][8]["outcome"] = json!({"Skipped": {"ToolUnavailable": "CargoDeny"}});
    report["code_findings"] = json!([finding]);
    report["gate_failures"] = json!([failure]);
    report.as_object_mut().expect("report object").shift_remove("receipt");
    report
}

pub fn reject_bytes() -> Vec<u8> {
    serde_json::to_vec(&reject()).expect("Reject serializes")
}

pub fn policy_error() -> Value {
    json!({"variant": "PolicyError", "diagnostics": [{"severity": "Error", "message": "bad policy"}]})
}

pub fn policy_error_bytes() -> Vec<u8> {
    serde_json::to_vec(&policy_error()).expect("PolicyError serializes")
}

/// Replace one lane's Clean evidence with `argv` and rebind its receipt
/// proof to the new evidence. Used to prove candidate binding is by digest.
pub fn rebind_lane(report: &mut Value, index: usize, argv: &[String]) {
    let evidence = evidence_json(RELEASE[index], argv);
    report["per_lane"][index]["outcome"] = json!({"Clean": {"evidence": evidence}});
    report["receipt"]["lanes"][index] = proof_for(RELEASE[index], &report["per_lane"][index]["outcome"]["Clean"]["evidence"].clone());
}
