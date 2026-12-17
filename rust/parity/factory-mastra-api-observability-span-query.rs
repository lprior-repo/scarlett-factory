//! Native POST /api/observability/spans/query handler.
//!
//! Pinned contract (@mastra/core trace-query schema + preprocess/plan, @mastra/pg
//! compilePostgresSpanSelection/querySpans, deployer observability-new-endpoints):
//!
//! - Body: strict root {timeRange{from,to}, where?, orderBy?[{field,direction}], page?{limit?,after?}}.
//!   Unknown root keys -> single issue path [] generic. timeRange strict offset RFC3339, from<to.
//!   orderBy length-1 strict {field enum, direction asc|desc}, default startedAt/desc.
//!   page strict {limit int 1..1000 default 100, after string 1..8192}.
//! - 422 body {code:"TRACE_QUERY_INVALID",message:"The span query is invalid",issues:[{code,path,message}]}.
//!   Preprocess complexity (depth>12 || nodes>100) -> predicate_too_complex
//!   "Predicates are limited to 100 nodes and 12 levels"; planner complexity and literal-unit
//!   overflow -> generic contract message.
//! - Plan: field registry allowlist; metadata.* -> field_not_allowed; op not in rule ->
//!   operator_not_allowed "Operator {op} is not supported for field {field}"; comparison requires
//!   left.path + right.literal; membership requires value.path; literal mismatch -> invalid_literal.
//! - Cursor: base64url(JSON) strict envelope {version:1,result:"spans",binding:<64 lowercase hex>,
//!   values{organizationId,resourceId,traceId,spanId,sortValue}}. Malformed -> 400
//!   TRACE_QUERY_CURSOR_MALFORMED; binding/org mismatch -> 409 TRACE_QUERY_CURSOR_CONFLICT.
//! - Binding = sha256hex(stableStringify({authorization:{},orderBy:[{direction,field}],
//!   result:"spans",scope:{organizationId},timeRange:{from,to},version:1[,where:planned]})).
//! - SQL on canonical public.mastra_ai_spans: candidate_ids window on startedAtZ (completed
//!   only, endedAt IS NOT NULL) -> current_spans DISTINCT ON identity (latest endedAtZ) ->
//!   selected (startedAtZ window + predicate) -> keyset after cascade on sort column + identity
//!   ORDER BY sort NULLS LAST, identity COLLATE "C" ASC, LIMIT limit+1. Mirrors: source AS
//!   executionSource, spanId::text AS version, startedAtZ/endedAtZ AS startedAt/endedAt.
//!   Payload hydration by traceId+spanId primary key; stored previews win, otherwise previews
//!   built from payload JSON.
//! - 501 SPAN_QUERY_UNSUPPORTED when the pinned column set is absent; 401 non-loopback.

use axum::http::HeaderMap;
use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use regex::Regex;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::Row;
use std::sync::LazyLock;

use super::{StatusCode, native_json};

const SPAN_TABLE: &str = "public.mastra_ai_spans";
const SCORE_TABLE: &str = "public.mastra_score_events";
const FEEDBACK_TABLE: &str = "public.mastra_feedback_events";

const QUERY_INVALID_CODE: &str = "TRACE_QUERY_INVALID";
const QUERY_INVALID_MESSAGE: &str = "The span query is invalid";
const GENERIC_ISSUE_MESSAGE: &str = "The value does not match the trace-query request contract";
const CURSOR_MALFORMED_CODE: &str = "TRACE_QUERY_CURSOR_MALFORMED";
const CURSOR_MALFORMED_MESSAGE: &str = "The query cursor is malformed";
const CURSOR_CONFLICT_CODE: &str = "TRACE_QUERY_CURSOR_CONFLICT";
const CURSOR_CONFLICT_MESSAGE: &str = "The cursor does not match the query";
const UNSUPPORTED_CODE: &str = "SPAN_QUERY_UNSUPPORTED";
const UNSUPPORTED_MESSAGE: &str = "Span queries are not supported on this storage";

const COMPLEXITY_MESSAGE: &str = "Predicates are limited to 100 nodes and 12 levels";
const LITERAL_UNITS_MESSAGE: &str = "Trace queries are limited to 1000 literal units";
const NESTED_RELATED_MESSAGE: &str =
    "Related collections cannot be nested inside related-record predicates";
const MEMBERSHIP_PATH_MESSAGE: &str =
    "Membership predicates require an allowlisted field path";
const COMPARISON_OPERANDS_MESSAGE: &str =
    "Comparison predicates require a field on the left and a literal on the right";
const LITERAL_TYPE_MESSAGE: &str = "The literal does not match the selected field type";
const MEMBERSHIP_LITERAL_MESSAGE: &str =
    "Membership values must be homogeneous and match the selected field type";
const TEXT_LITERAL_MESSAGE: &str = "Text predicates require at least one letter or digit";
const FIELD_NOT_ALLOWED_MESSAGE: &str = "The predicate field is not allowed here";
const TOKEN_SEARCH_MESSAGE: &str = "Token search requires a supporting host";

const DEFAULT_LIMIT: f64 = 100.0;
const LIMIT_MIN: f64 = 1.0;
const LIMIT_MAX: f64 = 1000.0;
const CURSOR_MAX_BYTES: usize = 8192;
const BINDING_HEX_LEN: usize = 64;
const IDENTITY_MAX_BYTES: usize = 512;
const PATH_MAX_BYTES: usize = 512;
const INCLUDES_VALUE_MAX_BYTES: usize = 512;
const PREVIEW_MAX_CHARS: usize = 100;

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

const ORDER_FIELDS: [&str; 7] = [
    "startedAt",
    "endedAt",
    "timeToFirstChunkMs",
    "timeToFirstTokenMs",
    "durationMs",
    "model",
    "provider",
];

struct Issue {
    code: String,
    path: Vec<String>,
    message: String,
}

impl Issue {
    fn new(code: &str, path: &[String], message: &str) -> Self {
        Self {
            code: code.to_owned(),
            path: path.to_vec(),
            message: message.to_owned(),
        }
    }

    fn generic(path: &[String]) -> Self {
        Self::new("invalid_request", path, GENERIC_ISSUE_MESSAGE)
    }

    fn to_json(&self) -> Value {
        json!({
            "code": self.code,
            "path": self.path,
            "message": self.message,
        })
    }
}

enum PlannedValue {
    Text(String),
    Number(f64),
    Timestamp(String),
}

#[derive(Debug)]
enum Param {
    Text(String),
    Double(f64),
}


impl PlannedValue {
    fn to_sql(&self) -> (&'static str, Param) {
        match self {
            PlannedValue::Text(text) => ("::text", Param::Text(text.clone())),
            PlannedValue::Number(number) => ("::float8", Param::Double(*number)),
            PlannedValue::Timestamp(text) => ("::timestamptz", Param::Text(text.clone())),
        }
    }

    fn to_binding_json(&self) -> Value {
        match self {
            PlannedValue::Text(text) => Value::String(text.clone()),
            PlannedValue::Number(number) => serde_json::Number::from_f64(*number)
                .map(Value::Number)
                .unwrap_or(Value::Null),
            PlannedValue::Timestamp(text) => Value::String(text.clone()),
        }
    }
}

