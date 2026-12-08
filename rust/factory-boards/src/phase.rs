//! One phase of a board: the per-phase checks of `buildBoard()` in the original's order
//! (runner, autoStart, autoStartWhen, exitTool, tools, exit-needs-next, outcomes, name).

use crate::board::{BoardResult, is_board_identifier, refuse};
use crate::decl::{Flag, GoalDecl, OutcomeDecl, PhaseDecl};
use crate::exit_tool::{ExitTool, resolve_exit_tool};
use serde_json::{Map, Value};

pub(crate) const MAX_NAME_LENGTH: usize = 128;
pub(crate) const MAX_DESCRIPTION_LENGTH: usize = 2000;
pub(crate) const MAX_INSTRUCTIONS_LENGTH: usize = 1000;
pub(crate) const MAX_GOAL_OBJECTIVE_LENGTH: usize = 2000;
const MAX_GOAL_RUNS: u32 = 50;
const MAX_OUTCOMES: usize = 20;
/// The session context a working phase runs in when it names none.
const DEFAULT_PHASE_CONTEXT: &str = "work";
/// The Factory tools a working phase may list.
const FACTORY_PHASE_TOOLS: [&str; 2] = ["factory_record_review_verdict", "factory_review_source"];

const MAX_RULE_GROUP_DEPTH: usize = 3;
const MAX_RULE_CONDITIONS: usize = 20;
const MAX_RULE_STRING_LENGTH: usize = 500;
const MAX_RULE_LIST_VALUES: usize = 100;
const RULE_OPERATORS: [&str; 12] = [
    "equals",
    "not_equals",
    "contains",
    "not_contains",
    "in",
    "not_in",
    "exists",
    "not_exists",
    "greater_than",
    "less_than",
    "greater_than_or_equal",
    "less_than_or_equal",
];
const CARD_RULE_FIELDS: [&str; 16] = [
    "item.labels",
    "item.title",
    "item.author",
    "item.key",
    "item.state",
    "item.assignees",
    "item.trusted",
    "pullRequest.trusted",
    "pullRequest.fromFactory",
    "source.kind",
    "source.integration",
    "source.provider",
    "source.repository",
    "item.pullRequest",
    "item.hasPullRequest",
    "item.hasIssue",
];

/// The three phase kinds a board may declare.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PhaseKind {
    Resting,
    Working,
    Terminal,
}

impl PhaseKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Resting => "resting",
            Self::Working => "working",
            Self::Terminal => "terminal",
        }
    }

    pub(crate) fn parse(value: &str) -> Option<Self> {
        match value {
            "resting" => Some(Self::Resting),
            "working" => Some(Self::Working),
            "terminal" => Some(Self::Terminal),
            _ => None,
        }
    }
}

/// One outcome of a working phase, resolved to the phase it moves the card to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    pub key: String,
    pub label: String,
    pub to: String,
}

/// A resolved phase. `runner` is set only for working phases, as `role` is in the original.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Phase {
    pub key: String,
    pub name: String,
    pub description: Option<String>,
    pub kind: PhaseKind,
    pub next_phases: Vec<String>,
    pub runner: Option<PhaseRunner>,
    pub auto_start: bool,
    pub auto_start_when: Option<Value>,
    pub exit_tool: Option<ExitTool>,
    pub tools: Vec<String>,
    pub outcomes: Vec<Outcome>,
}

/// A working phase's runner: its seat, and the skill, instructions and goal it runs with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhaseRunner {
    pub context: String,
    pub skill: Option<String>,
    pub instructions: Option<String>,
    pub goal: Option<Goal>,
}

/// `runner.goal`: the objective a skill's run pursues, and at most how many runs it may take.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Goal {
    pub objective: String,
    pub max_runs: Option<u32>,
}

impl Phase {
    /// The seat a working phase runs in (`runner.context`); `None` for resting and terminal phases.
    pub fn role(&self) -> Option<&str> {
        self.runner.as_ref().map(|runner| runner.context.as_str())
    }
}

/// `name`, falling back to the deprecated `title`; both may be set only to the same text.
pub(crate) fn resolve_name(
    name: Option<&str>,
    title: Option<&str>,
    label: &str,
) -> BoardResult<String> {
    if let (Some(name), Some(title)) = (name, title)
        && name != title
    {
        return refuse(format!(
            "{label} sets both name and title; drop the deprecated title."
        ));
    }
    match name.or(title) {
        Some(value) if valid_text(value, MAX_NAME_LENGTH) => Ok(value.to_owned()),
        _ => refuse(format!("{label} must declare a name.")),
    }
}

