use std::collections::HashSet;

use serde_json::{Map, Value};

use super::factory_board_shape_issues::rule_group_normalize_error;
use super::factory_intake_board_compile::{
    identifier, identifier_of_max, js_length_truthy, only_keys, phase_order_key, valid_text,
};
use super::factory_js_text::json_type;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Problem {
    Valid,
    Message(String),
    Unported,
}

type Check = Result<(), Problem>;

pub(super) const KINDS: [&str; 3] = ["resting", "working", "terminal"];
const WORKING_ONLY_FIELDS: [&str; 5] =
    ["runner", "autoStart", "autoStartWhen", "exitTool", "tools"];
const RUNNER_KEYS: [&str; 5] = ["agentId", "skill", "context", "instructions", "goal"];
pub(super) const GOAL_KEYS: [&str; 2] = ["objective", "maxRuns"];
pub(super) const EXIT_TOOL_KEYS: [&str; 3] = ["id", "autoApprove", "autoApproveWhen"];
pub(super) const OUTCOME_KEYS: [&str; 3] = ["key", "label", "to"];
const MOVE_TOOLS: [&str; 2] = ["factory_transition_work_item", "factory_report_outcome"];
pub(super) const PHASE_TOOLS: [&str; 2] =
    ["factory_record_review_verdict", "factory_review_source"];
const FACTORY_AGENT_ID: &str = "code-agent";
const MAX_INSTRUCTIONS: usize = 1000;
const MAX_OBJECTIVE: usize = 2000;
const MAX_GOAL_RUNS: f64 = 50.0;
const MAX_OUTCOMES: usize = 20;
const MAX_NAME: usize = 128;
const MAX_DESCRIPTION: usize = 2000;
pub(super) const MAX_RULE_STRING_LENGTH: usize = 500;
pub(super) const MAX_RULE_LIST_VALUES: usize = 100;

pub(super) fn first_error(definition: &Value) -> Problem {
    match check_board(definition) {
        Ok(()) => Problem::Valid,
        Err(problem) => problem,
    }
}

pub(super) fn unrecognized_error(object: &Map<String, Value>, known: &[&str]) -> Option<String> {
    let unknown: Vec<&String> = object
        .keys()
        .filter(|key| !known.contains(&key.as_str()))
        .collect();
    if unknown.is_empty() {
        return None;
    }
    let names = unknown
        .iter()
        .map(|key| format!("\"{key}\""))
        .collect::<Vec<_>>()
        .join(", ");
    let label = if unknown.len() == 1 { "key" } else { "keys" };
    Some(format!("Unrecognized {label}: {names}"))
}

fn fail(message: String) -> Check {
    Err(Problem::Message(message))
}

fn unported() -> Check {
    Err(Problem::Unported)
}

fn text_ok(value: &Value, maximum: usize) -> bool {
    value.as_str().is_some_and(|text| valid_text(text, maximum))
}

pub(super) fn rule_scalar(value: &Value) -> bool {
    matches!(value, Value::String(_) | Value::Number(_) | Value::Bool(_))
}
pub(super) fn invalid_type_error(expected: &str, received: Option<&Value>) -> String {
    format!(
        "Invalid input: expected {expected}, received {}",
        json_type(received)
    )
}

pub(super) fn rule_value_normalize_error(value: &Value) -> Option<String> {
    match value {
        Value::String(text) if text.encode_utf16().count() > MAX_RULE_STRING_LENGTH => {
            Some("Too big: expected string to have <=500 characters".to_owned())
        }
        Value::String(_) | Value::Number(_) | Value::Bool(_) => None,
        Value::Array(values) if values.len() > MAX_RULE_LIST_VALUES => {
            Some("Too big: expected array to have <=100 items".to_owned())
        }
        Value::Array(values) => {
            if values.iter().all(rule_scalar) {
                values
                    .iter()
                    .filter_map(Value::as_str)
                    .find(|text| text.encode_utf16().count() > MAX_RULE_STRING_LENGTH)
                    .map(|_| "Too big: expected string to have <=500 characters".to_owned())
            } else {
                Some("Invalid input".to_owned())
            }
        }
        _ => Some("Invalid input".to_owned()),
    }
}

