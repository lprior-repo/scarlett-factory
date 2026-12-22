use super::sql::Param;
use serde_json::{json, Value};

const GENERIC_ISSUE_MESSAGE: &str = "The value does not match the trace-query request contract";
pub(super) const COMPLEXITY_MESSAGE: &str = "Predicates are limited to 100 nodes and 12 levels";
const NESTED_RELATED_MESSAGE: &str =
    "Related collections cannot be nested inside related-record predicates";
const MEMBERSHIP_PATH_MESSAGE: &str = "Membership predicates require an allowlisted field path";
const COMPARISON_OPERANDS_MESSAGE: &str =
    "Comparison predicates require a field on the left and a literal on the right";
const LITERAL_TYPE_MESSAGE: &str = "The literal does not match the selected field type";
const MEMBERSHIP_LITERAL_MESSAGE: &str =
    "Membership values must be homogeneous and match the selected field type";
const TEXT_LITERAL_MESSAGE: &str = "Text predicates require at least one letter or digit";
const FIELD_NOT_ALLOWED_MESSAGE: &str = "The predicate field is not allowed here";
const TOKEN_SEARCH_MESSAGE: &str = "Token search requires a supporting host";

const PATH_MAX_BYTES: usize = 512;
const INCLUDES_VALUE_MAX_BYTES: usize = 512;

#[derive(Clone, Copy)]
enum FieldKind {
    Text,
    String,
    Timestamp,
    Number,
    Presence,
}

