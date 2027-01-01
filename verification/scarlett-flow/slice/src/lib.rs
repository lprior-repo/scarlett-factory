//! Independently certified validator for recorded judge outputs.
//!
//! Re-implemented from the owner output shapes in
//! `crates/scarlett-runtime/src/flow/steps/sandbox/verdict.rs`.
//! Bounds are checked before parsing; every failure is `Err("judge_report")`
//! (or a startup class from `project`), never a panic.

pub mod recorded;

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json, value::RawValue};
use sha2::{Digest, Sha256};

pub const MAX_REPORT_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_EVIDENCE_BYTES: usize = 65536;
pub const MAX_ARGV_ENTRIES: usize = 4096;
pub const MAX_ARGV_BYTES: usize = 64 * 1024;
pub const MAX_FINDINGS: usize = 100_000;
pub const INVALID: &str = "judge_report";

pub const RELEASE: [&str; 10] = [
    "Fmt",
    "Compile",
    "Clippy",
    "AstGrep",
    "Dylint",
    "PanicScan",
    "PolicyScan",
    "Test",
    "Deny",
    "Build",
];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Report<'a> {
    pub variant: &'a str,
    #[serde(borrow)]
    pub per_lane: Option<[Entry<'a>; RELEASE.len()]>,
    #[serde(borrow)]
    pub receipt: Option<Receipt<'a>>,
    #[serde(borrow)]
    pub code_findings: Option<Vec<Finding<'a>>>,
    #[serde(borrow)]
    pub gate_failures: Option<Vec<&'a RawValue>>,
    pub diagnostics: Option<Vec<Diagnostic>>,
}

#[derive(Deserialize)]
pub struct Diagnostic {
    pub severity: String,
    pub message: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry<'a> {
    pub lane: &'a str,
    #[serde(borrow)]
    pub outcome: &'a RawValue,
}

#[derive(Deserialize, Serialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Receipt<'a> {
    pub schema_version: u16,
    pub scope: &'a str,
    pub source_digest: &'a str,
    pub cargo_lock_digest: &'a str,
    pub policy_digest: &'a str,
    pub toolchain_digest: &'a str,
    #[serde(borrow)]
    pub lanes: [Proof<'a>; RELEASE.len()],
}

#[derive(Deserialize, Serialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Proof<'a> {
    pub lane: &'a str,
    pub evidence_digest: &'a str,
    pub clean: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub enum Evaluation<'a> {
    Clean {
        #[serde(borrow)]
        evidence: &'a RawValue,
    },
    Findings(#[serde(borrow)] Vec<Finding<'a>>),
    Failed(#[serde(borrow)] &'a RawValue),
    Skipped(#[serde(borrow)] &'a RawValue),
}

#[derive(Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Finding<'a> {
    pub lane: &'a str,
    pub rule_id: &'a str,
    pub effect: &'a str,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Evidence {
    pub command: Invocation,
    pub tool_version: String,
    pub exit_status: Termination,
    pub parsed_result_digest: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub enum Termination {
    Exited { code: i32 },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Invocation {
    pub executable: String,
    pub argv: Vec<String>,
}

pub fn is_digest(text: &str) -> bool {
    text.len() == 64
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}

fn invocation_matches(lane: &str, invocation: &Invocation) -> bool {
    if invocation.argv.len() > MAX_ARGV_ENTRIES
        || invocation.argv.iter().any(|arg| arg.len() > MAX_ARGV_BYTES)
    {
        return false;
    }
    let Some((program, args)) = invocation.argv.split_first() else {
        return false;
    };
    if program != &invocation.executable || args.iter().any(|arg| arg.contains('\0')) {
        return false;
    }
    let prefix: &[&str] = match lane {
        "Fmt" => &["cargo", "fmt", "--all", "--check"],
        "Compile" => &[
            "cargo",
            "check",
            "--workspace",
            "--all-targets",
            "--all-features",
            "--frozen",
        ],
        "Clippy" => &[
            "cargo",
            "clippy",
            "--workspace",
            "--lib",
            "--bins",
            "--examples",
            "--all-features",
            "--frozen",
        ],
        "AstGrep" => &["titania-check", "run-lane", "ast-grep"],
        "Dylint" => &["titania-check", "run-lane", "dylint"],
        "PanicScan" => &["titania-check", "run-lane", "panic-scan"],
        "PolicyScan" => &["titania-check", "run-lane", "policy-scan"],
        "Test" => &["cargo", "test", "--workspace", "--frozen"],
        "Deny" => &["titania-check", "run-lane", "deny"],
        "Build" => &["cargo", "build", "--workspace", "--release", "--frozen"],
        _ => return false,
    };
    invocation.argv.get(..prefix.len()).is_some_and(|args| args == prefix)
}

fn clean_evidence(lane: &str, raw: &RawValue) -> bool {
    if lane.is_empty() || raw.get().len() > MAX_REPORT_BYTES || raw.get().len() > MAX_EVIDENCE_BYTES {
        return false;
    }
    let Ok(data) = serde_json::from_str::<Evidence>(raw.get()) else {
        return false;
    };
    matches!(data.exit_status, Termination::Exited { code: 0 })
        && is_digest(&data.parsed_result_digest)
        && !data.tool_version.trim().is_empty()
        && invocation_matches(lane, &data.command)
}

struct Rejects<'a> {
    findings: &'a [Finding<'a>],
    failures: &'a [&'a RawValue],
    skips: Vec<&'a str>,
}

