use std::borrow::Cow;
use std::fmt::Display;

use serde_json::{Map, Value};

use super::factory_board_compile_errors::{KINDS, PHASE_TOOLS, Problem, first_error};
use super::factory_js_text::json_type;

pub(super) enum Shape {
    Clean,
    Refused(String),
    Unported,
}

const BOARD_KEYS: &[&str] = &["key", "name", "description", "phases"];
const PHASE_KEYS: &[&str] = &[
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
const RUNNER_KEYS: &[&str] = &["skill", "context", "instructions", "goal"];
const GOAL_KEYS: &[&str] = &["objective", "maxRuns"];
const EXIT_TOOL_KEYS: &[&str] = &["id", "autoApprove", "autoApproveWhen"];
const OUTCOME_KEYS: &[&str] = &["key", "label", "to"];
const MAX_RULE_GROUP_DEPTH: usize = 3;
const MAX_RULE_CONDITIONS: usize = 20;
const MAX_RULE_STRING_LENGTH: usize = 500;
const MAX_RULE_LIST_VALUES: usize = 100;
const RULE_OPERATORS: &[&str] = &[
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
const CARD_RULE_FIELDS: &[&str] = &[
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

pub(super) fn check(input: &Value) -> Shape {
    let mut walk = Walk::default();
    walk.board(input);
    if walk.aborting {
        return Shape::Refused(walk.message());
    }
    match first_error(&compile_input(input)) {
        Problem::Unported => Shape::Unported,
        Problem::Valid if walk.issues.is_empty() => Shape::Clean,
        Problem::Valid => Shape::Refused(walk.message()),
        Problem::Message(message) => {
            walk.issues.push(message);
            Shape::Refused(walk.message())
        }
    }
}

fn compile_input(input: &Value) -> Cow<'_, Value> {
    let has_agent = input
        .get("phases")
        .and_then(Value::as_array)
        .is_some_and(|phases| {
            phases.iter().any(|phase| {
                phase
                    .get("runner")
                    .and_then(Value::as_object)
                    .is_some_and(|runner| runner.contains_key("agentId"))
            })
        });
    if !has_agent {
        return Cow::Borrowed(input);
    }
    let mut stripped = input.clone();
    for phase in stripped
        .get_mut("phases")
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
    {
        if let Some(runner) = phase.get_mut("runner").and_then(Value::as_object_mut) {
            runner.remove("agentId");
        }
    }
    Cow::Owned(stripped)
}

#[derive(Clone, Copy)]
enum Kind {
    Str,
    Num,
    Bool,
    Arr,
    Obj,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Kind::Str => "string",
            Kind::Num => "number",
            Kind::Bool => "boolean",
            Kind::Arr => "array",
            Kind::Obj => "object",
        }
    }

    fn matches(self, value: &Value) -> bool {
        match self {
            Kind::Str => value.is_string(),
            Kind::Num => value.is_number(),
            Kind::Bool => value.is_boolean(),
            Kind::Arr => value.is_array(),
            Kind::Obj => value.is_object(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Presence {
    Required,
    Optional,
    Nullish,
}

#[derive(Default)]
struct Walk {
    issues: Vec<String>,
    aborting: bool,
}

impl Walk {
    fn message(&self) -> String {
        self.issues.join("; ")
    }

    fn issue(&mut self, path: &str, message: String, aborting: bool) {
        self.aborting |= aborting;
        self.issues.push(if path.is_empty() {
            message
        } else {
            format!("{path}: {message}")
        });
    }

    fn expected(&mut self, path: &str, kind: Kind, received: Option<&Value>) {
        let message = format!(
            "Invalid input: expected {}, received {}",
            kind.name(),
            json_type(received)
        );
        self.issue(path, message, true);
    }

    fn options(&mut self, path: &str, options: &[&str]) {
        let list = options
            .iter()
            .map(|option| format!("\"{option}\""))
            .collect::<Vec<_>>()
            .join("|");
        self.issue(
            path,
            format!("Invalid option: expected one of {list}"),
            true,
        );
    }

    fn field<'a>(
        &mut self,
        path: &str,
        object: &'a Map<String, Value>,
        key: &str,
        kind: Kind,
        presence: Presence,
    ) -> Option<&'a Value> {
        let value = object.get(key);
        match (value, presence) {
            (None, Presence::Optional | Presence::Nullish)
            | (Some(Value::Null), Presence::Nullish) => None,
            (Some(value), _) if kind.matches(value) => Some(value),
            _ => {
                self.expected(&join(path, key), kind, value);
                None
            }
        }
    }

    fn object_field<'a>(
        &mut self,
        path: &str,
        object: &'a Map<String, Value>,
        key: &str,
        presence: Presence,
    ) -> Option<&'a Map<String, Value>> {
        self.field(path, object, key, Kind::Obj, presence)
            .and_then(Value::as_object)
    }

    fn array_field<'a>(
        &mut self,
        path: &str,
        object: &'a Map<String, Value>,
        key: &str,
        presence: Presence,
    ) -> Option<&'a [Value]> {
        self.field(path, object, key, Kind::Arr, presence)
            .and_then(Value::as_array)
            .map(Vec::as_slice)
    }

    fn elements(&mut self, path: &str, items: &[Value], kind: Kind) {
        for (index, item) in items.iter().enumerate() {
            if !kind.matches(item) {
                self.expected(&join(path, index), kind, Some(item));
            }
        }
    }

    fn unrecognized(&mut self, path: &str, object: &Map<String, Value>, known: &[&str]) {
        let unknown: Vec<&String> = object
            .keys()
            .filter(|key| !known.contains(&key.as_str()))
            .collect();
        if unknown.is_empty() {
            return;
        }
        let names = unknown
            .iter()
            .map(|key| format!("\"{key}\""))
            .collect::<Vec<_>>()
            .join(", ");
        let label = if unknown.len() == 1 { "key" } else { "keys" };
        self.issue(path, format!("Unrecognized {label}: {names}"), false);
    }

    fn rule_group(&mut self, path: &str, group: &Value, depth: usize) {
        let Some(fields) = group.as_object() else {
            return self.expected(path, Kind::Obj, Some(group));
        };
        if !fields
            .get("operator")
            .and_then(Value::as_str)
            .is_some_and(|operator| matches!(operator, "AND" | "OR"))
        {
            self.options(&join(path, "operator"), &["AND", "OR"]);
            return;
        }
        let Some(conditions) = fields.get("conditions").and_then(Value::as_array) else {
            return self.expected(
                &join(path, "conditions"),
                Kind::Arr,
                fields.get("conditions"),
            );
        };
        if conditions.is_empty() {
            self.issue(
                &join(path, "conditions"),
                "Too small: expected array to have >=1 items".to_owned(),
                false,
            );
            return;
        }
        if conditions.len() > MAX_RULE_CONDITIONS {
            self.issue(
                &join(path, "conditions"),
                "Too big: expected array to have <=20 items".to_owned(),
                false,
            );
            return;
        }
        let conditions_path = join(path, "conditions");
        for (index, member) in conditions.iter().enumerate() {
            self.rule_member(&join(&conditions_path, index), member, depth);
        }
        self.unrecognized(path, fields, &["operator", "conditions"]);
    }

    fn rule_member(&mut self, path: &str, member: &Value, depth: usize) {
        if member.get("conditions").is_some() {
            if depth >= MAX_RULE_GROUP_DEPTH {
                self.issue(path, "Invalid input".to_owned(), true);
            } else {
                self.rule_group(path, member, depth + 1);
            }
            return;
        }
        self.rule_leaf(path, member);
    }

    fn rule_leaf(&mut self, path: &str, leaf: &Value) {
        let Some(fields) = leaf.as_object() else {
            return self.issue(path, "Invalid input".to_owned(), true);
        };
        let field = fields.get("field").and_then(Value::as_str).map(|field| {
            if field == "author.trusted" {
                "item.trusted"
            } else {
                field
            }
        });
        let field_ok = field
            .filter(|field| CARD_RULE_FIELDS.contains(field))
            .is_some();
        let Some(operator) = fields
            .get("operator")
            .and_then(Value::as_str)
            .filter(|operator| RULE_OPERATORS.contains(operator))
            .filter(|_| field_ok)
        else {
            return self.issue(path, "Invalid input".to_owned(), true);
        };
        if let Some(value) = fields.get("value") {
            match value {
                Value::String(text) if text.encode_utf16().count() > MAX_RULE_STRING_LENGTH => {
                    self.issue(
                        &join(path, "value"),
                        "Too big: expected string to have <=500 characters".to_owned(),
                        false,
                    );
                }
                Value::Array(values)
                    if values.len() > MAX_RULE_LIST_VALUES || !values.iter().all(rule_scalar) =>
                {
                    return self.issue(path, "Invalid input".to_owned(), true);
                }
                Value::Array(values) => {
                    if values
                        .iter()
                        .filter_map(Value::as_str)
                        .any(|text| text.encode_utf16().count() > MAX_RULE_STRING_LENGTH)
                    {
                        self.issue(
                            &join(path, "value"),
                            "Too big: expected string to have <=500 characters".to_owned(),
                            false,
                        );
                    }
                }
                Value::Object(_) | Value::Null => {
                    return self.issue(path, "Invalid input".to_owned(), true);
                }
                _ => {}
            }
        }
        self.unrecognized(path, fields, &["field", "operator", "value"]);
        let value = fields.get("value");
        if matches!(operator, "exists" | "not_exists") {
            if value.is_some() {
                self.issue(
                    &join(path, "value"),
                    format!("'{operator}' takes no value."),
                    false,
                );
            }
        } else if value.is_none() {
            self.issue(
                &join(path, "value"),
                format!("'{operator}' needs a value."),
                false,
            );
        } else if matches!(operator, "in" | "not_in") != value.is_some_and(Value::is_array) {
            let expectation = if matches!(operator, "in" | "not_in") {
                "a list"
            } else {
                "a single"
            };
            self.issue(
                &join(path, "value"),
                format!("'{operator}' needs {expectation} value."),
                false,
            );
        } else if matches!(
            operator,
            "greater_than" | "less_than" | "greater_than_or_equal" | "less_than_or_equal"
        ) && !value.is_some_and(Value::is_number)
        {
            self.issue(
                &join(path, "value"),
                format!("'{operator}' needs a number."),
                false,
            );
        }
    }

    fn board(&mut self, input: &Value) {
        let Some(object) = input.as_object() else {
            return self.expected("", Kind::Obj, Some(input));
        };
        self.field("", object, "key", Kind::Str, Presence::Required);
        self.field("", object, "name", Kind::Str, Presence::Required);
        self.field("", object, "description", Kind::Str, Presence::Nullish);
        if let Some(phases) = self.array_field("", object, "phases", Presence::Required) {
            if phases.is_empty() {
                self.issue(
                    "phases",
                    "A board must define at least one phase.".to_owned(),
                    false,
                );
            }
            for (index, phase) in phases.iter().enumerate() {
                self.phase(&join("phases", index), phase);
            }
        }
        self.unrecognized("", object, BOARD_KEYS);
    }

    fn phase(&mut self, path: &str, value: &Value) {
        let Some(object) = value.as_object() else {
            return self.expected(path, Kind::Obj, Some(value));
        };
        self.field(path, object, "key", Kind::Str, Presence::Required);
        self.field(path, object, "name", Kind::Str, Presence::Required);
        self.field(path, object, "description", Kind::Str, Presence::Nullish);
        match object.get("kind") {
            Some(Value::String(kind)) if KINDS.contains(&kind.as_str()) => {}
            _ => self.options(&join(path, "kind"), &KINDS),
        }
        if let Some(runner) = self.object_field(path, object, "runner", Presence::Nullish) {
            self.runner(&join(path, "runner"), runner);
        }
        if let Some(next) = self.array_field(path, object, "nextPhases", Presence::Nullish) {
            self.elements(&join(path, "nextPhases"), next, Kind::Str);
        }
        self.field(path, object, "autoStart", Kind::Bool, Presence::Optional);
        if let Some(group) = object.get("autoStartWhen").filter(|group| !group.is_null()) {
            self.rule_group(&join(path, "autoStartWhen"), group, 1);
        }
        if let Some(exit_tool) = self.object_field(path, object, "exitTool", Presence::Nullish) {
            self.exit_tool(&join(path, "exitTool"), exit_tool);
        }
        if let Some(tools) = self.array_field(path, object, "tools", Presence::Nullish) {
            let tools_path = join(path, "tools");
            for (index, tool) in tools.iter().enumerate() {
                let known = tool
                    .as_str()
                    .is_some_and(|tool| PHASE_TOOLS.contains(&tool));
                if !known {
                    self.options(&join(&tools_path, index), &PHASE_TOOLS);
                }
            }
        }
        if let Some(outcomes) = self.array_field(path, object, "outcomes", Presence::Nullish) {
            let outcomes_path = join(path, "outcomes");
            for (index, outcome) in outcomes.iter().enumerate() {
                self.outcome(&join(&outcomes_path, index), outcome);
            }
        }
        self.unrecognized(path, object, PHASE_KEYS);
    }

    fn runner(&mut self, path: &str, object: &Map<String, Value>) {
        for key in ["skill", "context", "instructions"] {
            self.field(path, object, key, Kind::Str, Presence::Optional);
        }
        if let Some(goal) = self.object_field(path, object, "goal", Presence::Optional) {
            self.goal(&join(path, "goal"), goal);
        }
        self.unrecognized(path, object, RUNNER_KEYS);
    }

    fn goal(&mut self, path: &str, object: &Map<String, Value>) {
        self.field(path, object, "objective", Kind::Str, Presence::Required);
        self.field(path, object, "maxRuns", Kind::Num, Presence::Optional);
        self.unrecognized(path, object, GOAL_KEYS);
    }

    fn exit_tool(&mut self, path: &str, object: &Map<String, Value>) {
        self.field(path, object, "id", Kind::Str, Presence::Required);
        self.field(path, object, "autoApprove", Kind::Bool, Presence::Optional);
        if let Some(group) = object.get("autoApproveWhen") {
            self.rule_group(&join(path, "autoApproveWhen"), group, 1);
        }
        self.unrecognized(path, object, EXIT_TOOL_KEYS);
    }

    fn outcome(&mut self, path: &str, value: &Value) {
        let Some(object) = value.as_object() else {
            return self.expected(path, Kind::Obj, Some(value));
        };
        for key in ["key", "label", "to"] {
            self.field(path, object, key, Kind::Str, Presence::Required);
        }
        self.unrecognized(path, object, OUTCOME_KEYS);
    }
}

