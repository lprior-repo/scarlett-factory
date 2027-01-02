use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompiledBoard {
    pub initial_phase: String,
    pub phases: Vec<(String, String)>,
    pub edges: Vec<(String, Vec<String>)>,
    pub pr_review_phase: Option<String>,
    pub build_phase: Option<String>,
    pub roles: Vec<(String, String)>,
}

fn parse_phases(object: &serde_json::Map<String, Value>) -> Option<(String, Vec<Phase>)> {
    let board_key = object.get("key")?.as_str()?;
    let board_name = object.get("name")?.as_str()?;
    if !identifier(board_key) || !valid_text(board_name, 128) {
        return None;
    }
    if let Some(description) = object.get("description").filter(|value| !value.is_null())
        && !valid_text(description.as_str()?, 2000)
    {
        return None;
    }
    let input_phases = object.get("phases")?.as_array()?;
    let initial_phase = input_phases
        .first()?
        .as_object()?
        .get("key")?
        .as_str()?
        .to_owned();
    let keys = input_phases
        .iter()
        .map(|phase| phase.as_object()?.get("key")?.as_str().map(str::to_owned))
        .collect::<Option<Vec<_>>>()?;
    let parsed = input_phases
        .iter()
        .map(|phase| parse_phase(phase, &keys))
        .collect::<Option<Vec<_>>>()?;
    if parsed
        .iter()
        .map(|phase| phase.key.as_str())
        .collect::<std::collections::HashSet<_>>()
        .len()
        != parsed.len()
    {
        return None;
    }
    let by_key = parsed
        .iter()
        .map(|phase| (phase.key.as_str(), phase))
        .collect::<std::collections::HashMap<_, _>>();
    if !parsed.iter().all(|phase| identifier(&phase.key))
        || !parsed.iter().all(|phase| {
            phase
                .next
                .iter()
                .all(|target| by_key.contains_key(target.as_str()))
        })
        || by_key
            .get(initial_phase.as_str())
            .is_none_or(|phase| phase.kind != "resting")
    {
        return None;
    }
    Some((initial_phase, parsed))
}

fn uses_tool(phase: &Phase, tool: &str) -> bool {
    phase.tools.iter().any(|candidate| candidate == tool)
}

fn review_phases(ordered: &[Phase]) -> (Option<String>, Option<String>) {
    let pr_review_phase = ordered
        .iter()
        .find(|phase| {
            phase.kind == "working"
                && phase.context == "review"
                && uses_tool(phase, "factory_review_source")
        })
        .map(|phase| phase.key.clone());
    let self_review = ordered
        .iter()
        .find(|phase| {
            Some(phase.key.as_str()) != pr_review_phase.as_deref()
                && phase.kind == "working"
                && phase.context == "review"
                && uses_tool(phase, "factory_record_review_verdict")
                && !uses_tool(phase, "factory_review_source")
        })
        .map(|phase| phase.key.as_str());
    let handoff = self_review.or(pr_review_phase.as_deref());
    let build_phase = handoff
        .and_then(|handoff_key| {
            ordered.iter().rev().find(|phase| {
                phase.kind == "working"
                    && Some(phase.key.as_str()) != pr_review_phase.as_deref()
                    && Some(phase.key.as_str()) != self_review
                    && phase.next.iter().any(|target| target == handoff_key)
            })
        })
        .map(|phase| phase.key.clone());
    (pr_review_phase, build_phase)
}

pub fn compile(board: &Value) -> Option<CompiledBoard> {
    let object = board.as_object()?;
    let (initial_phase, parsed) = parse_phases(object)?;
    let ordered = js_object_order(parsed);
    let edges = ordered
        .iter()
        .map(|phase| (phase.key.clone(), phase.exits.clone()))
        .collect();
    let (pr_review_phase, build_phase) = review_phases(&ordered);
    let roles = ordered
        .iter()
        .filter(|phase| phase.kind == "working")
        .map(|phase| (phase.key.clone(), phase.context.clone()))
        .collect();
    Some(CompiledBoard {
        initial_phase,
        phases: ordered
            .into_iter()
            .map(|phase| (phase.key.clone(), phase.kind.to_owned()))
            .collect(),
        edges,
        pr_review_phase,
        build_phase,
        roles,
    })
}

