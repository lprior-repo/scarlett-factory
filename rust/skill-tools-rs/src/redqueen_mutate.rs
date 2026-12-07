//! Mutation testing: run cargo-mutants and record every uncaught mutant as a survivor.

use std::fs;
use std::path::Path;

use anyhow::{Result, bail};
use serde_json::Value;

use crate::redqueen::{RULE, file_bead};
use crate::redqueen_board::{
    Survivor, read_task, record_discard, record_survivor, require_active_generation, update_task,
};
use crate::redqueen_logic::{expand_dir, sh_quote, shell, truncate};

const DIMENSION: &str = "mutation";

/// Public API (lib.rs / mod.rs) mutants are always CRITICAL.
pub fn mutant_severity(base: &str, file_path: &str) -> String {
    if file_path.ends_with("lib.rs") || file_path.ends_with("mod.rs") {
        "CRITICAL".to_owned()
    } else {
        base.to_owned()
    }
}

struct Outcome {
    summary: String,
    file: String,
    function: String,
    description: String,
}

/// cargo-mutants nests the mutant under `scenario.Mutant`; older/simplified files keep it at the top level.
fn parse_outcome(outcome: &Value) -> Outcome {
    let mutant = outcome
        .get("scenario")
        .and_then(|scenario| scenario.get("Mutant"));
    let pick = |key: &str| {
        outcome
            .get(key)
            .or_else(|| mutant.and_then(|m| m.get(key)))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned()
    };
    let file = pick("file");
    let function = outcome
        .get("function")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .or_else(|| {
            mutant
                .and_then(|m| m.get("function"))
                .and_then(|f| f.get("function_name"))
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .unwrap_or_default();
    let description = match outcome.get("scenario") {
        Some(Value::String(text)) => text.clone(),
        Some(scenario) => mutant
            .and_then(|m| m.get("name"))
            .and_then(Value::as_str)
            .map_or_else(|| scenario.to_string(), str::to_owned),
        None => format!("{file}:{function}"),
    };
    Outcome {
        summary: pick("summary"),
        file,
        function,
        description,
    }
}

pub fn mutate(
    task_id: &str,
    project_dir: &str,
    file: &str,
    function: &str,
    timeout: i64,
    severity: &str,
) -> Result<()> {
    require_active_generation(&read_task(task_id)?, "mutate")?;
    let dir = expand_dir(project_dir);
    if !Path::new(&dir).join("Cargo.toml").exists() {
        bail!("GATE BLOCKED mutate: no Cargo.toml in {dir} — mutation testing requires Rust");
    }
    let quoted = sh_quote(&dir);
    let mut command = format!("cd {quoted} && cargo mutants --timeout {timeout}");
    if !file.is_empty() {
        command = format!("{command} -f {}", sh_quote(file));
    }
    if !function.is_empty() {
        command = format!("{command} --re {}", sh_quote(function));
    }
    println!("MUTATION TESTING: {command}");
    println!("{RULE}");
    let result = shell(&command);
    println!("cargo-mutants exit code: {}", result.exit);

    let outcomes_path = Path::new(&dir).join("mutants.out/outcomes.json");
    let Ok(raw) = fs::read_to_string(&outcomes_path) else {
        println!("WARNING: No outcomes.json found — cargo-mutants may have failed");
        println!("stderr: {}", truncate(&result.stderr, 500));
        return Ok(());
    };
    let parsed: Value = serde_json::from_str(&raw)?;
    let outcomes: Vec<Outcome> = parsed
        .get("outcomes")
        .and_then(Value::as_array)
        .map(|list| list.iter().map(parse_outcome).collect())
        .unwrap_or_default();

    let (mut caught, mut missed, mut timed_out, mut unviable) = (0, 0, 0, 0);
    for outcome in &outcomes {
        match outcome.summary.to_ascii_lowercase().as_str() {
            "missedmutant" | "missed" => {
                missed += 1;
                record_missed(task_id, &quoted, outcome, severity)?;
            }
            "caughtmutant" | "caught" => {
                caught += 1;
                update_task(task_id, |task| Ok(record_discard(task, DIMENSION)))?;
            }
            "timeout" => timed_out += 1,
            "unviable" => unviable += 1,
            _ => {}
        }
    }
    println!();
    println!(
        "MUTATION RESULTS: {caught} caught, {missed} missed, {timed_out} timeout, {unviable} unviable"
    );
    if missed > 0 {
        println!("  {missed} uncaught mutants recorded as survivors");
    } else {
        println!("  All mutants caught — mutation score 100%");
    }
    Ok(())
}

fn record_missed(task_id: &str, quoted_dir: &str, outcome: &Outcome, base: &str) -> Result<()> {
    let severity = mutant_severity(base, &outcome.file);
    let check = format!(
        "cd {quoted_dir} && cargo mutants -f {} --re {}",
        sh_quote(&outcome.file),
        sh_quote(&outcome.function)
    );
    let title = format!("Uncaught mutant: {}", outcome.description);
    let stderr = format!("Mutant survived: {}", outcome.description);
    let finding_id = update_task(task_id, |task| {
        record_survivor(
            task,
            &Survivor {
                dimension: DIMENSION,
                severity: &severity,
                title: &title,
                cmd: &check,
                expect_exit: 0,
                actual_exit: 1,
                stdout: "",
                stderr: &stderr,
            },
        )
    })?;
    println!(
        "  [{finding_id}] {severity} MISSED: {}",
        outcome.description
    );
    file_bead(task_id, &finding_id, &severity, &title, "  ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn nested_cargo_mutants_scenarios_are_understood() {
        let outcome = parse_outcome(&json!({
            "scenario": {"Mutant": {"name": "replace f -> i32 with 0", "file": "src/lib.rs",
                                     "function": {"function_name": "f"}}},
            "summary": "MissedMutant"
        }));
        assert_eq!(outcome.file, "src/lib.rs");
        assert_eq!(outcome.function, "f");
        assert_eq!(outcome.description, "replace f -> i32 with 0");
        assert_eq!(mutant_severity("MAJOR", &outcome.file), "CRITICAL");
        assert_eq!(mutant_severity("MAJOR", "src/a.rs"), "MAJOR");
    }

    #[test]
    fn flat_outcomes_still_parse() {
        let outcome = parse_outcome(&json!({"summary": "caught", "file": "a.rs", "function": "g"}));
        assert_eq!(outcome.description, "a.rs:g");
    }
}