fn failure_kind(raw: &RawValue, skip: Option<&str>) -> Result<&'static str, &'static str> {
    if raw.get().len() > MAX_REPORT_BYTES || skip.is_some_and(|lane| lane.is_empty()) {
        return Err(INVALID);
    }
    let data: Value = serde_json::from_str(raw.get()).map_err(|_| INVALID)?;
    let object = data.as_object().filter(|v| v.len() == 1).ok_or(INVALID)?;
    let (kind, fields) = object.iter().next().ok_or(INVALID)?;
    let tool = fields["tool"].as_str().filter(|t| !t.is_empty()).ok_or(INVALID)?;
    if let Some(lane) = skip
        && (tool != lane
            || !fields["reason"]
                .as_str()
                .is_some_and(|s| s.starts_with("required lane skipped: ")))
    {
        return Err(INVALID);
    }
    match kind.as_str() {
        "InfraFailure" if fields["reason"].is_string() => Ok("InfraFailure"),
        "ToolFailure" if fields["termination"].is_object() || fields["termination"].is_string() => {
            Ok("ToolFailure")
        }
        "ResourceFailure" if fields["limit"].is_string() => Ok("ResourceFailure"),
        "SuspiciousFailure" if fields["evidence"].is_string() => Ok("SuspiciousFailure"),
        _ => Err(INVALID),
    }
}

