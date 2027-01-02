use super::*;
use crate::flow::steps::results;
use scarlett_flow::limits::MAX_PAYLOAD_BYTES;
use std::os::unix::process::ExitStatusExt;
use std::process::ExitStatus;

type Test = Result<(), Box<dyn std::error::Error>>;

fn clean() -> Result<Value, serde_json::Error> {
    let digest = "d".repeat(64);
    let mut lanes = Vec::new();
    let mut statuses = Vec::new();
    let commands = [
        "cargo fmt --all --check",
        "cargo check --workspace --all-targets --all-features --frozen",
        "cargo clippy --workspace --lib --bins --examples --all-features --frozen -- -D warnings",
        "titania-check run-lane ast-grep",
        "titania-check run-lane dylint",
        "titania-check run-lane panic-scan",
        "titania-check run-lane policy-scan",
        "cargo test --workspace --frozen -- --test-threads=1",
        "titania-check run-lane deny",
        "cargo build --workspace --release --frozen",
    ];
    for (lane, command) in RELEASE.into_iter().zip(commands) {
        let argv = command.split_whitespace().collect::<Vec<_>>();
        let evidence = json!({
            "command":{"executable":argv[0],"argv":argv},
            "tool_version":"1.97.1", "exit_status":{"Exited":{"code":0}},
            "parsed_result_digest":digest
        });
        let hash = blake3::hash(&serde_json::to_vec(&evidence)?)
            .to_hex()
            .to_string();
        lanes.push(json!({"lane":lane,"clean":true,"evidence_digest":hash}));
        statuses.push(json!({"lane":lane,"outcome":{"Clean":{"evidence":evidence}}}));
    }
    Ok(json!({"variant":"Pass","per_lane":statuses, "receipt":{
        "schema_version":1,"scope":"Release","source_digest":digest,"toolchain_digest":digest,
        "cargo_lock_digest":digest,"policy_digest":digest,"lanes":lanes
    }}))
}

#[test]
fn a_successful_exit_alone_cannot_approve_a_change() -> Test {
    for body in [
        b"".as_slice(),
        br#"{"variant":"Pass"}"#,
        br#"{"variant":"Pass","per_lane":[]}"#,
    ] {
        assert_eq!(report_summary(0, body), Err(INVALID));
    }
    let mut report = clean()?;
    let bytes = serde_json::to_vec(&report)?;
    let summary = report_summary(0, &bytes)?;
    assert_eq!(summary["receipt"], report["receipt"]);
    assert_eq!(report_summary(1, &bytes), Err(INVALID));
    report["per_lane"][7]["outcome"]["Clean"]["evidence"]["command"]["argv"][1] = json!("check");
    assert_eq!(
        report_summary(0, &serde_json::to_vec(&report)?),
        Err(INVALID)
    );
    Ok(())
}

#[test]
fn release_rejects_narrowed_format_and_compile_checks() -> Test {
    for (index, argument) in [(0, "--package"), (1, "--package")] {
        let mut report = clean()?;
        let evidence = &mut report["per_lane"][index]["outcome"]["Clean"]["evidence"];
        evidence["command"]["argv"]
            .as_array_mut()
            .ok_or("missing command arguments")?
            .extend([json!(argument), json!("scarlett-core")]);
        let digest = blake3::hash(&serde_json::to_vec(evidence)?)
            .to_hex()
            .to_string();
        report["receipt"]["lanes"][index]["evidence_digest"] = json!(digest);
        assert_eq!(report_summary(0, &serde_json::to_vec(&report)?), Err(INVALID));
    }
    assert!(report_summary(0, &serde_json::to_vec(&clean()?)?).is_ok());
    Ok(())
}

#[test]
fn rehashed_invalid_commands_and_reused_proofs_do_not_pass() -> Test {
    for invalid in [
        json!({"executable":"","argv":["",null]}),
        json!({"executable":"cargo","argv":["cargo","test","--workspace","--frozen",null]}),
        json!({"executable":"cargo","argv":["cargo","check","--workspace","--all-targets","--all-features","--frozen"]}),
        json!({"executable":"cargo","argv":["cargo","test","--workspace"]}),
    ] {
        let mut report = clean()?;
        let evidence = &mut report["per_lane"][7]["outcome"]["Clean"]["evidence"];
        evidence["command"] = invalid;
        let digest = blake3::hash(&serde_json::to_vec(evidence)?)
            .to_hex()
            .to_string();
        report["receipt"]["lanes"][7]["evidence_digest"] = json!(digest);
        assert_eq!(
            report_summary(0, &serde_json::to_vec(&report)?),
            Err(INVALID)
        );
    }
    Ok(())
}