pub fn human_edges<'a>(compiled: &'a CompiledBoard, phase: &str) -> Option<&'a [String]> {
    compiled
        .edges
        .iter()
        .find(|(key, _)| key == phase)
        .map(|(_, exits)| exits.as_slice())
}

pub fn valid_create_input(board: &Value) -> bool {
    const FIELDS: &[&str] = &["key", "name", "description", "phases"];
    const PHASE_FIELDS: &[&str] = &[
        "key",
        "name",
        "description",
        "kind",
        "runner",
        "nextPhases",
        "autoStart",
        "autoStartWhen",
        "exitTool",
        "tools",
        "outcomes",
    ];
    let Some(object) = board.as_object() else {
        return false;
    };
    only_keys(object, FIELDS)
        && object
            .get("phases")
            .and_then(Value::as_array)
            .is_some_and(|phases| {
                phases.iter().all(|phase| {
                    phase.as_object().is_some_and(|phase| {
                        only_keys(phase, PHASE_FIELDS)
                            && phase.get("autoStart").is_none_or(Value::is_boolean)
                            && phase
                                .get("exitTool")
                                .is_none_or(|v| v.is_null() || v.is_object())
                            && ["tools", "outcomes"].into_iter().all(|key| {
                                phase.get(key).is_none_or(|v| v.is_null() || v.is_array())
                            })
                            && phase.get("runner").is_none_or(|runner| {
                                runner.is_null()
                                    || runner.as_object().is_some_and(|runner| {
                                        !runner.contains_key("agentId")
                                            && runner.get("context").is_none_or(Value::is_string)
                                    })
                            })
                    })
                })
            })
        && compile(board).is_some()
        && json_numbers_match_js(board)
}

fn json_numbers_match_js(value: &Value) -> bool {
    match value {
        Value::Number(number) => number
            .as_f64()
            .is_some_and(|n| ryu_js::Buffer::new().format_finite(n) == number.to_string()),
        Value::Array(items) => items.iter().all(json_numbers_match_js),
        Value::Object(fields) => fields.values().all(json_numbers_match_js),
        _ => true,
    }
}

struct Phase {
    key: String,
    kind: &'static str,
    next: Vec<String>,
    exits: Vec<String>,
    context: String,
    tools: Vec<String>,
}

fn parse_phase(value: &Value, keys: &[String]) -> Option<Phase> {
    let phase = value.as_object()?;
    let key = phase.get("key")?.as_str()?.to_owned();
    let name = phase.get("name")?.as_str()?;
    if !valid_text(name, 128) {
        return None;
    }
    if let Some(description) = phase.get("description").filter(|value| !value.is_null())
        && !valid_text(description.as_str()?, 2000)
    {
        return None;
    }
    let kind = match phase.get("kind")?.as_str()? {
        "resting" => "resting",
        "working" => "working",
        "terminal" => "terminal",
        _ => return None,
    };
    let next = parse_next(phase, keys, &key, kind)?;
    let exits = next.clone();
    let runner = phase.get("runner").filter(|value| js_truthy(value));
    let auto_start = phase.get("autoStart").is_some_and(js_truthy);
    let auto_start_when = phase.get("autoStartWhen").filter(|value| !value.is_null());
    let exit_tool = phase.get("exitTool").filter(|value| js_truthy(value));
    let tools_value = phase.get("tools").filter(|value| js_length_truthy(value));
    if kind != "working"
        && (runner.is_some()
            || auto_start
            || auto_start_when.is_some()
            || exit_tool.is_some()
            || tools_value.is_some())
    {
        return None;
    }
    let context = if kind == "working" {
        runner_context(runner)?
    } else {
        String::new()
    };
    if let Some(condition) = auto_start_when
        && (!auto_start || !valid_group(condition, 1))
    {
        return None;
    }
    let tools = parse_tools(tools_value)?;
    if let Some(exit_tool) = exit_tool
        && (exit_tool.as_object().is_none() || !valid_exit_tool(exit_tool) || next.is_empty())
    {
        return None;
    }
    let next = apply_outcomes(phase, kind, next)?;
    Some(Phase {
        key,
        kind,
        next,
        exits,
        context,
        tools,
    })
}