fn join(path: &str, segment: impl Display) -> String {
    if path.is_empty() {
        segment.to_string()
    } else {
        format!("{path}.{segment}")
    }
}

pub(super) fn rule_group_normalize_error(group: &Value, depth: usize) -> Option<String> {
    let Some(fields) = group.as_object() else {
        return Some(invalid_type_error("object", Some(group)));
    };
    if fields
        .get("operator")
        .and_then(Value::as_str)
        .is_none_or(|operator| !matches!(operator, "AND" | "OR"))
    {
        return Some("Invalid option: expected one of \"AND\"|\"OR\"".to_owned());
    }
    let Some(conditions) = fields.get("conditions").and_then(Value::as_array) else {
        return Some(invalid_type_error("array", fields.get("conditions")));
    };
    if conditions.is_empty() {
        return Some("Too small: expected array to have >=1 items".to_owned());
    }
    if conditions.len() > MAX_RULE_CONDITIONS {
        return Some("Too big: expected array to have <=20 items".to_owned());
    }
    for member in conditions {
        if let Some(message) = rule_member_normalize_error(member, depth) {
            return Some(message);
        }
    }
    unrecognized_error(fields, &["operator", "conditions"])
}

fn rule_member_normalize_error(member: &Value, depth: usize) -> Option<String> {
    if member.get("conditions").is_some() {
        if depth >= MAX_RULE_GROUP_DEPTH {
            return Some("Invalid input".to_owned());
        }
        return rule_group_normalize_error(member, depth + 1);
    }
    rule_condition_normalize_error(member)
}