fn js_scalar(value: &Value) -> Option<String> {
    const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;
    match value {
        Value::Null => Some("null".to_owned()),
        Value::Bool(flag) => Some(flag.to_string()),
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => number
            .as_i64()
            .filter(|whole| whole.unsigned_abs() <= MAX_SAFE_INTEGER)
            .map(|whole| whole.to_string()),
        Value::Array(_) | Value::Object(_) => None,
    }
}

fn skill_name(name: &str) -> bool {
    name.len() <= 128
        && name.split('-').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
        })
}

struct Phase<'a> {
    key: &'a str,
    fields: &'a Map<String, Value>,
}

impl<'a> Phase<'a> {
    fn of(value: &'a Value) -> Result<Self, Problem> {
        let fields = value.as_object().ok_or(Problem::Unported)?;
        let key = fields
            .get("key")
            .and_then(Value::as_str)
            .ok_or(Problem::Unported)?;
        Ok(Self { key, fields })
    }

    fn kind(&self) -> Option<&'a str> {
        self.fields
            .get("kind")
            .and_then(Value::as_str)
            .filter(|kind| KINDS.contains(kind))
    }

    fn declares(&self, field: &str) -> bool {
        let value = self.fields.get(field);
        match field {
            "autoStartWhen" => value.is_some_and(|value| !value.is_null()),
            "tools" => value
                .and_then(Value::as_array)
                .is_some_and(|tools| !tools.is_empty()),
            "autoStart" => value.and_then(Value::as_bool) == Some(true),
            _ => value.is_some_and(Value::is_object),
        }
    }

    fn next_phases(&self, phases: &[Phase<'a>]) -> Result<Vec<&'a str>, Problem> {
        let listed: Vec<&'a str> = match self.fields.get("nextPhases") {
            None | Some(Value::Null) => match self.kind() {
                Some("terminal") => Vec::new(),
                _ => phases
                    .iter()
                    .filter(|other| other.key != self.key)
                    .map(|other| other.key)
                    .collect(),
            },
            Some(Value::Array(targets)) => targets
                .iter()
                .map(|target| target.as_str().ok_or(Problem::Unported))
                .collect::<Result<_, _>>()?,
            Some(_) => {
                return Err(Problem::Message(format!(
                    "Phase \"{}\" nextPhases must be a list of phases.",
                    self.key
                )));
            }
        };
        let mut unique: Vec<&str> = Vec::with_capacity(listed.len());
        for target in listed {
            if !unique.contains(&target) {
                unique.push(target);
            }
        }
        Ok(unique)
    }
}

