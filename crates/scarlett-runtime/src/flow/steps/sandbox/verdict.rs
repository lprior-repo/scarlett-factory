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
    text.len() == 64
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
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
        if self.argv.len() > 4096 || self.argv.iter().any(|arg| arg.len() > 64 * 1024) {
            return false;
        }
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
        if matches!(lane, "Fmt" | "Compile") {
            self.argv == prefix
        } else {
            self.argv
                .get(..prefix.len())
                .is_some_and(|args| args == prefix)
        }
    }
}

fn clean_evidence(lane: &str, raw: &RawValue) -> bool {
    if lane.is_empty() || raw.get().len() > MAX_REPORT_BYTES || raw.get().len() > 65536 {
        return false;
    }
    let Ok(data) = serde_json::from_str::<Evidence>(raw.get()) else {
        return false;
    };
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

fn field<'a>(fields: &'a Value, key: &str) -> Option<&'a Value> {
    fields.get(key)
}

fn field_is_string(fields: &Value, key: &str) -> bool {
    fields.get(key).is_some_and(Value::is_string)
}

fn failure_kind(raw: &RawValue, skip: Option<&str>) -> StepResult<&'static str> {
    if raw.get().len() > MAX_REPORT_BYTES || skip.is_some_and(|lane| lane.is_empty()) {
        return Err(INVALID);
    }
    let data: Value = serde_json::from_str(raw.get()).map_err(|_| INVALID)?;
    let object = data
        .as_object()
        .filter(|value| value.len() == 1)
        .ok_or(INVALID)?;
    let (kind, fields) = object.iter().next().ok_or(INVALID)?;
    let tool = field(fields, "tool")
        .and_then(Value::as_str)
        .filter(|tool| !tool.is_empty())
        .ok_or(INVALID)?;
    if let Some(lane) = skip
        && (tool != lane
            || !field(fields, "reason")
                .and_then(Value::as_str)
                .is_some_and(|s| s.starts_with("required lane skipped: ")))
    {
        return Err(INVALID);
    }
    match kind.as_str() {
        "InfraFailure" if field_is_string(fields, "reason") => Ok("InfraFailure"),
        "ToolFailure"
            if field(fields, "termination")
                .is_some_and(|value| value.is_object() || value.is_string()) =>
        {
            Ok("ToolFailure")
        }
        "ResourceFailure" if field_is_string(fields, "limit") => Ok("ResourceFailure"),
        "SuspiciousFailure" if field_is_string(fields, "evidence") => Ok("SuspiciousFailure"),
        _ => Err(INVALID),
    }
}

fn valid_rule_id(rule_id: &str) -> bool {
    rule_id.len() <= 96
        && rule_id.contains('_')
        && rule_id
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
}

fn findings_summary<'a>(
    entry: &Entry<'a>,
    items: &[Finding<'a>],
    rejects: &mut Rejects<'a>,
) -> StepResult<Value> {
    if items.len() > 100_000 {
        return Err(INVALID);
    }
    let mut rules = BTreeSet::new();
    let mut rejected = 0usize;
    for item in items {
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
        if !valid_rule_id(item.rule_id) {
            return Err(INVALID);
        }
        if rules.len() < 12 {
            rules.insert(item.rule_id);
        }
    }
    Ok(json!({
        "lane": entry.lane,
        "findings": items.len(),
        "rejecting": rejected,
        "sample_rules": rules,
        "outcome": "Findings",
    }))
}

fn skippable(reason: &RawValue) -> bool {
    matches!(
        reason.get(),
        "\"PriorCompilationFailure\""
            | "\"NotSelectedByScope\""
            | "\"NotApplicable\""
            | "\"PolicyDisabled\""
    ) || reason.get().starts_with("{\"ToolUnavailable\":")
}

