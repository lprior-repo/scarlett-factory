//! Pure, deterministic Red Queen rules: crown status, fitness, escalation, plus small shell helpers.

use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::Command;

use serde_json::Value;

// ── value accessors ───────────────────────────────────────────────────────────

pub fn str_of<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or("")
}

pub fn int_of(value: &Value, key: &str) -> i64 {
    value.get(key).and_then(Value::as_i64).unwrap_or(0)
}

pub fn bool_of(value: &Value, key: &str) -> bool {
    value.get(key).and_then(Value::as_bool).unwrap_or(false)
}

pub fn list_of<'a>(value: &'a Value, key: &str) -> &'a [Value] {
    value
        .get(key)
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

/// Dimension names of a task's landscape, in insertion order.
pub fn dimensions(task: &Value) -> Vec<String> {
    task.get("landscape")
        .and_then(Value::as_object)
        .map(|map| map.keys().cloned().collect())
        .unwrap_or_default()
}

// ── rules ─────────────────────────────────────────────────────────────────────

/// CRITICAL=P0, MAJOR=P1, MINOR=P2, OBSERVATION=P3 (anything else P2).
pub fn severity_to_priority(severity: &str) -> i64 {
    match severity {
        "CRITICAL" => 0,
        "MAJOR" => 1,
        "OBSERVATION" => 3,
        _ => 2,
    }
}

/// Computed from blackboard fields only; no narrative.
pub fn crown_status(task: &Value) -> &'static str {
    let Some(results) = task.get("validation_results").filter(|v| !v.is_null()) else {
        return "UNKNOWN";
    };
    if !bool_of(results, "all_pass") {
        return "CROWN FORFEIT";
    }
    let critical = list_of(task, "done_when")
        .iter()
        .any(|check| str_of(check, "severity") == "CRITICAL");
    if critical || int_of(task, "survivors_total") != 0 {
        "CROWN CONTESTED"
    } else {
        "CROWN DEFENDED"
    }
}

pub fn round3(value: f64) -> f64 {
    (value * 1000.0).round() / 1000.0
}

#[allow(clippy::cast_precision_loss)]
pub fn fitness(tests_run: i64, survivors: i64) -> f64 {
    if tests_run > 0 {
        round3(survivors as f64 / tests_run as f64)
    } else {
        0.0
    }
}

pub fn dimension_status(fitness: f64, zero_gens: i64) -> &'static str {
    if zero_gens >= 3 {
        "EXHAUSTED"
    } else if zero_gens == 2 {
        "DORMANT"
    } else if fitness > 0.7 {
        "HEMORRHAGING"
    } else if fitness > 0.5 {
        "HIGH PRESSURE"
    } else if fitness > 0.3 {
        "CONTESTED"
    } else if fitness > 0.1 {
        "PROBING"
    } else if fitness == 0.0 {
        "COOLING"
    } else {
        "ACTIVE"
    }
}

/// Pressure rises every two generations: 1x, 1x, 1.5x, 1.5x, 2x, ...
#[allow(clippy::cast_precision_loss)]
pub fn escalation_multiplier(generation: i64) -> f64 {
    1.0 + (generation / 2) as f64 * 0.5
}

/// Three consecutive survivors in one dimension promote its severity one step.
pub fn escalate_severity(current: &str, consecutive: usize) -> String {
    if consecutive < 3 {
        return current.to_owned();
    }
    match current {
        "OBSERVATION" => "MINOR",
        "MINOR" => "MAJOR",
        "MAJOR" | "CRITICAL" => "CRITICAL",
        other => other,
    }
    .to_owned()
}

/// Share of a dimension's findings that were CRITICAL or MAJOR.
#[allow(clippy::cast_precision_loss)]
pub fn lethality(findings: &[Value], dimension: &str) -> f64 {
    let in_dimension: Vec<&Value> = findings
        .iter()
        .filter(|finding| str_of(finding, "dimension") == dimension)
        .collect();
    if in_dimension.is_empty() {
        return 0.0;
    }
    let lethal = in_dimension
        .iter()
        .filter(|finding| matches!(str_of(finding, "severity"), "CRITICAL" | "MAJOR"))
        .count();
    round3(lethal as f64 / in_dimension.len() as f64)
}