fn check_board(definition: &Value) -> Check {
    let board = definition.as_object().ok_or(Problem::Unported)?;
    let board_key = board
        .get("key")
        .and_then(Value::as_str)
        .ok_or(Problem::Unported)?;
    let stored = board
        .get("phases")
        .and_then(Value::as_array)
        .ok_or(Problem::Unported)?;

    let Some(initial) = stored.first() else {
        return fail("A board must define at least one phase.".to_owned());
    };
    let phases = stored
        .iter()
        .map(Phase::of)
        .collect::<Result<Vec<_>, _>>()?;
    let mut seen = HashSet::new();
    for phase in &phases {
        if !seen.insert(phase.key) {
            return fail(format!(
                "Board \"{board_key}\" declares phase \"{}\" more than once.",
                phase.key
            ));
        }
    }

    if !identifier(board_key) {
        return fail("Board id must be a valid board identifier.".to_owned());
    }
    if !board
        .get("name")
        .is_some_and(|name| text_ok(name, MAX_NAME))
    {
        return fail(format!("Board \"{board_key}\" must declare a name."));
    }
    match board.get("description") {
        None | Some(Value::Null) => {}
        Some(description) if text_ok(description, MAX_DESCRIPTION) => {}
        Some(_) => {
            return fail(format!(
                "Board \"{board_key}\" description must be non-empty text of at most 2000 characters."
            ));
        }
    }

    let mut ordered: Vec<&Phase> = phases.iter().collect();
    ordered.sort_by_key(|phase| phase_order_key(phase.key));

    for phase in &ordered {
        if !identifier(phase.key) {
            return fail("Phase id must be a valid board identifier.".to_owned());
        }
        let Some(kind) = phase.kind() else {
            return fail(format!(
                "Phase \"{}\" must declare kind 'resting', 'working', or 'terminal'.",
                phase.key
            ));
        };
        if kind != "working" {
            for field in WORKING_ONLY_FIELDS {
                if phase.declares(field) {
                    return fail(format!(
                        "Phase \"{}\" is {kind} and cannot declare {field}.",
                        phase.key
                    ));
                }
            }
        }
    }

    if initial.get("kind").and_then(Value::as_str) != Some("resting") {
        let initial_key = initial
            .get("key")
            .and_then(Value::as_str)
            .unwrap_or_default();
        return fail(format!(
            "Initial phase \"{initial_key}\" must be a resting phase."
        ));
    }

    let mut nexts = Vec::with_capacity(ordered.len());
    let ids: HashSet<&str> = phases.iter().map(|phase| phase.key).collect();
    for phase in &ordered {
        let next = phase.next_phases(&phases)?;
        if let Some(target) = next.iter().find(|target| !ids.contains(*target)) {
            return fail(format!(
                "Phase \"{}\" targets undefined phase \"{target}\".",
                phase.key
            ));
        }
        nexts.push(next);
    }

    for (phase, next) in ordered.iter().zip(&nexts) {
        check_phase(phase, next)?;
    }
    Ok(())
}

fn check_phase(phase: &Phase, next: &[&str]) -> Check {
    let kind = phase.kind().ok_or(Problem::Unported)?;
    if kind == "working" {
        check_runner(phase)?;
        check_auto_start(phase)?;
        let has_exit_tool = check_exit_tool(phase)?;
        check_tools(phase)?;
        if has_exit_tool && next.is_empty() {
            return fail(format!(
                "Phase \"{}\" exit tool needs a next phase to move the card to.",
                phase.key
            ));
        }
    }
    check_outcomes(phase, kind, next)?;
    if !phase
        .fields
        .get("name")
        .is_some_and(|name| text_ok(name, MAX_NAME))
    {
        return fail(format!("Phase \"{}\" must declare a name.", phase.key));
    }
    match phase.fields.get("description") {
        None | Some(Value::Null) => Ok(()),
        Some(description) if text_ok(description, MAX_DESCRIPTION) => Ok(()),
        Some(_) => fail(format!(
            "Phase \"{}\" description must be non-empty text of at most 2000 characters.",
            phase.key
        )),
    }
}