struct FieldRule(&'static str, FieldKind, &'static [&'static str]);

const STRING_OPS: &[&str] = &["eq", "ne", "in", "notIn", "exists", "notExists"];
const TEXT_OPS: &[&str] = &[
    "eq",
    "ne",
    "in",
    "notIn",
    "exists",
    "notExists",
    "matches",
    "notMatches",
];
const ORDERED_TIME_OPS: &[&str] = &[
    "eq",
    "ne",
    "in",
    "notIn",
    "exists",
    "notExists",
    "lt",
    "lte",
    "gt",
    "gte",
];
const ORDERED_NUMBER_OPS: &[&str] = ORDERED_TIME_OPS;
const PRESENCE_OPS: &[&str] = &["exists", "notExists"];

const FIELD_RULES: &[FieldRule] = &[
    FieldRule("name", FieldKind::Text, TEXT_OPS),
    FieldRule("spanType", FieldKind::String, STRING_OPS),
    FieldRule("model", FieldKind::String, STRING_OPS),
    FieldRule("provider", FieldKind::String, STRING_OPS),
    FieldRule("status", FieldKind::String, STRING_OPS),
    FieldRule("outcome", FieldKind::String, STRING_OPS),
    FieldRule("stopReason", FieldKind::String, STRING_OPS),
    FieldRule("entityType", FieldKind::String, STRING_OPS),
    FieldRule("entityName", FieldKind::String, STRING_OPS),
    FieldRule("environment", FieldKind::String, STRING_OPS),
    FieldRule("error", FieldKind::Presence, PRESENCE_OPS),
    FieldRule("startedAt", FieldKind::Timestamp, ORDERED_TIME_OPS),
    FieldRule("endedAt", FieldKind::Timestamp, ORDERED_TIME_OPS),
    FieldRule("durationMs", FieldKind::Number, ORDERED_NUMBER_OPS),
    FieldRule("timeToFirstChunkMs", FieldKind::Number, ORDERED_NUMBER_OPS),
    FieldRule("timeToFirstTokenMs", FieldKind::Number, ORDERED_NUMBER_OPS),
    FieldRule("traceId", FieldKind::String, STRING_OPS),
    FieldRule("spanId", FieldKind::String, STRING_OPS),
    FieldRule("parentSpanId", FieldKind::String, STRING_OPS),
    FieldRule("threadId", FieldKind::String, STRING_OPS),
    FieldRule("runId", FieldKind::String, STRING_OPS),
    FieldRule("sessionId", FieldKind::String, STRING_OPS),
    FieldRule("userId", FieldKind::String, STRING_OPS),
    FieldRule("requestId", FieldKind::String, STRING_OPS),
    FieldRule("serviceName", FieldKind::String, STRING_OPS),
    FieldRule("experimentId", FieldKind::String, STRING_OPS),
    FieldRule("organizationId", FieldKind::String, STRING_OPS),
    FieldRule("resourceId", FieldKind::String, STRING_OPS),
    FieldRule("entityId", FieldKind::String, STRING_OPS),
    FieldRule("entityVersionId", FieldKind::String, STRING_OPS),
    FieldRule("parentEntityType", FieldKind::String, STRING_OPS),
    FieldRule("parentEntityId", FieldKind::String, STRING_OPS),
    FieldRule("parentEntityName", FieldKind::String, STRING_OPS),
    FieldRule("parentEntityVersionId", FieldKind::String, STRING_OPS),
    FieldRule("rootEntityType", FieldKind::String, STRING_OPS),
    FieldRule("rootEntityId", FieldKind::String, STRING_OPS),
    FieldRule("rootEntityName", FieldKind::String, STRING_OPS),
    FieldRule("rootEntityVersionId", FieldKind::String, STRING_OPS),
    FieldRule("executionSource", FieldKind::String, STRING_OPS),
];

fn field_rule(field: &str) -> Option<(&'static str, FieldKind, &'static [&'static str])> {
    FIELD_RULES
        .iter()
        .find(|rule| rule.0 == field)
        .map(|rule| (rule.0, rule.1, rule.2))
}

#[derive(Debug)]
pub(in crate::units) struct Issue {
    pub code: String,
    pub path: Vec<String>,
    pub message: String,
}

impl Issue {
    pub(super) fn new(code: &str, path: &[String], message: &str) -> Self {
        Self {
            code: code.to_owned(),
            path: path.to_vec(),
            message: message.to_owned(),
        }
    }

    pub(super) fn generic(path: &[String]) -> Self {
        Self::new("invalid_request", path, GENERIC_ISSUE_MESSAGE)
    }

    pub(super) fn to_json(&self) -> Value {
        json!({
            "code": self.code,
            "path": self.path,
            "message": self.message,
        })
    }
}

pub(in crate::units) enum PlannedValue {
    Text(String),
    Number(f64),
    Timestamp(String),
}

impl PlannedValue {
    pub(super) fn to_sql(&self) -> (&'static str, Param) {
        match self {
            PlannedValue::Text(text) => ("::text", Param::Text(text.clone())),
            PlannedValue::Number(number) => ("::float8", Param::Double(*number)),
            PlannedValue::Timestamp(text) => ("::timestamptz", Param::Text(text.clone())),
        }
    }

    pub(super) fn to_binding_json(&self) -> Value {
        match self {
            PlannedValue::Text(text) => Value::String(text.clone()),
            PlannedValue::Number(number) => serde_json::Number::from_f64(*number)
                .map(Value::Number)
                .unwrap_or(Value::Null),
            PlannedValue::Timestamp(text) => Value::String(text.clone()),
        }
    }
}

pub(in crate::units) enum Planned {
    Comparison {
        field: String,
        operator: String,
        value: PlannedValue,
    },
    Membership {
        field: String,
        operator: String,
        values: Vec<PlannedValue>,
    },
    Presence {
        field: String,
        operator: String,
    },
    Collection {
        field: String,
        operator: String,
        value: String,
    },
    Text {
        field: String,
        operator: String,
        value: String,
    },
    Boolean {
        operator: String,
        args: Vec<Planned>,
    },
    Not(Box<Planned>),
    Relation {
        collection: String,
        quantifier: String,
        predicate: Box<Planned>,
    },
}

impl Planned {
    pub(super) fn to_binding_json(&self) -> Value {
        match self {
            Planned::Comparison {
                field,
                operator,
                value,
            } => json!({
                "field": field,
                "operator": operator,
                "type": "comparison",
                "value": value.to_binding_json(),
            }),
            Planned::Membership {
                field,
                operator,
                values,
            } => json!({
                "field": field,
                "operator": operator,
                "type": "membership",
                "values": values.iter().map(PlannedValue::to_binding_json).collect::<Vec<_>>(),
            }),
            Planned::Presence { field, operator } => json!({
                "field": field,
                "operator": operator,
                "type": "presence",
            }),
            Planned::Collection {
                field,
                operator,
                value,
            } => json!({
                "field": field,
                "operator": operator,
                "type": "collection",
                "value": value,
            }),
            Planned::Text {
                field,
                operator,
                value,
            } => json!({
                "field": field,
                "operator": operator,
                "type": "text",
                "value": value,
            }),
            Planned::Boolean { operator, args } => json!({
                "operator": operator,
                "type": "boolean",
                "args": args.iter().map(Planned::to_binding_json).collect::<Vec<_>>(),
            }),
            Planned::Not(arg) => json!({
                "type": "not",
                "arg": arg.to_binding_json(),
            }),
            Planned::Relation {
                collection,
                quantifier,
                predicate,
            } => json!({
                "collection": collection,
                "quantifier": quantifier,
                "predicate": predicate.to_binding_json(),
                "type": "relation",
            }),
        }
    }
}

pub(in crate::units) struct Planner {
    nodes: usize,
    literal_units: usize,
    related_clauses: usize,
    pub issues: Vec<Issue>,
}

impl Planner {
    pub(in crate::units) fn new() -> Self {
        Self {
            nodes: 0,
            literal_units: 0,
            related_clauses: 0,
            issues: Vec::new(),
        }
    }

    fn add_issue(&mut self, code: &str, path: &[String], message: &str) {
        self.issues.push(Issue::new(code, path, message));
    }

    fn add_complexity(&mut self, path: &[String]) {
        self.issues.push(Issue::new(
            "predicate_too_complex",
            path,
            GENERIC_ISSUE_MESSAGE,
        ));
    }
}

fn normalize_path(path: &str) -> String {
    let trimmed = path.trim();
    let unwrapped = trimmed
        .strip_prefix("${")
        .and_then(|rest| rest.strip_suffix('}'))
        .unwrap_or(trimmed);
    unwrapped.trim().to_owned()
}

fn normalize_text(text: &str) -> String {
    let lowered = text
        .replace('\u{0130}', "i")
        .to_lowercase()
        .replace('\u{03c2}', "\u{03c3}");
    lowered
        .split(|c: char| !(c.is_alphabetic() || c.is_numeric()))
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

pub(in crate::units) fn parse_offset_datetime(
    value: &str,
) -> Option<chrono::DateTime<chrono::Utc>> {
    chrono::DateTime::parse_from_rfc3339(value)
        .ok()
        .map(|dt| dt.with_timezone(&chrono::Utc))
}

pub(super) fn to_iso_ms(dt: chrono::DateTime<chrono::Utc>) -> String {
    dt.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()
}

pub(super) fn to_iso_exact(dt: chrono::DateTime<chrono::Utc>) -> String {
    dt.format("%Y-%m-%dT%H:%M:%S%.6fZ").to_string()
}

fn normalize_literal(value: &Value, kind: FieldKind) -> Option<PlannedValue> {
    match kind {
        FieldKind::Number => {
            let number = value.as_f64()?;
            if number.is_finite() {
                Some(PlannedValue::Number(number))
            } else {
                None
            }
        }
        FieldKind::Timestamp => {
            let text = value.as_str()?;
            let dt = parse_offset_datetime(text)?;
            Some(PlannedValue::Timestamp(to_iso_exact(dt)))
        }
        FieldKind::Text | FieldKind::String | FieldKind::Presence => {
            let text = value.as_str()?;
            Some(PlannedValue::Text(text.to_owned()))
        }
    }
}

pub(in crate::units) fn shape_failures(
    node: &Value,
    path: &mut Vec<String>,
    issues: &mut Vec<Issue>,
) -> bool {
    shape_failures_in_context(node, path, issues, false)
}

fn shape_failures_in_context(
    node: &Value,
    path: &mut Vec<String>,
    issues: &mut Vec<Issue>,
    inside_relation: bool,
) -> bool {
    let obj = match node.as_object() {
        Some(obj) => obj,
        None => {
            issues.push(Issue::generic(path));
            return true;
        }
    };
    let relation = ["spans", "scores", "feedback"]
        .into_iter()
        .find(|collection| obj.contains_key(*collection));
    if let Some(collection) = relation {
        if inside_relation {
            issues.push(Issue::new("invalid_request", path, NESTED_RELATED_MESSAGE));
            return true;
        }
        let clause = obj.get(collection).and_then(Value::as_object);
        let quantifier = clause.and_then(|clause| {
            ["some", "none"]
                .into_iter()
                .find(|quantifier| clause.contains_key(*quantifier))
        });
        if obj.len() != 1 || clause.is_none_or(|clause| clause.len() != 1) || quantifier.is_none() {
            issues.push(Issue::generic(path));
            return true;
        }
        let Some(quantifier) = quantifier else {
            issues.push(Issue::generic(path));
            return true;
        };
        path.push(collection.to_owned());
        path.push(quantifier.to_owned());
        let failed = shape_failures_in_context(&obj[collection][quantifier], path, issues, true);
        path.pop();
        path.pop();
        return failed;
    }
    let op = match obj.get("op").and_then(Value::as_str) {
        Some(op) => op.to_owned(),
        None => {
            issues.push(Issue::generic(path));
            return true;
        }
    };
    let strict_keys = |keys: &[&str]| -> bool {
        obj.len() == keys.len() && keys.iter().all(|key| obj.contains_key(*key))
    };
    let path_ok = |value: Option<&Value>| -> bool {
        value
            .and_then(Value::as_str)
            .is_some_and(|text| !text.is_empty() && text.len() <= PATH_MAX_BYTES)
    };
    let operand_ok = |value: Option<&Value>| -> bool {
        match value.and_then(Value::as_object) {
            Some(operand) => {
                operand.len() == 1
                    && ((operand.contains_key("path") && path_ok(operand.get("path")))
                        || operand.contains_key("literal"))
            }
            None => false,
        }
    };
    let literal_ok = |value: Option<&Value>| -> bool {
        value
            .and_then(Value::as_object)
            .is_some_and(|operand| operand.len() == 1 && operand.contains_key("literal"))
    };
    let fail = |issues: &mut Vec<Issue>| issues.push(Issue::generic(path));
    match op.as_str() {
        "and" | "or" => {
            if !strict_keys(&["op", "args"]) {
                fail(issues);
                return true;
            }
            let args = obj.get("args").and_then(Value::as_array);
            match args {
                Some(args) if !args.is_empty() => {
                    for (index, arg) in args.iter().enumerate() {
                        path.push("args".to_owned());
                        path.push(index.to_string());
                        let failed =
                            shape_failures_in_context(arg, path, issues, inside_relation);
                        path.pop();
                        path.pop();
                        if failed {
                            return true;
                        }
                    }
                    false
                }
                _ => {
                    fail(issues);
                    true
                }
            }
        }
        "not" => {
            if !strict_keys(&["op", "arg"]) {
                fail(issues);
                return true;
            }
            let arg = match obj.get("arg") {
                Some(arg) => arg,
                None => {
                    fail(issues);
                    return true;
                }
            };
            path.push("arg".to_owned());
            let failed = shape_failures_in_context(arg, path, issues, inside_relation);
            path.pop();
            failed
        }
        "hasAllTokens" => {
            if !strict_keys(&["op", "left", "right"]) {
                fail(issues);
                return true;
            }
            if !operand_ok(obj.get("left")) || !literal_ok(obj.get("right")) {
                fail(issues);
                return true;
            }
            false
        }
        "exists" | "notExists" => {
            if !strict_keys(&["op", "path"]) {
                fail(issues);
                return true;
            }
            if !path_ok(obj.get("path")) {
                fail(issues);
                return true;
            }
            false
        }
        "includes" | "notIncludes" => {
            if !strict_keys(&["op", "path", "value"]) {
                fail(issues);
                return true;
            }
            if !path_ok(obj.get("path")) {
                fail(issues);
                return true;
            }
            match obj.get("value").and_then(Value::as_str) {
                Some(text) if !text.is_empty() && text.len() <= INCLUDES_VALUE_MAX_BYTES => false,
                _ => {
                    fail(issues);
                    true
                }
            }
        }
        "matches" | "notMatches" => {
            if !strict_keys(&["op", "left", "right"]) {
                fail(issues);
                return true;
            }
            let left_ok = obj
                .get("left")
                .and_then(Value::as_object)
                .is_some_and(|left| left.len() == 1 && path_ok(left.get("path")));
            if !left_ok || !literal_ok(obj.get("right")) {
                fail(issues);
                return true;
            }
            false
        }
        "in" | "notIn" => {
            if !strict_keys(&["op", "value", "set"]) {
                fail(issues);
                return true;
            }
            let value_is_path = obj
                .get("value")
                .and_then(Value::as_object)
                .is_some_and(|value| value.len() == 1 && path_ok(value.get("path")));
            if !value_is_path {
                fail(issues);
                return true;
            }
            let set = obj.get("set").and_then(Value::as_array);
            match set {
                Some(set) if !set.is_empty() && set.len() <= 100 => {
                    let valid = set.iter().all(|item| {
                        item.as_object().is_some_and(|element| {
                            element.len() == 1 && element.contains_key("literal")
                        })
                    });
                    if valid {
                        false
                    } else {
                        fail(issues);
                        true
                    }
                }
                _ => {
                    fail(issues);
                    true
                }
            }
        }
        "eq" | "ne" | "lt" | "lte" | "gt" | "gte" => {
            if !strict_keys(&["op", "left", "right"]) {
                fail(issues);
                return true;
            }
            let left_is_path = obj
                .get("left")
                .and_then(Value::as_object)
                .is_some_and(|operand| operand.len() == 1 && path_ok(operand.get("path")));
            if left_is_path && literal_ok(obj.get("right")) {
                false
            } else {
                fail(issues);
                true
            }
        }
        _ => {
            fail(issues);
            true
        }
    }
}

pub(in crate::units) fn preprocess_complexity(where_raw: &Value) -> Option<Vec<String>> {
    let mut stack: Vec<(Value, Vec<String>, usize)> = Vec::new();
    stack.push((where_raw.clone(), vec!["where".to_owned()], 1));
    let mut nodes = 0usize;
    while let Some((node, path, depth)) = stack.pop() {
        nodes += 1;
        if depth > 12 || nodes > 100 {
            return Some(path);
        }
        let obj = match node.as_object() {
            Some(obj) => obj,
            None => continue,
        };
        let op = obj.get("op").and_then(Value::as_str).unwrap_or_default();
        if (op == "and" || op == "or") && obj.get("args").is_some_and(Value::is_array) {
            let args: Vec<Value> = obj["args"].as_array().cloned().unwrap_or_default();
            for index in (0..args.len()).rev() {
                let mut child_path = path.clone();
                child_path.push("args".to_owned());
                child_path.push(index.to_string());
                stack.push((args[index].clone(), child_path, depth + 1));
            }
            continue;
        }
        if op == "not" && obj.contains_key("arg") {
            let mut child_path = path.clone();
            child_path.push("arg".to_owned());
            stack.push((obj["arg"].clone(), child_path, depth + 1));
            continue;
        }
        for collection in ["spans", "scores", "feedback"] {
            if let Some(clause) = obj.get(collection).and_then(Value::as_object) {
                let quantifier = if clause.contains_key("some") {
                    "some"
                } else {
                    "none"
                };
                if let Some(nested) = clause.get(quantifier) {
                    let mut child_path = path.clone();
                    child_path.push(collection.to_owned());
                    child_path.push(quantifier.to_owned());
                    stack.push((nested.clone(), child_path, depth + 1));
                }
            }
        }
    }
    None
}

fn get_rule(
    field: &str,
    path: &[String],
    planner: &mut Planner,
) -> Option<(FieldKind, &'static [&'static str])> {
    if field.starts_with("metadata.") {
        planner.add_issue("field_not_allowed", path, FIELD_NOT_ALLOWED_MESSAGE);
        return None;
    }
    match field_rule(field) {
        Some((_, kind, ops)) => Some((kind, ops)),
        None => {
            planner.add_issue("field_not_allowed", path, FIELD_NOT_ALLOWED_MESSAGE);
            None
        }
    }
}

pub(in crate::units) fn plan_predicate(
    node: &Value,
    path: &[String],
    depth: usize,
    planner: &mut Planner,
) -> Option<Planned> {
    plan_predicate_in_context(node, path, depth, planner, false)
}

fn plan_predicate_in_context(
    node: &Value,
    path: &[String],
    depth: usize,
    planner: &mut Planner,
    inside_relation: bool,
) -> Option<Planned> {
    planner.nodes += 1;
    if depth > 12 || planner.nodes > 100 {
        planner.add_complexity(path);
        return None;
    }
    let obj = node.as_object()?;
    for collection in ["spans", "scores", "feedback"] {
        if obj.contains_key(collection) {
            planner.related_clauses += 1;
            if planner.related_clauses > 8 {
                planner.add_complexity(path);
            }
            if inside_relation {
                planner.add_issue("invalid_request", path, NESTED_RELATED_MESSAGE);
                return None;
            }
            let clause = obj.get(collection).and_then(Value::as_object)?;
            let quantifier = if clause.contains_key("some") {
                "some"
            } else {
                "none"
            };
            let mut nested_path = path.to_vec();
            nested_path.push(collection.to_owned());
            nested_path.push(quantifier.to_owned());
            let predicate = plan_predicate_in_context(
                clause.get(quantifier)?,
                &nested_path,
                depth + 1,
                planner,
                true,
            )?;
            return Some(Planned::Relation {
                collection: collection.to_owned(),
                quantifier: quantifier.to_owned(),
                predicate: Box::new(predicate),
            });
        }
    }
    let op = obj.get("op").and_then(Value::as_str)?;
    let child_path = |part: &str| -> Vec<String> {
        let mut path = path.to_vec();
        path.push(part.to_owned());
        path
    };
    match op {
        "and" | "or" => {
            let args = obj.get("args").and_then(Value::as_array)?;
            let mut planned_args = Vec::new();
            for (index, arg) in args.iter().enumerate() {
                let mut arg_path = path.to_vec();
                arg_path.push("args".to_owned());
                arg_path.push(index.to_string());
                if let Some(planned) =
                    plan_predicate_in_context(arg, &arg_path, depth + 1, planner, inside_relation)
                {
                    planned_args.push(planned);
                }
            }
            Some(Planned::Boolean {
                operator: op.to_owned(),
                args: planned_args,
            })
        }
        "not" => {
            let arg_path = child_path("arg");
            let arg = plan_predicate_in_context(
                obj.get("arg")?,
                &arg_path,
                depth + 1,
                planner,
                inside_relation,
            )?;
            Some(Planned::Not(Box::new(arg)))
        }
        "hasAllTokens" => {
            let op_path = child_path("op");
            planner.add_issue("operator_not_allowed", &op_path, TOKEN_SEARCH_MESSAGE);
            None
        }
        "exists" | "notExists" => {
            let field = normalize_path(obj.get("path").and_then(Value::as_str)?);
            let rule_path = child_path("path");
            let (_, ops) = get_rule(&field, &rule_path, planner)?;
            if !ops.contains(&op) {
                let op_path = child_path("op");
                planner.add_issue(
                    "operator_not_allowed",
                    &op_path,
                    &format!("Operator {op} is not supported for field {field}"),
                );
            }
            Some(Planned::Presence {
                field,
                operator: op.to_owned(),
            })
        }
        "includes" | "notIncludes" => {
            planner.literal_units += 1;
            if planner.literal_units > 1000 {
                let value_path = child_path("value");
                planner.add_complexity(&value_path);
            }
            let field = normalize_path(obj.get("path").and_then(Value::as_str)?);
            let rule_path = child_path("path");
            let (_, ops) = get_rule(&field, &rule_path, planner)?;
            if !ops.contains(&op) {
                let op_path = child_path("op");
                planner.add_issue(
                    "operator_not_allowed",
                    &op_path,
                    &format!("Operator {op} is not supported for field {field}"),
                );
            }
            let value = obj.get("value").and_then(Value::as_str)?.to_owned();
            Some(Planned::Collection {
                field,
                operator: op.to_owned(),
                value,
            })
        }
        "matches" | "notMatches" => {
            planner.literal_units += 1;
            if planner.literal_units > 1000 {
                let literal_path = [child_path("right"), vec!["literal".to_owned()]].concat();
                planner.add_complexity(&literal_path);
            }
            let field = normalize_path(
                obj.get("left")
                    .and_then(Value::as_object)?
                    .get("path")
                    .and_then(Value::as_str)?,
            );
            let rule_path = [child_path("left"), vec!["path".to_owned()]].concat();
            let (_, ops) = get_rule(&field, &rule_path, planner)?;
            if !ops.contains(&op) {
                let op_path = child_path("op");
                planner.add_issue(
                    "operator_not_allowed",
                    &op_path,
                    &format!("Operator {op} is not supported for field {field}"),
                );
            }
            let literal = obj
                .get("right")
                .and_then(Value::as_object)?
                .get("literal")
                .and_then(Value::as_str)?;
            let value = normalize_text(literal);
            if value.is_empty() {
                let literal_path = [child_path("right"), vec!["literal".to_owned()]].concat();
                planner.add_issue("invalid_literal", &literal_path, TEXT_LITERAL_MESSAGE);
                return None;
            }
            Some(Planned::Text {
                field,
                operator: op.to_owned(),
                value,
            })
        }
        "in" | "notIn" => {
            let set = obj.get("set").and_then(Value::as_array);
            planner.literal_units += set.map(|items| items.len()).unwrap_or(0);
            if planner.literal_units > 1000 {
                let set_path = child_path("set");
                planner.add_complexity(&set_path);
            }
            let value_obj = obj.get("value").and_then(Value::as_object)?;
            if !value_obj.contains_key("path") {
                let value_path = child_path("value");
                planner.add_issue("invalid_operands", &value_path, MEMBERSHIP_PATH_MESSAGE);
                return None;
            }
            let field = normalize_path(value_obj.get("path").and_then(Value::as_str)?);
            let rule_path = [child_path("value"), vec!["path".to_owned()]].concat();
            let (kind, ops) = get_rule(&field, &rule_path, planner)?;
            if !ops.contains(&op) {
                let op_path = child_path("op");
                planner.add_issue(
                    "operator_not_allowed",
                    &op_path,
                    &format!("Operator {op} is not supported for field {field}"),
                );
            }
            let set = obj.get("set").and_then(Value::as_array)?;
            let mut values = Vec::new();
            for item in set {
                let literal = item.get("literal")?;
                match normalize_literal(literal, kind) {
                    Some(value) => values.push(value),
                    None => {
                        let set_path = child_path("set");
                        planner.add_issue("invalid_literal", &set_path, MEMBERSHIP_LITERAL_MESSAGE);
                        return None;
                    }
                }
            }
            Some(Planned::Membership {
                field,
                operator: op.to_owned(),
                values,
            })
        }
        _ => {
            planner.literal_units += 1;
            if planner.literal_units > 1000 {
                let literal_path = [child_path("right"), vec!["literal".to_owned()]].concat();
                planner.add_complexity(&literal_path);
            }
            let left_obj = obj.get("left").and_then(Value::as_object)?;
            let right_obj = obj.get("right").and_then(Value::as_object)?;
            if !left_obj.contains_key("path") || !right_obj.contains_key("literal") {
                planner.add_issue("invalid_operands", path, COMPARISON_OPERANDS_MESSAGE);
                return None;
            }
            let field = normalize_path(left_obj.get("path").and_then(Value::as_str)?);
            let rule_path = [child_path("left"), vec!["path".to_owned()]].concat();
            let (kind, ops) = get_rule(&field, &rule_path, planner)?;
            if !ops.contains(&op) {
                let op_path = child_path("op");
                planner.add_issue(
                    "operator_not_allowed",
                    &op_path,
                    &format!("Operator {op} is not supported for field {field}"),
                );
            }
            let literal = right_obj.get("literal")?;
            let value = match normalize_literal(literal, kind) {
                Some(value) => value,
                None => {
                    let literal_path = [child_path("right"), vec!["literal".to_owned()]].concat();
                    planner.add_issue("invalid_literal", &literal_path, LITERAL_TYPE_MESSAGE);
                    return None;
                }
            };
            Some(Planned::Comparison {
                field,
                operator: op.to_owned(),
                value,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{plan_predicate, shape_failures, Issue, Planner};
    use serde_json::{json, Value};

    fn shape_is_valid(node: &Value) -> (bool, Vec<Issue>) {
        let mut path = vec!["where".to_owned()];
        let mut issues = Vec::new();
        let failed = shape_failures(node, &mut path, &mut issues);
        (failed, issues)
    }

    #[test]
    fn membership_shape_reports_invalid_sets_and_accepts_valid_sets() {
        let valid = json!({
            "op": "notIn",
            "value": {"path": "model"},
            "set": [{"literal": "a"}, {"literal": "b"}]
        });
        let (failed, issues) = shape_is_valid(&valid);
        assert!(!failed, "{issues:?}");
        assert!(issues.is_empty(), "{issues:?}");
        let mut planner = Planner::new();
        assert!(
            plan_predicate(&valid, &["where".to_owned()], 1, &mut planner).is_some(),
            "{:?}",
            planner.issues
        );
        assert!(planner.issues.is_empty(), "{:?}", planner.issues);

        for set in [json!([]), json!([{"literal": "a"}, "b"]), json!([{}])] {
            let invalid = json!({
                "op": "in",
                "value": {"path": "model"},
                "set": set
            });
            let (failed, issues) = shape_is_valid(&invalid);
            assert!(failed, "invalid set passed shape validation: {invalid}");
            assert_eq!(issues.len(), 1, "{issues:?}");
        }
        let invalid_value = json!({
            "op": "in",
            "value": {"literal": "a"},
            "set": [{"literal": "a"}]
        });
        let (failed, issues) = shape_is_valid(&invalid_value);
        assert!(failed, "literal membership value passed shape validation");
        assert_eq!(issues.len(), 1, "{issues:?}");
    }

    #[test]
    fn comparison_shape_reports_invalid_operands_and_accepts_valid_operands() {
        let valid = json!({
            "op": "gt",
            "left": {"path": "durationMs"},
            "right": {"literal": 10}
        });
        let (failed, issues) = shape_is_valid(&valid);
        assert!(!failed, "{issues:?}");
        assert!(issues.is_empty(), "{issues:?}");

        let invalid = json!({
            "op": "gt",
            "left": {"literal": 10},
            "right": {"path": "durationMs"}
        });
        let (failed, issues) = shape_is_valid(&invalid);
        assert!(failed, "invalid comparison passed shape validation");
        assert_eq!(issues.len(), 1, "{issues:?}");
        let wrong_right = json!({
            "op": "gt",
            "left": {"path": "durationMs"},
            "right": {"path": "durationMs"}
        });
        let (failed, issues) = shape_is_valid(&wrong_right);
        assert!(
            failed,
            "path comparison right operand passed shape validation"
        );
        assert_eq!(issues.len(), 1, "{issues:?}");
    }

    #[test]
    fn relation_shape_accepts_first_level_and_rejects_nested_relations() {
        let valid = json!({
            "spans": {"some": {
                "op": "eq",
                "left": {"path": "name"},
                "right": {"literal": "child"}
            }}
        });
        let (failed, issues) = shape_is_valid(&valid);
        assert!(!failed, "{issues:?}");
        assert!(issues.is_empty(), "{issues:?}");

        let mut planner = Planner::new();
        let planned = plan_predicate(&valid, &["where".to_owned()], 1, &mut planner);
        assert!(planned.is_some(), "{:?}", planner.issues);
        assert!(planner.issues.is_empty(), "{:?}", planner.issues);

        let nested = json!({
            "spans": {"some": {
                "scores": {"none": {"op": "exists", "path": "scorerId"}}
            }}
        });
        let (failed, issues) = shape_is_valid(&nested);
        assert!(failed, "nested relation passed shape validation");
        assert_eq!(issues.len(), 1, "{issues:?}");
        assert_eq!(issues[0].path, vec!["where", "spans", "some"]);

        let mut planner = Planner::new();
        assert!(plan_predicate(&nested, &["where".to_owned()], 1, &mut planner).is_none());
        assert_eq!(planner.issues.len(), 1, "{:?}", planner.issues);
        assert_eq!(planner.issues[0].message, super::NESTED_RELATED_MESSAGE);
    }
}