fn parse_next(
    phase: &serde_json::Map<String, Value>,
    keys: &[String],
    key: &str,
    kind: &str,
) -> Option<Vec<String>> {
    match phase.get("nextPhases") {
        None | Some(Value::Null) if kind == "terminal" => Some(Vec::new()),
        None | Some(Value::Null) => Some(
            keys.iter()
                .filter(|other| *other != &key)
                .cloned()
                .collect(),
        ),
        Some(Value::Array(values)) => values
            .iter()
            .map(|value| value.as_str().map(str::to_owned))
            .collect::<Option<Vec<_>>>(),
        _ => None,
    }
}

fn parse_tools(tools_value: Option<&Value>) -> Option<Vec<String>> {
    match tools_value {
        None => Some(Vec::new()),
        Some(Value::Array(values)) => values
            .iter()
            .map(|value| match value.as_str()? {
                "factory_record_review_verdict" | "factory_review_source" => {
                    value.as_str().map(str::to_owned)
                }
                _ => None,
            })
            .collect::<Option<Vec<_>>>(),
        Some(_) => None,
    }
}

fn apply_outcomes(
    phase: &serde_json::Map<String, Value>,
    kind: &str,
    mut next: Vec<String>,
) -> Option<Vec<String>> {
    let outcomes = match phase
        .get("outcomes")
        .filter(|value| js_length_truthy(value))
    {
        Some(outcomes) => outcomes,
        None => return Some(next),
    };
    if let Some(values) = outcomes.as_array() {
        if kind != "working" || values.len() > 20 || !valid_outcomes(values, &next) {
            return None;
        }
    } else if let Some(object) = outcomes.as_object() {
        next.extend(
            object
                .values()
                .map(|value| value.as_str().map(str::to_owned))
                .collect::<Option<Vec<_>>>()?,
        );
    } else if let Some(text) = outcomes.as_str() {
        next.extend(text.chars().map(|character| character.to_string()));
    }
    Some(next)
}

pub use crate::domain::js_text::js_truthy;

pub fn js_length_truthy(value: &Value) -> bool {
    match value {
        Value::Array(values) => !values.is_empty(),
        Value::String(value) => value.encode_utf16().count() > 0,
        Value::Object(object) => object.get("length").is_some_and(js_truthy),
        _ => false,
    }
}

fn runner_context(runner: Option<&Value>) -> Option<String> {
    let Some(runner) = runner else {
        return Some("work".to_owned());
    };
    let object = runner.as_object()?;
    if !only_keys(
        object,
        &["agentId", "skill", "context", "instructions", "goal"],
    ) {
        return None;
    }
    if let Some(agent_id) = object.get("agentId").filter(|value| !value.is_null())
        && agent_id.as_str()? != "code-agent"
    {
        return None;
    }
    let context = match object.get("context") {
        None | Some(Value::Null) => "work",
        Some(value) => value.as_str()?,
    };
    if !identifier_of_max(context, 32) {
        return None;
    }
    if let Some(skill) = object.get("skill") {
        let skill = skill.as_str()?;
        if skill.encode_utf16().count() > 128
            || !skill.split('-').all(|part| {
                !part.is_empty()
                    && part
                        .bytes()
                        .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
            })
        {
            return None;
        }
    }
    if let Some(instructions) = object.get("instructions")
        && !valid_text(instructions.as_str()?, 1000)
    {
        return None;
    }
    if let Some(goal) = object.get("goal") {
        let goal = goal.as_object()?;
        if !only_keys(goal, &["objective", "maxRuns"])
            || !valid_text(goal.get("objective")?.as_str()?, 2000)
        {
            return None;
        }
        if let Some(max_runs) = goal.get("maxRuns") {
            let value = max_runs.as_f64()?;
            if value.fract() != 0.0 || !(1.0..=50.0).contains(&value) {
                return None;
            }
        }
        if !object.contains_key("skill") {
            return None;
        }
    }
    Some(context.to_owned())
}