/// Non-blank and at most `max` UTF-16 units, as the original measures length.
pub(crate) fn valid_text(value: &str, max: usize) -> bool {
    !value.trim().is_empty() && value.encode_utf16().count() <= max
}

/// The role check and the working-only fields of a non-working phase, in the original's order.
pub(crate) fn validate_semantics(key: &str, phase: &PhaseDecl) -> BoardResult<PhaseKind> {
    let Some(kind) = PhaseKind::parse(&phase.kind) else {
        return refuse(format!(
            "Phase \"{key}\" must declare kind 'resting', 'working', or 'terminal'."
        ));
    };
    if kind == PhaseKind::Working {
        return Ok(kind);
    }
    if phase.role.is_some() {
        return refuse(format!(
            "Phase \"{key}\" is {} and cannot declare a role.",
            kind.as_str()
        ));
    }
    let declared = [
        ("runner", phase.runner.is_some()),
        ("autoStart", phase.auto_start.is_some()),
        ("autoStartWhen", phase.auto_start_when.is_some()),
        ("exitTool", phase.exit_tool.is_some()),
        ("tools", phase.tools.is_some()),
    ];
    for (field, present) in declared {
        if present {
            return refuse(format!(
                "Phase \"{key}\" is {} and cannot declare {field}.",
                kind.as_str()
            ));
        }
    }
    Ok(kind)
}

/// Resolves one phase whose kind is validated and whose targets are checked to exist.
pub(crate) fn resolve_phase(
    key: &str,
    phase: &PhaseDecl,
    kind: PhaseKind,
    next_phases: Vec<String>,
) -> BoardResult<Phase> {
    let label = format!("Phase \"{key}\"");
    let runner = match kind {
        PhaseKind::Working => Some(resolve_runner(key, phase)?),
        _ => None,
    };
    let (auto_start, auto_start_when) = if kind == PhaseKind::Working {
        resolve_auto_start(&label, phase)?
    } else {
        (false, None)
    };
    let exit_tool = match &phase.exit_tool {
        Some(decl) if kind == PhaseKind::Working => Some(resolve_exit_tool(&label, decl)?),
        _ => None,
    };
    let tools = if kind == PhaseKind::Working {
        resolve_tools(&label, phase)?
    } else {
        Vec::new()
    };
    if exit_tool.is_some() && next_phases.is_empty() {
        return refuse(format!(
            "{label} exit tool needs a next phase to move the card to."
        ));
    }
    let outcomes = resolve_outcomes(key, phase, kind, &next_phases)?;
    let name = resolve_name(phase.name.as_deref(), phase.title.as_deref(), &label)?;
    check_phase_description(&label, phase)?;
    Ok(Phase {
        key: key.to_owned(),
        name,
        description: phase.description.clone(),
        kind,
        next_phases,
        runner,
        auto_start,
        auto_start_when,
        exit_tool,
        tools,
        outcomes,
    })
}

/// `description`, when declared, is non-blank text of at most `MAX_DESCRIPTION_LENGTH`.
fn check_phase_description(label: &str, phase: &PhaseDecl) -> BoardResult<()> {
    match &phase.description {
        Some(text) if !valid_text(text, MAX_DESCRIPTION_LENGTH) => refuse(format!(
            "{label} description must be non-empty text of at most {MAX_DESCRIPTION_LENGTH} characters."
        )),
        _ => Ok(()),
    }
}