fn summarize<'a>(
    entry: &Entry<'a>,
    proof: Option<&Proof<'_>>,
    rejects: &mut Rejects<'a>,
) -> StepResult<Value> {
    if entry.lane.is_empty() {
        return Err(INVALID);
    }
    let raw = entry.outcome.get();
    if raw.len() > MAX_REPORT_BYTES {
        return Err(INVALID);
    }
    let result = serde_json::from_str::<Evaluation<'_>>(raw).map_err(|_| INVALID)?;
    let (evidence, summary) = match result {
        Evaluation::Clean { evidence } if clean_evidence(entry.lane, evidence) => (
            evidence.get(),
            json!({"lane": entry.lane, "outcome": "Clean"}),
        ),
        Evaluation::Findings(items) if !items.is_empty() => {
            (raw, findings_summary(entry, &items, rejects)?)
        }
        Evaluation::Failed(failure) if proof.is_none() => {
            let (expected, rest) = rejects.failures.split_first().ok_or(INVALID)?;
            if expected.get() != failure.get() {
                return Err(INVALID);
            }
            rejects.failures = rest;
            let kind = failure_kind(failure, None)?;
            (
                raw,
                json!({"lane": entry.lane, "failure": kind, "outcome": "Failed"}),
            )
        }
        Evaluation::Skipped(reason) if proof.is_none() => {
            if !skippable(reason) {
                return Err(INVALID);
            }
            rejects.skips.push(entry.lane);
            (raw, json!({"lane": entry.lane, "outcome": "Skipped"}))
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
    Ok(summary)
}

fn pass_summary(code: i32, variant: &str, receipt: &Receipt<'_>) -> StepResult<Value> {
    if receipt.scope != "Release"
        || receipt.schema_version != 1
        || ![
            receipt.source_digest,
            receipt.cargo_lock_digest,
            receipt.policy_digest,
            receipt.toolchain_digest,
        ]
        .into_iter()
        .all(digest)
    {
        return Err(INVALID);
    }
    Ok(json!({"variant": variant, "code": code, "receipt": receipt}))
}

fn reject_summary(code: i32, variant: &str, report: &Report<'_>) -> StepResult<Value> {
    let count = report.code_findings.as_ref().ok_or(INVALID)?.len();
    let failures = report.gate_failures.as_ref().ok_or(INVALID)?.len();
    if count == 0 && failures == 0 {
        return Err(INVALID);
    }
    Ok(json!({
        "variant": variant,
        "code": code,
        "code_findings": count,
        "gate_failures": failures,
    }))
}

fn policy_summary(code: i32, variant: &str, report: &Report<'_>) -> StepResult<Value> {
    let diagnostics = report.diagnostics.as_ref().ok_or(INVALID)?;
    if diagnostics.is_empty()
        || diagnostics.iter().any(|d| {
            d.message.trim().is_empty() || !matches!(d.severity.as_str(), "Error" | "Warning")
        })
    {
        return Err(INVALID);
    }
    Ok(json!({"variant": variant, "code": code, "diagnostics": diagnostics.len()}))
}

fn lane_summaries<'a>(report: &Report<'a>, rejects: &mut Rejects<'a>) -> StepResult<Vec<Value>> {
    let per_lane = report.per_lane.as_ref().ok_or(INVALID)?;
    if per_lane.len() != RELEASE.len() {
        return Err(INVALID);
    }
    let mut lanes = Vec::with_capacity(RELEASE.len());
    for (index, (lane, entry)) in RELEASE.iter().zip(per_lane.iter()).enumerate() {
        if entry.lane != *lane {
            return Err(INVALID);
        }
        let proof = match report
            .receipt
            .as_ref()
            .map(|receipt| receipt.lanes.get(index))
        {
            Some(Some(proof)) => Some(proof),
            Some(None) => return Err(INVALID),
            None => None,
        };
        lanes.push(summarize(entry, proof, rejects)?);
    }
    Ok(lanes)
}

fn failures_explained(rejects: &Rejects<'_>) -> bool {
    let mut skipped = rejects.skips.iter().copied();
    rejects
        .failures
        .iter()
        .all(|failure| skipped.any(|lane| failure_kind(failure, Some(lane)).is_ok()))
}

fn extend_object(
    output: Value,
    entries: impl IntoIterator<Item = (&'static str, Value)>,
) -> StepResult<Value> {
    match output {
        Value::Object(mut fields) => {
            for (key, value) in entries {
                fields.insert(String::from(key), value);
            }
            Ok(Value::Object(fields))
        }
        _ => Err(INVALID),
    }
}

fn report_summary(code: i32, bytes: &[u8]) -> StepResult<Value> {
    if bytes.len() > MAX_REPORT_BYTES {
        return Err(INVALID);
    }
    let report: Report<'_> = serde_json::from_slice(bytes).map_err(|_| INVALID)?;
    let variant = report.variant;
    let output = match (code, variant, &report.receipt) {
        (0, "Pass", Some(receipt))
            if report.code_findings.is_none() && report.gate_failures.is_none() =>
        {
            pass_summary(code, variant, receipt)?
        }
        (1, "Reject", None) => reject_summary(code, variant, &report)?,
        (2, "PolicyError", None)
            if report.per_lane.is_none()
                && report.code_findings.is_none()
                && report.gate_failures.is_none() =>
        {
            return policy_summary(code, variant, &report);
        }
        _ => return Err(INVALID),
    };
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
    let lanes = lane_summaries(&report, &mut rejects)?;
    if !rejects.findings.is_empty() || !failures_explained(&rejects) {
        return Err(INVALID);
    }
    extend_object(output, [("per_lane", Value::Array(lanes))])
}

pub(super) fn project(base: &str, head: &str, result: &Output) -> StepResult<Outcome> {
    if base.is_empty() || head.is_empty() {
        return Err(INVALID);
    }
    let code = result.status.code().ok_or("judge_interrupted")?;
    if code < 0 {
        return Err(INVALID);
    }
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
    let summary = extend_object(
        summary,
        [
            ("base", json!(base)),
            ("commit", json!(head)),
            (
                "report_sha256",
                json!(format!("{:x}", Sha256::digest(&result.stdout))),
            ),
        ],
    )?;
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