enum Planned {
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
    fn to_binding_json(&self) -> Value {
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

struct Planner {
    nodes: usize,
    literal_units: usize,
    related_clauses: usize,
    issues: Vec<Issue>,
}

impl Planner {
    fn new() -> Self {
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
        self.issues
            .push(Issue::new("predicate_too_complex", path, GENERIC_ISSUE_MESSAGE));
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

fn pg_word_ranges() -> &'static str {
    static RANGES: LazyLock<String> = LazyLock::new(|| {
        let Ok(re) = Regex::new(r"[\p{L}\p{M}\p{N}\p{Cn}]+") else {
            return String::new();
        };
        let mut text = String::with_capacity(1_114_112 * 4);
        for cp in 0u32..=1_114_111 {
            if (0xD800..=0xDFFF).contains(&cp) {
                continue;
            }
            if let Some(ch) = char::from_u32(cp) {
                text.push(ch);
            }
        }
        let mut out = String::new();
        for m in re.find_iter(&text) {
            let matched = m.as_str();
            let first = matched.chars().next();
            let last = matched.chars().last();
            if let (Some(f), Some(l)) = (first, last) {
                push_escaped_cp(&mut out, f as u32);
                if f != l {
                    out.push('-');
                    push_escaped_cp(&mut out, l as u32);
                }
            }
        }
        out
    });
    RANGES.as_str()
}

fn push_escaped_cp(out: &mut String, cp: u32) {
    if cp > 0xFFFF {
        out.push_str(&format!("\\U{:08x}", cp));
    } else {
        out.push_str(&format!("\\u{:04x}", cp));
    }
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

fn parse_offset_datetime(value: &str) -> Option<chrono::DateTime<chrono::Utc>> {
    chrono::DateTime::parse_from_rfc3339(value)
        .ok()
        .map(|dt| dt.with_timezone(&chrono::Utc))
}

fn to_iso_ms(dt: chrono::DateTime<chrono::Utc>) -> String {
    dt.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()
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
            Some(PlannedValue::Timestamp(to_iso_ms(dt)))
        }
        FieldKind::Text | FieldKind::String | FieldKind::Presence => {
            let text = value.as_str()?;
            Some(PlannedValue::Text(text.to_owned()))
        }
    }
}

fn shape_failures(node: &Value, mut path: &mut Vec<String>, issues: &mut Vec<Issue>) -> bool {
    let obj = match node.as_object() {
        Some(obj) => obj,
        None => {
            issues.push(Issue::generic(path));
            return true;
        }
    };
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
                        let failed = shape_failures(arg, &mut path, issues);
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
            let failed = shape_failures(arg, &mut path, issues);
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
            if !operand_ok(obj.get("value")) {
                fail(issues);
                return true;
            }
            let set = obj.get("set").and_then(Value::as_array);
            match set {
                Some(set) if !set.is_empty() && set.len() <= 100 => set.iter().all(|item| {
                    item.as_object()
                        .is_some_and(|element| element.len() == 1 && element.contains_key("literal"))
                }),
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
            operand_ok(obj.get("left")) && operand_ok(obj.get("right"))
        }
        _ => {
            fail(issues);
            true
        }
    }
}

fn preprocess_complexity(where_raw: &Value) -> Option<Vec<String>> {
    let mut stack: Vec<(Value, Vec<String>, usize)> =
        Vec::new();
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

fn get_rule(field: &str, path: &[String], planner: &mut Planner) -> Option<(FieldKind, &'static [&'static str])> {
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

fn plan_predicate(
    node: &Value,
    path: &[String],
    depth: usize,
    planner: &mut Planner,
) -> Option<Planned> {
    planner.nodes += 1;
    if depth > 12 || planner.nodes > 100 {
        planner.add_complexity(path);
        return None;
    }
    let obj = node.as_object()?;
    let op = obj.get("op").and_then(Value::as_str)?;
    for collection in ["spans", "scores", "feedback"] {
        if obj.contains_key(collection) {
            planner.related_clauses += 1;
            if planner.related_clauses > 8 {
                planner.add_complexity(path);
            }
            planner.add_issue("invalid_request", path, NESTED_RELATED_MESSAGE);
            let clause = obj.get(collection).and_then(Value::as_object)?;
            let quantifier = if clause.contains_key("some") {
                "some"
            } else {
                "none"
            };
            let mut nested_path = path.to_vec();
            nested_path.push(collection.to_owned());
            nested_path.push(quantifier.to_owned());
            let predicate = plan_predicate(clause.get(quantifier)?, &nested_path, depth + 1, planner)?;
            return Some(Planned::Relation {
                collection: collection.to_owned(),
                quantifier: quantifier.to_owned(),
                predicate: Box::new(predicate),
            });
        }
    }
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
                if let Some(planned) = plan_predicate(arg, &arg_path, depth + 1, planner) {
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
            let arg = plan_predicate(obj.get("arg")?, &arg_path, depth + 1, planner)?;
            Some(Planned::Not(Box::new(arg)))
        }
        "hasAllTokens" => {
            let op_path = child_path("op");
            planner.add_issue(
                "operator_not_allowed",
                &op_path,
                TOKEN_SEARCH_MESSAGE,
            );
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
                        planner.add_issue(
                            "invalid_literal",
                            &set_path,
                            MEMBERSHIP_LITERAL_MESSAGE,
                        );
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
                planner.add_issue(
                    "invalid_operands",
                    path,
                    COMPARISON_OPERANDS_MESSAGE,
                );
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

struct SpanQueryRequest {
    from_dt: chrono::DateTime<chrono::Utc>,
    to_dt: chrono::DateTime<chrono::Utc>,
    where_raw: Option<Value>,
    order_field: String,
    order_direction: String,
    limit: f64,
    after: Option<String>,
}

fn validate_request(body: &Value) -> Result<SpanQueryRequest, Vec<Issue>> {
    let mut issues: Vec<Issue> = Vec::new();
    let obj = match body.as_object() {
        Some(obj) => obj,
        None => return Err(vec![Issue::generic(&[])]),
    };
    let allowed = ["timeRange", "where", "orderBy", "page"];
    if obj.keys().any(|key| !allowed.contains(&key.as_str())) {
        issues.push(Issue::generic(&[]));
        return Err(issues);
    }

    let (from_dt, to_dt) = match obj.get("timeRange").and_then(Value::as_object) {
        Some(range) if range.len() == 2 && range.contains_key("from") && range.contains_key("to") => {
            let from_text = range.get("from").and_then(Value::as_str);
            let to_text = range.get("to").and_then(Value::as_str);
            let from_dt = match from_text.and_then(parse_offset_datetime) {
                Some(from_dt) => from_dt,
                None => {
                    issues.push(Issue::generic(&["timeRange".to_owned(), "from".to_owned()]));
                    return Err(issues);
                }
            };
            let to_dt = match to_text.and_then(parse_offset_datetime) {
                Some(to_dt) => to_dt,
                None => {
                    issues.push(Issue::generic(&["timeRange".to_owned(), "to".to_owned()]));
                    return Err(issues);
                }
            };
            if from_dt >= to_dt {
                issues.push(Issue::generic(&["timeRange".to_owned()]));
                return Err(issues);
            }
            (from_dt, to_dt)
        }
        _ => {
            issues.push(Issue::generic(&["timeRange".to_owned()]));
            return Err(issues);
        }
    };

    let where_raw = match obj.get("where") {
        None => None,
        Some(Value::Null) => {
            issues.push(Issue::generic(&["where".to_owned()]));
            return Err(issues);
        }
        Some(value) => Some(value.clone()),
    };

    let (order_field, order_direction) = match obj.get("orderBy") {
        None => ("startedAt".to_owned(), "desc".to_owned()),
        Some(Value::Array(array)) if array.len() == 1 => {
            let element_obj = match array[0].as_object() {
                Some(obj) if obj.len() == 2 => obj,
                _ => {
                    issues.push(Issue::generic(&["orderBy".to_owned(), "0".to_owned()]));
                    return Err(issues);
                }
            };
            let field = element_obj.get("field").and_then(Value::as_str);
            let direction = element_obj.get("direction").and_then(Value::as_str);
            if !field.is_some_and(|field| ORDER_FIELDS.contains(&field)) {
                issues.push(Issue::generic(&["orderBy".to_owned(), "0".to_owned(), "field".to_owned()]));
                return Err(issues);
            }
            if !direction.is_some_and(|direction| direction == "asc" || direction == "desc") {
                issues.push(Issue::generic(&["orderBy".to_owned(), "0".to_owned(), "direction".to_owned()]));
                return Err(issues);
            }
            (field.unwrap().to_owned(), direction.unwrap().to_owned())
        }
        Some(_) => {
            issues.push(Issue::generic(&["orderBy".to_owned()]));
            return Err(issues);
        }
    };

    let (limit, after) = match obj.get("page") {
        None => (DEFAULT_LIMIT, None),
        Some(Value::Object(page)) => {
            if page.len() > 2 || page.keys().any(|key| key != "limit" && key != "after") {
                issues.push(Issue::generic(&["page".to_owned()]));
                return Err(issues);
            }
            let limit = match page.get("limit") {
                None => DEFAULT_LIMIT,
                Some(Value::Number(number)) => {
                    let value = number.as_f64().unwrap_or(f64::NAN);
                    if !value.is_finite() || value.fract() != 0.0 || value < LIMIT_MIN || value > LIMIT_MAX {
                        issues.push(Issue::generic(&["page".to_owned(), "limit".to_owned()]));
                        return Err(issues);
                    }
                    value
                }
                Some(_) => {
                    issues.push(Issue::generic(&["page".to_owned(), "limit".to_owned()]));
                    return Err(issues);
                }
            };
            let after = match page.get("after") {
                None => None,
                Some(Value::String(text)) if !text.is_empty() && text.len() <= CURSOR_MAX_BYTES => Some(text.clone()),
                Some(_) => {
                    issues.push(Issue::generic(&["page".to_owned(), "after".to_owned()]));
                    return Err(issues);
                }
            };
            (limit, after)
        }
        Some(_) => {
            issues.push(Issue::generic(&["page".to_owned()]));
            return Err(issues);
        }
    };

    Ok(SpanQueryRequest {
        from_dt,
        to_dt,
        where_raw,
        order_field,
        order_direction,
        limit,
        after,
    })
}

enum CursorError {
    Malformed,
    Conflict,
}

struct Cursor {
    organization_id: Option<String>,
    resource_id: Option<String>,
    trace_id: String,
    span_id: String,
    sort_value: Option<PlannedValue>,
}

fn decode_cursor(
    after: &str,
    binding: &str,
    order_field: &str,
    org: &str,
) -> Result<Option<Cursor>, CursorError> {
    if !after
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(CursorError::Malformed);
    }
    let cleaned: String = after
        .chars()
        .map(|c| match c {
            '-' => '+',
            '_' => '/',
            c => c,
        })
        .collect();
    let padded = match cleaned.len() % 4 {
        0 => cleaned,
        2 => format!("{cleaned}=="),
        3 => format!("{cleaned}="),
        _ => return Err(CursorError::Malformed),
    };
    let bytes = STANDARD.decode(padded.as_bytes()).map_err(|_| CursorError::Malformed)?;
    let parsed: Value = serde_json::from_slice(&bytes).map_err(|_| CursorError::Malformed)?;
    let envelope = parsed.as_object().ok_or(CursorError::Malformed)?;
    if envelope.len() != 4 {
        return Err(CursorError::Malformed);
    }
    if envelope.get("version").and_then(Value::as_i64) != Some(1) {
        return Err(CursorError::Malformed);
    }
    if envelope.get("result").and_then(Value::as_str) != Some("spans") {
        return Err(CursorError::Malformed);
    }
    let envelope_binding = envelope.get("binding").and_then(Value::as_str);
    let envelope_binding = match envelope_binding {
        Some(text)
            if text.len() == BINDING_HEX_LEN
                && text
                    .chars()
                    .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()) =>
        {
            text.to_owned()
        }
        _ => return Err(CursorError::Malformed),
    };
    let values = envelope.get("values").and_then(Value::as_object).ok_or(CursorError::Malformed)?;
    if values.len() != 5 {
        return Err(CursorError::Malformed);
    }
    let optional_identity = |key: &str| -> Result<Option<String>, CursorError> {
        match values.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(text)) if !text.is_empty() && text.len() <= IDENTITY_MAX_BYTES => {
                Ok(Some(text.clone()))
            }
            _ => Err(CursorError::Malformed),
        }
    };
    let organization_id = optional_identity("organizationId")?;
    let resource_id = optional_identity("resourceId")?;
    let trace_id = values
        .get("traceId")
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty() && text.len() <= IDENTITY_MAX_BYTES)
        .ok_or(CursorError::Malformed)?
        .to_owned();
    let span_id = values
        .get("spanId")
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty() && text.len() <= IDENTITY_MAX_BYTES)
        .ok_or(CursorError::Malformed)?
        .to_owned();
    let sort_value = match values.get("sortValue") {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) => match order_field {
            "model" | "provider" => Some(PlannedValue::Text(text.clone())),
            "startedAt" | "endedAt" => {
                let dt = parse_offset_datetime(text).ok_or(CursorError::Malformed)?;
                Some(PlannedValue::Timestamp(to_iso_ms(dt)))
            }
            _ => return Err(CursorError::Malformed),
        },
        Some(Value::Number(number)) => {
            let value = number.as_f64().ok_or(CursorError::Malformed)?;
            match order_field {
                "durationMs" if value.is_finite() && value >= 0.0 => Some(PlannedValue::Number(value)),
                "timeToFirstChunkMs" | "timeToFirstTokenMs" if value.is_finite() => {
                    Some(PlannedValue::Number(value))
                }
                _ => return Err(CursorError::Malformed),
            }
        }
        Some(_) => return Err(CursorError::Malformed),
    };
    if envelope_binding != binding {
        return Err(CursorError::Conflict);
    }
    if organization_id.as_deref() != Some(org) {
        return Err(CursorError::Conflict);
    }
    Ok(Some(Cursor {
        organization_id,
        resource_id,
        trace_id,
        span_id,
        sort_value,
    }))
}

