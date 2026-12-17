//! Where-clause validation and planning for the native trace query.
//!
//! Pins the dashboard `planPredicate` predicate contract and the trace field
//! registry / operator allowlists (dashboard-C3Cm0dWp.js planPredicate /
//! getTraceQueryFieldRule). Produces a [`Planned`] tree consumed by the parent
//! module's `parse_query`; only exact environment equality survives to SQL.
use super::{Issue, Planned, GENERIC};
use serde_json::Value;

const COMPARISON_OPERANDS: &str =
    "Comparison predicates require a field on the left and a literal on the right";
pub(super) const FIELD_NOT_ALLOWED: &str = "The predicate field is not allowed here";
const LITERAL_TYPE: &str = "The literal does not match the selected field type";
const MEMBERSHIP_PATH: &str = "Membership predicates require an allowlisted field path";
const MEMBERSHIP_SET: &str = "Membership values must be homogeneous and match the selected field type";
const TOKEN_HOST: &str = "Token search requires a supporting host";

const FIELD_REGISTRY: [&str; 25] = [
    "traceId",
    "threadId",
    "resourceId",
    "runId",
    "sessionId",
    "userId",
    "organizationId",
    "requestId",
    "serviceName",
    "experimentId",
    "startedAt",
    "endedAt",
    "durationMs",
    "timeToFirstChunkMs",
    "timeToFirstTokenMs",
    "entityId",
    "entityName",
    "entityType",
    "name",
    "spanType",
    "environment",
    "status",
    "outcome",
    "stopReason",
    "tags",
];

const COMPARE_OPS: [&str; 6] = ["eq", "ne", "lt", "lte", "gt", "gte"];

const TIMESTAMP_FIELDS: [&str; 2] = ["startedAt", "endedAt"];
const NUMBER_FIELDS: [&str; 3] = ["durationMs", "timeToFirstChunkMs", "timeToFirstTokenMs"];
const TEXT_FIELDS: [&str; 8] = [
    "name", "entityName", "entityType", "spanType", "serviceName", "status", "outcome", "stopReason",
];
const STRING_FIELDS: [&str; 10] = [
    "traceId", "threadId", "resourceId", "runId", "sessionId", "userId", "organizationId", "requestId",
    "experimentId", "entityId",
];

pub(super) fn is_predicate_op(op: &str) -> bool {
    matches!(op, "eq" | "ne" | "lt" | "lte" | "gt" | "gte" | "exists" | "notExists" | "in" | "notIn" | "includes" | "notIncludes" | "matches" | "notMatches" | "hasAllTokens" | "and" | "or" | "not" | "spans" | "scores" | "feedback")
}