fn rule_condition_normalize_error(condition: &Value) -> Option<String> {
    let Some(fields) = condition.as_object() else {
        return Some("Invalid input".to_owned());
    };
    let field = fields.get("field").and_then(Value::as_str).map(|field| {
        if field == "author.trusted" {
            "item.trusted"
        } else {
            field
        }
    });
    if field
        .filter(|field| CARD_RULE_FIELDS.contains(field))
        .is_none()
    {
        return Some("Invalid input".to_owned());
    }
    let Some(operator) = fields
        .get("operator")
        .and_then(Value::as_str)
        .filter(|operator| RULE_OPERATORS.contains(operator))
    else {
        return Some("Invalid input".to_owned());
    };
    if let Some(value) = fields.get("value")
        && let Some(message) = rule_value_normalize_error(value)
    {
        return Some(message);
    }
    if let Some(message) = unrecognized_error(fields, &["field", "operator", "value"]) {
        return Some(message);
    }
    let value = fields.get("value");
    if matches!(operator, "exists" | "not_exists") {
        if value.is_some() {
            return Some(format!("'{operator}' takes no value."));
        }
    } else if value.is_none() {
        return Some(format!("'{operator}' needs a value."));
    } else if matches!(operator, "in" | "not_in") != value.is_some_and(Value::is_array) {
        let expectation = if matches!(operator, "in" | "not_in") {
            "a list"
        } else {
            "a single"
        };
        return Some(format!("'{operator}' needs {expectation} value."));
    } else if matches!(
        operator,
        "greater_than" | "less_than" | "greater_than_or_equal" | "less_than_or_equal"
    ) && !value.is_some_and(Value::is_number)
    {
        return Some(format!("'{operator}' needs a number."));
    }
    None
}