fn json_escape_str(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 8);
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

fn stable_stringify(value: &Value) -> String {
    match value {
        Value::Null => "null".to_owned(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => format!("\"{}\"", json_escape_str(s)),
        Value::Array(items) => {
            let inner: Vec<String> = items.iter().map(stable_stringify).collect();
            format!("[{}]", inner.join(","))
        }
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let parts: Vec<String> = keys
                .iter()
                .map(|key| {
                    format!(
                        "\"{}\":{}",
                        json_escape_str(key),
                        stable_stringify(&map[*key])
                    )
                })
                .collect();
            format!("{{{}}}", parts.join(","))
        }
    }
}

fn sha256_hex(input: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(input.as_bytes());
    let digest = hasher.finalize();
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn build_binding(request: &SpanQueryRequest, planned: Option<&Planned>, org: &str) -> String {
    let mut map = serde_json::Map::new();
    map.insert("authorization".to_owned(), json!({}));
    map.insert(
        "orderBy".to_owned(),
        json!([{"direction": request.order_direction, "field": request.order_field}]),
    );
    map.insert("result".to_owned(), json!("spans"));
    map.insert("scope".to_owned(), json!({"organizationId": org}));
    map.insert(
        "timeRange".to_owned(),
        json!({"from": to_iso_ms(request.from_dt), "to": to_iso_ms(request.to_dt)}),
    );
    map.insert("version".to_owned(), json!(1));
    if let Some(planned) = planned {
        map.insert("where".to_owned(), planned.to_binding_json());
    }
    sha256_hex(&stable_stringify(&Value::Object(map)))
}

const IDENTITIES: [&str; 4] = ["organizationId", "resourceId", "traceId", "spanId"];

const SELECT_FIELDS: [&str; 34] = [
    "organizationId",
    "resourceId",
    "traceId",
    "spanId",
    "parentSpanId",
    "name",
    "spanType",
    "entityType",
    "entityId",
    "entityName",
    "entityVersionId",
    "parentEntityType",
    "parentEntityId",
    "parentEntityName",
    "parentEntityVersionId",
    "rootEntityType",
    "rootEntityId",
    "rootEntityName",
    "rootEntityVersionId",
    "threadId",
    "runId",
    "sessionId",
    "userId",
    "requestId",
    "serviceName",
    "experimentId",
    "environment",
    "executionSource",
    "timeToFirstChunkMs",
    "timeToFirstTokenMs",
    "outcome",
    "stopReason",
    "model",
    "provider",
];

const READINESS_COLUMNS: [&str; 46] = [
    "organizationId",
    "resourceId",
    "traceId",
    "spanId",
    "parentSpanId",
    "name",
    "spanType",
    "entityType",
    "entityId",
    "entityName",
    "entityVersionId",
    "parentEntityType",
    "parentEntityId",
    "parentEntityName",
    "parentEntityVersionId",
    "rootEntityType",
    "rootEntityId",
    "rootEntityName",
    "rootEntityVersionId",
    "threadId",
    "runId",
    "sessionId",
    "userId",
    "requestId",
    "serviceName",
    "experimentId",
    "environment",
    "source",
    "timeToFirstChunkMs",
    "timeToFirstTokenMs",
    "outcome",
    "stopReason",
    "model",
    "provider",
    "error",
    "startedAt",
    "endedAt",
    "startedAtZ",
    "endedAtZ",
    "stopReasonContext",
    "inputPreview",
    "outputPreview",
    "errorPreview",
    "input",
    "output",
    "attributes",
];

fn compile_predicate(
    planned: &Planned,
    prefix: &str,
    params: &mut Vec<Param>,
    counter: &mut usize,
) -> String {
    let col = |field: &str| format!("{prefix}.\"{field}\"");
    let next_ph = |params: &mut Vec<Param>, counter: &mut usize, param: Param| -> String {
        params.push(param);
        *counter += 1;
        format!("${}", *counter)
    };
    match planned {
        Planned::Comparison {
            field,
            operator,
            value,
        } => {
            let col = col(field);
            let (cast, param) = value.to_sql();
            let ph = next_ph(params, counter, param);
            let ph = format!("{ph}{cast}");
            match operator.as_str() {
                "eq" => format!("{col} IS NOT NULL AND {col} = {ph}"),
                "ne" => format!("{col} IS NULL OR {col} <> {ph}"),
                "lt" => format!("{col} IS NOT NULL AND {col} < {ph}"),
                "lte" => format!("{col} IS NOT NULL AND {col} <= {ph}"),
                "gt" => format!("{col} IS NOT NULL AND {col} > {ph}"),
                _ => format!("{col} IS NOT NULL AND {col} >= {ph}"),
            }
        }
        Planned::Membership {
            field,
            operator,
            values,
        } => {
            let col = col(field);
            let mut placeholders = Vec::new();
            for value in values {
                let (cast, param) = value.to_sql();
                let ph = next_ph(params, counter, param);
                placeholders.push(format!("{ph}{cast}"));
            }
            let list = placeholders.join(", ");
            match operator.as_str() {
                "in" => format!("{col} IS NOT NULL AND {col} IN ({list})"),
                _ => format!("{col} IS NULL OR {col} NOT IN ({list})"),
            }
        }
        Planned::Presence { field, operator } => {
            let col = col(field);
            if operator == "exists" {
                format!("{col} IS NOT NULL")
            } else {
                format!("{col} IS NULL")
            }
        }
        Planned::Collection { field, operator, value } => {
            let col = col(field);
            let ph = next_ph(params, counter, Param::Text(value.clone()));
            let term = format!("strpos(lower({col}), lower({ph})) > 0");
            if operator == "notIncludes" {
                format!("NOT ({term})")
            } else {
                term
            }
        }
        Planned::Text { field, operator, value } => {
            let col = col(field);
            let ph = next_ph(params, counter, Param::Text(format!(" {value} ")));
            let found = format!(
                "strpos(' ' || replace(lower(regexp_replace({col}, '[^{ranges}]+', ' ', 'g')), 'ς', 'σ') || ' ', {ph}) > 0",
                ranges = pg_word_ranges()
            );
            if operator == "notMatches" {
                format!("COALESCE(NOT ({found}), false)")
            } else {
                format!("COALESCE({found}, false)")
            }
        }
        Planned::Boolean { operator, args } => {
            let joiner = if operator == "and" {
                " AND "
            } else {
                " OR "
            };
            args.iter()
                .map(|arg| format!("({})", compile_predicate(arg, prefix, params, counter)))
                .collect::<Vec<_>>()
                .join(joiner)
        }
        Planned::Not(arg) => {
            format!("NOT ({})", compile_predicate(arg, prefix, params, counter))
        }
        Planned::Relation {
            collection,
            quantifier,
            predicate,
        } => {
            let table = match collection.as_str() {
                "spans" => format!("(SELECT *, \"source\" AS \"executionSource\" FROM {SPAN_TABLE})"),
                "scores" => SCORE_TABLE.to_owned(),
                _ => FEEDBACK_TABLE.to_owned(),
            };
            let nested = compile_predicate(predicate, "rel", params, counter);
            let exists = format!(
                "EXISTS (SELECT 1 FROM {table} rel WHERE rel.\"traceId\" = {prefix}.\"traceId\" AND rel.\"endedAt\" IS NOT NULL AND ({nested}))"
            );
            if quantifier == "none" {
                format!("NOT {exists}")
            } else {
                exists
            }
        }
    }
}

fn truncate_preview(text: &str) -> Option<String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.len() <= PREVIEW_MAX_CHARS {
        return Some(trimmed.to_owned());
    }
    let mut preview: String = chars[..PREVIEW_MAX_CHARS].iter().collect();
    preview.push('\u{2026}');
    Some(preview)
}

