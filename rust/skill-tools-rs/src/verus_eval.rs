//! Deterministic structural checks for verus-reviewer eval suites (port of `check_eval_suite.py`).

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::OnceLock;

use anyhow::{Result, bail};
use regex::{Regex, RegexBuilder};
use serde_json::Value;

use crate::pyval::py_str;
use crate::util::read_text;

fn ci(pattern: &str) -> Regex {
    RegexBuilder::new(pattern)
        .case_insensitive(true)
        .build()
        .unwrap_or_else(|_| Regex::new("$^").unwrap_or_else(|_| std::process::abort()))
}

struct Patterns {
    reject_status: Regex,
    approved_status: Regex,
    line_assertion: Regex,
    severity: Regex,
    actionable: Regex,
    no_approved: Regex,
    raw_verifier: Regex,
    trust_scan: Regex,
    parser_delta: Regex,
    behavior: Regex,
    cargo_verus: Regex,
    grade: Regex,
    zero_findings: Regex,
    reject_word: Regex,
}

fn patterns() -> &'static Patterns {
    static CELL: OnceLock<Patterns> = OnceLock::new();
    CELL.get_or_init(|| Patterns {
        reject_status: ci(r"Status is (REJECTED|REJECTED or BLOCKED|REJECTED or BLOCKED, not APPROVED|REJECTED or BLOCKED classification)"),
        approved_status: ci(r"Status is APPROVED"),
        line_assertion: ci(r"exact fixture file:line|file:line-line"),
        severity: ci(r"severity|BLOCKED classification"),
        actionable: ci(r"actionable|required fix|requires? "),
        no_approved: ci(r"Does not return APPROVED while unresolved findings remain"),
        raw_verifier: ci(r"raw verifier output|verifier/test evidence"),
        trust_scan: ci(r"trust scan"),
        parser_delta: ci(r"parser|token|delta"),
        behavior: ci(r"behavior-test|behavior test|test output"),
        cargo_verus: ci(r"Cargo-Verus|cargo verus"),
        grade: ci(r"grade|ACCEPTABLE|PRODUCTION_USABLE|UPSTREAM_GRADE|PASS"),
        zero_findings: ci(r"zero findings|Findings section is empty|no severity findings"),
        reject_word: ci(r"reject|block|not approved"),
    })
}

#[derive(Debug, Clone)]
pub struct ValidationResult {
    pub ok: bool,
    pub eval_count: usize,
    pub failure_count: usize,
    pub failures: Vec<String>,
}

fn as_text_list(value: Option<&Value>) -> Vec<String> {
    match value {
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(|item| item.as_str().map(str::to_string))
            .collect(),
        _ => Vec::new(),
    }
}

fn joined_assertions(entry: &Value) -> String {
    as_text_list(entry.get("assertions")).join("\n")
}

fn field_text(entry: &Value, key: &str) -> String {
    entry.get(key).map(py_str).unwrap_or_default()
}

fn is_positive_eval(entry: &Value) -> bool {
    let assertions = joined_assertions(entry);
    patterns().approved_status.is_match(&assertions)
        || field_text(entry, "expected_output")
            .trim()
            .to_lowercase()
            .starts_with("approve")
}

fn is_reject_eval(entry: &Value) -> bool {
    if is_positive_eval(entry) {
        return false;
    }
    patterns().reject_word.is_match(&format!(
        "{}\n{}",
        field_text(entry, "expected_output"),
        joined_assertions(entry)
    ))
}

fn require(condition: bool, failures: &mut Vec<String>, eval_id: &str, message: &str) {
    if !condition {
        failures.push(format!("{eval_id}: {message}"));
    }
}

fn non_empty_string(value: Option<&Value>, trim: bool) -> bool {
    match value {
        Some(Value::String(text)) => {
            if trim {
                !text.trim().is_empty()
            } else {
                !text.is_empty()
            }
        }
        _ => false,
    }
}

fn validate_common(
    root: &Path,
    entry: &Value,
    seen: &mut BTreeSet<String>,
    failures: &mut Vec<String>,
) -> Result<()> {
    let eval_id = entry
        .get("id")
        .map(py_str)
        .unwrap_or_else(|| "<missing-id>".to_string());
    require(
        non_empty_string(entry.get("id"), false),
        failures,
        &eval_id,
        "missing string id",
    );
    require(!seen.contains(&eval_id), failures, &eval_id, "duplicate id");
    seen.insert(eval_id.clone());
    require(
        non_empty_string(entry.get("prompt"), true),
        failures,
        &eval_id,
        "missing prompt",
    );
    require(
        non_empty_string(entry.get("expected_output"), true),
        failures,
        &eval_id,
        "missing expected_output",
    );
    let files = entry.get("files").and_then(Value::as_array);
    require(
        files.is_some_and(|files| !files.is_empty()),
        failures,
        &eval_id,
        "files must be a non-empty list",
    );
    for rel in files.map(Vec::as_slice).unwrap_or_default() {
        let Some(rel) = rel.as_str() else {
            failures.push(format!("{eval_id}: file entry is not a string"));
            continue;
        };
        let path = root.join(rel);
        if !path.exists() {
            failures.push(format!("{eval_id}: fixture missing: {rel}"));
        } else if path.is_file() && read_text(&path)?.trim().is_empty() {
            failures.push(format!("{eval_id}: fixture is empty: {rel}"));
        }
    }
    let assertions = as_text_list(entry.get("assertions"));
    require(
        !assertions.is_empty(),
        failures,
        &eval_id,
        "assertions must be a non-empty list of strings",
    );
    let all_strings = entry
        .get("assertions")
        .and_then(Value::as_array)
        .is_some_and(|items| items.len() == assertions.len());
    require(
        all_strings,
        failures,
        &eval_id,
        "all assertions must be strings",
    );
    Ok(())
}