pub(super) fn strict_predicate_keys(op: &str, obj: &serde_json::Map<String, Value>, issues: &mut Vec<Issue>) {
    let allowed: &[&str] = match op {
        "eq" | "ne" | "lt" | "lte" | "gt" | "gte" => &["op", "left", "right"],
        "exists" | "notExists" | "includes" | "notIncludes" => &["op", "path"],
        "in" | "notIn" => &["op", "value", "array"],
        "matches" | "notMatches" => &["op", "left", "right"],
        "hasAllTokens" => &["op", "path"],
        "and" | "or" => &["op", "args"],
        "not" => &["op", "arg"],
        _ => return,
    };
    for key in obj.keys() {
        if !allowed.contains(&key.as_str()) {
            issues.push(Issue { path: vec!["where".into()], message: GENERIC.to_owned() });
            return;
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

fn normalize_path(raw: &str) -> String {
    let trimmed = raw.trim();
    let unwrapped = if trimmed.starts_with("${") && trimmed.ends_with('}') {
        trimmed[2..trimmed.len() - 1].trim().to_owned()
    } else {
        trimmed.to_owned()
    };
    if let Some(rest) = unwrapped.strip_prefix("metadata.") {
        format!("metadata.{rest}")
    } else {
        unwrapped
    }
}

fn field_operators(field: &str) -> &'static [&'static str] {
    if field.starts_with("metadata.") {
        return &["eq", "ne", "in", "notIn", "exists", "notExists"];
    }
    if TIMESTAMP_FIELDS.contains(&field) {
        return &COMPARE_OPS;
    }
    if NUMBER_FIELDS.contains(&field) {
        return &["eq", "ne", "lt", "lte", "gt", "gte", "in", "notIn"];
    }
    if field == "tags" {
        return &["exists", "notExists", "includes", "notIncludes"];
    }
    if TEXT_FIELDS.contains(&field) {
        return &["eq", "ne", "in", "notIn", "exists", "notExists", "matches", "notMatches", "includes", "notIncludes"];
    }
    if STRING_FIELDS.contains(&field) || field == "environment" {
        return &["eq", "ne", "in", "notIn", "exists", "notExists"];
    }
    &[]
}

/// Resolves a normalized field against the pinned trace registry. Unknown fields
/// emit `field_not_allowed` at the indexed path; `metadata.*` additionally requires
/// exactly one non-empty top-level key.
fn get_rule(field: &str, path: &mut Vec<String>, issues: &mut Vec<Issue>) -> bool {
    if let Some(rest) = field.strip_prefix("metadata.") {
        if rest.is_empty() || rest.contains('.') {
            issues.push(Issue {
                path: path.clone(),
                message: "Metadata predicates require one non-empty top-level key".to_owned(),
            });
            return false;
        }
        return true;
    }
    if !FIELD_REGISTRY.contains(&field) {
        issues.push(Issue { path: path.clone(), message: FIELD_NOT_ALLOWED.to_owned() });
        return false;
    }
    true
}

fn push_op_issue(op: &str, field: &str, path: &mut Vec<String>, issues: &mut Vec<Issue>) {
    path.push("op".to_owned());
    issues.push(Issue {
        path: path.clone(),
        message: format!("Operator {op} is not supported for field {field}"),
    });
    path.pop();
}

pub(super) fn plan_predicate(pred: &Value, path: &mut Vec<String>, issues: &mut Vec<Issue>, depth: u32) -> Option<Planned> {
    let obj = pred.as_object()?;
    let op = obj.get("op").and_then(Value::as_str)?;

    if depth > 12 {
        path.push("where".to_owned());
        issues.push(Issue { path: path.clone(), message: "Predicate depth exceeded".to_owned() });
        path.pop();
        return None;
    }

    match op {
        "and" | "or" => {
            let args = match obj.get("args").and_then(Value::as_array) {
                Some(args) => args,
                None => {
                    issues.push(Issue { path: path.clone(), message: GENERIC.to_owned() });
                    return None;
                }
            };
            let mut planned_args = Vec::with_capacity(args.len());
            for (index, arg) in args.iter().enumerate() {
                path.push("args".to_owned());
                path.push(index.to_string());
                if let Some(p) = plan_predicate(arg, path, issues, depth + 1) {
                    planned_args.push(p);
                }
                path.pop();
                path.pop();
            }
            Some(Planned::Boolean { operator: op.to_owned(), args: planned_args })
        }
        "not" => {
            let arg = match obj.get("arg") {
                Some(arg) => arg,
                None => {
                    issues.push(Issue { path: path.clone(), message: GENERIC.to_owned() });
                    return None;
                }
            };
            path.push("arg".to_owned());
            let inner = plan_predicate(arg, path, issues, depth + 1)?;
            path.pop();
            Some(Planned::Not(Box::new(inner)))
        }
        "exists" | "notExists" => {
            let field_raw = match obj.get("path").and_then(Value::as_str) {
                Some(f) => f,
                None => {
                    issues.push(Issue { path: path.clone(), message: GENERIC.to_owned() });
                    return None;
                }
            };
            let field = normalize_path(field_raw);
            path.push("path".to_owned());
            if !get_rule(&field, path, issues) {
                path.pop();
                return None;
            }
            path.pop();
            if !field_operators(&field).contains(&op) {
                push_op_issue(op, &field, path, issues);
                return None;
            }
            Some(Planned::Presence { field, operator: op.to_owned() })
        }
        "includes" | "notIncludes" => {
            let field_raw = match obj.get("path").and_then(Value::as_str) {
                Some(f) => f,
                None => {
                    issues.push(Issue { path: path.clone(), message: GENERIC.to_owned() });
                    return None;
                }
            };
            let field = normalize_path(field_raw);
            path.push("path".to_owned());
            if !get_rule(&field, path, issues) {
                path.pop();
                return None;
            }
            path.pop();
            if !field_operators(&field).contains(&op) {
                push_op_issue(op, &field, path, issues);
                return None;
            }
            let value = obj.get("value").cloned().unwrap_or(Value::Null);
            Some(Planned::Text { field, operator: op.to_owned(), value })
        }
        "matches" | "notMatches" => {
            let left = obj.get("left").and_then(Value::as_object);
            let field_raw = match left.and_then(|l| l.get("path").and_then(Value::as_str)) {
                Some(f) => f,
                None => {
                    issues.push(Issue { path: path.clone(), message: COMPARISON_OPERANDS.to_owned() });
                    return None;
                }
            };
            let literal = obj.get("right").and_then(|r| r.get("literal"));
            let field = normalize_path(field_raw);
            path.push("left".to_owned());
            path.push("path".to_owned());
            if !get_rule(&field, path, issues) {
                path.pop();
                path.pop();
                return None;
            }
            path.pop();
            path.pop();
            if !field_operators(&field).contains(&op) {
                push_op_issue(op, &field, path, issues);
                return None;
            }
            let value = literal.cloned().unwrap_or(Value::Null);
            Some(Planned::Text { field, operator: op.to_owned(), value })
        }
        "in" | "notIn" => {
            let value_obj = obj.get("value").and_then(Value::as_object);
            let field_raw = match value_obj.and_then(|v| v.get("path").and_then(Value::as_str)) {
                Some(f) => f,
                None => {
                    path.push("value".to_owned());
                    issues.push(Issue { path: path.clone(), message: MEMBERSHIP_PATH.to_owned() });
                    path.pop();
                    return None;
                }
            };
            let field = normalize_path(field_raw);
            path.push("value".to_owned());
            path.push("path".to_owned());
            if !get_rule(&field, path, issues) {
                path.pop();
                path.pop();
                return None;
            }
            path.pop();
            path.pop();
            if !field_operators(&field).contains(&op) {
                push_op_issue(op, &field, path, issues);
                return None;
            }
            let set = match obj.get("array").and_then(Value::as_array) {
                Some(set) if !set.is_empty() => set,
                _ => {
                    path.push("set".to_owned());
                    issues.push(Issue { path: path.clone(), message: MEMBERSHIP_SET.to_owned() });
                    path.pop();
                    return None;
                }
            };
            if !set.iter().all(Value::is_string) {
                path.push("set".to_owned());
                issues.push(Issue { path: path.clone(), message: MEMBERSHIP_SET.to_owned() });
                path.pop();
                return None;
            }
            Some(Planned::Membership { field, operator: op.to_owned(), values: set.clone() })
        }
        "spans" | "scores" | "feedback" => {
            let predicate = match obj.get("predicate") {
                Some(predicate) => predicate,
                None => {
                    issues.push(Issue { path: path.clone(), message: GENERIC.to_owned() });
                    return None;
                }
            };
            let quantifier = obj.get("quantifier").and_then(Value::as_str).unwrap_or("any").to_owned();
            path.push("predicate".to_owned());
            let inner = plan_predicate(predicate, path, issues, depth + 1)?;
            path.pop();
            Some(Planned::Relation { collection: op.to_owned(), quantifier, predicate: Box::new(inner) })
        }
        "hasAllTokens" => {
            path.push("op".to_owned());
            issues.push(Issue { path: path.clone(), message: TOKEN_HOST.to_owned() });
            path.pop();
            None
        }
        _ => {
            // comparison ops: eq/ne/lt/lte/gt/gte
            let left = obj.get("left").and_then(Value::as_object);
            let right = obj.get("right").and_then(Value::as_object);
            let field_raw = left.and_then(|l| l.get("path").and_then(Value::as_str));
            let literal = right.and_then(|r| r.get("literal"));
            let (Some(field_raw), Some(literal)) = (field_raw, literal) else {
                issues.push(Issue { path: path.clone(), message: COMPARISON_OPERANDS.to_owned() });
                return None;
            };
            let field = normalize_path(field_raw);
            path.push("left".to_owned());
            path.push("path".to_owned());
            if !get_rule(&field, path, issues) {
                path.pop();
                path.pop();
                return None;
            }
            path.pop();
            path.pop();
            if !field_operators(&field).contains(&op) {
                push_op_issue(op, &field, path, issues);
                return None;
            }
            if !literal.is_string() {
                path.push("right".to_owned());
                path.push("literal".to_owned());
                issues.push(Issue { path: path.clone(), message: LITERAL_TYPE.to_owned() });
                path.pop();
                path.pop();
                return None;
            }
            Some(Planned::Comparison { field, operator: op.to_owned(), value: literal.clone() })
        }
    }
}