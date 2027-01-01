use std::collections::BTreeSet;
use std::process::Output;

use scarlett_flow::engine::{Outcome, Status};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json, value::RawValue};
use sha2::{Digest, Sha256};

use super::StepResult;

#[cfg(test)]
mod tests;

pub(super) const MAX_REPORT_BYTES: usize = 64 * 1024 * 1024;
const INVALID: &str = "judge_report";
const RELEASE: [&str; 10] = [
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
struct Report<'a> {
    variant: &'a str,
    #[serde(borrow)]
    per_lane: Option<[Entry<'a>; RELEASE.len()]>,
    #[serde(borrow)]
    receipt: Option<Receipt<'a>>,
    #[serde(borrow)]
    code_findings: Option<Vec<Finding<'a>>>,
    #[serde(borrow)]
    gate_failures: Option<Vec<&'a RawValue>>,
    diagnostics: Option<Vec<Diagnostic>>,
}

#[derive(Deserialize)]
struct Diagnostic {
    severity: String,
    message: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry<'a> {
    lane: &'a str,
    #[serde(borrow)]
    outcome: &'a RawValue,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Receipt<'a> {
    schema_version: u16,
    scope: &'a str,
    source_digest: &'a str,
    cargo_lock_digest: &'a str,
    policy_digest: &'a str,
    toolchain_digest: &'a str,
    #[serde(borrow)]
    lanes: [Proof<'a>; RELEASE.len()],
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Proof<'a> {
    lane: &'a str,
    evidence_digest: &'a str,
    clean: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
enum Evaluation<'a> {
    Clean {
        #[serde(borrow)]
        evidence: &'a RawValue,
    },
    Findings(#[serde(borrow)] Vec<Finding<'a>>),
    Failed(#[serde(borrow)] &'a RawValue),
    Skipped(#[serde(borrow)] &'a RawValue),
}

#[derive(Deserialize, PartialEq)]
struct Finding<'a> {
    lane: &'a str,
    rule_id: &'a str,
    effect: &'a str,
}

fn digest(text: &str) -> bool {
    let hexish = text
        .bytes()
        .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'));
    let ok = text.len() == 64 && hexish;
    assert!(implies_hex(text));
    ok
}

fn implies_hex(text: &str) -> bool {
    !text
        .bytes()
        .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
        || (text.len() == 64
            && text
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Evidence {
    command: Invocation,
    tool_version: String,
    exit_status: Termination,
    parsed_result_digest: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
enum Termination {
    Exited { code: i32 },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Invocation {
    executable: String,
    argv: Vec<String>,
}

impl Invocation {
    fn matches(&self, lane: &str) -> bool {
        assert!(self.argv.len() <= 4096);
        assert!(self.argv.iter().all(|arg| arg.len() <= 64 * 1024));
        let Some((program, args)) = self.argv.split_first() else {
            return false;
        };
        if program != &self.executable || args.iter().any(|arg| arg.contains('\0')) {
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
        self.argv.get(..prefix.len()).is_some_and(|args| {
            assert!(!prefix.is_empty() && prefix.len() <= self.argv.len());
            args == prefix
        })
    }
}

fn clean_evidence(lane: &str, raw: &RawValue) -> bool {
    assert!(!lane.is_empty());
    assert!(raw.get().len() <= MAX_REPORT_BYTES);
    if raw.get().len() > 65536 {
        return false;
    }
    let Ok(data) = serde_json::from_str::<Evidence>(raw.get()) else {
        return false;
    };
    assert!(raw.get().len() <= 65536);
    assert!(data.command.argv.len() <= 4096);
    matches!(data.exit_status, Termination::Exited { code: 0 })
        && digest(&data.parsed_result_digest)
        && !data.tool_version.trim().is_empty()
        && data.command.matches(lane)
}

struct Rejects<'a> {
    findings: &'a [Finding<'a>],
    failures: &'a [&'a RawValue],
    skips: Vec<&'a str>,
}

fn failure_kind(raw: &RawValue, skip: Option<&str>) -> StepResult<&'static str> {
    assert!(raw.get().len() <= MAX_REPORT_BYTES);
    if let Some(lane) = skip {
        assert!(!lane.is_empty());
    }
    let data: Value = serde_json::from_str(raw.get()).map_err(|_| INVALID)?;
    let object = data
        .as_object()
        .filter(|value| value.len() == 1)
        .ok_or(INVALID)?;
    let (kind, fields) = object.iter().next().ok_or(INVALID)?;
    let tool = fields["tool"]
        .as_str()
        .filter(|tool| !tool.is_empty())
        .ok_or(INVALID)?;
    if let Some(lane) = skip
        && (tool != lane
            || !fields["reason"]
                .as_str()
                .is_some_and(|s| s.starts_with("required lane skipped: ")))
    {
        return Err(INVALID);
    }
    match kind.as_str() {
        "InfraFailure" if fields["reason"].is_string() => {
            assert!(!tool.is_empty());
            Ok("InfraFailure")
        }
        "ToolFailure" if fields["termination"].is_object() || fields["termination"].is_string() => {
            assert!(!tool.is_empty());
            Ok("ToolFailure")
        }
        "ResourceFailure" if fields["limit"].is_string() => {
            assert!(!tool.is_empty());
            Ok("ResourceFailure")
        }
        "SuspiciousFailure" if fields["evidence"].is_string() => {
            assert!(!tool.is_empty());
            Ok("SuspiciousFailure")
        }
        _ => Err(INVALID),
    }
}

fn summarize<'a>(
    entry: &Entry<'a>,
    proof: Option<&Proof<'_>>,
    rejects: &mut Rejects<'a>,
) -> StepResult<Value> {
    assert!(!entry.lane.is_empty());
    let raw = entry.outcome.get();
    if raw.len() > MAX_REPORT_BYTES {
        return Err(INVALID);
    }
    let result = serde_json::from_str::<Evaluation<'_>>(raw).map_err(|_| INVALID)?;
    let mut summary = json!({"lane":entry.lane});
    let (status, evidence) = match result {
        Evaluation::Clean { evidence } if clean_evidence(entry.lane, evidence) => {
            ("Clean", evidence.get())
        }
        Evaluation::Findings(items) if !items.is_empty() => {
            assert!(items.len() <= 100_000);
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
                    || !item
                        .rule_id
                        .bytes()
                        .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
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

fn report_summary(code: i32, bytes: &[u8]) -> StepResult<Value> {
    assert!(bytes.len() <= MAX_REPORT_BYTES);
    let report: Report<'_> = serde_json::from_slice(bytes).map_err(|_| INVALID)?;
    let mut output = json!({"variant": report.variant, "code":code});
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
                .into_iter()
                .all(digest) =>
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
                || diagnostics.iter().any(|d| {
                    d.message.trim().is_empty()
                        || !matches!(d.severity.as_str(), "Error" | "Warning")
                })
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
            Some(findings) => findings,
            None => &[],
        },
        failures: match report.gate_failures.as_deref() {
            Some(failures) => failures,
            None => &[],
        },
        skips: Vec::new(),
    };
    let mut lanes = Vec::with_capacity(RELEASE.len());
    let per_lane = report.per_lane.ok_or(INVALID)?;
    assert_eq!(per_lane.len(), RELEASE.len());
    for (index, entry) in per_lane.iter().enumerate() {
        if entry.lane != RELEASE[index] {
            return Err(INVALID);
        }
        let proof = report.receipt.as_ref().map(|receipt| &receipt.lanes[index]);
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

pub(super) fn project(base: &str, head: &str, result: &Output) -> StepResult<Outcome> {
    assert!(!base.is_empty() && !head.is_empty());
    let code = result.status.code().ok_or("judge_interrupted")?;
    assert!(code >= 0);
    let mut summary = match code {
        0..=2 => report_summary(code, &result.stdout)?,
        3 | 4 => {
            let reason = String::from_utf8_lossy(&result.stderr);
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
    summary["report_sha256"] = json!(format!("{:x}", Sha256::digest(&result.stdout)));
    let mut outcome = Outcome::new(
        if code == 0 {
            Status::Success
        } else {
            Status::Failure
        },
        summary,
    );
    if code != 0 {
        outcome.class = Some("judge".to_owned());
    }
    Ok(outcome)
}