/// `resolveRunner` of the original, in its order: context, skill, instructions, goal, then the
/// goal needs a skill.
fn resolve_runner(key: &str, phase: &PhaseDecl) -> BoardResult<PhaseRunner> {
    let label = format!("Phase \"{key}\"");
    let context = resolve_context(key, phase)?;
    let declared = phase.runner.as_ref();
    let skill = declared.and_then(|runner| runner.skill.clone());
    if skill.as_deref().is_some_and(|name| !is_skill_name(name)) {
        return refuse(format!("{label} runner.skill must be a skill name."));
    }
    let instructions = declared.and_then(|runner| runner.instructions.clone());
    if instructions
        .as_deref()
        .is_some_and(|text| !valid_text(text, MAX_INSTRUCTIONS_LENGTH))
    {
        return refuse(format!(
            "{label} runner.instructions must be non-empty text of at most {MAX_INSTRUCTIONS_LENGTH} characters."
        ));
    }
    let goal = match declared.and_then(|runner| runner.goal.as_ref()) {
        Some(goal) => Some(resolve_goal(&label, goal)?),
        None => None,
    };
    if goal.is_some() && skill.is_none() {
        return refuse(format!(
            "{label} runner.goal needs runner.skill: the skill's run pursues the goal."
        ));
    }
    Ok(PhaseRunner {
        context,
        skill,
        instructions,
        goal,
    })
}

/// `SKILL_NAME_RE`: lowercase letters and digits in hyphen-separated words, at most 128 long.
fn is_skill_name(name: &str) -> bool {
    name.len() <= 128
        && name.split('-').all(|word| {
            !word.is_empty()
                && word
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        })
}

/// `resolveGoal`: an objective of text, then `maxRuns` as a whole number from 1 to 50 when given.
fn resolve_goal(label: &str, goal: &GoalDecl) -> BoardResult<Goal> {
    let Some(objective) = goal.objective.clone() else {
        return refuse(format!("{label} runner.goal must state an objective."));
    };
    if !valid_text(&objective, MAX_GOAL_OBJECTIVE_LENGTH) {
        return refuse(format!(
            "{label} runner.goal.objective must be non-empty text of at most {MAX_GOAL_OBJECTIVE_LENGTH} characters."
        ));
    }
    let max_runs = match goal.max_runs {
        None => None,
        Some(runs) if runs.fract() == 0.0 && (1.0..=f64::from(MAX_GOAL_RUNS)).contains(&runs) => {
            Some(runs as u32)
        }
        Some(_) => {
            return refuse(format!(
                "{label} runner.goal.maxRuns must be a whole number from 1 to {MAX_GOAL_RUNS}."
            ));
        }
    };
    Ok(Goal {
        objective,
        max_runs,
    })
}

/// Validates and normalizes a condition group with the schema shared by phase rules.
pub(crate) fn resolve_rule_group(
    label: &str,
    field: &str,
    group: Option<&Value>,
) -> BoardResult<Option<Value>> {
    let Some(group) = group else {
        return Ok(None);
    };
    match normalize_rule_group(group, 1) {
        Ok(group) => Ok(Some(group)),
        Err(message) => refuse(format!(
            "{label} {field} is not a valid condition: {message}"
        )),
    }
}

/// `autoStart` must be boolean; a declared `autoStartWhen` must be a valid group and needs `true`.
fn resolve_auto_start(label: &str, phase: &PhaseDecl) -> BoardResult<(bool, Option<Value>)> {
    let auto_start = match phase.auto_start {
        None => false,
        Some(Flag::Bool(on)) => on,
        Some(Flag::Other) => return refuse(format!("{label} autoStart must be a boolean.")),
    };
    let auto_start_when =
        resolve_rule_group(label, "autoStartWhen", phase.auto_start_when.as_ref())?;
    if auto_start_when.is_some() && !auto_start {
        return refuse(format!("{label} autoStartWhen needs autoStart."));
    }
    Ok((auto_start, auto_start_when))
}

fn normalize_rule_group(group: &Value, depth: usize) -> Result<Value, String> {
    let Some(fields) = group.as_object() else {
        return Err(invalid_type("object", Some(group)));
    };
    let Some(operator) = fields
        .get("operator")
        .and_then(Value::as_str)
        .filter(|operator| matches!(*operator, "AND" | "OR"))
    else {
        return Err("Invalid option: expected one of \"AND\"|\"OR\"".to_owned());
    };
    let Some(conditions) = fields.get("conditions").and_then(Value::as_array) else {
        return Err(invalid_type("array", fields.get("conditions")));
    };
    if conditions.is_empty() {
        return Err("Too small: expected array to have >=1 items".to_owned());
    }
    if conditions.len() > MAX_RULE_CONDITIONS {
        return Err("Too big: expected array to have <=20 items".to_owned());
    }
    let normalized = conditions
        .iter()
        .map(|member| normalize_rule_member(member, depth))
        .collect::<Result<Vec<_>, _>>()?;
    if let Some(message) = unknown_rule_keys(fields, &["operator", "conditions"]) {
        return Err(message);
    }
    let mut result = fields.clone();
    result.insert("operator".to_owned(), Value::String(operator.to_owned()));
    result.insert("conditions".to_owned(), Value::Array(normalized));
    Ok(Value::Object(result))
}

