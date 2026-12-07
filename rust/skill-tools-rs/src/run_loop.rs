//! Optimize a skill description against trigger evals (port of `run_loop.py`).

use std::path::{Path, PathBuf};

use anyhow::{Result, bail};
use serde_json::{Value, json};

use crate::improve::propose_description;
use crate::pyval::py_str;
use crate::report::write_report;
use crate::run_eval::{RunEvalArgs, run_evals};
use crate::util::{
    Skill, copy_skill_tree, expand_user, get, load_eval_file, parse_skill_md, read_json, resolve,
    update_frontmatter_field, write_json,
};

pub struct LoopArgs {
    pub skill_path: PathBuf,
    pub evals: PathBuf,
    pub workspace: Option<PathBuf>,
    pub iterations: u32,
    pub train_ratio: f64,
    pub command_template: Option<String>,
    pub improver_command_template: Option<String>,
    pub trigger_regex: Option<String>,
    pub model: String,
    pub timeout: u64,
    pub max_length: usize,
    pub apply: bool,
}

pub fn split_items(items: &[Value], train_ratio: f64) -> (Vec<Value>, Vec<Value>) {
    if items.len() < 2 {
        return (items.to_vec(), Vec::new());
    }
    let wanted = (items.len() as f64 * train_ratio).round_ties_even() as i64;
    let split_at = wanted.clamp(1, items.len() as i64 - 1) as usize;
    (items[..split_at].to_vec(), items[split_at..].to_vec())
}

pub fn validate_trigger_items(items: &[Value]) -> Result<()> {
    let mut missing = Vec::new();
    let mut non_boolean = Vec::new();
    for item in items {
        let item_id = item
            .get("id")
            .or_else(|| item.get("name"))
            .map(py_str)
            .unwrap_or_else(|| "unknown".to_string());
        match item.get("should_trigger") {
            None => missing.push(item_id),
            Some(Value::Bool(_)) => {}
            Some(_) => non_boolean.push(item_id),
        }
    }
    let mut problems = Vec::new();
    if !missing.is_empty() {
        problems.push(format!("missing should_trigger: {}", missing.join(", ")));
    }
    if !non_boolean.is_empty() {
        problems.push(format!(
            "non-boolean should_trigger: {}",
            non_boolean.join(", ")
        ));
    }
    if !problems.is_empty() {
        bail!(
            "trigger evals must provide boolean should_trigger labels; {}",
            problems.join("; ")
        );
    }
    Ok(())
}

pub fn score_records(records: &[Value]) -> Value {
    let graded: Vec<&Value> = records
        .iter()
        .filter(|record| !get(record, "expected").is_null())
        .collect();
    let total = graded.len();
    let passed = graded
        .iter()
        .filter(|record| get(record, "passed").as_bool() == Some(true))
        .count();
    json!({
        "passed": passed,
        "failed": total - passed,
        "total": total,
        "accuracy": if total > 0 { json!(passed as f64 / total as f64) } else { Value::Null },
    })
}

fn read_trigger_records(summary: &Value, items: &[Value]) -> Result<Vec<Value>> {
    let mut records = Vec::new();
    for run in get(summary, "runs")
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
    {
        let run_dir = PathBuf::from(py_str(get(run, "run_dir")));
        let grading_path = run_dir.join("grading.json");
        let grading = if grading_path.exists() {
            read_json(&grading_path)?
        } else {
            json!({})
        };
        let trigger = get(&grading, "trigger");
        let run_id = py_str(get(run, "eval_id"));
        let item = items.iter().find(|item| py_str(get(item, "id")) == run_id);
        let expected = get(trigger, "expected").clone();
        let detected = get(trigger, "detected").clone();
        let passed = if expected.is_null() {
            Value::Null
        } else {
            json!(expected == detected)
        };
        records.push(json!({
            "eval_id": get(run, "eval_id"),
            "query": item.map(|item| get(item, "prompt").clone()).unwrap_or_else(|| json!("")),
            "expected": expected,
            "detected": detected,
            "passed": passed,
            "run_dir": get(run, "run_dir"),
        }));
    }
    Ok(records)
}

struct Evaluation {
    records: Vec<Value>,
    summary: Value,
}

#[allow(clippy::too_many_arguments)]
fn evaluate_queries(
    skill_path: &Path,
    items: &[Value],
    workspace: &Path,
    command_template: &str,
    trigger_regex: &str,
    model: &str,
    timeout: u64,
) -> Result<Evaluation> {
    let eval_file = workspace.join("trigger_queries.json");
    write_json(&eval_file, &json!({"queries": items}))?;
    let summary = run_evals(&RunEvalArgs {
        skill_path: skill_path.to_path_buf(),
        evals: eval_file,
        workspace: Some(workspace.to_path_buf()),
        iteration: 1,
        mode: "with_skill".to_string(),
        configuration: Vec::new(),
        runs: 1,
        command_template: Some(command_template.to_string()),
        baseline_skill_path: None,
        model: model.to_string(),
        timeout,
        trigger_regex: Some(trigger_regex.to_string()),
        manual: false,
    })?;
    let records = read_trigger_records(&summary, items)?;
    let summary = score_records(&records);
    Ok(Evaluation { records, summary })
}