#[test]
fn reject_and_policy_errors_are_consistent_with_their_evidence() -> Test {
    let mut lanes = clean()?["per_lane"].take();
    let finding =
        json!({"lane":"Dylint","rule_id":"TIGERSTYLE_ASSERTION_DENSITY","effect":"Reject"});
    let failure = json!({"InfraFailure":{"tool":"Deny","reason":"required lane skipped: ToolUnavailable(CargoDeny)"}});
    let mut rejection =
        json!({"variant":"Reject","code_findings":[finding],"gate_failures":[],"per_lane":lanes});
    assert_eq!(
        report_summary(1, &serde_json::to_vec(&rejection)?),
        Err(INVALID)
    );
    lanes[4]["outcome"] = json!({"Findings":[finding]});
    lanes[8]["outcome"] = json!({"Skipped":{"ToolUnavailable":"CargoDeny"}});
    rejection["per_lane"] = lanes;
    rejection["gate_failures"] = json!([failure]);
    let result = report_summary(1, &serde_json::to_vec(&rejection)?)?;
    assert_eq!(result["code_findings"], 1);
    assert_eq!(result["gate_failures"], 1);
    rejection["gate_failures"][0]["InfraFailure"]["tool"] = json!("Build");
    assert_eq!(
        report_summary(1, &serde_json::to_vec(&rejection)?),
        Err(INVALID)
    );
    let mut policy = json!({"variant":"PolicyError","diagnostics":[{"message":"bad policy","severity":"Error"}]});
    assert_eq!(
        report_summary(2, &serde_json::to_vec(&policy)?)?["diagnostics"],
        1
    );
    policy["gate_failures"] = json!([]);
    assert_eq!(
        report_summary(2, &serde_json::to_vec(&policy)?),
        Err(INVALID)
    );
    assert_eq!(
        report_summary(2, br#"{"variant":"PolicyError","diagnostics":[]}"#),
        Err(INVALID)
    );
    Ok(())
}

#[test]
fn release_receipt_requires_ordered_complete_passing_evidence() -> Test {
    for (pointer, value) in [
        ("/receipt/scope", json!("Edit")),
        ("/receipt/lanes/3/lane", json!("Test")),
        ("/receipt/lanes/0/clean", json!(false)),
        ("/receipt/source_digest", json!("missing")),
        ("/per_lane/8/lane", json!("Fmt")),
        ("/per_lane/8/outcome", json!({"Skipped":"NotApplicable"})),
        (
            "/per_lane/5/outcome",
            json!({"Failed":{"InfraFailure":{"tool":"cargo","reason":"offline"}}}),
        ),
    ] {
        let mut report = clean()?;
        *report.pointer_mut(pointer).ok_or("missing receipt field")? = value;
        assert_eq!(
            report_summary(0, &serde_json::to_vec(&report)?),
            Err(INVALID)
        );
    }
    Ok(())
}

#[test]
fn large_rejection_retains_rule_ids_but_no_diagnostics_or_credentials() -> Test {
    let mut lanes = clean()?["per_lane"].take();
    let finding = json!({"lane":"Dylint","rule_id":"TIGERSTYLE_CONST_INVARIANT","effect":"Reject",
        "message":format!("token=not-for-storage {}", "x".repeat(MAX_PAYLOAD_BYTES))});
    lanes[4]["outcome"] = json!({"Findings":[finding]});
    let failure = json!({"InfraFailure":{"tool":"Deny","reason":"password: hidden"}});
    lanes[8]["outcome"] = json!({"Failed":failure});
    let output = Output {
        status: ExitStatus::from_raw(1 << 8),
        stdout: serde_json::to_vec(&json!({"variant":"Reject","per_lane":lanes,
            "code_findings":[finding],"gate_failures":[failure]}))?,
        stderr: b"token=not-for-storage".to_vec(),
    };
    let rejected = results::accept(project(&"1".repeat(40), &"2".repeat(40), &output)?);
    assert_eq!(rejected.status, Status::Failure);
    assert_eq!(rejected.class.as_deref(), Some("judge"));
    assert_eq!(rejected.output["code_findings"], 1);
    assert_eq!(rejected.output["gate_failures"], 1);
    assert_eq!(
        rejected.output["per_lane"][4]["sample_rules"][0],
        "TIGERSTYLE_CONST_INVARIANT"
    );
    assert_eq!(rejected.output["per_lane"][8]["outcome"], "Failed");
    let saved = serde_json::to_string(&rejected)?;
    assert!(!saved.contains("not-for-storage") && !saved.contains("hidden"));
    Ok(())
}

#[test]
fn judge_startup_errors_preserve_only_the_failure_class() {
    for (code, detail, reason) in [
        (
            3,
            "INTEGRITY_BASE_UNUSABLE: No space left on device",
            "judge_disk_full",
        ),
        (3, "INTEGRITY_BASE_UNUSABLE", "judge_base_unusable"),
        (4, "toolchain digest probe failed", "judge_toolchain"),
        (3, "invalid ancestry", "judge_input"),
        (4, "invalid execution", "judge_internal"),
    ] {
        let output = Output {
            status: ExitStatus::from_raw(code << 8),
            stdout: Vec::new(),
            stderr: format!("{detail}: token=not-for-storage").into_bytes(),
        };
        assert_eq!(
            project(&"1".repeat(40), &"2".repeat(40), &output),
            Err(reason)
        );
    }
}