fn last_message_text(messages: &[Value]) -> Option<String> {
    let role_of = |value: &Value| {
        value
            .get("role")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    let is_message = |value: &Value| value.as_object().is_some_and(|obj| obj.contains_key("role"));
    if !messages.iter().any(is_message) {
        return None;
    }
    let text_of = |value: &Value| -> Option<String> {
        let obj = value.as_object()?;
        match obj.get("content") {
            Some(Value::String(text)) => Some(text.clone()),
            Some(Value::Array(parts)) => {
                let texts: Vec<String> = parts
                    .iter()
                    .filter_map(|part| match part {
                        Value::String(text) => Some(text.clone()),
                        Value::Object(obj)
                            if obj.get("type").and_then(Value::as_str) == Some("text") =>
                        {
                            obj.get("text").and_then(Value::as_str).map(str::to_owned)
                        }
                        _ => None,
                    })
                    .collect();
                Some(texts.join(" "))
            }
            _ => None,
        }
    };
    messages
        .iter()
        .rev()
        .find(|message| role_of(message) == "user")
        .or_else(|| messages.iter().rev().find(|message| role_of(message) != "system"))
        .and_then(text_of)
        .filter(|text| !text.is_empty())
}

fn preview_of_json(payload: &Value) -> Option<String> {
    match payload {
        Value::Null => None,
        Value::String(text) => truncate_preview(text),
        Value::Object(map) => {
            for key in ["text", "message"] {
                if let Some(text) = map.get(key).and_then(Value::as_str) {
                    if !text.trim().is_empty() {
                        return truncate_preview(text);
                    }
                }
            }
            if let Some(messages) = map.get("messages").and_then(Value::as_array) {
                if let Some(text) = last_message_text(messages) {
                    return truncate_preview(&text);
                }
            }
            truncate_preview(&serde_json::to_string(payload).unwrap_or_default())
        }
        Value::Array(items) => {
            if let Some(text) = last_message_text(items) {
                return truncate_preview(&text);
            }
            truncate_preview(&serde_json::to_string(payload).unwrap_or_default())
        }
        _ => truncate_preview(&serde_json::to_string(payload).unwrap_or_default()),
    }
}

fn read_preview(stored: Option<String>, payload: Option<Value>) -> Option<String> {
    if let Some(preview) = stored.as_deref().and_then(truncate_preview) {
        return Some(preview);
    }
    preview_of_json(&payload.unwrap_or(Value::Null))
}

async fn span_query_ready(pool: &sqlx::PgPool) -> bool {
    let row = sqlx::query(
        "SELECT coalesce(array_agg(a.attname::text) FILTER (WHERE a.attname IS NOT NULL), ARRAY[]::text[]) AS fields
         FROM pg_attribute a
         WHERE a.attrelid = to_regclass('public.mastra_ai_spans')
           AND a.attnum > 0 AND NOT a.attisdropped
           AND has_column_privilege(a.attrelid, a.attnum, 'SELECT')",
    )
    .fetch_one(pool)
    .await;
    let row = match row {
        Ok(row) => row,
        Err(_) => return false,
    };
    let fields: Vec<String> = row
        .try_get::<Vec<String>, _>("fields")
        .unwrap_or_default();
    READINESS_COLUMNS
        .iter()
        .all(|column| fields.iter().any(|field| field == column))
}

struct Sql {
    text: String,
    params: Vec<Param>,
}

impl Sql {
    fn new() -> Self {
        Self {
            text: String::new(),
            params: Vec::new(),
        }
    }

    fn ph(&mut self, param: Param) -> String {
        self.params.push(param);
        format!("${}", self.params.len())
    }

    fn push_str(&mut self, part: &str) {
        self.text.push_str(part);
    }
}

fn param_for_sort(field: &str, value: &PlannedValue) -> Param {
    match field {
        "startedAt" | "endedAt" => match value {
            PlannedValue::Timestamp(text) => Param::Text(text.clone()),
            other => planned_param(other),
        },
        _ => planned_param(value),
    }
}

fn planned_param(value: &PlannedValue) -> Param {
    match value {
        PlannedValue::Text(text) => Param::Text(text.clone()),
        PlannedValue::Number(number) => Param::Double(*number),
        PlannedValue::Timestamp(text) => Param::Text(text.clone()),
    }
}

fn sort_cast(field: &str) -> &'static str {
    match field {
        "startedAt" | "endedAt" => "::timestamptz",
        "durationMs" | "timeToFirstChunkMs" | "timeToFirstTokenMs" => "::float8",
        _ => "::text",
    }
}