fn check_runner(phase: &Phase) -> Check {
    let id = phase.key;
    let empty = Map::new();
    let runner = match phase.fields.get("runner") {
        None | Some(Value::Null | Value::Bool(false)) => &empty,
        Some(Value::Object(runner)) => runner,
        Some(Value::String(text)) if !text.is_empty() => {
            return fail(format!(
                "Phase \"{id}\" runner may only set agentId, skill, context, instructions and goal."
            ));
        }
        Some(Value::String(_)) => &empty,
        Some(_) => return unported(),
    };
    if !only_keys(runner, &RUNNER_KEYS) {
        return fail(format!(
            "Phase \"{id}\" runner may only set agentId, skill, context, instructions and goal."
        ));
    }
    let context_ok = match runner.get("context") {
        None | Some(Value::Null) => true,
        Some(Value::String(context)) => identifier_of_max(context, 32),
        Some(_) => false,
    };
    if !context_ok {
        return fail(format!(
            "Working phase \"{id}\" must declare a valid context."
        ));
    }
    match runner.get("agentId") {
        None | Some(Value::Null) => {}
        Some(Value::String(agent)) if agent == FACTORY_AGENT_ID => {}
        Some(Value::String(agent)) => {
            return fail(format!(
                "Phase \"{id}\" names unknown agent \"{agent}\"; Factory runs \"{FACTORY_AGENT_ID}\"."
            ));
        }
        Some(other) => {
            let Some(agent) = js_scalar(other) else {
                return unported();
            };
            return fail(format!(
                "Phase \"{id}\" names unknown agent \"{agent}\"; Factory runs \"{FACTORY_AGENT_ID}\"."
            ));
        }
    }
    if let Some(skill) = runner.get("skill")
        && !skill.as_str().is_some_and(skill_name)
    {
        return fail(format!("Phase \"{id}\" runner.skill must be a skill name."));
    }
    match runner.get("instructions") {
        None => {}
        Some(text) if text_ok(text, MAX_INSTRUCTIONS) => {}
        Some(_) => {
            return fail(format!(
                "Phase \"{id}\" runner.instructions must be non-empty text of at most 1000 characters."
            ));
        }
    }
    if let Some(goal) = runner.get("goal") {
        check_goal(id, goal)?;
        if !runner.contains_key("skill") {
            return fail(format!(
                "Phase \"{id}\" runner.goal needs runner.skill: the skill's run pursues the goal."
            ));
        }
    }
    Ok(())
}

fn check_goal(id: &str, goal: &Value) -> Check {
    let shape = format!("Phase \"{id}\" runner.goal may only set objective and maxRuns.");
    let Value::Object(goal) = goal else {
        return fail(shape);
    };
    if !only_keys(goal, &GOAL_KEYS) {
        return fail(shape);
    }
    match goal.get("objective") {
        None => fail(format!(
            "Phase \"{id}\" runner.goal must state an objective."
        )),
        Some(text) if text_ok(text, MAX_OBJECTIVE) => Ok(()),
        Some(_) => fail(format!(
            "Phase \"{id}\" runner.goal.objective must be non-empty text of at most 2000 characters."
        )),
    }?;
    if let Some(runs) = goal.get("maxRuns") {
        let whole = runs
            .as_f64()
            .is_some_and(|runs| runs.fract() == 0.0 && (1.0..=MAX_GOAL_RUNS).contains(&runs));
        if !whole {
            return fail(format!(
                "Phase \"{id}\" runner.goal.maxRuns must be a whole number from 1 to 50."
            ));
        }
    }
    Ok(())
}

fn check_auto_start(phase: &Phase) -> Check {
    let Some(when) = phase
        .fields
        .get("autoStartWhen")
        .filter(|value| !value.is_null())
    else {
        return Ok(());
    };
    if let Some(message) = rule_group_normalize_error(when, 1) {
        return fail(format!(
            "Phase \"{}\" autoStartWhen is not a valid condition: {}",
            phase.key, message
        ));
    }
    if phase.fields.get("autoStart").and_then(Value::as_bool) != Some(true) {
        return fail(format!(
            "Phase \"{}\" autoStartWhen needs autoStart.",
            phase.key
        ));
    }
    Ok(())
}