fn rule_value_normalize_error(value: &Value) -> Option<String> {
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

fn unrecognized_error(object: &Map<String, Value>, known: &[&str]) -> Option<String> {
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

fn rule_scalar(value: &Value) -> bool {
    matches!(value, Value::String(_) | Value::Number(_) | Value::Bool(_))
}

fn invalid_type_error(expected: &str, received: Option<&Value>) -> String {
    format!(
        "Invalid input: expected {expected}, received {}",
        json_type(received)
    )
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::{
        CARD_RULE_FIELDS, MAX_RULE_CONDITIONS, MAX_RULE_GROUP_DEPTH, MAX_RULE_LIST_VALUES,
        MAX_RULE_STRING_LENGTH, RULE_OPERATORS, Shape, check, rule_condition_normalize_error,
        rule_group_normalize_error, rule_value_normalize_error,
    };

    fn condition(field: &str, operator: &str, value: Value) -> Value {
        json!({ "field": field, "operator": operator, "value": value })
    }

    fn valid_condition(operator: &str) -> Value {
        match operator {
            "exists" | "not_exists" => json!({ "field": "item.title", "operator": operator }),
            "in" | "not_in" => {
                json!({ "field": "item.title", "operator": operator, "value": ["x"] })
            }
            "greater_than" | "less_than" | "greater_than_or_equal" | "less_than_or_equal" => {
                json!({ "field": "item.title", "operator": operator, "value": 1 })
            }
            _ => json!({ "field": "item.title", "operator": operator, "value": "x" }),
        }
    }

    fn nested_rule_group(depth: usize) -> Value {
        if depth == 0 {
            json!({ "field": "item.title", "operator": "exists" })
        } else {
            json!({ "operator": "AND", "conditions": [nested_rule_group(depth - 1)] })
        }
    }

    fn rule_group_board(auto_start_when: Value) -> Value {
        json!({
            "key": "custom",
            "name": "Custom",
            "phases": [
                { "key": "a", "name": "A", "kind": "resting" },
                {
                    "key": "b",
                    "name": "B",
                    "kind": "working",
                    "autoStart": true,
                    "autoStartWhen": auto_start_when
                }
            ]
        })
    }

    #[test]
    fn every_rule_operator_is_accepted() {
        for &operator in RULE_OPERATORS {
            assert_eq!(
                rule_condition_normalize_error(&valid_condition(operator)),
                None,
                "operator {operator} must be accepted"
            );
        }
    }

    #[test]
    fn every_card_rule_field_is_accepted() {
        for &field in CARD_RULE_FIELDS {
            assert_eq!(
                rule_condition_normalize_error(&condition(field, "equals", json!("x"))),
                None,
                "field {field} must be accepted"
            );
        }
    }

    #[test]
    fn unknown_rule_operator_is_refused() {
        assert_eq!(
            rule_condition_normalize_error(&condition("item.title", "matches", json!("x"))),
            Some("Invalid input".to_owned())
        );
    }

    #[test]
    fn unknown_card_rule_field_is_refused() {
        assert_eq!(
            rule_condition_normalize_error(&condition("item.nonexistent", "equals", json!("x"))),
            Some("Invalid input".to_owned())
        );
    }

    #[test]
    fn author_trusted_is_aliased_to_item_trusted() {
        assert_eq!(
            rule_condition_normalize_error(&condition("author.trusted", "equals", json!("x"))),
            None
        );
    }

    #[test]
    fn value_requirements_match_the_operator() {
        assert_eq!(
            rule_condition_normalize_error(&condition("item.title", "exists", json!("x"))),
            Some("'exists' takes no value.".to_owned())
        );
        assert_eq!(
            rule_condition_normalize_error(&json!({
                "field": "item.title",
                "operator": "equals"
            })),
            Some("'equals' needs a value.".to_owned())
        );
        assert_eq!(
            rule_condition_normalize_error(&condition("item.labels", "in", json!("x"))),
            Some("'in' needs a list value.".to_owned())
        );
        assert_eq!(
            rule_condition_normalize_error(&condition("item.title", "greater_than", json!("x"))),
            Some("'greater_than' needs a number.".to_owned())
        );
    }

    #[test]
    fn rule_string_length_limit_is_enforced() {
        assert_eq!(
            rule_value_normalize_error(&json!("x".repeat(MAX_RULE_STRING_LENGTH))),
            None
        );
        assert_eq!(
            rule_value_normalize_error(&json!("x".repeat(MAX_RULE_STRING_LENGTH + 1))),
            Some("Too big: expected string to have <=500 characters".to_owned())
        );
    }

    #[test]
    fn rule_list_value_item_limit_is_enforced() {
        let within: Vec<Value> = (0..MAX_RULE_LIST_VALUES)
            .map(|index| json!(index))
            .collect();
        assert_eq!(rule_value_normalize_error(&json!(within)), None);
        let over: Vec<Value> = (0..=MAX_RULE_LIST_VALUES)
            .map(|index| json!(index))
            .collect();
        assert_eq!(
            rule_value_normalize_error(&json!(over)),
            Some("Too big: expected array to have <=100 items".to_owned())
        );
    }

    #[test]
    fn rule_group_condition_limit_is_enforced() {
        let conditions: Vec<Value> = (0..=MAX_RULE_CONDITIONS)
            .map(|_| json!({ "field": "item.title", "operator": "exists" }))
            .collect();
        assert_eq!(
            rule_group_normalize_error(&json!({ "operator": "AND", "conditions": conditions }), 1),
            Some("Too big: expected array to have <=20 items".to_owned())
        );
    }

    #[test]
    fn rule_group_nesting_depth_limit_is_enforced() {
        assert_eq!(
            rule_group_normalize_error(&nested_rule_group(MAX_RULE_GROUP_DEPTH), 1),
            None
        );
        assert_eq!(
            rule_group_normalize_error(&nested_rule_group(MAX_RULE_GROUP_DEPTH + 1), 1),
            Some("Invalid input".to_owned())
        );
    }

    #[test]
    fn check_accepts_a_valid_rule_group_board() {
        let board = rule_group_board(json!({
            "operator": "AND",
            "conditions": [
                { "field": "item.title", "operator": "contains", "value": "hotfix" }
            ]
        }));
        assert!(matches!(check(&board), Shape::Clean));
    }

    #[test]
    fn check_no_longer_returns_unported_for_rule_groups() {
        let board = rule_group_board(json!({
            "operator": "AND",
            "conditions": [
                { "field": "item.title", "operator": "bogus", "value": "hotfix" }
            ]
        }));
        assert!(!matches!(check(&board), Shape::Unported));
    }
}
