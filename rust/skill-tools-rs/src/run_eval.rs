//! Run eval prompts through a configurable host command (port of `run_eval.py`).

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anyhow::{Result, bail};
use fancy_regex::Regex;
use serde_json::{Value, json};

use crate::pyval::py_str;
use crate::util::{
    CommandResult, Skill, expand_user, get, load_eval_file, parse_skill_md, resolve,
    run_command_template, safe_slug, transcript_from_result, write_json, write_text,
};

pub const DEFAULT_CONFIGS: [&str; 2] = ["with_skill", "without_skill"];

/// Options of one eval run (the Python `Namespace`).
pub struct RunEvalArgs {
    pub skill_path: PathBuf,
    pub evals: PathBuf,
    pub workspace: Option<PathBuf>,
    pub iteration: u32,
    pub mode: String,
    pub configuration: Vec<String>,
    pub runs: u32,
    pub command_template: Option<String>,
    pub baseline_skill_path: Option<String>,
    pub model: String,
    pub timeout: u64,
    pub trigger_regex: Option<String>,
    pub manual: bool,
}

fn configuration_list(args: &RunEvalArgs) -> Vec<String> {
    if !args.configuration.is_empty() {
        return args.configuration.clone();
    }
    if args.mode == "both" {
        return DEFAULT_CONFIGS
            .iter()
            .map(|config| config.to_string())
            .collect();
    }
    vec![args.mode.clone()]
}

fn active_skill_path(config: &str, skill_path: &str, baseline: Option<&str>) -> String {
    if ["with_skill", "new_skill", "skill", "current"].contains(&config) {
        return skill_path.to_string();
    }
    match baseline {
        Some(path) if !path.is_empty() && ["old_skill", "baseline"].contains(&config) => {
            path.to_string()
        }
        _ => String::new(),
    }
}

fn expected_trigger(item: &Value) -> Result<bool> {
    match item.get("should_trigger") {
        Some(Value::Bool(flag)) => Ok(*flag),
        _ => bail!(
            "eval item {} should_trigger must be a JSON boolean",
            item.get("id")
                .map(py_str)
                .unwrap_or_else(|| "unknown".to_string())
        ),
    }
}

fn should_trigger_value(item: &Value) -> Result<String> {
    if item.get("should_trigger").is_none() {
        return Ok(String::new());
    }
    Ok(if expected_trigger(item)? {
        "true"
    } else {
        "false"
    }
    .to_string())
}

fn write_trigger_grading(
    run_dir: &Path,
    item: &Value,
    result: &CommandResult,
    trigger_regex: Option<&str>,
) -> Result<()> {
    let Some(pattern) = trigger_regex else {
        return Ok(());
    };
    if item.get("should_trigger").is_none() {
        return Ok(());
    }
    let output = format!("{}\n{}", result.stdout, result.stderr);
    let detected = Regex::new(&format!("(?i){pattern}"))?.is_match(&output)?;
    let expected = expected_trigger(item)?;
    let passed = detected == expected;
    write_json(
        &run_dir.join("grading.json"),
        &json!({
            "expectations": [{
                "text": "Trigger decision matches expected should_trigger value",
                "passed": passed,
                "evidence": format!(
                    "expected={}; detected={}; regex={pattern}",
                    if expected { "True" } else { "False" },
                    if detected { "True" } else { "False" },
                ),
            }],
            "summary": {
                "passed": u8::from(passed),
                "failed": u8::from(!passed),
                "total": 1,
                "pass_rate": if passed { 1.0 } else { 0.0 },
            },
            "claims": [],
            "trigger": {"expected": expected, "detected": detected, "regex": pattern},
        }),
    )
}