fn valid_exit_tool(value: &Value) -> bool {
    let Some(object) = value.as_object() else {
        return false;
    };
    if !only_keys(object, &["id", "autoApprove", "autoApproveWhen"]) {
        return false;
    }
    let Some(id) = object.get("id").and_then(Value::as_str) else {
        return false;
    };
    if id.is_empty()
        || id.encode_utf16().count() > 128
        || !identifier(id)
        || matches!(
            id,
            "factory_transition_work_item" | "factory_report_outcome"
        )
    {
        return false;
    }
    if object
        .get("autoApprove")
        .is_some_and(|value| !value.is_boolean())
    {
        return false;
    }
    match object.get("autoApproveWhen") {
        Some(group) => {
            object.get("autoApprove").and_then(Value::as_bool) == Some(true)
                && valid_group(group, 1)
        }
        None => true,
    }
}

fn valid_outcomes(values: &[Value], next: &[String]) -> bool {
    let keys = values
        .iter()
        .map(|outcome| {
            let object = outcome.as_object()?;
            if !only_keys(object, &["key", "label", "to"]) {
                return None;
            }
            let key = object.get("key")?.as_str()?;
            let label = object.get("label")?.as_str()?;
            let to = object.get("to")?.as_str()?;
            (identifier(key) && valid_text(label, 128) && next.iter().any(|target| target == to))
                .then_some(key)
        })
        .collect::<Option<Vec<_>>>();
    keys.is_some_and(|keys| {
        keys.iter().collect::<std::collections::HashSet<_>>().len() == keys.len()
    })
}

pub fn valid_group(value: &Value, depth: usize) -> bool {
    let Some(object) = value.as_object() else {
        return false;
    };
    if !only_keys(object, &["operator", "conditions"]) {
        return false;
    }
    if !matches!(
        object.get("operator").and_then(Value::as_str),
        Some("AND" | "OR")
    ) {
        return false;
    }
    let Some(conditions) = object.get("conditions").and_then(Value::as_array) else {
        return false;
    };
    if conditions.is_empty() || conditions.len() > 20 {
        return false;
    }
    conditions.iter().all(|member| {
        if member
            .as_object()
            .is_some_and(|object| object.contains_key("conditions"))
        {
            depth < 3 && valid_group(member, depth + 1)
        } else {
            valid_condition(member)
        }
    })
}

