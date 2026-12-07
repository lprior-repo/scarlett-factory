//! Aggregate grading artifacts into benchmark JSON and Markdown (port of `aggregate_benchmark.py`).

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::Result;
use serde_json::{Value, json};
use walkdir::WalkDir;

use crate::pyval::to_float;
use crate::util::{expand_user, get, read_json, resolve};

const PREFERRED_CONFIG_ORDER: [&str; 5] = [
    "with_skill",
    "new_skill",
    "without_skill",
    "old_skill",
    "baseline",
];

pub fn mean(values: &[f64]) -> Option<f64> {
    if values.is_empty() {
        None
    } else {
        Some(values.iter().sum::<f64>() / values.len() as f64)
    }
}

/// Population standard deviation (0.0 for a single value).
pub fn stddev(values: &[f64]) -> Option<f64> {
    if values.len() < 2 {
        return if values.is_empty() { None } else { Some(0.0) };
    }
    let m = values.iter().sum::<f64>() / values.len() as f64;
    Some((values.iter().map(|value| (value - m).powi(2)).sum::<f64>() / values.len() as f64).sqrt())
}

fn stat(values: &[f64]) -> Value {
    match mean(values) {
        None => Value::Null,
        Some(m) => json!({"mean": m, "stddev": stddev(values), "n": values.len()}),
    }
}

fn find_eval_metadata(run_dir: &Path, stop: &Path) -> Value {
    let stop_parent = stop.parent();
    for parent in run_dir.ancestors() {
        if Some(parent) == stop_parent {
            break;
        }
        let candidate = parent.join("eval_metadata.json");
        if candidate.exists() {
            return read_json(&candidate).unwrap_or_else(|_| json!({}));
        }
    }
    json!({})
}

fn dir_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn detect_configuration(grading_path: &Path) -> String {
    let run_dir = grading_path.parent().unwrap_or(Path::new(""));
    let parent_name = run_dir.parent().map(dir_name).unwrap_or_default();
    if dir_name(run_dir).starts_with("run-") && !parent_name.is_empty() {
        parent_name
    } else {
        dir_name(run_dir)
    }
}

fn read_optional(path: &Path) -> Result<Value> {
    if path.exists() {
        read_json(path)
    } else {
        Ok(json!({}))
    }
}

fn collect_runs(workspace: &Path) -> Result<Vec<Value>> {
    let mut gradings: Vec<PathBuf> = WalkDir::new(workspace)
        .into_iter()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name() == "grading.json")
        .map(walkdir::DirEntry::into_path)
        .collect();
    gradings.sort();
    let mut runs = Vec::new();
    for grading_path in gradings {
        let run_dir = grading_path.parent().unwrap_or(Path::new("")).to_path_buf();
        let grading = match read_json(&grading_path) {
            Ok(grading) => grading,
            Err(error) => {
                runs.push(json!({
                    "run_dir": run_dir.to_string_lossy(),
                    "configuration": detect_configuration(&grading_path),
                    "result": {"errors": 1, "error": error.to_string()},
                }));
                continue;
            }
        };
        let metadata = find_eval_metadata(&run_dir, workspace);
        let timing = read_optional(&run_dir.join("timing.json"))?;
        let runner = read_optional(&run_dir.join("runner_result.json"))?;
        let summary = get(&grading, "summary");
        let or_zero = |key: &str| summary.get(key).cloned().unwrap_or_else(|| json!(0));
        let exit_failed = match get(&runner, "exit_code") {
            Value::Null => false,
            other => to_float(other) != Some(0.0),
        };
        let name = dir_name(&run_dir);
        runs.push(json!({
            "eval_id": get(&metadata, "eval_id"),
            "eval_name": get(&metadata, "eval_name"),
            "configuration": detect_configuration(&grading_path),
            "run_number": name.strip_prefix("run-").map(Value::from).unwrap_or(Value::Null),
            "run_dir": run_dir.to_string_lossy(),
            "result": {
                "passed": or_zero("passed"),
                "failed": or_zero("failed"),
                "total": or_zero("total"),
                "pass_rate": get(summary, "pass_rate"),
                "time_seconds": get(&timing, "duration_seconds"),
                "tokens": get(&timing, "tokens"),
                "errors": u8::from(exit_failed),
            },
            "expectations": grading.get("expectations").cloned().unwrap_or_else(|| json!([])),
        }));
    }
    Ok(runs)
}