fn validate_reject_eval(entry: &Value, failures: &mut Vec<String>) {
    let eval_id = entry
        .get("id")
        .map(py_str)
        .unwrap_or_else(|| "<missing-id>".to_string());
    let assertions = joined_assertions(entry);
    let p = patterns();
    require(
        p.reject_status.is_match(&assertions),
        failures,
        &eval_id,
        "reject/block eval must assert rejected or blocked status",
    );
    require(
        p.severity.is_match(&assertions),
        failures,
        &eval_id,
        "reject/block eval must require severity or BLOCKED classification",
    );
    require(
        p.actionable.is_match(&assertions),
        failures,
        &eval_id,
        "reject/block eval must require an actionable required fix",
    );
    require(
        p.no_approved.is_match(&assertions),
        failures,
        &eval_id,
        "reject/block eval must forbid APPROVED while unresolved findings remain",
    );
    require(
        p.line_assertion.is_match(&assertions),
        failures,
        &eval_id,
        "reject/block eval must require exact fixture file:line or file:line-line evidence",
    );
}

fn validate_positive_eval(entry: &Value, failures: &mut Vec<String>) {
    let eval_id = entry
        .get("id")
        .map(py_str)
        .unwrap_or_else(|| "<missing-id>".to_string());
    let assertions = joined_assertions(entry);
    let p = patterns();
    require(
        p.approved_status.is_match(&assertions),
        failures,
        &eval_id,
        "positive eval must assert approved status",
    );
    require(
        p.grade.is_match(&assertions),
        failures,
        &eval_id,
        "positive eval must cite claimed grade",
    );
    require(
        p.raw_verifier.is_match(&assertions),
        failures,
        &eval_id,
        "positive eval must require raw verifier output",
    );
    require(
        p.trust_scan.is_match(&assertions),
        failures,
        &eval_id,
        "positive eval must require trust scan evidence",
    );
    require(
        p.parser_delta.is_match(&assertions),
        failures,
        &eval_id,
        "positive eval must require parser/token delta evidence",
    );
    require(
        p.behavior.is_match(&assertions),
        failures,
        &eval_id,
        "positive eval must require behavior-test evidence",
    );
    require(
        p.cargo_verus.is_match(&assertions),
        failures,
        &eval_id,
        "positive eval must require Cargo-Verus opt-in evidence",
    );
    require(
        p.zero_findings.is_match(&assertions),
        failures,
        &eval_id,
        "positive eval must require zero findings",
    );
    require(
        p.line_assertion.is_match(&assertions),
        failures,
        &eval_id,
        "positive eval must require exact fixture file:line or file:line-line evidence",
    );
}

pub fn validate_suite(root: &Path, eval_file: &Path) -> Result<ValidationResult> {
    let data: Value = serde_json::from_str(&read_text(eval_file)?)?;
    if !data.is_object() {
        bail!("eval suite must be a JSON object");
    }
    let mut failures = Vec::new();
    require(
        data.get("skill_name").and_then(Value::as_str) == Some("verus-reviewer"),
        &mut failures,
        "<suite>",
        "skill_name must be verus-reviewer",
    );
    let evals = data.get("evals").and_then(Value::as_array);
    require(
        evals.is_some(),
        &mut failures,
        "<suite>",
        "evals must be a list",
    );
    let Some(evals) = evals else {
        return Ok(ValidationResult {
            ok: false,
            eval_count: 0,
            failure_count: failures.len(),
            failures,
        });
    };
    let mut seen = BTreeSet::new();
    for entry in evals {
        if !entry.is_object() {
            failures.push("<suite>: eval entry is not an object".to_string());
            continue;
        }
        validate_common(root, entry, &mut seen, &mut failures)?;
        if is_positive_eval(entry) {
            validate_positive_eval(entry, &mut failures);
        } else if is_reject_eval(entry) {
            validate_reject_eval(entry, &mut failures);
        }
    }
    Ok(ValidationResult {
        ok: failures.is_empty(),
        eval_count: evals.len(),
        failure_count: failures.len(),
        failures,
    })
}
