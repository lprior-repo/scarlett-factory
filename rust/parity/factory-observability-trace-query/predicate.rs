//! Where-clause validation and planning for the native trace query. Pins the
//! dashboard `planPredicate` contract and the per-context field registry plus
//! operator allowlists (dashboard-C3Cm0dWp.js `planPredicate` / `getRule` /
//! `rulesForContext`) and pg index.js `compilePredicate`. Produces the
//! `Planned` tree the parent module's `parse_query` consumes; same-span
//! relations execute natively, everything else beyond exact environment
//! equality stays a 501.

use super::{Issue, Planned, js_trim};
use serde_json::{Value, json};

pub(super) const FIELD_NOT_ALLOWED: &str = "The predicate field is not allowed here";
const COMPARISON_OPERANDS: &str =
    "Comparison predicates require a field on the left and a literal on the right";
const MEMBERSHIP_PATH: &str = "Membership predicates require an allowlisted field path";
const MEMBERSHIP_SET: &str =
    "Membership values must be homogeneous and match the selected field type";
const TOKEN_HOST: &str = "Token search requires a supporting host";
const TOKEN_NEGATION: &str = "Token search is not supported beneath not or none";
const LITERAL_TYPE: &str = "The literal does not match the selected field type";
const EMPTY_TEXT: &str = "Text predicates require at least one letter or digit";
const METADATA_KEY: &str = "Metadata predicates require one non-empty top-level key";
const PREDICATE_COMPLEXITY: &str = "Predicates are limited to 100 nodes and 12 levels";
const RELATED_CLAUSES: &str = "Trace queries are limited to 8 related collection clauses";
const NESTED_RELATIONS: &str =
    "Related collections cannot be nested inside related-record predicates";
const LITERAL_UNITS: &str = "Trace queries are limited to 1000 literal units";