fn check_exit_tool(phase: &Phase) -> Result<bool, Problem> {
    let id = phase.key;
    let shape = format!(
        "Phase \"{id}\" exitTool must be a tool name or {{ id, autoApprove, autoApproveWhen }}."
    );
    let tool = match phase.fields.get("exitTool") {
        None | Some(Value::Null | Value::Bool(false)) => return Ok(false),
        Some(Value::Object(tool)) => tool,
        Some(Value::String(text)) if text.is_empty() => return Ok(false),
        Some(Value::String(_)) => return Err(Problem::Message(shape)),
        Some(_) => return Err(Problem::Unported),
    };
    if !only_keys(tool, &EXIT_TOOL_KEYS) {
        return Err(Problem::Message(shape));
    }
    let name = match tool.get("id").and_then(Value::as_str) {
        Some(name) if identifier_of_max(name, 128) => name,
        _ => {
            return Err(Problem::Message(format!(
                "Phase \"{id}\" exitTool has an invalid tool name."
            )));
        }
    };
    if MOVE_TOOLS.contains(&name) {
        return Err(Problem::Message(format!(
            "Phase \"{id}\" cannot end with {name}: that tool already ends the phase."
        )));
    }
    let auto_approve = match tool.get("autoApprove") {
        None => false,
        Some(Value::Bool(flag)) => *flag,
        Some(_) => {
            return Err(Problem::Message(format!(
                "Phase \"{id}\" exitTool.autoApprove must be a boolean."
            )));
        }
    };
    if let Some(group) = tool.get("autoApproveWhen") {
        if let Some(message) = rule_group_normalize_error(group, 1) {
            return Err(Problem::Message(format!(
                "Phase \"{id}\" exitTool.autoApproveWhen is not a valid condition: {}",
                message
            )));
        }
        if !auto_approve {
            return Err(Problem::Message(format!(
                "Phase \"{id}\" exitTool.autoApproveWhen needs autoApprove."
            )));
        }
    }
    Ok(true)
}

fn check_tools(phase: &Phase) -> Check {
    let id = phase.key;
    let Some(value) = phase
        .fields
        .get("tools")
        .filter(|value| js_length_truthy(value))
    else {
        return Ok(());
    };
    let Value::Array(tools) = value else {
        return fail(format!(
            "Phase \"{id}\" tools must be a list of Factory tool names."
        ));
    };
    for tool in tools {
        if tool
            .as_str()
            .is_some_and(|name| PHASE_TOOLS.contains(&name))
        {
            continue;
        }
        let Some(text) = js_scalar(tool) else {
            return unported();
        };
        return fail(format!(
            "Phase \"{id}\" tools: {text} is not a Factory phase tool."
        ));
    }
    Ok(())
}