fn summarize<'a>(
    entry: &Entry<'a>,
    proof: Option<&Proof<'_>>,
    rejects: &mut Rejects<'a>,
) -> Result<Value, &'static str> {
    if entry.lane.is_empty() {
        return Err(INVALID);
    }
    let raw = entry.outcome.get();
    if raw.len() > MAX_REPORT_BYTES {
        return Err(INVALID);
    }
    let result = serde_json::from_str::<Evaluation<'_>>(raw).map_err(|_| INVALID)?;
    let mut summary = json!({"lane": entry.lane});
    let (status, evidence) = match result {
        Evaluation::Clean { evidence } if clean_evidence(entry.lane, evidence) => {
            ("Clean", evidence.get())
        }
        Evaluation::Findings(items) if !items.is_empty() => {
            if items.len() > MAX_FINDINGS {
                return Err(INVALID);
            }
            let mut rules = BTreeSet::new();
            let mut rejected = 0usize;
            for item in &items {
                if item.lane != entry.lane || !matches!(item.effect, "Reject" | "Informational") {
                    return Err(INVALID);
                }
                if item.effect == "Reject" {
                    let (expected, rest) = rejects.findings.split_first().ok_or(INVALID)?;
                    if expected != item {
                        return Err(INVALID);
                    }
                    rejects.findings = rest;
                    rejected += 1;
                }
                if item.rule_id.len() > 96
                    || !item.rule_id.contains('_')
                    || !item.rule_id.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
                {
                    return Err(INVALID);
                }
                if rules.len() < 12 {
                    rules.insert(item.rule_id);
                }
            }
            summary["findings"] = json!(items.len());
            summary["rejecting"] = json!(rejected);
            summary["sample_rules"] = json!(rules);
            ("Findings", raw)
        }
        Evaluation::Failed(failure) if proof.is_none() => {
            let (expected, rest) = rejects.failures.split_first().ok_or(INVALID)?;
            if expected.get() != failure.get() {
                return Err(INVALID);
            }
            rejects.failures = rest;
            summary["failure"] = json!(failure_kind(failure, None)?);
            ("Failed", raw)
        }
        Evaluation::Skipped(reason) if proof.is_none() => {
            if !matches!(
                reason.get(),
                "\"PriorCompilationFailure\""
                    | "\"NotSelectedByScope\""
                    | "\"NotApplicable\""
                    | "\"PolicyDisabled\""
            ) && !reason.get().starts_with("{\"ToolUnavailable\":")
            {
                return Err(INVALID);
            }
            rejects.skips.push(entry.lane);
            ("Skipped", raw)
        }
        _ => return Err(INVALID),
    };
    if let Some(proof) = proof
        && (!proof.clean
            || proof.lane != entry.lane
            || blake3::hash(evidence.as_bytes()).to_hex().as_str() != proof.evidence_digest)
    {
        return Err(INVALID);
    }
    summary["outcome"] = json!(status);
    Ok(summary)
}

/// Validate a recorded report body for exit `code`. Returns the summary
/// projection, or `Err("judge_report")` for any malformed or unbound record.
pub fn report_summary(code: i32, bytes: &[u8]) -> Result<Value, &'static str> {
    if bytes.len() > MAX_REPORT_BYTES {
        return Err(INVALID);
    }
    let report: Report<'_> = serde_json::from_slice(bytes).map_err(|_| INVALID)?;
    let mut output = json!({"variant": report.variant, "code": code});
    match (code, report.variant, &report.receipt) {
        (0, "Pass", Some(receipt))
            if report.code_findings.is_none()
                && report.gate_failures.is_none()
                && receipt.scope == "Release"
                && receipt.schema_version == 1
                && [
                    receipt.source_digest,
                    receipt.cargo_lock_digest,
                    receipt.policy_digest,
                    receipt.toolchain_digest,
                ]
                .iter()
                .all(|d| is_digest(d)) =>
        {
            output["receipt"] = json!(receipt);
        }
        (1, "Reject", None) => {
            let count = report.code_findings.as_ref().ok_or(INVALID)?.len();
            let failures = report.gate_failures.as_ref().ok_or(INVALID)?.len();
            if count == 0 && failures == 0 {
                return Err(INVALID);
            }
            output["code_findings"] = json!(count);
            output["gate_failures"] = json!(failures);
        }
        (2, "PolicyError", None)
            if report.per_lane.is_none()
                && report.code_findings.is_none()
                && report.gate_failures.is_none() =>
        {
            let diagnostics = report.diagnostics.ok_or(INVALID)?;
            if diagnostics.is_empty()
                || diagnostics.iter().any(|d| d.message.trim().is_empty() || !matches!(d.severity.as_str(), "Error" | "Warning"))
            {
                return Err(INVALID);
            }
            output["diagnostics"] = json!(diagnostics.len());
            return Ok(output);
        }
        _ => return Err(INVALID),
    }
    if report.diagnostics.is_some() {
        return Err(INVALID);
    }
    let mut rejects = Rejects {
        findings: match report.code_findings.as_deref() {
            Some(f) => f,
            None => &[],
        },
        failures: match report.gate_failures.as_deref() {
            Some(f) => f,
            None => &[],
        },
        skips: Vec::new(),
    };
    let mut lanes = Vec::with_capacity(RELEASE.len());
    let per_lane = report.per_lane.ok_or(INVALID)?;
    if per_lane.len() != RELEASE.len() {
        return Err(INVALID);
    }
    for (index, entry) in per_lane.iter().enumerate() {
        if entry.lane != RELEASE[index] {
            return Err(INVALID);
        }
        let proof = report.receipt.as_ref().map(|r| &r.lanes[index]);
        lanes.push(summarize(entry, proof, &mut rejects)?);
    }
    if !rejects.findings.is_empty() {
        return Err(INVALID);
    }
    let mut skipped = rejects.skips.into_iter();
    for failure in rejects.failures {
        if !skipped.any(|lane| failure_kind(failure, Some(lane)).is_ok()) {
            return Err(INVALID);
        }
    }
    output["per_lane"] = Value::Array(lanes);
    Ok(output)
}