fn normalize_rule_member(member: &Value, depth: usize) -> Result<Value, String> {
    if member.get("conditions").is_some() {
        if depth >= MAX_RULE_GROUP_DEPTH {
            return Err("Invalid input".to_owned());
        }
        return normalize_rule_group(member, depth + 1);
    }
    normalize_rule_condition(member)
}

fn normalize_rule_condition(condition: &Value) -> Result<Value, String> {
    let Some(fields) = condition.as_object() else {
        return Err("Invalid input".to_owned());
    };
    let field = fields.get("field").and_then(Value::as_str).map(|field| {
        if field == "author.trusted" {
            "item.trusted"
        } else {
            field
        }
    });
    let Some(field) = field.filter(|field| CARD_RULE_FIELDS.contains(field)) else {
        return Err("Invalid input".to_owned());
    };
    let Some(operator) = fields
        .get("operator")
        .and_then(Value::as_str)
        .filter(|operator| RULE_OPERATORS.contains(operator))
    else {
        return Err("Invalid input".to_owned());
    };
    if let Some(value) = fields.get("value") {
        validate_rule_value(value)?;
    }
    if let Some(message) = unknown_rule_keys(fields, &["field", "operator", "value"]) {
        return Err(message);
    }
    let value = fields.get("value");
    if matches!(operator, "exists" | "not_exists") {
        if value.is_some() {
            return Err(format!("'{operator}' takes no value."));
        }
    } else if value.is_none() {
        return Err(format!("'{operator}' needs a value."));
    } else if matches!(operator, "in" | "not_in") != value.is_some_and(Value::is_array) {
        let expectation = if matches!(operator, "in" | "not_in") {
            "a list"
        } else {
            "a single"
        };
        return Err(format!("'{operator}' needs {expectation} value."));
    } else if matches!(
        operator,
        "greater_than" | "less_than" | "greater_than_or_equal" | "less_than_or_equal"
    ) && !value.is_some_and(Value::is_number)
    {
        return Err(format!("'{operator}' needs a number."));
    }
    let mut result = fields.clone();
    result.insert("field".to_owned(), Value::String(field.to_owned()));
    Ok(Value::Object(result))
}

fn validate_rule_value(value: &Value) -> Result<(), String> {
    match value {
        Value::String(text) if text.encode_utf16().count() > MAX_RULE_STRING_LENGTH => {
            Err("Too big: expected string to have <=500 characters".to_owned())
        }
        Value::String(_) | Value::Number(_) | Value::Bool(_) => Ok(()),
        Value::Array(values) if values.len() > MAX_RULE_LIST_VALUES => {
            Err("Too big: expected array to have <=100 items".to_owned())
        }
        Value::Array(values) => {
            if values.iter().all(valid_rule_scalar) {
                values
                    .iter()
                    .filter_map(Value::as_str)
                    .find(|text| text.encode_utf16().count() > MAX_RULE_STRING_LENGTH)
                    .map_or(Ok(()), |_| {
                        Err("Too big: expected string to have <=500 characters".to_owned())
                    })
            } else {
                Err("Invalid input".to_owned())
            }
        }
        _ => Err("Invalid input".to_owned()),
    }
}

fn valid_rule_scalar(value: &Value) -> bool {
    matches!(value, Value::String(_) | Value::Number(_) | Value::Bool(_))
}

fn unknown_rule_keys(fields: &Map<String, Value>, allowed: &[&str]) -> Option<String> {
    let keys: Vec<&str> = fields
        .keys()
        .map(String::as_str)
        .filter(|key| !allowed.contains(key))
        .collect();
    match keys.as_slice() {
        [] => None,
        [key] => Some(format!("Unrecognized key: \"{key}\"")),
        _ => Some(format!(
            "Unrecognized keys: {}",
            keys.iter()
                .map(|key| format!("\"{key}\""))
                .collect::<Vec<_>>()
                .join(", ")
        )),
    }
}

