//! Per-bead CUE validation schema written next to the repository's beads.

use std::fs;
use std::path::PathBuf;

use anyhow::Result;
use serde_json::Value;

use crate::planner::{detect_repo_context, expand, now_timestamp, text};

fn escape_cue_string(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
        .replace('\t', "\\t")
}

fn strings(value: Option<&Value>) -> Vec<String> {
    match value {
        Some(Value::Array(list)) => list.iter().map(|item| text(Some(item))).collect(),
        _ => Vec::new(),
    }
}

fn quoted_lines(items: &[String]) -> Vec<String> {
    items
        .iter()
        .map(|item| format!("      \"{}\",", escape_cue_string(item)))
        .collect()
}

fn bead_validation_schema(bead_id: &str, task: &Value) -> String {
    let title = text(task.get("title"));
    let get = |a: &str, b: &str| strings(task.get(a).and_then(|v| v.get(b)));
    let (pre, post, inv) = (
        get("contracts", "preconditions"),
        get("contracts", "postconditions"),
        get("contracts", "invariants"),
    );
    let (happy, error) = (get("tests", "happy"), get("tests", "error"));
    let mut lines: Vec<String> = ["", "package validation", "", "import \"list\"", ""]
        .map(String::from)
        .to_vec();
    lines.push(format!("// Validation schema for bead: {bead_id}"));
    lines.push(format!("// Title: {title}"));
    lines.extend(
        [
            "//",
            "// This schema validates that implementation is complete.",
        ]
        .map(String::from),
    );
    lines.push(format!("// Use: cue vet {bead_id}.cue implementation.cue"));
    lines.extend(["", "#BeadImplementation: {"].map(String::from));
    lines.push(format!("  bead_id: \"{bead_id}\""));
    lines.push(format!("  title: \"{title}\""));
    lines.extend(
        [
            "",
            "  // Contract verification",
            "  contracts_verified: {",
            "    preconditions_checked: bool & true",
            "    postconditions_verified: bool & true",
            "    invariants_maintained: bool & true",
            "",
            "    // Specific preconditions that must be verified",
            "    precondition_checks: [",
        ]
        .map(String::from),
    );
    lines.extend(quoted_lines(&pre));
    lines.extend(
        [
            "    ]",
            "",
            "    // Specific postconditions that must be verified",
            "    postcondition_checks: [",
        ]
        .map(String::from),
    );
    lines.extend(quoted_lines(&post));
    lines.extend(
        [
            "    ]",
            "",
            "    // Specific invariants that must be maintained",
            "    invariant_checks: [",
        ]
        .map(String::from),
    );
    lines.extend(quoted_lines(&inv));
    lines.extend(
        [
            "    ]",
            "  }",
            "",
            "  // Test verification",
            "  tests_passing: {",
            "    all_tests_pass: bool & true",
            "",
        ]
        .map(String::from),
    );
    lines.push(format!(
        "    happy_path_tests: [...string] & list.MinItems({})",
        happy.len()
    ));
    lines.push(format!(
        "    error_path_tests: [...string] & list.MinItems({})",
        error.len()
    ));
    lines.extend(
        [
            "",
            "    // Note: Actual test names provided by implementer, must include all required tests",
            "",
            "    // Required happy path tests",
            "    required_happy_tests: [",
        ]
        .map(String::from),
    );
    lines.extend(quoted_lines(&happy));
    lines.extend(
        [
            "    ]",
            "",
            "    // Required error path tests",
            "    required_error_tests: [",
        ]
        .map(String::from),
    );
    lines.extend(quoted_lines(&error));
    lines.extend(
        [
            "    ]",
            "  }",
            "",
            "  // Code completion",
            "  code_complete: {",
            "    implementation_exists: string  // Path to implementation file",
            "    tests_exist: string  // Path to test file",
            "    ci_passing: bool & true",
            "    no_unwrap_calls: bool & true  // Rust/functional constraint",
            "    no_panics: bool & true  // Rust constraint",
            "  }",
            "",
            "  // Completion criteria",
            "  completion: {",
            "    all_sections_complete: bool & true",
            "    documentation_updated: bool",
            "    beads_closed: bool",
            "    timestamp: string  // ISO8601 completion timestamp",
            "  }",
            "}",
            "",
            "// Example implementation proof - create this file to validate completion:",
            "//",
            "// implementation.cue:",
            "// package validation",
            "//",
            "// implementation: #BeadImplementation & {",
            "//   contracts_verified: {",
            "//     preconditions_checked: true",
            "//     postconditions_verified: true",
            "//     invariants_maintained: true",
            "//     precondition_checks: [/* documented checks */]",
            "//     postcondition_checks: [/* documented verifications */]",
            "//     invariant_checks: [/* documented invariants */]",
            "//   }",
            "//   tests_passing: {",
            "//     all_tests_pass: true",
            "//     happy_path_tests: [\"test_version_flag_works\", \"test_version_format\", \"test_exit_code_zero\"]",
            "//     error_path_tests: [\"test_invalid_flag_errors\", \"test_no_flags_normal_behavior\"]",
            "//   }",
            "//   code_complete: {",
            "//     implementation_exists: \"src/main.rs\"",
            "//     tests_exist: \"tests/cli_test.rs\"",
            "//     ci_passing: true",
            "//     no_unwrap_calls: true",
            "//     no_panics: true",
            "//   }",
            "//   completion: {",
            "//     all_sections_complete: true",
            "//     documentation_updated: true",
            "//     beads_closed: false",
        ]
        .map(String::from),
    );
    lines.push(format!("//     timestamp: \"{}Z\"", now_timestamp()));
    lines.extend(["//   }", "// }"].map(String::from));
    lines.join("\n")
}

pub fn generate_bead_schema_file(bead_id: &str, task: &Value) -> Result<PathBuf> {
    let schema_dir = match std::env::var("BEADS_SCHEMA_DIR") {
        Ok(dir) => expand(&dir),
        Err(_) => detect_repo_context().schema_dir,
    };
    fs::create_dir_all(&schema_dir)?;
    let file = schema_dir.join(format!("{bead_id}.cue"));
    let mut handle = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&file)?;
    std::io::Write::write_all(
        &mut handle,
        bead_validation_schema(bead_id, task).as_bytes(),
    )?;
    Ok(file)
}