#[derive(Debug, PartialEq, Eq)]
pub enum VerdictStatus {
    Success,
    Failure,
}

#[derive(Debug)]
pub struct Projected {
    pub status: VerdictStatus,
    pub summary: Value,
    pub class: Option<&'static str>,
}

/// Mirror of the owner `project`: bind a recorded stdout body to `base`/`head`
/// and an exit `code`, preserving only the failure class on startup errors.
pub fn project(base: &str, head: &str, code: i32, stdout: &[u8], stderr: &[u8]) -> Result<Projected, &'static str> {
    if base.is_empty() || head.is_empty() || code < 0 {
        return Err(INVALID);
    }
    let mut summary = match code {
        0..=2 => report_summary(code, stdout)?,
        3 | 4 => {
            let reason = String::from_utf8_lossy(stderr);
            return Err(if reason.contains("No space left on device") {
                "judge_disk_full"
            } else if reason.contains("INTEGRITY_BASE_UNUSABLE") {
                "judge_base_unusable"
            } else if reason.contains("toolchain digest probe failed") {
                "judge_toolchain"
            } else if code == 3 {
                "judge_input"
            } else {
                "judge_internal"
            });
        }
        _ => return Err(INVALID),
    };
    summary["base"] = json!(base);
    summary["commit"] = json!(head);
    summary["report_sha256"] = json!(format!("{:x}", Sha256::digest(stdout)));
    Ok(Projected {
        status: if code == 0 { VerdictStatus::Success } else { VerdictStatus::Failure },
        summary,
        class: if code != 0 { Some("judge") } else { None },
    })
}

/// Candidate binding: a recorded body is a passing candidate only when it
/// validates as exit 0 / `Pass` with every lane bound to its receipt proof.
pub fn candidate_pass(bytes: &[u8]) -> bool {
    report_summary(0, bytes).is_ok()
}

/// Run the recorded certification table. Returns `(name, passed)` for each case.
pub fn certify_recorded() -> Vec<(&'static str, bool)> {
    let base = "a".repeat(40);
    let head = "b".repeat(40);
    vec![
        ("recorded clean Pass binds", candidate_pass(&recorded::clean_pass_bytes())),
        ("recorded Reject binds", report_summary(1, &recorded::reject_bytes()).is_ok()),
        ("recorded PolicyError binds", report_summary(2, &recorded::policy_error_bytes()).is_ok()),
        ("empty body fails", report_summary(0, b"").is_err()),
        ("truncated body fails", report_summary(0, br#"{"variant":"Pass""#).is_err()),
        ("code 3 disk-full class", project(&base, &head, 3, b"", b"INTEGRITY_BASE_UNUSABLE: No space left on device").is_err()),
    ]
}