fn invalid_type(expected: &str, received: Option<&Value>) -> String {
    let received = match received {
        None => "undefined",
        Some(Value::Null) => "null",
        Some(Value::Bool(_)) => "boolean",
        Some(Value::Number(_)) => "number",
        Some(Value::String(_)) => "string",
        Some(Value::Array(_)) => "array",
        Some(Value::Object(_)) => "object",
    };
    format!("Invalid input: expected {expected}, received {received}")
}

/// Each listed tool must be a Factory phase tool; duplicates collapse, first occurrence kept.
fn resolve_tools(label: &str, phase: &PhaseDecl) -> BoardResult<Vec<String>> {
    let mut tools: Vec<String> = Vec::new();
    for tool in phase.tools.iter().flatten() {
        if !FACTORY_PHASE_TOOLS.contains(&tool.as_str()) {
            return refuse(format!(
                "{label} tools: {tool} is not a Factory phase tool."
            ));
        }
        if !tools.contains(tool) {
            tools.push(tool.clone());
        }
    }
    Ok(tools)
}

/// `runner.context`, else the deprecated `role`, else the default seat. Both set and different is
/// refused, and the seat must be an identifier of at most 32 characters.
fn resolve_context(key: &str, phase: &PhaseDecl) -> BoardResult<String> {
    let label = format!("Phase \"{key}\"");
    let declared = phase
        .runner
        .as_ref()
        .and_then(|runner| runner.context.as_deref());
    if let (Some(role), Some(context)) = (phase.role.as_deref(), declared)
        && role != context
    {
        return refuse(format!(
            "{label} sets both role and runner.context; drop the deprecated role."
        ));
    }
    let context = declared
        .or(phase.role.as_deref())
        .unwrap_or(DEFAULT_PHASE_CONTEXT);
    if !is_board_identifier(context) {
        return refuse(format!(
            "Working phase \"{key}\" must declare a valid context."
        ));
    }
    Ok(context.to_owned())
}

fn resolve_outcomes(
    key: &str,
    phase: &PhaseDecl,
    kind: PhaseKind,
    next_phases: &[String],
) -> BoardResult<Vec<Outcome>> {
    let Some(list) = &phase.outcomes else {
        return Ok(Vec::new());
    };
    let label = format!("Phase \"{key}\"");
    if kind != PhaseKind::Working {
        return refuse(format!(
            "{label} is {}; only a working phase lists outcomes.",
            kind.as_str()
        ));
    }
    if list.is_empty() || list.len() > MAX_OUTCOMES {
        return refuse(format!(
            "{label} outcomes must list 1 to {MAX_OUTCOMES} outcomes."
        ));
    }
    let mut seen: Vec<&str> = Vec::with_capacity(list.len());
    let mut outcomes = Vec::with_capacity(list.len());
    for outcome in list {
        if !is_board_identifier(&outcome.key) {
            return refuse(format!(
                "{label} outcome key must be a valid board identifier."
            ));
        }
        if seen.contains(&outcome.key.as_str()) {
            return refuse(format!(
                "{label} declares outcome \"{}\" more than once.",
                outcome.key
            ));
        }
        seen.push(&outcome.key);
        outcomes.push(resolve_outcome(&label, outcome, next_phases)?);
    }
    Ok(outcomes)
}

fn resolve_outcome(
    label: &str,
    outcome: &OutcomeDecl,
    next_phases: &[String],
) -> BoardResult<Outcome> {
    let text = match &outcome.label {
        None => {
            return refuse(format!(
                "{label} outcome \"{}\" needs a label.",
                outcome.key
            ));
        }
        Some(text) if valid_text(text, MAX_NAME_LENGTH) => text.clone(),
        Some(_) => {
            return refuse(format!(
                "{label} outcome \"{}\" label must be non-empty text of at most {MAX_NAME_LENGTH} characters.",
                outcome.key
            ));
        }
    };
    if !next_phases.contains(&outcome.to) {
        let allowed = if next_phases.is_empty() {
            "none".to_owned()
        } else {
            next_phases.join(", ")
        };
        return refuse(format!(
            "{label} outcome \"{}\" goes to \"{}\", which is not one of its nextPhases ({allowed}).",
            outcome.key, outcome.to
        ));
    }
    Ok(Outcome {
        key: outcome.key.clone(),
        label: text,
        to: outcome.to.clone(),
    })
}