/// Anti-stagnation: dormant dimensions are probed again every fifth generation.
pub fn should_reawaken(zero_gens: i64, generation: i64) -> bool {
    zero_gens >= 2 && generation % 5 == 0
}

// ── text and shell helpers ────────────────────────────────────────────────────

/// Longest prefix of at most `max` bytes that ends on a character boundary.
pub fn truncate(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_owned();
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

/// Float as Nushell interpolates it into text: whole numbers keep a `.0`.
pub fn flt(value: f64) -> String {
    if value.fract() == 0.0 {
        format!("{value:.1}")
    } else {
        value.to_string()
    }
}

/// Left-aligned, space-padded column.
pub fn pad(text: &str, width: usize) -> String {
    format!("{text:<width$}")
}

/// Quote a path for embedding in a stored shell command, only when it needs it.
pub fn sh_quote(text: &str) -> String {
    let plain = !text.is_empty()
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_@%+=:,./-".contains(&b));
    if plain {
        text.to_owned()
    } else {
        format!("'{}'", text.replace('\'', "'\\''"))
    }
}

pub struct Run {
    pub exit: i64,
    pub stdout: String,
    pub stderr: String,
}

/// Run a command line under `bash -c`, capturing everything.
pub fn shell(command: &str) -> Run {
    match Command::new("bash").arg("-c").arg(command).output() {
        Ok(out) => Run {
            exit: i64::from(out.status.code().unwrap_or(-1)),
            stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        },
        Err(error) => Run {
            exit: 127,
            stdout: String::new(),
            stderr: format!("cannot run bash: {error}"),
        },
    }
}

/// Absolute project directory: `~` expanded, relative paths resolved against the working directory.
pub fn expand_dir(path: &str) -> String {
    let expanded = crate::planner::expand(path);
    std::path::absolute(&expanded)
        .unwrap_or(expanded)
        .to_string_lossy()
        .into_owned()
}

/// Executable named `name` on `PATH`.
pub fn which(name: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|dir| dir.join(name))
        .find(|path| {
            path.metadata()
                .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn fitness_is_rounded_ratio() {
        assert_eq!(fitness(3, 1), 0.333);
        assert_eq!(fitness(0, 5), 0.0);
        assert_eq!(fitness(2, 2), 1.0);
    }

    #[test]
    fn status_boundaries() {
        assert_eq!(dimension_status(0.9, 0), "HEMORRHAGING");
        assert_eq!(dimension_status(0.7, 0), "HIGH PRESSURE");
        assert_eq!(dimension_status(0.0, 0), "COOLING");
        assert_eq!(dimension_status(0.05, 0), "ACTIVE");
        assert_eq!(dimension_status(0.9, 2), "DORMANT");
        assert_eq!(dimension_status(0.0, 3), "EXHAUSTED");
    }

    #[test]
    fn escalation_needs_three_and_caps_at_critical() {
        assert_eq!(escalate_severity("MINOR", 2), "MINOR");
        assert_eq!(escalate_severity("MINOR", 3), "MAJOR");
        assert_eq!(escalate_severity("CRITICAL", 3), "CRITICAL");
        assert_eq!(escalation_multiplier(5), 2.0);
        assert_eq!(escalation_multiplier(3), 1.5);
    }

    #[test]
    fn crown_follows_validation_and_critical_lineage() {
        let task = json!({"validation_results": null, "done_when": [], "survivors_total": 0});
        assert_eq!(crown_status(&task), "UNKNOWN");
        let task = json!({"validation_results": {"all_pass": false}, "done_when": [], "survivors_total": 0});
        assert_eq!(crown_status(&task), "CROWN FORFEIT");
        let task = json!({"validation_results": {"all_pass": true}, "done_when": [{"severity": "CRITICAL"}], "survivors_total": 0});
        assert_eq!(crown_status(&task), "CROWN CONTESTED");
        let task = json!({"validation_results": {"all_pass": true}, "done_when": [], "survivors_total": 0});
        assert_eq!(crown_status(&task), "CROWN DEFENDED");
    }

    #[test]
    fn quoting_and_truncation_respect_boundaries() {
        assert_eq!(sh_quote("/tmp/a-b"), "/tmp/a-b");
        assert_eq!(sh_quote("/tmp/a b"), "'/tmp/a b'");
        assert_eq!(truncate("héllo", 2), "h");
        assert_eq!(truncate("abc", 10), "abc");
    }
}