const CONDITION_FIELDS: &[&str] = &[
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
const CONDITION_OPERATORS: &[&str] = &[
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

fn valid_condition(value: &Value) -> bool {
    let Some(object) = value.as_object() else {
        return false;
    };
    if !only_keys(object, &["field", "operator", "value"]) {
        return false;
    }
    let Some(field) = object.get("field").and_then(Value::as_str) else {
        return false;
    };
    let field = if field == "author.trusted" {
        "item.trusted"
    } else {
        field
    };
    let Some(operator) = object.get("operator").and_then(Value::as_str) else {
        return false;
    };
    if !CONDITION_FIELDS.contains(&field) || !CONDITION_OPERATORS.contains(&operator) {
        return false;
    }
    let value = object.get("value");
    if matches!(operator, "exists" | "not_exists") {
        return value.is_none();
    }
    let Some(value) = value else {
        return false;
    };
    if let Some(values) = value.as_array() {
        values.len() <= 100
            && values.iter().all(scalar_value)
            && matches!(operator, "in" | "not_in")
    } else {
        scalar_value(value)
            && !matches!(operator, "in" | "not_in")
            && (!matches!(
                operator,
                "greater_than" | "less_than" | "greater_than_or_equal" | "less_than_or_equal"
            ) || value.as_f64().is_some())
    }
}

fn scalar_value(entry: &Value) -> bool {
    entry.as_bool().is_some()
        || entry.as_f64().is_some()
        || entry
            .as_str()
            .is_some_and(|text| text.encode_utf16().count() <= 500)
}

fn js_object_order(phases: Vec<Phase>) -> Vec<Phase> {
    let mut phases = phases;
    phases.sort_by_key(|phase| phase_order_key(&phase.key));
    phases
}

pub fn phase_order_key(key: &str) -> u32 {
    match array_index(key) {
        Some(index) => index,
        None => u32::MAX,
    }
}

fn array_index(key: &str) -> Option<u32> {
    if key.is_empty() || key.len() > 10 || key.starts_with('0') && key != "0" {
        return None;
    }
    let index = match key.parse::<u32>() {
        Ok(index) => index,
        Err(_) => return None,
    };
    (index < u32::MAX && index.to_string() == key).then_some(index)
}

pub fn only_keys(object: &serde_json::Map<String, Value>, allowed: &[&str]) -> bool {
    object.keys().all(|key| allowed.contains(&key.as_str()))
}

pub fn valid_text(value: &str, maximum: usize) -> bool {
    !value.trim_matches(js_whitespace).is_empty() && value.encode_utf16().count() <= maximum
}

fn js_whitespace(character: char) -> bool {
    matches!(character, '\u{0009}'..='\u{000d}' | '\u{0020}' | '\u{00a0}' | '\u{1680}' | '\u{2000}'..='\u{200a}' | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}' | '\u{feff}')
}

pub fn identifier(value: &str) -> bool {
    identifier_of_max(value, 128)
}

pub fn identifier_of_max(value: &str, maximum: usize) -> bool {
    let mut bytes = value.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    let valid_first = first.is_ascii_alphanumeric();
    valid_first
        && value.encode_utf16().count() <= maximum
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

#[test]
fn terminal_human_exits_only_come_from_explicit_next_phases() {
    let board = compile(&serde_json::json!({
        "key": "work", "name": "Work",
        "phases": [
            {"key": "intake", "name": "Intake", "kind": "resting"},
            {"key": "absent", "name": "Absent", "kind": "terminal"},
            {"key": "null", "name": "Null", "kind": "terminal", "nextPhases": null},
            {"key": "reopen", "name": "Reopen", "kind": "terminal", "nextPhases": ["intake"]}
        ]
    }))
    .expect("valid board");
    assert_eq!(human_edges(&board, "absent"), Some([].as_slice()));
    assert_eq!(human_edges(&board, "null"), Some([].as_slice()));
    assert_eq!(
        human_edges(&board, "reopen"),
        Some([String::from("intake")].as_slice())
    );
}

#[test]
fn working_phases_use_the_runner_context_as_the_decision_role() {
    let board = compile(&serde_json::json!({
        "key": "work", "name": "Work",
        "phases": [
            {"key": "intake", "name": "Intake", "kind": "resting"},
            {"key": "planning", "name": "Planning", "kind": "working"},
            {"key": "review", "name": "Review", "kind": "working", "runner": {"context": "review"}}
        ]
    }))
    .expect("valid board");
    assert_eq!(
        board.roles,
        [
            ("planning".into(), "work".into()),
            ("review".into(), "review".into()),
        ]
    );
}
