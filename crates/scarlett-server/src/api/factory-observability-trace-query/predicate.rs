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
const MEMBERSHIP_SET: &str = "Membership values must be homogeneous and match the selected field type";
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
        "traceId"
        | "threadId"
        | "resourceId"
        | "runId"
        | "sessionId"
        | "userId"
        | "organizationId"
        | "requestId"
        | "serviceName"
        | "experimentId"
        | "entityId"
        | "entityName"
        | "entityType"
        | "name"
        | "spanType"
        | "environment"
        | "status"
        | "outcome"
        | "stopReason" => FieldKind::String,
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
    for collection in ["spans", "scores", "feedback"] {
        let Some(clause) = object.get(collection).and_then(Value::as_object) else {
            continue;
        };
        if let Some(child) = clause.get("some") {
            return Some((collection, "some", child));
        }
        if let Some(child) = clause.get("none") {
            return Some((collection, "none", child));
        }
    }
    None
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
    match op {
        "and" | "or" => {
            object.get("args").and_then(Value::as_array).is_some_and(|args| {
                !args.is_empty()
                    && args.iter().all(|arg| {
                        arg.as_object().is_some_and(|child| {
                            child.contains_key("op")
                                && matches!(
                                    child.get("op").and_then(Value::as_str),
                                    Some(
                                        "and" | "or" | "not" | "eq" | "ne" | "in" | "notIn"
                                            | "exists" | "notExists" | "includes" | "notIncludes"
                                            | "matches" | "notMatches" | "hasAllTokens"
                                    )
                                )
                        })
                    })
            })
        }
        "not" => object
            .get("arg")
            .and_then(Value::as_object)
            .is_some_and(|child| child.contains_key("op")),
        "eq" | "ne" | "lt" | "lte" | "gt" | "gte" => {
            object.get("left").and_then(Value::as_object).is_some()
                && object
                    .get("right")
                    .and_then(Value::as_object)
                    .and_then(|right| right.get("literal"))
                    .is_some()
        }
        "in" | "notIn" => {
            object
                .get("value")
                .and_then(Value::as_object)
                .is_some_and(|value| value.get("path").and_then(Value::as_str).is_some())
                && object
                    .get("set")
                    .and_then(Value::as_array)
                    .is_some_and(|set| !set.is_empty())
        }
        "exists" | "notExists" | "includes" | "notIncludes" => object
            .get("path")
            .and_then(Value::as_str)
            .is_some(),
        "matches" | "notMatches" => {
            object.get("left").and_then(Value::as_object).is_some()
                && object
                    .get("right")
                    .and_then(Value::as_object)
                    .and_then(|right| right.get("literal"))
                    .is_some()
        }
        "hasAllTokens" => object.get("path").and_then(Value::as_str).is_some(),
        _ => false,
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
    if let Some(op) = object.get("op").and_then(Value::as_str) {
        if matches!(op, "eq" | "ne" | "lt" | "lte" | "gt" | "gte" | "matches" | "notMatches") {
            let left_ok = object
                .get("left")
                .and_then(Value::as_object)
                .is_some_and(|left| {
                    left.len() == 1 && (left.contains_key("path") || left.contains_key("literal"))
                });
            let right_ok = object
                .get("right")
                .and_then(Value::as_object)
                .is_some_and(|right| right.len() == 1 && right.contains_key("literal"));
            if !left_ok || !right_ok {
                return Err(structural_issue(path.clone(), "Invalid input"));
            }
        }
        if matches!(op, "in" | "notIn") {
            let value_obj = object.get("value").and_then(Value::as_object);
            match value_obj {
                None => return Err(structural_issue(path.clone(), "Invalid input")),
                Some(value) => {
                    let value_ok = value.len() == 1 && value.contains_key("path");
                    if !value_ok && value.contains_key("literal") {
                        // plan_predicate emits invalid_operands at [..., "value"]; do not duplicate.
                    } else if !value_ok {
                        return Err(structural_issue(path.clone(), "Invalid input"));
                    }
                }
            }
        }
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
    Some(json!(datetime.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)))
}

