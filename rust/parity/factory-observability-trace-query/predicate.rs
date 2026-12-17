//! Where-clause validation and planning for the native trace query.
//!
//! Pins the dashboard `planPredicate` predicate contract and the trace field
//! registry / operator allowlists (dashboard-C3Cm0dWp.js planPredicate /
//! getTraceQueryFieldRule). Produces a [`Planned`] tree consumed by the parent
//! module's `parse_query`; only exact environment equality survives to SQL.
use super::{GENERIC, Issue, Planned, js_trim};
use serde_json::Value;

const COMPARISON_OPERANDS: &str =
    "Comparison predicates require a field on the left and a literal on the right";
pub(super) const FIELD_NOT_ALLOWED: &str = "The predicate field is not allowed here";
const LITERAL_TYPE: &str = "The literal does not match the selected field type";
const MEMBERSHIP_PATH: &str = "Membership predicates require an allowlisted field path";
const MEMBERSHIP_SET: &str =
    "Membership values must be homogeneous and match the selected field type";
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
    "name",
    "entityName",
    "entityType",
    "spanType",
    "serviceName",
    "status",
    "outcome",
    "stopReason",
];
const STRING_FIELDS: [&str; 10] = [
    "traceId",
    "threadId",
    "resourceId",
    "runId",
    "sessionId",
    "userId",
    "organizationId",
    "requestId",
    "experimentId",
    "entityId",
];

const PREDICATE_COMPLEXITY: &str = "Predicates are limited to 100 nodes and 12 levels";

pub(super) fn validate_predicate(predicate: &Value, issues: &mut Vec<Issue>) {
    let mut path = vec!["where".into()];
    let mut nodes = 0;
    if let Err(issue) = validate_node(predicate, &mut path, 1, &mut nodes) {
        issues.push(issue);
    }
}

type Object = serde_json::Map<String, Value>;

fn validate_node(
    predicate: &Value,
    path: &mut Vec<Value>,
    depth: u32,
    nodes: &mut u32,
) -> Result<(), Issue> {
    *nodes += 1;
    if depth > 12 || *nodes > 100 {
        return Err(structural_issue(path.clone(), PREDICATE_COMPLEXITY));
    }
    let invalid = || structural_issue(vec!["where".into()], "Invalid input");
    let object = predicate.as_object().ok_or_else(invalid)?;
    if let Some((collection, quantifier, child)) = relation_child(object) {
        path.extend([collection.into(), quantifier.into()]);
        validate_node(child, path, depth + 1, nodes)?;
        path.truncate(path.len() - 2);
        return Ok(());
    }
    match object.get("op").and_then(Value::as_str) {
        Some("and" | "or") if object.len() == 2 => {
            let args = object
                .get("args")
                .and_then(Value::as_array)
                .ok_or_else(invalid)?;
            path.push("args".into());
            if args.is_empty() {
                return Err(structural_issue(
                    path.clone(),
                    "Too small: expected array to have >=1 items",
                ));
            }
            for (index, arg) in args.iter().enumerate() {
                path.push(index.into());
                validate_node(arg, path, depth + 1, nodes)?;
                path.pop();
            }
            path.pop();
            Ok(())
        }
        Some("not") if object.len() == 2 => {
            let arg = object.get("arg").ok_or_else(invalid)?;
            path.push("arg".into());
            validate_node(arg, path, depth + 1, nodes)?;
            path.pop();
            Ok(())
        }
        Some(op) if valid_leaf(op, object) => Ok(()),
        _ => Err(invalid()),
    }
}

fn structural_issue(path: Vec<Value>, message: &str) -> Issue {
    Issue {
        code: "invalid_request",
        path,
        message: message.into(),
    }
}