fn ordered_configs(configs: &BTreeSet<String>) -> Vec<String> {
    let mut ordered: Vec<String> = PREFERRED_CONFIG_ORDER
        .iter()
        .filter(|config| configs.contains(**config))
        .map(|config| config.to_string())
        .collect();
    ordered.extend(
        configs
            .iter()
            .filter(|config| !PREFERRED_CONFIG_ORDER.contains(&config.as_str()))
            .cloned(),
    );
    ordered
}

fn metric(runs: &[&Value], key: &str) -> Vec<f64> {
    runs.iter()
        .filter_map(|run| run.get("result").and_then(|result| result.get(key)))
        .filter_map(to_float)
        .collect()
}

pub fn aggregate(workspace: &Path) -> Result<Value> {
    let root = resolve(&expand_user(workspace));
    let runs = collect_runs(&root)?;
    let config_set: BTreeSet<String> = runs
        .iter()
        .filter_map(|run| run["configuration"].as_str().map(str::to_string))
        .collect();
    let configs = ordered_configs(&config_set);
    let mut grouped: BTreeMap<&str, Vec<&Value>> = BTreeMap::new();
    for run in &runs {
        grouped
            .entry(run["configuration"].as_str().unwrap_or(""))
            .or_default()
            .push(run);
    }

    let mut run_summary = serde_json::Map::new();
    for config in &configs {
        let config_runs = grouped.get(config.as_str()).cloned().unwrap_or_default();
        let errors: i64 = config_runs
            .iter()
            .filter_map(|run| run.get("result").and_then(|result| result.get("errors")))
            .filter_map(to_float)
            .map(|value| value as i64)
            .sum();
        run_summary.insert(
            config.clone(),
            json!({
                "runs": config_runs.len(),
                "pass_rate": stat(&metric(&config_runs, "pass_rate")),
                "time_seconds": stat(&metric(&config_runs, "time_seconds")),
                "tokens": stat(&metric(&config_runs, "tokens")),
                "errors": errors,
            }),
        );
    }
    if configs.len() >= 2 {
        let mut delta = serde_json::Map::new();
        for key in ["pass_rate", "time_seconds", "tokens"] {
            let left = run_summary[&configs[0]][key]["mean"].as_f64();
            let right = run_summary[&configs[1]][key]["mean"].as_f64();
            if let (Some(left), Some(right)) = (left, right) {
                delta.insert(key.to_string(), json!(left - right));
            }
        }
        run_summary.insert("delta".to_string(), Value::Object(delta));
    }
    Ok(json!({
        "metadata": {"workspace": root.to_string_lossy(), "configurations": configs},
        "run_summary": run_summary,
        "runs": runs,
        "notes": [],
    }))
}

fn fmt_stat(value: &Value, percent: bool) -> String {
    let Some(m) = value.get("mean").and_then(Value::as_f64) else {
        return "n/a".to_string();
    };
    let multiplier = if percent { 100.0 } else { 1.0 };
    let suffix = if percent { "%" } else { "" };
    let s = value.get("stddev").and_then(Value::as_f64).unwrap_or(0.0) * multiplier;
    format!(
        "{:.1}{suffix} +/- {s:.1}{suffix} (n={})",
        m * multiplier,
        value["n"]
    )
}

pub fn render_markdown(data: &Value) -> String {
    let mut lines = vec!["# Benchmark".to_string(), String::new()];
    let summary = get(data, "run_summary");
    let configs: Vec<&str> = get(get(data, "metadata"), "configurations")
        .as_array()
        .map(|items| items.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    lines.push("| Configuration | Runs | Pass rate | Time | Tokens | Errors |".to_string());
    lines.push("| --- | ---: | ---: | ---: | ---: | ---: |".to_string());
    for config in configs {
        let row = get(summary, config);
        let count = |key: &str| {
            row.get(key)
                .map(crate::pyval::py_str)
                .unwrap_or_else(|| "0".to_string())
        };
        lines.push(format!(
            "| {} |",
            [
                config.to_string(),
                count("runs"),
                fmt_stat(get(row, "pass_rate"), true),
                fmt_stat(get(row, "time_seconds"), false),
                fmt_stat(get(row, "tokens"), false),
                count("errors"),
            ]
            .join(" | ")
        ));
    }
    if let Some(delta) = summary
        .get("delta")
        .and_then(Value::as_object)
        .filter(|delta| !delta.is_empty())
    {
        lines.extend([String::new(), "## Delta".to_string(), String::new()]);
        for (key, value) in delta {
            let number = value.as_f64().unwrap_or(0.0);
            let (rendered, suffix) = if key == "pass_rate" {
                (number * 100.0, " percentage points")
            } else {
                (number, "")
            };
            lines.push(format!("- {key}: {rendered:.3}{suffix}"));
        }
    }
    lines.push(String::new());
    lines.join("\n")
}