pub(super) async fn spans_query(
    pool: &sqlx::PgPool,
    body: &[u8],
    auth: Option<&crate::units::factory_request_auth::RequestAuth>,
    headers: &HeaderMap,
) -> axum::response::Response {
    let parsed: Value = match serde_json::from_slice(body) {
        Ok(value) => value,
        Err(_) => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"Invalid request body","issues":[{"field":"body","message":"Invalid JSON"}]}),
                headers,
            );
        }
    };
    let auth = match auth {
        Some(auth) => auth,
        None => {
            return native_json(
                StatusCode::UNAUTHORIZED,
                json!({"error":"unauthorized"}),
                headers,
            );
        }
    };
    let request = match validate_request(&parsed) {
        Ok(request) => request,
        Err(issues) => return unprocessable(&issues, headers),
    };

    let mut issues: Vec<Issue> = Vec::new();
    let planned = match &request.where_raw {
        None => None,
        Some(where_raw) => {
            if let Some(path) = preprocess_complexity(where_raw) {
                issues.push(Issue::new(
                    "predicate_too_complex",
                    &path,
                    COMPLEXITY_MESSAGE,
                ));
            }
            let mut shape_path = vec!["where".to_owned()];
            let mut shape_issues = Vec::new();
            if shape_failures(where_raw, &mut shape_path, &mut shape_issues) {
                issues.extend(shape_issues);
            }
            let mut planner = Planner::new();
            let planned = plan_predicate(where_raw, &["where".to_owned()], 1, &mut planner);
            issues.extend(planner.issues);
            planned
        }
    };
    if !issues.is_empty() {
        return unprocessable(&issues, headers);
    }

    let org = auth.org_id.as_str();
    let binding = build_binding(&request, planned.as_ref(), org);
    let cursor = match request.after.as_deref() {
        None => Ok(None),
        Some(after) => decode_cursor(after, &binding, &request.order_field, org),
    };
    let cursor = match cursor {
        Ok(cursor) => cursor,
        Err(CursorError::Malformed) => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"code": CURSOR_MALFORMED_CODE, "message": CURSOR_MALFORMED_MESSAGE}),
                headers,
            );
        }
        Err(CursorError::Conflict) => {
            return native_json(
                StatusCode::CONFLICT,
                json!({"code": CURSOR_CONFLICT_CODE, "message": CURSOR_CONFLICT_MESSAGE}),
                headers,
            );
        }
    };

    if !span_query_ready(pool).await {
        return native_json(
            StatusCode::NOT_IMPLEMENTED,
            json!({"code": UNSUPPORTED_CODE, "message": UNSUPPORTED_MESSAGE}),
            headers,
        );
    }

    let mut sql = Sql::new();
    sql.push_str("WITH candidate_ids AS MATERIALIZED (
    SELECT DISTINCT \"organizationId\", \"resourceId\", \"traceId\", \"spanId\" FROM public.mastra_ai_spans
    WHERE \"startedAtZ\" >= ");
    let from_ph = sql.ph(Param::Text(to_iso_ms(request.from_dt)));
    sql.push_str(&format!("{from_ph}::timestamptz AND \"startedAtZ\" < "));
    let to_ph = sql.ph(Param::Text(to_iso_ms(request.to_dt)));
    sql.push_str(&format!("{to_ph}::timestamptz AND \"endedAt\" IS NOT NULL AND \"endedAtZ\" >= {from_ph}::timestamptz
      AND \"organizationId\" = "));
    let org_ph = sql.ph(Param::Text(org.to_owned()));
    sql.push_str(&format!("{org_ph} AND \"userId\" = "));
    let user_ph = sql.ph(Param::Text(auth.user_id.clone()));
    sql.push_str(&format!("{user_ph}
  ), current_spans AS MATERIALIZED (
    SELECT DISTINCT ON (\"organizationId\", \"resourceId\", \"traceId\", \"spanId\")
      \"organizationId\", \"resourceId\", \"traceId\", \"spanId\", \"parentSpanId\", name, \"spanType\",
      \"entityType\", \"entityId\", \"entityName\", \"entityVersionId\", \"parentEntityType\", \"parentEntityId\",
      \"parentEntityName\", \"parentEntityVersionId\", \"rootEntityType\", \"rootEntityId\", \"rootEntityName\",
      \"rootEntityVersionId\", \"threadId\", \"runId\", \"sessionId\", \"userId\", \"requestId\", \"serviceName\",
      \"experimentId\", environment, \"source\" AS \"executionSource\", \"timeToFirstChunkMs\", \"timeToFirstTokenMs\",
      outcome, \"stopReason\", model, provider, error,
      \"inputPreview\", \"outputPreview\", \"errorPreview\",
      \"spanId\"::text AS version,
      \"startedAtZ\" AS \"startedAt\",
      \"endedAtZ\" AS \"endedAt\",
      (EXTRACT(EPOCH FROM (\"endedAtZ\" - \"startedAtZ\")) * 1000)::float8 AS \"durationMs\",
      CASE WHEN error IS NULL THEN 'success' ELSE 'error' END AS status
    FROM public.mastra_ai_spans
    WHERE \"endedAt\" IS NOT NULL AND \"endedAtZ\" >= {from_ph}::timestamptz
      AND (\"organizationId\" IS NULL, COALESCE(\"organizationId\", ''), \"resourceId\" IS NULL,
           COALESCE(\"resourceId\", ''), \"traceId\", \"spanId\") IN (
         SELECT \"organizationId\" IS NULL, COALESCE(\"organizationId\", ''), \"resourceId\" IS NULL,
               COALESCE(\"resourceId\", ''), \"traceId\", \"spanId\" FROM candidate_ids)
      AND \"organizationId\" = {org_ph} AND \"userId\" = {user_ph}
    ORDER BY \"organizationId\", \"resourceId\", \"traceId\", \"spanId\", \"endedAtZ\" DESC, \"spanId\" DESC
  ), selected AS (
    SELECT * FROM current_spans s WHERE s.\"startedAt\" >= {from_ph}::timestamptz AND s.\"startedAt\" < {to_ph}::timestamptz"));

    let mut counter = sql.params.len();
    let predicate_sql = match planned.as_ref() {
        Some(planned) => compile_predicate(planned, "s", &mut sql.params, &mut counter),
        None => "TRUE".to_owned(),
    };
    sql.push_str(&format!(" AND ({predicate_sql})\n  )"));

    let sort_col = if request.order_field == "model" || request.order_field == "provider" {
        format!("s.\"{}\" COLLATE \"C\"", request.order_field)
    } else {
        format!("s.\"{}\"", request.order_field)
    };
    let direction = if request.order_direction == "asc" {
        "ASC"
    } else {
        "DESC"
    };

    let mut terms: Vec<String> = Vec::new();
    let mut equal_parts: Vec<String> = Vec::new();
    if let Some(cursor) = &cursor {
        match &cursor.sort_value {
            None => equal_parts.push(format!("{sort_col} IS NULL")),
            Some(sort_value) => {
                let param = param_for_sort(&request.order_field, sort_value);
                let ph = sql.ph(param);
                let ph = format!("{ph}{}", sort_cast(&request.order_field));
                let op = if request.order_direction == "asc" {
                    ">"
                } else {
                    "<"
                };
                terms.push(format!("{sort_col} {op} {ph}"));
                terms.push(format!("{sort_col} IS NULL"));
                equal_parts.push(format!("{sort_col} = {ph}"));
            }
        }
        for key in IDENTITIES {
            let value: Option<String> = match key {
                "organizationId" => Some(org.to_owned()),
                "resourceId" => cursor.resource_id.clone(),
                "traceId" => Some(cursor.trace_id.clone()),
                _ => Some(cursor.span_id.clone()),
            };
            let ref_col = format!("s.\"{key}\" COLLATE \"C\"");
            match value {
                None => equal_parts.push(format!("{ref_col} IS NULL")),
                Some(value) => {
                    let ph = sql.ph(Param::Text(value));
                    let phc = format!("{ph} COLLATE \"C\"");
                    let equal_join = equal_parts.join(" AND ");
                    let cond = if equal_parts.is_empty() {
                        format!("({ref_col} > {phc} OR {ref_col} IS NULL)")
                    } else {
                        format!("(({equal_join}) AND ({ref_col} > {phc} OR {ref_col} IS NULL))")
                    };
                    terms.push(cond);
                    equal_parts.push(format!("{ref_col} = {phc}"));
                }
            }
        }
    }
    let after_sql = if terms.is_empty() {
        "TRUE".to_owned()
    } else {
        format!("({})", terms.join(" OR "))
    };

    let identity_order = IDENTITIES
        .iter()
        .map(|key| format!("\"{key}\" COLLATE \"C\" ASC NULLS LAST"))
        .collect::<Vec<_>>()
        .join(", ");
    let limit_ph = sql.ph(Param::Double(request.limit + 1.0));

    sql.push_str(&format!(
        "
  SELECT s.\"organizationId\", s.\"resourceId\", s.\"traceId\", s.\"spanId\", s.\"parentSpanId\", s.name,
    s.\"spanType\", s.\"entityType\", s.\"entityId\", s.\"entityName\", s.\"entityVersionId\",
    s.\"parentEntityType\", s.\"parentEntityId\", s.\"parentEntityName\", s.\"parentEntityVersionId\",
    s.\"rootEntityType\", s.\"rootEntityId\", s.\"rootEntityName\", s.\"rootEntityVersionId\",
    s.\"threadId\", s.\"runId\", s.\"sessionId\", s.\"userId\", s.\"requestId\", s.\"serviceName\",
    s.\"experimentId\", s.environment, s.\"executionSource\", s.\"timeToFirstChunkMs\", s.\"timeToFirstTokenMs\",
    s.outcome, s.\"stopReason\", s.model, s.provider,
    s.\"inputPreview\", s.\"outputPreview\", s.\"errorPreview\",
    s.\"startedAt\", s.\"endedAt\", s.\"durationMs\", s.status, s.version
  FROM selected s WHERE {after_sql}
  ORDER BY {sort_col} {direction} NULLS LAST, {identity_order}
  LIMIT {limit_ph}::bigint"
    ));

    eprintln!("SPAN_SQL_FINAL: {}", sql.text);
    eprintln!("SPAN_SQL_PARAMS: {:?}", sql.params);
    let mut query = sqlx::query(&sql.text);
    for param in sql.params {
        query = match param {
            Param::Text(text) => query.bind(text),
            Param::Double(number) => query.bind(number),
        };
    }

    let mut tx = match pool.begin().await {
        Ok(tx) => tx,
        Err(error) => {
            tracing::error!(%error, "Could not begin span query transaction");
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Span query failed"}),
                headers,
            );
        }
    };
    if let Err(error) = sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await
    {
        tracing::error!(%error, "Could not set span query isolation");
        let _ = tx.rollback().await;
        return native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"Span query failed"}),
            headers,
        );
    }
    if let Err(error) = sqlx::query(super::observability_numeric_aggregate::STATEMENT_TIMEOUT_SQL)
        .execute(&mut *tx)
        .await
    {
        tracing::error!(%error, "Could not set span query statement timeout");
    }

    let rows = match query.fetch_all(&mut *tx).await {
        Ok(rows) => rows,
        Err(error) => {
            let _ = tx.rollback().await;
            if error_code(&error).as_deref() == Some("42P01") {
                return native_json(
                    StatusCode::NOT_IMPLEMENTED,
                    json!({"code": UNSUPPORTED_CODE, "message": UNSUPPORTED_MESSAGE}),
                    headers,
                );
            }
            tracing::error!(%error, "Could not execute span query");
            eprintln!("SPAN_QUERY_SQL_ERROR: {error:?}");
            eprintln!("SPAN_QUERY_SQL: {}", sql.text);
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Span query failed"}),
                headers,
            );
        }
    };

    let has_more = rows.len() as f64 > request.limit;
    let visible_count = rows.len().min(request.limit as usize);
    let page_rows = &rows[..visible_count];

    let payload_rows = match hydrate_payloads(&mut tx, page_rows, headers).await {
        Ok(rows) => rows,
        Err(response) => return response,
    };

    let payload_map: std::collections::HashMap<(String, String, String, String), usize> =
        payload_rows
            .iter()
            .enumerate()
            .map(|(index, row)| {
                let key = (
                    row.try_get::<Option<String>, _>("organizationId")
                        .ok()
                        .flatten()
                        .unwrap_or_default(),
                    row.try_get::<Option<String>, _>("resourceId")
                        .ok()
                        .flatten()
                        .unwrap_or_default(),
                    row.try_get::<String, _>("traceId").unwrap_or_default(),
                    row.try_get::<String, _>("spanId").unwrap_or_default(),
                );
                (key, index)
            })
            .collect();

    let mut spans: Vec<Value> = Vec::new();
    for row in page_rows {
        let trace_id: String = row.try_get("traceId").unwrap_or_default();
        let span_id: String = row.try_get("spanId").unwrap_or_default();
        let organization_id: Option<String> = row.try_get("organizationId").ok();
        let resource_id: Option<String> = row.try_get("resourceId").ok();
        let key = (
            organization_id.clone().unwrap_or_default(),
            resource_id.clone().unwrap_or_default(),
            trace_id.clone(),
            span_id.clone(),
        );
        let payload_row = payload_map.get(&key).map(|index| &payload_rows[*index]);

        let text_field = |name: &str| -> Value {
            row.try_get::<Option<String>, _>(name)
                .ok()
                .flatten()
                .map(Value::String)
                .unwrap_or(Value::Null)
        };
        let number_field = |name: &str| -> Value {
            row.try_get::<Option<f64>, _>(name)
                .ok()
                .flatten()
                .and_then(|value| serde_json::Number::from_f64(value).map(Value::Number))
                .unwrap_or(Value::Null)
        };
        let parse_payload = |name: &str| -> Option<Value> {
            payload_row
                .and_then(|row| row.try_get::<Option<String>, _>(name).ok().flatten())
                .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        };

        let stored_input: Option<String> = row.try_get("inputPreview").ok();
        let stored_output: Option<String> = row.try_get("outputPreview").ok();
        let stored_error: Option<String> = row.try_get("errorPreview").ok();
        let input_preview = read_preview(stored_input, parse_payload("inputPayload"));
        let output_preview = read_preview(stored_output, parse_payload("outputPayload"));
        let error_preview = read_preview(stored_error, parse_payload("errorPayload"));

        let model = payload_row
            .and_then(|row| row.try_get::<Option<String>, _>("model").ok().flatten())
            .map(Value::String)
            .unwrap_or(Value::Null);
        let provider = payload_row
            .and_then(|row| row.try_get::<Option<String>, _>("provider").ok().flatten())
            .map(Value::String)
            .unwrap_or(Value::Null);
        let stop_reason_context = payload_row
            .and_then(|row| row.try_get::<Option<String>, _>("stopReasonContext").ok().flatten())
            .and_then(|text| serde_json::from_str::<Value>(&text).ok())
            .unwrap_or(Value::Null);

        let mut span_map = serde_json::Map::new();
        span_map.insert("organizationId".to_owned(), organization_id.map(Value::String).unwrap_or(Value::Null));
        span_map.insert("resourceId".to_owned(), resource_id.map(Value::String).unwrap_or(Value::Null));
        span_map.insert("traceId".to_owned(), Value::String(trace_id));
        span_map.insert("spanId".to_owned(), Value::String(span_id));
        span_map.insert("parentSpanId".to_owned(), text_field("parentSpanId"));
        span_map.insert("name".to_owned(), text_field("name"));
        span_map.insert("spanType".to_owned(), text_field("spanType"));
        span_map.insert("status".to_owned(), row.try_get::<Option<String>, _>("status").ok().flatten().map(Value::String).unwrap_or(Value::Null));
        span_map.insert("startedAt".to_owned(), row.try_get::<Option<chrono::DateTime<chrono::Utc>>, _>("startedAt").ok().flatten().map(to_iso_ms).map(Value::String).unwrap_or(Value::Null));
        span_map.insert("endedAt".to_owned(), row.try_get::<Option<chrono::DateTime<chrono::Utc>>, _>("endedAt").ok().flatten().map(to_iso_ms).map(Value::String).unwrap_or(Value::Null));
        span_map.insert("durationMs".to_owned(), row.try_get::<Option<f64>, _>("durationMs").ok().flatten().and_then(|value| serde_json::Number::from_f64(value).map(Value::Number)).unwrap_or(Value::Null));
        span_map.insert("entityType".to_owned(), text_field("entityType"));
        span_map.insert("entityId".to_owned(), text_field("entityId"));
        span_map.insert("entityName".to_owned(), text_field("entityName"));
        span_map.insert("entityVersionId".to_owned(), text_field("entityVersionId"));
        span_map.insert("parentEntityType".to_owned(), text_field("parentEntityType"));
        span_map.insert("parentEntityId".to_owned(), text_field("parentEntityId"));
        span_map.insert("parentEntityName".to_owned(), text_field("parentEntityName"));
        span_map.insert("parentEntityVersionId".to_owned(), text_field("parentEntityVersionId"));
        span_map.insert("rootEntityType".to_owned(), text_field("rootEntityType"));
        span_map.insert("rootEntityId".to_owned(), text_field("rootEntityId"));
        span_map.insert("rootEntityName".to_owned(), text_field("rootEntityName"));
        span_map.insert("rootEntityVersionId".to_owned(), text_field("rootEntityVersionId"));
        span_map.insert("threadId".to_owned(), text_field("threadId"));
        span_map.insert("runId".to_owned(), text_field("runId"));
        span_map.insert("sessionId".to_owned(), text_field("sessionId"));
        span_map.insert("userId".to_owned(), text_field("userId"));
        span_map.insert("requestId".to_owned(), text_field("requestId"));
        span_map.insert("serviceName".to_owned(), text_field("serviceName"));
        span_map.insert("experimentId".to_owned(), text_field("experimentId"));
        span_map.insert("environment".to_owned(), text_field("environment"));
        span_map.insert("executionSource".to_owned(), text_field("executionSource"));
        span_map.insert("model".to_owned(), model);
        span_map.insert("provider".to_owned(), provider);
        span_map.insert("inputPreview".to_owned(), input_preview.map(Value::String).unwrap_or(Value::Null));
        span_map.insert("outputPreview".to_owned(), output_preview.map(Value::String).unwrap_or(Value::Null));
        span_map.insert("errorPreview".to_owned(), error_preview.map(Value::String).unwrap_or(Value::Null));
        span_map.insert("timeToFirstChunkMs".to_owned(), number_field("timeToFirstChunkMs"));
        span_map.insert("timeToFirstTokenMs".to_owned(), number_field("timeToFirstTokenMs"));
        span_map.insert("outcome".to_owned(), text_field("outcome"));
        span_map.insert("stopReason".to_owned(), text_field("stopReason"));
        span_map.insert("stopReasonContext".to_owned(), stop_reason_context);
        spans.push(Value::Object(span_map));
    }

    let next = if has_more {
        let last_row = page_rows.last();
        let sort_value: Value = match cursor.as_ref().and_then(|cursor| cursor.sort_value.as_ref()) {
            Some(sort_value) => sort_value.to_binding_json(),
            None => match request.order_field.as_str() {
                    "startedAt" | "endedAt" => last_row
                        .and_then(|row| {
                            row.try_get::<chrono::DateTime<chrono::Utc>, _>(request.order_field.as_str())
                                .ok()
                        })
                        .map(to_iso_ms)
                        .map(Value::String)
                        .unwrap_or(Value::Null),
                    "durationMs" => last_row
                        .and_then(|row| row.try_get::<f64, _>("durationMs").ok())
                        .and_then(|value| serde_json::Number::from_f64(value).map(Value::Number))
                        .unwrap_or(Value::Null),
                    "timeToFirstChunkMs" | "timeToFirstTokenMs" => last_row
                        .and_then(|row| row.try_get::<Option<f64>, _>(request.order_field.as_str()).ok())
                        .flatten()
                        .map(|value| {
                            serde_json::Number::from_f64(value)
                                .map(Value::Number)
                                .unwrap_or(Value::Null)
                        })
                        .unwrap_or(Value::Null),
                    _ => last_row
                        .and_then(|row| {
                            row.try_get::<Option<String>, _>(request.order_field.as_str())
                                .ok()
                                .flatten()
                        })
                        .map(Value::String)
                        .unwrap_or(Value::Null),
                },
        };
        let envelope = json!({
            "version": 1,
            "result": "spans",
            "binding": binding,
            "values": {
                "organizationId": last_row.and_then(|row| row.try_get::<Option<String>, _>("organizationId").ok().flatten()).map(Value::String).unwrap_or(Value::Null),
                "resourceId": last_row.and_then(|row| row.try_get::<Option<String>, _>("resourceId").ok().flatten()).map(Value::String).unwrap_or(Value::Null),
                "traceId": last_row.and_then(|row| row.try_get::<String, _>("traceId").ok()).unwrap_or_default(),
                "spanId": last_row.and_then(|row| row.try_get::<String, _>("spanId").ok()).unwrap_or_default(),
                "sortValue": sort_value,
            }
        });
        let encoded = serde_json::to_string(&envelope).unwrap_or_default();
        Some(URL_SAFE_NO_PAD.encode(encoded.as_bytes()))
    } else {
        None
    };

    let _ = tx.commit().await;
    native_json(
        StatusCode::OK,
        json!({"spans": spans, "page": {"next": next}}),
        headers,
    )
}

fn unprocessable(issues: &[Issue], headers: &HeaderMap) -> axum::response::Response {
    let issue_values: Vec<Value> = issues.iter().map(Issue::to_json).collect();
    native_json(
        StatusCode::UNPROCESSABLE_ENTITY,
        json!({
            "code": QUERY_INVALID_CODE,
            "message": QUERY_INVALID_MESSAGE,
            "issues": issue_values,
        }),
        headers,
    )
}

fn error_code(error: &sqlx::Error) -> Option<String> {
    match error {
        sqlx::Error::Database(info) => info.code().map(|code| code.to_string()),
        _ => None,
    }
}

async fn hydrate_payloads(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    page_rows: &[sqlx::postgres::PgRow],
    headers: &HeaderMap,
) -> Result<Vec<sqlx::postgres::PgRow>, axum::response::Response> {
    if page_rows.is_empty() {
        return Ok(Vec::new());
    }
    let mut sql = String::from(
        "SELECT \"organizationId\", \"resourceId\", \"traceId\", \"spanId\",
      \"stopReasonContext\"::text AS \"stopReasonContext\",
      COALESCE(\"model\", CASE WHEN jsonb_typeof(\"attributes\" -> 'model') = 'string' THEN \"attributes\" ->> 'model' END) AS model,
      COALESCE(\"provider\", CASE WHEN jsonb_typeof(\"attributes\" -> 'provider') = 'string' THEN \"attributes\" ->> 'provider' END) AS provider,
      \"inputPreview\", \"input\"::text AS \"inputPayload\",
      \"outputPreview\", \"output\"::text AS \"outputPayload\",
      \"errorPreview\", \"error\"::text AS \"errorPayload\"
    FROM public.mastra_ai_spans
    WHERE ",
    );
    let mut params: Vec<Param> = Vec::new();
    let mut clauses = Vec::new();
    for row in page_rows {
        let organization_id: Option<String> = row.try_get("organizationId").ok();
        let resource_id: Option<String> = row.try_get("resourceId").ok();
        let trace_id: String = row.try_get("traceId").unwrap_or_default();
        let span_id: String = row.try_get("spanId").unwrap_or_default();
        let mut clause = String::from("(");
        match organization_id {
            Some(text) => {
                params.push(Param::Text(text));
                clause.push_str(&format!("\"organizationId\" IS NOT DISTINCT FROM ${}::text AND ", params.len()));
            }
            None => clause.push_str("\"organizationId\" IS NULL AND "),
        }
        match resource_id {
            Some(text) => {
                params.push(Param::Text(text));
                clause.push_str(&format!("\"resourceId\" IS NOT DISTINCT FROM ${}::text AND ", params.len()));
            }
            None => clause.push_str("\"resourceId\" IS NULL AND "),
        }
        params.push(Param::Text(trace_id));
        clause.push_str(&format!("\"traceId\" = ${} AND ", params.len()));
        params.push(Param::Text(span_id));
        clause.push_str(&format!("\"spanId\" = ${}", params.len()));
        clause.push(')');
        clauses.push(clause);
    }
    sql.push_str(&clauses.join(" OR "));

    let mut query = sqlx::query(&sql);
    for param in params {
        query = match param {
            Param::Text(text) => query.bind(text),
            Param::Double(number) => query.bind(number),
        };
    }
    match query.fetch_all(&mut **tx).await {
        Ok(rows) => Ok(rows),
        Err(error) => {
            tracing::error!(%error, "Could not hydrate span query payloads");
            eprintln!("SPAN_HYDRATE_SQL_ERROR: {error:?}");
            eprintln!("SPAN_HYDRATE_SQL: {sql}");
            Err(native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Span query failed"}),
                headers,
            ))
        }
    }
}