#[allow(clippy::too_many_arguments)]
fn run_one(
    item: &Value,
    skill: &Skill,
    config: &str,
    run_dir: &Path,
    command_template: Option<&str>,
    args: &RunEvalArgs,
) -> Result<CommandResult> {
    std::fs::create_dir_all(run_dir)?;
    let outputs_dir = run_dir.join("outputs");
    std::fs::create_dir_all(&outputs_dir)?;
    let prompt = py_str(get(item, "prompt"));
    let prompt_file = run_dir.join("prompt.txt");
    write_text(&prompt_file, &format!("{prompt}\n"))?;

    let skill_dir = skill.dir.to_string_lossy().into_owned();
    let trigger = should_trigger_value(item)?;
    let baseline = args.baseline_skill_path.clone().unwrap_or_default();
    let values: HashMap<String, String> = [
        ("query", prompt.clone()),
        ("prompt", prompt.clone()),
        ("prompt_file", prompt_file.to_string_lossy().into_owned()),
        ("skill_path", skill_dir.clone()),
        (
            "active_skill_path",
            active_skill_path(config, &skill_dir, args.baseline_skill_path.as_deref()),
        ),
        ("baseline_skill_path", baseline),
        ("skill_name", skill.name.clone()),
        ("description", skill.description.clone()),
        ("mode", config.to_string()),
        ("configuration", config.to_string()),
        ("output_dir", outputs_dir.to_string_lossy().into_owned()),
        ("run_dir", run_dir.to_string_lossy().into_owned()),
        ("eval_id", item.get("id").map(py_str).unwrap_or_default()),
        (
            "eval_name",
            item.get("name").map(py_str).unwrap_or_default(),
        ),
        ("model", args.model.clone()),
        ("should_trigger", trigger.clone()),
        ("expected_trigger", trigger),
    ]
    .into_iter()
    .map(|(key, value)| (key.to_string(), value))
    .collect();

    let result = if args.manual {
        CommandResult {
            command: "manual".to_string(),
            exit_code: None,
            stdout: "Manual mode selected. Execute the prompt with this configuration and place outputs in outputs/.".to_string(),
            stderr: String::new(),
            duration_seconds: None,
            timed_out: false,
        }
    } else if let Some(template) = command_template {
        run_command_template(
            template,
            &values,
            &prompt,
            Some(run_dir),
            Some(args.timeout),
        )?
    } else {
        bail!(
            "no runner command configured; pass --command-template, set SKILL_WRITER_RUNNER, or use --manual"
        );
    };

    let value = result.to_value();
    write_text(
        &run_dir.join("transcript.md"),
        &transcript_from_result(&value),
    )?;
    write_json(&run_dir.join("runner_result.json"), &value)?;
    write_json(
        &run_dir.join("timing.json"),
        &json!({
            "duration_seconds": result.duration_seconds,
            "tokens": null,
            "source": if result.duration_seconds.is_some() { "runner_wall_clock" } else { "unavailable" },
        }),
    )?;
    write_trigger_grading(run_dir, item, &result, args.trigger_regex.as_deref())?;
    Ok(result)
}

pub fn run_evals(args: &RunEvalArgs) -> Result<Value> {
    let skill = parse_skill_md(&args.skill_path)?;
    let mut eval_path = args.evals.clone();
    if !eval_path.is_absolute() && !eval_path.exists() {
        let candidate = skill.dir.join(&eval_path);
        if candidate.exists() {
            eval_path = candidate;
        }
    }
    if !eval_path.exists() {
        bail!("eval file not found: {}", eval_path.display());
    }
    let (eval_data, items) = load_eval_file(&eval_path)?;
    let workspace = match &args.workspace {
        Some(path) => resolve(&expand_user(path)),
        None => std::env::current_dir()?.join(format!("{}-workspace", skill.name)),
    };
    let iteration_dir = workspace.join(format!("iteration-{}", args.iteration));
    let configs = configuration_list(args);
    let command_template = args.command_template.clone().or_else(|| {
        std::env::var("SKILL_WRITER_RUNNER")
            .ok()
            .filter(|value| !value.is_empty())
    });
    let mut results = Vec::new();

    for item in &items {
        let prompt = py_str(get(item, "prompt"));
        let named = item
            .get("name")
            .filter(|name| !matches!(name, Value::Null | Value::Bool(false)))
            .map(py_str)
            .filter(|name| !name.is_empty());
        let eval_name = named.unwrap_or_else(|| safe_slug(&prompt, "eval"));
        let eval_id = py_str(get(item, "id"));
        let eval_dir =
            iteration_dir.join(format!("eval-{eval_id}-{}", safe_slug(&eval_name, "eval")));
        std::fs::create_dir_all(&eval_dir)?;
        write_json(
            &eval_dir.join("eval_metadata.json"),
            &json!({
                "eval_id": get(item, "id"),
                "eval_name": eval_name,
                "prompt": prompt,
                "expectations": item.get("expectations").cloned().unwrap_or_else(|| json!([])),
                "should_trigger": get(item, "should_trigger"),
                "source": resolve(&eval_path).to_string_lossy(),
            }),
        )?;
        for config in &configs {
            for run_number in 1..=args.runs {
                let run_dir = eval_dir.join(config).join(format!("run-{run_number}"));
                let result = run_one(
                    item,
                    &skill,
                    config,
                    &run_dir,
                    command_template.as_deref(),
                    args,
                )?;
                results.push(json!({
                    "eval_id": get(item, "id"),
                    "eval_name": eval_name,
                    "configuration": config,
                    "run_number": run_number,
                    "run_dir": run_dir.to_string_lossy(),
                    "exit_code": result.exit_code,
                    "duration_seconds": result.duration_seconds,
                }));
            }
        }
    }

    let summary = json!({
        "skill_name": skill.name,
        "workspace": workspace.to_string_lossy(),
        "iteration": args.iteration,
        "eval_file": resolve(&eval_path).to_string_lossy(),
        "configurations": configs,
        "runs": results,
        "eval_metadata": eval_data,
    });
    write_json(&iteration_dir.join("run_eval_summary.json"), &summary)?;
    Ok(summary)
}
