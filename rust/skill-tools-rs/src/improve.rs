//! Propose a better trigger description from eval evidence (port of `improve_description.py`).

use std::collections::HashMap;
use std::path::Path;
use std::sync::OnceLock;

use anyhow::{Result, bail};
use regex::Regex;
use serde_json::{Value, json};

use crate::pyval::py_repr;
use crate::util::{Skill, parse_skill_md, run_command_template};

fn description_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?s)<new_description>\s*(.*?)\s*</new_description>")
            .unwrap_or_else(|_| Regex::new("$^").unwrap_or_else(|_| std::process::abort()))
    })
}

pub fn build_prompt(skill: &Skill, results: &Value, max_length: usize) -> String {
    [
        "You are revising the trigger description for a portable agent skill.".to_string(),
        "The description is the primary routing surface. It must say what the skill does, when to use it, and enough boundary language to avoid near-miss triggers.".to_string(),
        "Do not mention a specific assistant product, fixed CLI, slash command, or host-only setup unless the skill itself is explicitly for that host.".to_string(),
        format!("Keep the result under {max_length} characters."),
        "Return exactly one block in this form:".to_string(),
        "<new_description>description text</new_description>".to_string(),
        String::new(),
        "## Skill".to_string(),
        format!("Name: {}", skill.name),
        format!("Current description: {}", skill.description),
        String::new(),
        "## Eval Evidence".to_string(),
        py_repr(results),
        String::new(),
        "## Constraints".to_string(),
        "- Prefer user intent and natural trigger phrases over implementation details.".to_string(),
        "- Include hard near-miss boundaries only when evidence shows confusion.".to_string(),
        "- Do not overfit to one failed query.".to_string(),
        "- Do not invent benchmark results or claim a trigger rate.".to_string(),
    ]
    .join("\n")
}

pub fn extract_description(output: &str) -> Result<String> {
    let Some(captures) = description_regex().captures(output) else {
        bail!("model output did not contain a new_description block");
    };
    let description = captures
        .get(1)
        .map(|m| m.as_str())
        .unwrap_or("")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if description.is_empty() {
        bail!("new description was empty");
    }
    Ok(description)
}

pub struct Proposal {
    pub old_description: String,
    pub new_description: String,
    pub prompt: String,
    pub raw_response: String,
    pub stderr: String,
    pub command: String,
}

impl Proposal {
    pub fn to_value(&self) -> Value {
        json!({
            "old_description": self.old_description,
            "new_description": self.new_description,
            "prompt": self.prompt,
            "raw_response": self.raw_response,
            "stderr": self.stderr,
            "command": self.command,
        })
    }
}

pub fn propose_description(
    skill_path: &Path,
    results: &Value,
    command_template: &str,
    max_length: usize,
    model: &str,
    timeout: u64,
) -> Result<Proposal> {
    let skill = parse_skill_md(skill_path)?;
    let prompt = build_prompt(&skill, results, max_length);
    let values: HashMap<String, String> = [
        ("skill_path", skill.dir.to_string_lossy().into_owned()),
        ("skill_name", skill.name.clone()),
        ("description", skill.description.clone()),
        ("max_length", max_length.to_string()),
        ("model", model.to_string()),
    ]
    .into_iter()
    .map(|(key, value)| (key.to_string(), value))
    .collect();
    let result = run_command_template(
        command_template,
        &values,
        &prompt,
        Some(&skill.dir),
        Some(timeout),
    )?;
    if let Some(code) = result.exit_code.filter(|code| *code != 0) {
        let _ = code;
        bail!("description improver command failed: {}", result.stderr);
    }
    let new_description = extract_description(&result.stdout)?;
    let length = new_description.chars().count();
    if length > max_length {
        bail!("new description is {length} characters, over limit {max_length}");
    }
    Ok(Proposal {
        old_description: skill.description,
        new_description,
        prompt,
        raw_response: result.stdout,
        stderr: result.stderr,
        command: result.command,
    })
}