fn normalize_literal_kind(value: &Value, kind: FieldKind, operator: Option<&str>) -> Option<Value> {
    match kind {
        FieldKind::Number => is_finite_number(value).then(|| value.clone()),
        FieldKind::StringOrNumber => {
            let ordered = matches!(operator, Some("lt") | Some("lte") | Some("gt") | Some("gte"));
            if ordered {
                is_finite_number(value).then(|| value.clone())
            } else if value.is_string() || is_finite_number(value) {
                Some(value.clone())
            } else {
                None
            }
        }
        FieldKind::Timestamp => normalize_timestamp_literal(value),
        FieldKind::String | FieldKind::Text => value
            .as_str()
            .map(str::to_owned)
            .map(Value::String),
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
                if let Some(p) = plan_predicate(arg, path, issues, context, under_negation, depth + 1, nodes) {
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
    let trimmed = js_trim(raw);
    let stripped = trimmed
        .strip_prefix("${")
        .and_then(|rest| rest.strip_suffix('}'))
        .map(str::trim)
        .unwrap_or(trimmed);
    stripped.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn issue_at<'a>(issues: &'a [Issue], code: &str) -> &'a Issue {
        issues
            .iter()
            .find(|issue| issue.code == code)
            .unwrap_or_else(|| panic!("no {code} issue in {issues:?}"))
    }

    fn plan(pred: Value) -> (Option<Planned>, Vec<Issue>) {
        let mut issues = Vec::new();
        let mut path = vec!["where".into()];
        let mut nodes = 0u32;
        let planned = plan_predicate(&pred, &mut path, &mut issues, "trace", false, 1, &mut nodes);
        validate_predicate(&pred, &mut issues);
        (planned, issues)
    }

    fn eq(field: &str, literal: Value) -> Value {
        json!({"op": "eq", "left": {"path": field}, "right": {"literal": literal}})
    }

    #[test]
    fn relation_plans_with_child_path_and_context_registry() {
        let (planned, issues) = plan(json!({
            "op": "and",
            "args": [eq("environment", json!("local")),
                       json!({"spans": {"some": {"op": "eq", "left": {"path": "name"}, "right": {"literal": "Chat"}}}})]
        }));
        assert!(issues.is_empty(), "{issues:?}");
        match planned {
            Some(Planned::Boolean { args, .. }) => match &args[1] {
                Planned::Relation {
                    collection,
                    quantifier,
                    predicate,
                } => {
                    assert_eq!(collection, "spans");
                    assert_eq!(quantifier, "some");
                    match predicate.as_ref() {
                        Planned::Comparison { field, value, .. } => {
                            assert_eq!(field, "name");
                            assert_eq!(value, &json!("Chat"));
                        }
                        other => panic!("child plan {other:?}"),
                    }
                }
                other => panic!("relation plan {other:?}"),
            },
            other => panic!("boolean plan {other:?}"),
        }
    }

    #[test]
    fn relation_child_span_id_is_rejected_at_the_child_path() {
        let (_, issues) = plan(json!({
            "spans": {"some": {"op": "exists", "path": "spanId"}}
        }));
        let issue = issue_at(&issues, "field_not_allowed");
        assert_eq!(issue.path, vec![
            Value::from("where"),
            Value::from("spans"),
            Value::from("some"),
            Value::from("path")
        ]);
    }

    #[test]
    fn relation_child_unknown_field_uses_context_registry() {
        let (_, issues) = plan(json!({
            "spans": {"some": {"op": "eq", "left": {"path": "bogus"}, "right": {"literal": "x"}}}
        }));
        let issue = issue_at(&issues, "field_not_allowed");
        assert_eq!(issue.path, vec![
            Value::from("where"),
            Value::from("spans"),
            Value::from("some"),
            Value::from("left"),
            Value::from("path")
        ]);
    }

    #[test]
    fn scores_relation_child_uses_scores_registry() {
        let (planned, issues) = plan(json!({
            "scores": {"some": {"op": "eq", "left": {"path": "scorerId"}, "right": {"literal": "s"}}}
        }));
        assert!(issues.is_empty(), "{issues:?}");
        match planned {
            Some(Planned::Relation { collection, .. }) => assert_eq!(collection, "scores"),
            other => panic!("relation plan {other:?}"),
        }
        let (_, issues) = plan(json!({
            "scores": {"some": {"op": "eq", "left": {"path": "environment"}, "right": {"literal": "x"}}}
        }));
        assert!(issue_at(&issues, "field_not_allowed").path.contains(&json!("scores")));
    }

    #[test]
    fn nested_relation_is_rejected_at_the_nested_path() {
        let (_, issues) = plan(json!({
            "spans": {"some": {"scores": {"none": {"op": "exists", "path": "error"}}}}
        }));
        let issue = issue_at(&issues, "invalid_request");
        assert_eq!(issue.message, NESTED_RELATIONS);
        assert_eq!(
            issue.path,
            vec![
                Value::from("where"),
                Value::from("spans"),
                Value::from("some")
            ]
        );
    }

    #[test]
    fn related_clause_boundary_is_eight() {
        let many = json!({"op": "and", "args": (0..9)
            .map(|_| json!({"spans": {"some": {"op": "exists", "path": "error"}}}))
            .collect::<Vec<_>>()});
        let (_, issues) = plan(many);
        let issue = issue_at(&issues, "predicate_too_complex");
        assert_eq!(issue.message, RELATED_CLAUSES);
        assert_eq!(issue.path, vec![Value::from("where"), Value::from("args"), json!(8)]);
    }

    #[test]
    fn node_limit_is_one_hundred() {
        let many = json!({"op": "and", "args": (0..100)
            .map(|_| eq("environment", json!("local")))
            .collect::<Vec<_>>()});
        let (_, issues) = plan(many);
        let issue = issue_at(&issues, "predicate_too_complex");
        assert_eq!(issue.path, vec![Value::from("where"), Value::from("args"), json!(99)]);
    }

    #[test]
    fn literal_units_boundary_is_one_thousand() {
        let big_set = json!({
            "op": "in",
            "value": {"path": "tags"},
            "set": (0..1001).map(|i| json!(format!("v{i}"))).collect::<Vec<_>>()
        });
        let (_, issues) = plan(big_set);
        let issue = issue_at(&issues, "predicate_too_complex");
        assert_eq!(issue.message, LITERAL_UNITS);
        assert_eq!(
            issue.path,
            vec![Value::from("where"), Value::from("set")]
        );
    }

    #[test]
    fn timestamp_literals_normalize_to_iso_millis() {
        let (planned, issues) = plan(json!({
            "spans": {"some": {"op": "gt", "left": {"path": "startedAt"}, "right": {"literal": "2024-01-01T00:00:00+01:00"}}}
        }));
        assert!(issues.is_empty(), "{issues:?}");
        match planned {
            Some(Planned::Relation { predicate, .. }) => match predicate.as_ref() {
                Planned::Comparison { value, .. } => {
                    assert_eq!(value, &json!("2023-12-31T23:00:00.000Z"));
                }
                other => panic!("child plan {other:?}"),
            },
            other => panic!("relation plan {other:?}"),
        }
        let (_, issues) = plan(json!({
            "spans": {"some": {"op": "gt", "left": {"path": "startedAt"}, "right": {"literal": "not-a-date"}}}
        }));
        let issue = issue_at(&issues, "invalid_literal");
        assert_eq!(issue.message, LITERAL_TYPE);
        assert_eq!(
            issue.path,
            vec![
                Value::from("where"),
                Value::from("spans"),
                Value::from("some"),
                Value::from("right"),
                Value::from("literal")
            ]
        );
    }

    #[test]
    fn ordered_number_literal_must_be_finite_number() {
        let (_, issues) = plan(json!({
            "spans": {"some": {"op": "lt", "left": {"path": "durationMs"}, "right": {"literal": "fast"}}}
        }));
        assert_eq!(issue_at(&issues, "invalid_literal").message, LITERAL_TYPE);
        let (_, issues) = plan(json!({
            "scores": {"some": {"op": "gte", "left": {"path": "score"}, "right": {"literal": 0.75}}}
        }));
        assert!(issues.is_empty(), "{issues:?}");
    }

    #[test]
    fn string_or_number_membership_requires_type_homogeneity() {
        let (_, issues) = plan(json!({
            "feedback": {"some": {"op": "in", "value": {"path": "value"}, "set": ["a", 1]}}
        }));
        assert_eq!(issue_at(&issues, "invalid_literal").message, MEMBERSHIP_SET);
        let (planned, issues) = plan(json!({
            "feedback": {"some": {"op": "in", "value": {"path": "value"}, "set": ["a", "b"]}}
        }));
        assert!(issues.is_empty(), "{issues:?}");
        match planned {
            Some(Planned::Relation { predicate, .. }) => match predicate.as_ref() {
                Planned::Membership { values, .. } => assert_eq!(values.len(), 2),
                other => panic!("child plan {other:?}"),
            },
            other => panic!("relation plan {other:?}"),
        }
    }

    #[test]
    fn membership_field_issue_paths_follow_the_membership_rule() {
        let (_, issues) = plan(json!({
            "spans": {"some": {"op": "in", "value": {"path": "bogus"}, "set": ["a"]}}
        }));
        let issue = issue_at(&issues, "field_not_allowed");
        assert_eq!(issue.path, vec![
            Value::from("where"),
            Value::from("spans"),
            Value::from("some"),
            Value::from("value"),
            Value::from("path")
        ]);
    }

    #[test]
    fn matches_literal_requires_text_after_normalization() {
        let (planned, issues) = plan(json!({
            "spans": {"some": {"op": "matches", "left": {"path": "name"}, "right": {"literal": "  Héllo  "}}}
        }));
        assert!(issues.is_empty(), "{issues:?}");
        match planned {
            Some(Planned::Relation { predicate, .. }) => match predicate.as_ref() {
                Planned::Text { value, .. } => assert_eq!(value, &json!("héllo")),
                other => panic!("child plan {other:?}"),
            },
            other => panic!("relation plan {other:?}"),
        }
        let (_, issues) = plan(json!({
            "spans": {"some": {"op": "matches", "left": {"path": "name"}, "right": {"literal": "!!! ???"}}}
        }));
        let issue = issue_at(&issues, "invalid_literal");
        assert_eq!(issue.message, EMPTY_TEXT);
        assert_eq!(
            issue.path,
            vec![
                Value::from("where"),
                Value::from("spans"),
                Value::from("some"),
                Value::from("right"),
                Value::from("literal")
            ]
        );
    }

    #[test]
    fn operator_mismatch_uses_the_dashboard_message() {
        let (_, issues) = plan(json!({
            "spans": {"some": {"op": "matches", "left": {"path": "status"}, "right": {"literal": "ok"}}}
        }));
        let issue = issue_at(&issues, "operator_not_allowed");
        assert_eq!(
            issue.message,
            "Operator matches is not supported for field status"
        );
        assert_eq!(
            issue.path,
            vec![
                Value::from("where"),
                Value::from("spans"),
                Value::from("some"),
                Value::from("op")
            ]
        );
    }

    #[test]
    fn root_token_predicate_reports_missing_host() {
        let (_, issues) = plan(json!({
            "op": "hasAllTokens", "path": "name", "tokens": ["search"]
        }));
        let issue = issue_at(&issues, "operator_not_allowed");
        assert_eq!(issue.message, TOKEN_HOST);
        assert_eq!(issue.path, vec![Value::from("where"), Value::from("op")]);
    }

    #[test]
    fn metadata_keys_require_a_non_empty_top_level_key() {
        let (_, issues) = plan(json!({
            "op": "eq", "left": {"path": "metadata."}, "right": {"literal": "x"}
        }));
        assert_eq!(issue_at(&issues, "invalid_metadata_key").message, METADATA_KEY);
        let (_, issues) = plan(json!({
            "op": "eq", "left": {"path": "metadata.a.b"}, "right": {"literal": "x"}
        }));
        assert_eq!(issue_at(&issues, "invalid_metadata_key").message, METADATA_KEY);
        let (planned, issues) = plan(json!({
            "op": "eq", "left": {"path": "metadata.topic"}, "right": {"literal": "x"}
        }));
        assert!(issues.is_empty(), "{issues:?}");
        match planned {
            Some(Planned::Comparison { field, .. }) => assert_eq!(field, "metadata.topic"),
            other => panic!("plan {other:?}"),
        }
    }

    #[test]
    fn template_path_normalization_strips_wrapper_and_trims() {
        assert_eq!(normalize_path("  ${name}  "), "name");
        assert_eq!(normalize_path(" ${ name }"), "name");
        assert_eq!(normalize_path(" plain "), "plain");
        let (planned, issues) = plan(json!({
            "op": "eq", "left": {"path": " ${environment} "}, "right": {"literal": "local"}
        }));
        assert!(issues.is_empty(), "{issues:?}");
        match planned {
            Some(Planned::Comparison { field, .. }) => assert_eq!(field, "environment"),
            other => panic!("plan {other:?}"),
        }
    }

    #[test]
    fn comparison_without_operands_reports_the_dashboard_message() {
        let (_, issues) = plan(json!({
            "op": "eq", "left": {"literal": "a"}, "right": {"literal": "b"}
        }));
        let issue = issue_at(&issues, "invalid_operands");
        assert_eq!(issue.message, COMPARISON_OPERANDS);
        assert_eq!(issue.path, vec![Value::from("where")]);
    }

    #[test]
    fn membership_without_field_path_reports_the_membership_message() {
        let (_, issues) = plan(json!({
            "op": "in", "value": {"literal": "a"}, "set": ["x"]
        }));
        let issue = issue_at(&issues, "invalid_operands");
        assert_eq!(issue.message, MEMBERSHIP_PATH);
        assert_eq!(
            issue.path,
            vec![Value::from("where"), Value::from("value")]
        );
    }

    #[test]
    fn not_uses_the_arg_child_path() {
        let (_, issues) = plan(json!({
            "op": "not", "arg": {"op": "eq", "left": {"path": "bogus"}, "right": {"literal": "x"}}
        }));
        let issue = issue_at(&issues, "field_not_allowed");
        assert_eq!(issue.path, vec![
            Value::from("where"),
            Value::from("arg"),
            Value::from("left"),
            Value::from("path")
        ]);
    }

    #[test]
    fn query_text_normalization_matches_the_dashboard_transform() {
        assert_eq!(normalize_query_text("  Héllo  World! "), "héllo world");
        assert_eq!(normalize_query_text("STRASSE"), "strasse");
        assert_eq!(normalize_query_text("ıstanbul"), "ıstanbul");
        assert_eq!(normalize_query_text("!!!"), "");
    }

    #[test]
    fn eight_clauses_plan_clean_and_nine_cross_the_boundary() {
        let eight = json!({"op": "and", "args": (0..8)
            .map(|_| json!({"spans": {"some": {"op": "exists", "path": "error"}}}))
            .collect::<Vec<_>>()});
        let (planned, issues) = plan(eight);
        assert!(issues.is_empty(), "{issues:?}");
        assert!(planned.is_some());
        let nine = json!({"op": "and", "args": (0..9)
            .map(|_| json!({"spans": {"some": {"op": "exists", "path": "error"}}}))
            .collect::<Vec<_>>()});
        let (_, issues) = plan(nine);
        assert_eq!(issue_at(&issues, "predicate_too_complex").message, RELATED_CLAUSES);
    }
}