fn check_outcomes(phase: &Phase, kind: &str, next: &[&str]) -> Check {
    let id = phase.key;
    let Some(value) = phase
        .fields
        .get("outcomes")
        .filter(|value| js_length_truthy(value))
    else {
        return Ok(());
    };
    let Value::Array(outcomes) = value else {
        return unported();
    };
    if kind != "working" {
        return fail(format!(
            "Phase \"{id}\" is {kind}; only a working phase lists outcomes."
        ));
    }
    if outcomes.len() > MAX_OUTCOMES {
        return fail(format!(
            "Phase \"{id}\" outcomes must list 1 to 20 outcomes."
        ));
    }
    let listed = if next.is_empty() {
        "none".to_owned()
    } else {
        next.join(", ")
    };
    let mut keys = HashSet::new();
    for outcome in outcomes {
        let fields = match outcome {
            Value::Object(fields) if only_keys(fields, &OUTCOME_KEYS) => fields,
            _ => {
                return fail(format!(
                    "Phase \"{id}\" outcomes may only set key, label and to."
                ));
            }
        };
        let key = match fields.get("key").and_then(Value::as_str) {
            Some(key) if identifier(key) => key,
            _ => {
                return fail(format!(
                    "Phase \"{id}\" outcome key must be a valid board identifier."
                ));
            }
        };
        if !keys.insert(key) {
            return fail(format!(
                "Phase \"{id}\" declares outcome \"{key}\" more than once."
            ));
        }
        match fields.get("label") {
            None => {
                return fail(format!("Phase \"{id}\" outcome \"{key}\" needs a label."));
            }
            Some(label) if text_ok(label, MAX_NAME) => {}
            Some(_) => {
                return fail(format!(
                    "Phase \"{id}\" outcome \"{key}\" label must be non-empty text of at most 128 characters."
                ));
            }
        }
        let shown = match fields.get("to") {
            Some(Value::String(to)) if next.contains(&to.as_str()) => None,
            Some(Value::String(to)) => Some(to.as_str()),
            None => Some("undefined"),
            Some(Value::Null) => Some("null"),
            Some(_) => return unported(),
        };
        if let Some(shown) = shown {
            return fail(format!(
                "Phase \"{id}\" outcome \"{key}\" goes to \"{shown}\", which is not one of its nextPhases ({listed})."
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::{Problem, first_error};

    fn message(text: &str) -> Problem {
        Problem::Message(text.to_owned())
    }

    fn board(phases: Value) -> Value {
        json!({ "key": "custom", "name": "Custom", "phases": phases })
    }

    #[test]
    fn empty_board_names_the_phase_requirement() {
        assert_eq!(
            first_error(&board(json!([]))),
            message("A board must define at least one phase.")
        );
    }

    #[test]
    fn repeated_phase_key_is_refused_before_the_board_fields() {
        let definition = json!({
            "key": "custom",
            "name": null,
            "phases": [
                { "key": "a", "name": "A", "kind": "resting" },
                { "key": "a", "name": "A again", "kind": "resting" }
            ]
        });
        assert_eq!(
            first_error(&definition),
            message("Board \"custom\" declares phase \"a\" more than once.")
        );
    }

    #[test]
    fn unnamed_board_is_refused() {
        let definition =
            json!({ "key": "custom", "phases": [{ "key": "a", "name": "A", "kind": "resting" }] });
        assert_eq!(
            first_error(&definition),
            message("Board \"custom\" must declare a name.")
        );
    }

    #[test]
    fn phase_without_a_kind_is_refused() {
        assert_eq!(
            first_error(&board(
                json!([{ "key": "a", "name": "A", "kind": "queued" }])
            )),
            message("Phase \"a\" must declare kind 'resting', 'working', or 'terminal'.")
        );
    }

    #[test]
    fn resting_phase_cannot_declare_a_runner() {
        assert_eq!(
            first_error(&board(json!([
                { "key": "a", "name": "A", "kind": "resting", "runner": { "skill": "triage" } }
            ]))),
            message("Phase \"a\" is resting and cannot declare runner.")
        );
    }

    #[test]
    fn initial_phase_must_rest() {
        assert_eq!(
            first_error(&board(
                json!([{ "key": "a", "name": "A", "kind": "working" }])
            )),
            message("Initial phase \"a\" must be a resting phase.")
        );
    }

    #[test]
    fn transition_to_an_undefined_phase_is_refused() {
        assert_eq!(
            first_error(&board(json!([
                { "key": "a", "name": "A", "kind": "resting", "nextPhases": ["ghost"] }
            ]))),
            message("Phase \"a\" targets undefined phase \"ghost\".")
        );
    }

    #[test]
    fn working_runner_may_only_name_factory_agent() {
        assert_eq!(
            first_error(&board(json!([
                { "key": "a", "name": "A", "kind": "resting" },
                { "key": "b", "name": "B", "kind": "working", "runner": { "agentId": "other" } }
            ]))),
            message("Phase \"b\" names unknown agent \"other\"; Factory runs \"code-agent\".")
        );
    }

    #[test]
    fn exit_tool_needs_a_next_phase() {
        assert_eq!(
            first_error(&board(json!([
                { "key": "a", "name": "A", "kind": "resting" },
                { "key": "b", "name": "B", "kind": "working", "nextPhases": [],
                  "exitTool": { "id": "factory_review_source" } }
            ]))),
            message("Phase \"b\" exit tool needs a next phase to move the card to.")
        );
    }

    #[test]
    fn well_formed_board_has_no_compile_error() {
        assert_eq!(
            first_error(&board(json!([
                { "key": "a", "name": "A", "kind": "resting" },
                { "key": "b", "name": "B", "kind": "terminal" }
            ]))),
            Problem::Valid
        );
    }
}