const STRING_OPS: [&str; 6] = ["eq", "ne", "in", "notIn", "exists", "notExists"];
const ORDERED_OPS: [&str; 10] = [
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
const PRESENCE_OPS: [&str; 2] = ["exists", "notExists"];
const ARRAY_OPS: [&str; 4] = ["includes", "notIncludes", "exists", "notExists"];
const TEXT_OPS: [&str; 8] = [
    "eq",
    "ne",
    "in",
    "notIn",
    "exists",
    "notExists",
    "matches",
    "notMatches",
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum FieldKind {
    String,
    Text,
    Number,
    Timestamp,
    StringOrNumber,
    Presence,
    Array,
    Metadata,
}

fn field_ops(kind: FieldKind) -> &'static [&'static str] {
    match kind {
        FieldKind::String | FieldKind::Metadata => &STRING_OPS,
        FieldKind::Text => &TEXT_OPS,
        FieldKind::Number | FieldKind::Timestamp | FieldKind::StringOrNumber => &ORDERED_OPS,
        FieldKind::Presence => &PRESENCE_OPS,
        FieldKind::Array => &ARRAY_OPS,
    }
}

fn is_finite_number(value: &Value) -> bool {
    value.as_f64().is_some_and(f64::is_finite)
}

fn trace_field_kind(field: &str) -> Option<FieldKind> {
    Some(match field {
        "startedAt" | "endedAt" => FieldKind::Timestamp,
        "durationMs" | "timeToFirstChunkMs" | "timeToFirstTokenMs" => FieldKind::Number,
        "tags" => FieldKind::Array,
        "traceId" | "threadId" | "resourceId" | "runId" | "sessionId" | "userId"
        | "organizationId" | "requestId" | "serviceName" | "experimentId" | "entityId"
        | "entityName" | "entityType" | "name" | "spanType" | "environment" | "status"
        | "outcome" | "stopReason" => FieldKind::String,
        _ => return None,
    })
}

fn spans_field_kind(field: &str) -> Option<FieldKind> {
    Some(match field {
        "name" => FieldKind::Text,
        "spanType"
        | "model"
        | "provider"
        | "status"
        | "outcome"
        | "stopReason"
        | "entityType"
        | "entityName"
        | "entityId"
        | "entityVersionId"
        | "parentEntityVersionId"
        | "rootEntityVersionId"
        | "runId"
        | "sessionId"
        | "userId"
        | "organizationId"
        | "requestId"
        | "serviceName"
        | "experimentId" => FieldKind::String,
        "error" => FieldKind::Presence,
        "startedAt" | "endedAt" => FieldKind::Timestamp,
        "durationMs" | "timeToFirstChunkMs" | "timeToFirstTokenMs" => FieldKind::Number,
        _ => return None,
    })
}

fn scores_field_kind(field: &str) -> Option<FieldKind> {
    Some(match field {
        "scorerId" | "scorerVersion" | "scoreSource" => FieldKind::String,
        "score" => FieldKind::Number,
        "timestamp" => FieldKind::Timestamp,
        "spanId" => FieldKind::Presence,
        "entityVersionId" | "parentEntityVersionId" | "rootEntityVersionId" => FieldKind::String,
        _ => return None,
    })
}

fn feedback_field_kind(field: &str) -> Option<FieldKind> {
    Some(match field {
        "feedbackType" | "feedbackSource" | "feedbackUserId" | "sourceId" => FieldKind::String,
        "entityVersionId" | "parentEntityVersionId" | "rootEntityVersionId" => FieldKind::String,
        "value" => FieldKind::StringOrNumber,
        "timestamp" => FieldKind::Timestamp,
        "comment" => FieldKind::Text,
        _ => return None,
    })
}

fn relation_child(object: &serde_json::Map<String, Value>) -> Option<(&str, &str, &Value)> {
    let (collection, wrapper) = object.iter().next()?;
    let wrapper = wrapper.as_object()?;
    if object.len() != 1
        || wrapper.len() != 1
        || !matches!(collection.as_str(), "spans" | "scores" | "feedback")
    {
        return None;
    }
    let (quantifier, child) = wrapper.iter().next()?;
    matches!(quantifier.as_str(), "some" | "none").then_some((collection, quantifier, child))
}

fn structural_issue(path: Vec<Value>, message: &str) -> Issue {
    Issue {
        code: "invalid_request",
        path,
        message: message.to_owned(),
    }
}

fn complexity_issue(path: Vec<Value>, message: &str) -> Issue {
    Issue {
        code: "predicate_too_complex",
        path,
        message: message.to_owned(),
    }
}

fn operand_issue(path: Vec<Value>, message: &str) -> Issue {
    Issue {
        code: "invalid_operands",
        path,
        message: message.to_owned(),
    }
}

fn push_complexity_once(issues: &mut Vec<Issue>, path: Vec<Value>, message: &str) {
    if !issues
        .iter()
        .any(|issue| issue.code == "predicate_too_complex" && issue.message == message)
    {
        issues.push(complexity_issue(path, message));
    }
}

fn literal_issue(path: Vec<Value>, message: &str) -> Issue {
    Issue {
        code: "invalid_literal",
        path,
        message: message.to_owned(),
    }
}

#[derive(Default)]
struct ValidateState {
    nodes: u32,
    related: u32,
    literal_units: u32,
}

pub(in crate::units) fn valid_leaf(op: &str, object: &serde_json::Map<String, Value>) -> bool {
    let member = |name| object.get(name).and_then(Value::as_str);
    let reference = |name| {
        object
            .get(name)
            .and_then(Value::as_object)
            .filter(|r| r.len() == 1)
    };
    let path_ref = |name| {
        reference(name)
            .and_then(|r| r.get("path"))
            .and_then(Value::as_str)
    };
    let literal = |name| reference(name).and_then(|r| r.get("literal"));
    let operand =
        |name| path_ref(name).is_some_and(valid_path) || literal(name).is_some_and(valid_literal);
    match op {
        "eq" | "ne" | "lt" | "lte" | "gt" | "gte" => {
            object.len() == 3 && operand("left") && operand("right")
        }
        "exists" | "notExists" => object.len() == 2 && member("path").is_some_and(valid_path),
        "includes" | "notIncludes" => {
            object.len() == 3
                && member("path").is_some_and(valid_path)
                && member("value").is_some_and(|v| !js_trim(v).is_empty() && v.len() <= 4096)
        }
        "in" | "notIn" => {
            object.len() == 3
                && operand("value")
                && object
                    .get("set")
                    .and_then(Value::as_array)
                    .is_some_and(|set| {
                        (1..=100).contains(&set.len()) && set.iter().all(valid_literal)
                    })
        }
        "matches" | "notMatches" => {
            object.len() == 3
                && path_ref("left").is_some_and(valid_path)
                && literal("right")
                    .and_then(Value::as_str)
                    .is_some_and(|v| v.len() <= 4096)
        }
        "hasAllTokens" => {
            object.len() == 3
                && path_ref("left").is_some_and(|path| {
                    matches!(
                        path,
                        "input"
                            | "output"
                            | "error"
                            | "inputPreview"
                            | "outputPreview"
                            | "errorPreview"
                            | "all"
                    )
                })
                && literal("right")
                    .and_then(Value::as_str)
                    .is_some_and(|v| (1..=256).contains(&js_trim(v).chars().take(257).count()))
        }
        _ => false,
    }
}

fn valid_path(path: &str) -> bool {
    (1..=128).contains(&path.len())
}

fn valid_literal(value: &Value) -> bool {
    match value {
        Value::String(value) => value.len() <= 4096,
        Value::Number(_) | Value::Bool(_) | Value::Null => true,
        Value::Array(_) | Value::Object(_) => false,
    }
}

fn validate_node(
    predicate: &Value,
    path: &mut Vec<Value>,
    depth: u32,
    state: &mut ValidateState,
    context: &str,
) -> Result<(), Issue> {
    state.nodes += 1;
    if depth > 12 || state.nodes > 100 {
        return Err(complexity_issue(path.clone(), PREDICATE_COMPLEXITY));
    }
    let invalid = || structural_issue(vec!["where".into()], "Invalid input");
    let object = predicate.as_object().ok_or_else(invalid)?;
    if let Some((collection, quantifier, child)) = relation_child(object) {
        state.related += 1;
        if state.related > 8 {
            return Err(complexity_issue(path.clone(), RELATED_CLAUSES));
        }
        if context != "trace" {
            return Err(structural_issue(path.clone(), NESTED_RELATIONS));
        }
        path.extend([collection.into(), quantifier.into()]);
        validate_node(child, path, depth + 1, state, collection)?;
        path.truncate(path.len() - 2);
        return Ok(());
    }
    match object.get("op").and_then(Value::as_str) {
        Some(op) if valid_leaf(op, object) => {
            let units = match op {
                "in" | "notIn" => object
                    .get("set")
                    .and_then(Value::as_array)
                    .map_or(0, |set| set.len() as u32),
                "eq" | "ne" | "lt" | "lte" | "gt" | "gte" | "matches" | "notMatches"
                | "hasAllTokens" | "includes" | "notIncludes" => 1,
                _ => 0,
            };
            state.literal_units += units;
            if state.literal_units > 1000 {
                let issue_path = match op {
                    "includes" | "notIncludes" => {
                        let mut issue_path = path.clone();
                        issue_path.push("value".into());
                        issue_path
                    }
                    "in" | "notIn" => {
                        let mut issue_path = path.clone();
                        issue_path.push("set".into());
                        issue_path
                    }
                    _ => {
                        let mut issue_path = path.clone();
                        issue_path.push("right".into());
                        issue_path.push("literal".into());
                        issue_path
                    }
                };
                return Err(complexity_issue(issue_path, LITERAL_UNITS));
            }
            Ok(())
        }
        Some("and" | "or") if object.len() == 2 => {
            let args = object
                .get("args")
                .and_then(Value::as_array)
                .ok_or_else(invalid)?;
            if args.is_empty() {
                return Err(structural_issue(path.clone(), "Invalid input"));
            }
            for (index, arg) in args.iter().enumerate() {
                path.push("args".into());
                path.push(index.into());
                validate_node(arg, path, depth + 1, state, context)?;
                path.pop();
                path.pop();
            }
            Ok(())
        }
        Some("not") if object.len() == 2 => {
            let arg = object.get("arg").ok_or_else(invalid)?;
            path.push("arg".into());
            validate_node(arg, path, depth + 1, state, context)?;
            path.pop();
            Ok(())
        }
        _ => Err(invalid()),
    }
}

pub(super) fn validate_predicate(predicate: &Value, issues: &mut Vec<Issue>) {
    let mut path = vec!["where".into()];
    let mut state = ValidateState::default();
    if let Err(issue) = validate_node(predicate, &mut path, 1, &mut state, "trace") {
        if !issues
            .iter()
            .any(|existing| existing.code == issue.code && existing.message == issue.message)
        {
            issues.push(issue);
        }
    }
}

fn normalize_timestamp_literal(value: &Value) -> Option<Value> {
    let text = value.as_str()?;
    let datetime = super::parse_offset(text)?;
    Some(json!(
        datetime.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
    ))
}

fn normalize_literal_kind(value: &Value, kind: FieldKind, operator: Option<&str>) -> Option<Value> {
    match kind {
        FieldKind::Number => is_finite_number(value).then(|| value.clone()),
        FieldKind::StringOrNumber => {
            let ordered = matches!(
                operator,
                Some("lt") | Some("lte") | Some("gt") | Some("gte")
            );
            if ordered {
                is_finite_number(value).then(|| value.clone())
            } else if value.is_string() || is_finite_number(value) {
                Some(value.clone())
            } else {
                None
            }
        }
        FieldKind::Timestamp => normalize_timestamp_literal(value),
        FieldKind::String | FieldKind::Text => value.as_str().map(str::to_owned).map(Value::String),
        FieldKind::Metadata => value
            .as_str()
            .filter(|text| !js_trim(text).is_empty())
            .map(str::to_owned)
            .map(Value::String),
        FieldKind::Presence | FieldKind::Array => Some(value.clone()),
    }
}

fn is_combining_mark(c: char) -> bool {
    matches!(c as u32,
        0x0300..=0x036F
            | 0x1AB0..=0x1AFF
            | 0x1DC0..=0x1DFF
            | 0x20D0..=0x20FF
            | 0xFE20..=0xFE2F)
}

fn normalize_query_text(text: &str) -> String {
    text.replace('\u{0130}', "i")
        .to_lowercase()
        .replace('\u{03c2}', "\u{03c3}")
        .split(|c: char| !(c.is_alphabetic() || c.is_numeric() || is_combining_mark(c)))
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn push_op_issue(op: &str, field: &str, path: &mut Vec<Value>, issues: &mut Vec<Issue>) {
    path.push("op".into());
    issues.push(Issue {
        code: "operator_not_allowed",
        path: path.clone(),
        message: format!("Operator {op} is not supported for field {field}"),
    });
    path.pop();
}

fn get_rule(
    field: &str,
    path: &mut Vec<Value>,
    issues: &mut Vec<Issue>,
    context: &str,
) -> Option<FieldKind> {
    if context == "trace" {
        if let Some(rest) = field.strip_prefix("metadata.") {
            if rest.is_empty() || rest.contains('.') {
                issues.push(Issue {
                    code: "invalid_metadata_key",
                    path: path.clone(),
                    message: METADATA_KEY.to_owned(),
                });
                return None;
            }
            return Some(FieldKind::Metadata);
        }
    }
    let kind = match context {
        "trace" => trace_field_kind(field),
        "spans" => spans_field_kind(field),
        "scores" => scores_field_kind(field),
        "feedback" => feedback_field_kind(field),
        _ => None,
    };
    match kind {
        Some(kind) => Some(kind),
        None => {
            issues.push(Issue {
                code: "field_not_allowed",
                path: path.clone(),
                message: FIELD_NOT_ALLOWED.to_owned(),
            });
            None
        }
    }
}

/// Mirrors the dashboard `planPredicate` walk. Pushes zod-aligned issues in
/// dashboard order and returns the planned leaf when planning succeeded.
pub(super) fn plan_predicate(
    pred: &Value,
    path: &mut Vec<Value>,
    issues: &mut Vec<Issue>,
    context: &str,
    under_negation: bool,
    depth: u32,
    nodes: &mut u32,
) -> Option<Planned> {
    *nodes += 1;
    if depth > 12 || *nodes > 100 {
        push_complexity_once(issues, path.clone(), PREDICATE_COMPLEXITY);
        return None;
    }
    let obj = pred.as_object()?;
    if let Some((collection, quantifier, child)) = relation_child(obj) {
        path.extend([collection.into(), quantifier.into()]);
        let planned = plan_predicate(
            child,
            path,
            issues,
            collection,
            under_negation || quantifier == "none",
            depth + 1,
            nodes,
        );
        path.truncate(path.len() - 2);
        return planned.map(|predicate| Planned::Relation {
            collection: collection.to_owned(),
            quantifier: quantifier.to_owned(),
            predicate: Box::new(predicate),
        });
    }
    let op = obj.get("op").and_then(Value::as_str)?;
    match op {
        "and" | "or" => {
            let args = match obj.get("args").and_then(Value::as_array) {
                Some(args) => args,
                None => {
                    issues.push(structural_issue(path.clone(), "Invalid input"));
                    return None;
                }
            };
            let mut planned_args = Vec::with_capacity(args.len());
            for (index, arg) in args.iter().enumerate() {
                path.push("args".into());
                path.push(index.into());
                if let Some(p) =
                    plan_predicate(arg, path, issues, context, under_negation, depth + 1, nodes)
                {
                    planned_args.push(p);
                }
                path.pop();
                path.pop();
            }
            Some(Planned::Boolean {
                operator: op.to_owned(),
                args: planned_args,
            })
        }
        "not" => {
            let arg = match obj.get("arg") {
                Some(arg) => arg,
                None => {
                    issues.push(structural_issue(path.clone(), "Invalid input"));
                    return None;
                }
            };
            path.push("arg".into());
            let inner = plan_predicate(arg, path, issues, context, true, depth + 1, nodes);
            path.pop();
            let inner = inner?;
            Some(Planned::Not(Box::new(inner)))
        }
        "hasAllTokens" => {
            path.push("op".into());
            if under_negation {
                issues.push(Issue {
                    code: "operator_not_allowed",
                    path: path.clone(),
                    message: TOKEN_NEGATION.to_owned(),
                });
            } else {
                issues.push(Issue {
                    code: "operator_not_allowed",
                    path: path.clone(),
                    message: TOKEN_HOST.to_owned(),
                });
            }
            path.pop();
            None
        }
        "exists" | "notExists" => {
            let field_raw = match obj.get("path").and_then(Value::as_str) {
                Some(field) => field,
                None => {
                    issues.push(structural_issue(path.clone(), "Invalid input"));
                    return None;
                }
            };
            let field = normalize_path(field_raw);
            path.push("path".into());
            let rule_kind = get_rule(&field, path, issues, context);
            path.pop();
            let kind = match rule_kind {
                Some(kind) => kind,
                None => return None,
            };
            if !field_ops(kind).contains(&op) {
                push_op_issue(op, &field, path, issues);
                return None;
            }
            Some(Planned::Presence {
                field,
                operator: op.to_owned(),
            })
        }
        "includes" | "notIncludes" => {
            let field_raw = match obj.get("path").and_then(Value::as_str) {
                Some(field) => field,
                None => {
                    issues.push(structural_issue(path.clone(), "Invalid input"));
                    return None;
                }
            };
            let field = normalize_path(field_raw);
            path.push("path".into());
            let rule_kind = get_rule(&field, path, issues, context);
            path.pop();
            let kind = match rule_kind {
                Some(kind) => kind,
                None => return None,
            };
            if !field_ops(kind).contains(&op) {
                push_op_issue(op, &field, path, issues);
                return None;
            }
            let value = obj.get("value").cloned().unwrap_or(Value::Null);
            Some(Planned::Text {
                field,
                operator: op.to_owned(),
                value,
            })
        }
        "matches" | "notMatches" => {
            let left = obj.get("left").and_then(Value::as_object);
            let field_raw = left.and_then(|left| left.get("path").and_then(Value::as_str));
            let literal = obj
                .get("right")
                .and_then(Value::as_object)
                .and_then(|right| right.get("literal"));
            let (Some(field_raw), Some(literal)) = (field_raw, literal) else {
                issues.push(operand_issue(path.clone(), COMPARISON_OPERANDS));
                return None;
            };
            let field = normalize_path(field_raw);
            path.push("left".into());
            path.push("path".into());
            let rule_kind = get_rule(&field, path, issues, context);
            path.pop();
            path.pop();
            let kind = match rule_kind {
                Some(kind) => kind,
                None => return None,
            };
            if !field_ops(kind).contains(&op) {
                push_op_issue(op, &field, path, issues);
                return None;
            }
            let literal_text = literal.as_str().unwrap_or("");
            let normalized = normalize_query_text(literal_text);
            if normalized.is_empty() {
                path.push("right".into());
                path.push("literal".into());
                issues.push(literal_issue(path.clone(), EMPTY_TEXT));
                path.pop();
                path.pop();
                return None;
            }
            Some(Planned::Text {
                field,
                operator: op.to_owned(),
                value: json!(normalized),
            })
        }
        "in" | "notIn" => {
            let value_obj = obj.get("value").and_then(Value::as_object);
            let field_raw = value_obj.and_then(|value| value.get("path").and_then(Value::as_str));
            let Some(field_raw) = field_raw else {
                path.push("value".into());
                issues.push(operand_issue(path.clone(), MEMBERSHIP_PATH));
                path.pop();
                return None;
            };
            let field = normalize_path(field_raw);
            path.push("value".into());
            path.push("path".into());
            let rule_kind = get_rule(&field, path, issues, context);
            path.pop();
            path.pop();
            let kind = match rule_kind {
                Some(kind) => kind,
                None => return None,
            };
            if !field_ops(kind).contains(&op) {
                push_op_issue(op, &field, path, issues);
                return None;
            }
            let set = match obj.get("set").and_then(Value::as_array) {
                Some(set) if !set.is_empty() => set,
                _ => {
                    path.push("set".into());
                    issues.push(literal_issue(path.clone(), MEMBERSHIP_SET));
                    path.pop();
                    return None;
                }
            };
            let mut values = Vec::with_capacity(set.len());
            for item in set {
                match normalize_literal_kind(item, kind, Some(op)) {
                    Some(normalized) => values.push(normalized),
                    None => {
                        path.push("set".into());
                        issues.push(literal_issue(path.clone(), MEMBERSHIP_SET));
                        path.pop();
                        return None;
                    }
                }
            }
            if kind == FieldKind::StringOrNumber {
                let first = json_type_name(&values[0]);
                if values.iter().any(|value| json_type_name(value) != first) {
                    path.push("set".into());
                    issues.push(literal_issue(path.clone(), MEMBERSHIP_SET));
                    path.pop();
                    return None;
                }
            }
            Some(Planned::Membership {
                field,
                operator: op.to_owned(),
                values,
            })
        }
        _ => {
            let left = obj.get("left").and_then(Value::as_object);
            let right = obj.get("right").and_then(Value::as_object);
            let field_raw = left.and_then(|left| left.get("path").and_then(Value::as_str));
            let literal = right.and_then(|right| right.get("literal"));
            let (Some(field_raw), Some(literal)) = (field_raw, literal) else {
                issues.push(operand_issue(path.clone(), COMPARISON_OPERANDS));
                return None;
            };
            let field = normalize_path(field_raw);
            path.push("left".into());
            path.push("path".into());
            let rule_kind = get_rule(&field, path, issues, context);
            path.pop();
            path.pop();
            let kind = match rule_kind {
                Some(kind) => kind,
                None => return None,
            };
            if !field_ops(kind).contains(&op) {
                push_op_issue(op, &field, path, issues);
                return None;
            }
            let value = match normalize_literal_kind(literal, kind, Some(op)) {
                Some(value) => value,
                None => {
                    path.push("right".into());
                    path.push("literal".into());
                    issues.push(literal_issue(path.clone(), LITERAL_TYPE));
                    path.pop();
                    path.pop();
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

pub(super) fn json_type_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

pub(super) fn coerce_int(value: &Value) -> Option<i64> {
    match value {
        Value::Number(n) => n.as_i64(),
        Value::String(s) => s.parse::<i64>().ok(),
        _ => None,
    }
}

pub(in crate::units) fn normalize_path(raw: &str) -> String {
    let unwrapped = js_trim(raw)
        .strip_prefix("${")
        .and_then(|rest| rest.strip_suffix('}'))
        .filter(|inner| !inner.is_empty() && !inner.contains('}'))
        .unwrap_or(raw);
    let normalized = js_trim(unwrapped);
    if normalized.starts_with("metadata.") {
        unwrapped
            .trim_start_matches(super::is_whitespace)
            .to_owned()
    } else {
        normalized.to_owned()
    }
}

#[cfg(test)]
#[path = "predicate-tests.rs"]
mod tests;