fn default_workspace(skill: &Skill) -> PathBuf {
    skill
        .dir
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_default()
        .join(format!("{}-description-workspace", skill.name))
}

fn env_nonempty(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

pub fn optimize(args: &LoopArgs) -> Result<Value> {
    let Some(command_template) = args
        .command_template
        .clone()
        .or_else(|| env_nonempty("SKILL_WRITER_RUNNER"))
    else {
        bail!("no trigger runner configured; pass --command-template or set SKILL_WRITER_RUNNER");
    };
    let Some(improver_command) = args
        .improver_command_template
        .clone()
        .or_else(|| env_nonempty("SKILL_WRITER_MODEL_CMD"))
    else {
        bail!(
            "no description improver configured; pass --improver-command-template or set SKILL_WRITER_MODEL_CMD"
        );
    };
    let Some(trigger_regex) = args.trigger_regex.clone().filter(|regex| !regex.is_empty()) else {
        bail!("--trigger-regex is required so the loop can score trigger decisions");
    };

    let skill = parse_skill_md(&args.skill_path)?;
    let (_, items) = load_eval_file(&args.evals)?;
    validate_trigger_items(&items)?;
    let (train_items, heldout_items) = split_items(&items, args.train_ratio);
    let workspace = match &args.workspace {
        Some(path) => resolve(&expand_user(path)),
        None => default_workspace(&skill),
    };
    std::fs::create_dir_all(&workspace)?;

    let mut candidate_description = skill.description.clone();
    let mut iterations: Vec<Value> = Vec::new();
    let mut best: Option<usize> = None;

    for iteration in 1..=args.iterations {
        let iteration_dir = workspace.join(format!("iteration-{iteration}"));
        let candidate_dir = iteration_dir.join("skill-candidate");
        copy_skill_tree(&args.skill_path, &candidate_dir)?;
        update_frontmatter_field(&candidate_dir, "description", &candidate_description)?;

        let evaluation = evaluate_queries(
            &candidate_dir,
            &train_items,
            &iteration_dir.join("train"),
            &command_template,
            &trigger_regex,
            &args.model,
            args.timeout,
        )?;
        iterations.push(json!({
            "iteration": iteration,
            "description": candidate_description,
            "summary": evaluation.summary,
            "records": evaluation.records,
        }));
        let current = iterations.len() - 1;

        let accuracy = get(&evaluation.summary, "accuracy").as_f64();
        let best_accuracy =
            best.and_then(|index| get(get(&iterations[index], "summary"), "accuracy").as_f64());
        if best.is_none()
            || (accuracy.is_some() && (best_accuracy.is_none() || accuracy > best_accuracy))
        {
            best = Some(current);
        }
        if get(&evaluation.summary, "failed").as_u64() == Some(0) {
            break;
        }

        let proposal = propose_description(
            &candidate_dir,
            &json!({"summary": evaluation.summary, "records": evaluation.records}),
            &improver_command,
            args.max_length,
            &args.model,
            args.timeout,
        )?;
        iterations[current]["proposal"] =
            json!({"new_description": proposal.new_description, "stderr": proposal.stderr});
        if proposal.new_description == candidate_description {
            break;
        }
        candidate_description = proposal.new_description;
    }

    let Some(best) = best else {
        bail!("no optimization iterations were run")
    };
    let best_description = py_str(get(&iterations[best], "description"));

    let mut heldout = json!({"records": [], "summary": {"total": 0, "accuracy": null}});
    if !heldout_items.is_empty() {
        let heldout_dir = workspace.join("heldout");
        let candidate_dir = heldout_dir.join("skill-candidate");
        copy_skill_tree(&args.skill_path, &candidate_dir)?;
        update_frontmatter_field(&candidate_dir, "description", &best_description)?;
        let evaluation = evaluate_queries(
            &candidate_dir,
            &heldout_items,
            &heldout_dir.join("test"),
            &command_template,
            &trigger_regex,
            &args.model,
            args.timeout,
        )?;
        heldout = json!({"records": evaluation.records, "summary": evaluation.summary, "workspace": heldout_dir.join("test").to_string_lossy()});
    }

    if args.apply {
        update_frontmatter_field(&args.skill_path, "description", &best_description)?;
    }

    let mut result = json!({
        "skill_name": skill.name,
        "workspace": workspace.to_string_lossy(),
        "original_description": skill.description,
        "final_description": best_description,
        "applied": args.apply,
        "iterations": iterations,
        "heldout": heldout,
    });
    let result_path = workspace.join("description_optimization.json");
    let report_path = workspace.join("description_optimization.html");
    write_json(&result_path, &result)?;
    write_report(&result, &report_path)?;
    result["result_path"] = json!(result_path.to_string_lossy());
    result["report_path"] = json!(report_path.to_string_lossy());
    Ok(result)
}