fn relation_child(object: &Object) -> Option<(&str, &str, &Value)> {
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

fn valid_leaf(op: &str, object: &Object) -> bool {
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
                && member("value").is_some_and(|v| !v.trim().is_empty() && v.len() <= 4096)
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
                && path_ref("left").is_some_and(|p| {
                    matches!(
                        p,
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
                    .is_some_and(|v| (1..=256).contains(&v.trim().chars().take(257).count()))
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
    let trimmed = js_trim(raw);
    let unwrapped = if let Some(template) = trimmed
        .strip_prefix("${")
        .and_then(|p| p.strip_suffix('}'))
        .filter(|p| !p.is_empty() && !p.contains('}'))
    {
        js_trim(template).to_owned()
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
        return &[
            "eq",
            "ne",
            "in",
            "notIn",
            "exists",
            "notExists",
            "matches",
            "notMatches",
            "includes",
            "notIncludes",
        ];
    }
    if STRING_FIELDS.contains(&field) || field == "environment" {
        return &["eq", "ne", "in", "notIn", "exists", "notExists"];
    }
    &[]
}

/// Resolves a normalized field against the pinned trace registry. Unknown fields
/// emit `field_not_allowed` at the indexed path; `metadata.*` additionally requires
/// exactly one non-empty top-level key.
fn get_rule(field: &str, path: &mut Vec<Value>, issues: &mut Vec<Issue>) -> bool {
    if let Some(rest) = field.strip_prefix("metadata.") {
        if rest.is_empty() || rest.contains('.') {
            issues.push(Issue {
                code: "invalid_metadata_key",
                path: path.clone(),
                message: "Metadata predicates require one non-empty top-level key".to_owned(),
            });
            return false;
        }
        return true;
    }
    if !FIELD_REGISTRY.contains(&field) {
        issues.push(Issue {
            code: "field_not_allowed",
            path: path.clone(),
            message: FIELD_NOT_ALLOWED.to_owned(),
        });
        return false;
    }
    true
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

pub(super) fn plan_predicate(
    pred: &Value,
    path: &mut Vec<Value>,
    issues: &mut Vec<Issue>,
) -> Option<Planned> {
    let obj = pred.as_object()?;
    if let Some((collection, quantifier, _)) = relation_child(obj) {
        return Some(Planned::Relation {
            collection: collection.to_owned(),
            quantifier: quantifier.to_owned(),
        });
    }
    let op = obj.get("op").and_then(Value::as_str)?;

    match op {
        "and" | "or" => {
            let args = match obj.get("args").and_then(Value::as_array) {
                Some(args) => args,
                None => {
                    issues.push(Issue {
                        code: "invalid_request",
                        path: path.clone(),
                        message: GENERIC.to_owned(),
                    });
                    return None;
                }
            };
            let mut planned_args = Vec::with_capacity(args.len());
            for (index, arg) in args.iter().enumerate() {
                path.push("args".into());
                path.push(index.into());
                if let Some(p) = plan_predicate(arg, path, issues) {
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
                    issues.push(Issue {
                        code: "invalid_request",
                        path: path.clone(),
                        message: GENERIC.to_owned(),
                    });
                    return None;
                }
            };
            path.push("arg".into());
            let inner = plan_predicate(arg, path, issues);
            path.pop();
            let inner = inner?;
            Some(Planned::Not(Box::new(inner)))
        }
        "exists" | "notExists" => {
            let field_raw = match obj.get("path").and_then(Value::as_str) {
                Some(f) => f,
                None => {
                    issues.push(Issue {
                        code: "invalid_request",
                        path: path.clone(),
                        message: GENERIC.to_owned(),
                    });
                    return None;
                }
            };
            let field = normalize_path(field_raw);
            path.push("path".into());
            if !get_rule(&field, path, issues) {
                path.pop();
                return None;
            }
            path.pop();
            if !field_operators(&field).contains(&op) {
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
                Some(f) => f,
                None => {
                    issues.push(Issue {
                        code: "invalid_request",
                        path: path.clone(),
                        message: GENERIC.to_owned(),
                    });
                    return None;
                }
            };
            let field = normalize_path(field_raw);
            path.push("path".into());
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
            Some(Planned::Text {
                field,
                operator: op.to_owned(),
                value,
            })
        }
        "matches" | "notMatches" => {
            let left = obj.get("left").and_then(Value::as_object);
            let field_raw = match left.and_then(|l| l.get("path").and_then(Value::as_str)) {
                Some(f) => f,
                None => {
                    issues.push(Issue {
                        code: "invalid_operands",
                        path: path.clone(),
                        message: COMPARISON_OPERANDS.to_owned(),
                    });
                    return None;
                }
            };
            let literal = obj.get("right").and_then(|r| r.get("literal"));
            let field = normalize_path(field_raw);
            path.push("left".into());
            path.push("path".into());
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
            Some(Planned::Text {
                field,
                operator: op.to_owned(),
                value,
            })
        }
        "in" | "notIn" => {
            let value_obj = obj.get("value").and_then(Value::as_object);
            let field_raw = match value_obj.and_then(|v| v.get("path").and_then(Value::as_str)) {
                Some(f) => f,
                None => {
                    path.push("value".into());
                    issues.push(Issue {
                        code: "invalid_operands",
                        path: path.clone(),
                        message: MEMBERSHIP_PATH.to_owned(),
                    });
                    path.pop();
                    return None;
                }
            };
            let field = normalize_path(field_raw);
            path.push("value".into());
            path.push("path".into());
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
            let set = match obj.get("set").and_then(Value::as_array) {
                Some(set) if !set.is_empty() => set,
                _ => {
                    path.push("set".into());
                    issues.push(Issue {
                        code: "invalid_literal",
                        path: path.clone(),
                        message: MEMBERSHIP_SET.to_owned(),
                    });
                    path.pop();
                    return None;
                }
            };
            if !set.iter().all(Value::is_string) {
                path.push("set".into());
                issues.push(Issue {
                    code: "invalid_literal",
                    path: path.clone(),
                    message: MEMBERSHIP_SET.to_owned(),
                });
                path.pop();
                return None;
            }
            Some(Planned::Membership {
                field,
                operator: op.to_owned(),
                values: set.clone(),
            })
        }
        "hasAllTokens" => {
            path.push("op".into());
            issues.push(Issue {
                code: "operator_not_allowed",
                path: path.clone(),
                message: TOKEN_HOST.to_owned(),
            });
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
                issues.push(Issue {
                    code: "invalid_operands",
                    path: path.clone(),
                    message: COMPARISON_OPERANDS.to_owned(),
                });
                return None;
            };
            let field = normalize_path(field_raw);
            path.push("left".into());
            path.push("path".into());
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
                path.push("right".into());
                path.push("literal".into());
                issues.push(Issue {
                    code: "invalid_literal",
                    path: path.clone(),
                    message: LITERAL_TYPE.to_owned(),
                });
                path.pop();
                path.pop();
                return None;
            }
            Some(Planned::Comparison {
                field,
                operator: op.to_owned(),
                value: literal.clone(),
            })
        }
    }
}
