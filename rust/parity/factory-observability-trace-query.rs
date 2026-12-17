//! Native POST keyset query over completed canonical trace roots.
//!
//! Pinned contract: observability-new-endpoints-B8cU0TgV.js handler (zod
//! traceQueryRequestSchema -> planTraceQuery -> decodeTraceQueryCursor ->
//! assertObservabilityTraceQuerySupport -> queryTraces), dashboard-C3Cm0dWp.js
//! planPredicate/normalizeTraceQueryPath/getTraceQueryFieldRule,
//! pg index.js:21698-21762 traceQueryRequestSchema/traceQuerySortValueSchema,
//! index.js:21977-22004 decodeTraceQueryCursor/envelope, index.js:22079-22103
//! keyset encode. Only legacy rootSource with keyset startedAt-desc ordering and
//! an optional exact-environment-equality predicate is served natively; every
//! other selection is 501. No mounting here; the adapter wires the path.
use super::observability_events::SIGNAL_STATEMENT_TIMEOUT;
use super::observability_traces::SCOPE;
use axum::http::StatusCode;
use base64::{Engine as _, engine::general_purpose::{URL_SAFE, URL_SAFE_NO_PAD}};
use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::Acquire;

const DOMAIN_UNAVAILABLE: &str = "Observability storage domain is not available";
const QUERY_DEADLINE: std::time::Duration = std::time::Duration::from_secs(5);
const ROOT_UNDEFINED: &str = "Invalid input: expected object, received undefined";
static ADMISSION: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
const GENERIC: &str = "The value does not match the trace-query request contract";
const PAGINATION_CONFLICT: &str = "Trace queries cannot combine keyset and page pagination";
const GROUP_PAGINATION: &str = "Grouped trace queries do not support page pagination";
const AGGREGATED_ROOTS: &str = "Aggregated trace roots are not supported by this server";
const COMPARISON_OPERANDS: &str =
    "Comparison predicates require a field on the left and a literal on the right";
const FIELD_NOT_ALLOWED: &str = "The predicate field is not allowed here";
const LITERAL_TYPE: &str = "The literal does not match the selected field type";
const MEMBERSHIP_PATH: &str = "Membership predicates require an allowlisted field path";
const MEMBERSHIP_SET: &str = "Membership values must be homogeneous and match the selected field type";
const TOKEN_HOST: &str = "Token search requires a supporting host";
const NON_ENV_WHERE: &str = "Only exact environment equality is supported by this server";
const TIME_RANGE_ORDER: &str = "`from` must be earlier than `to`";
const GROUP_ORDER: &str = "Grouped trace queries use fixed threadId ordering";
const NUMERIC_SORT: [&str; 2] = ["timeToFirstChunkMs", "timeToFirstTokenMs"];
const TO_CHAR_ISO: &str = "'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"'";
const TO_CHAR_MS: &str = "'YYYY-MM-DD\"T\"HH24:MI:SS.MS\"Z\"'";
const QUERY_TIMEOUT_MESSAGE: &str = "The query exceeded its execution timeout";

#[derive(Debug)]
struct Issue {
    path: Vec<String>,
    message: String,
}

#[derive(Debug)]
enum Rejection {
    Validation(Vec<Issue>),
    CursorMalformed,
    CursorConflict,
    Unsupported(String),
}

#[derive(Debug)]
struct Plan {
    from_iso: String,
    to_iso: String,
    env_literal: Option<String>,
    limit: i64,
    binding: String,
    cursor_sort: Option<String>,
    cursor_trace: Option<String>,
}

enum Planned {
    Comparison { field: String, operator: String, value: Value },
    Presence { field: String, operator: String },
    Membership { field: String, operator: String, values: Vec<Value> },
    Text { field: String, operator: String, value: Value },
    Boolean { operator: String, args: Vec<Planned> },
    Not(Box<Planned>),
    Relation { collection: String, quantifier: String, predicate: Box<Planned> },
}

impl Planned {
    fn to_value(&self) -> Value {
        match self {
            Planned::Comparison { field, operator, value } => json!({
                "type": "comparison", "field": field, "operator": operator, "value": value,
            }),
            Planned::Presence { field, operator } => json!({
                "type": "presence", "field": field, "operator": operator,
            }),
            Planned::Membership { field, operator, values } => json!({
                "type": "membership", "field": field, "operator": operator, "values": values,
            }),
            Planned::Text { field, operator, value } => json!({
                "type": "text", "field": field, "operator": operator, "value": value,
            }),
            Planned::Boolean { operator, args } => json!({
                "type": "boolean", "operator": operator, "args": args.iter().map(Planned::to_value).collect::<Vec<_>>(),
            }),
            Planned::Not(inner) => json!({"type": "not", "arg": inner.to_value()}),
            Planned::Relation { collection, quantifier, predicate } => json!({
                "type": "relation", "collection": collection, "quantifier": quantifier, "predicate": predicate.to_value(),
            }),
        }
    }
}
pub(super) async fn handle(
    pool: &sqlx::PgPool,
    parsed: Option<Value>,
    local: bool,
) -> Result<(StatusCode, Value), String> {
    match parse_query(parsed) {
        Err(Rejection::Validation(issues)) => Ok((
            StatusCode::UNPROCESSABLE_ENTITY,
            json!({
                "code":"TRACE_QUERY_INVALID",
                "message":"The trace query is invalid",
                "issues": issues.into_iter().map(|issue| json!({
                    "code":"invalid_request","path":issue.path,"message":issue.message,
                })).collect::<Vec<_>>(),
            }),
        )),
        Err(Rejection::CursorMalformed) => Ok((
            StatusCode::BAD_REQUEST,
            json!({"code":"TRACE_QUERY_CURSOR_MALFORMED","message":"The query cursor is malformed"}),
        )),
        Err(Rejection::CursorConflict) => Ok((
            StatusCode::CONFLICT,
            json!({"code":"TRACE_QUERY_CURSOR_CONFLICT","message":"The cursor does not match the query"}),
        )),
        Err(Rejection::Unsupported(message)) => Ok((
            StatusCode::NOT_IMPLEMENTED,
            json!({"code":"TRACE_QUERY_UNSUPPORTED","message":message}),
        )),
        Ok(plan) => {
            if !local {
                return Ok((StatusCode::NOT_IMPLEMENTED, json!({"error": DOMAIN_UNAVAILABLE})));
            }
            let Ok(_permit) = ADMISSION.try_acquire() else {
                return Ok((
                    StatusCode::SERVICE_UNAVAILABLE,
                    json!({"error":"Trace query is busy"}),
                ));
            };
            match tokio::time::timeout(QUERY_DEADLINE, run_query(pool, &plan)).await {
                Ok(result) => result,
                Err(_) => Ok((StatusCode::GATEWAY_TIMEOUT, timeout_payload())),
            }
        }
    }
}

fn parse_query(parsed: Option<Value>) -> Result<Plan, Rejection> {
    let root_value = match parsed {
        Some(value) => value,
        None => {
            return Err(Rejection::Validation(vec![Issue {
                path: vec![],
                message: ROOT_UNDEFINED.to_owned(),
            }]));
        }
    };
    let root = match root_value {
        Value::Object(root) => root,
        other => {
            return Err(Rejection::Validation(vec![Issue {
                path: vec![],
                message: format!("Invalid input: expected object, received {}", json_type_name(&other)),
            }]));
        }
    };
    let mut issues: Vec<Issue> = Vec::new();

    // rootSource: typed enum; present-but-wrong-type and wrong-value both issue.
    let root_source = match root.get("rootSource") {
        None => None,
        Some(value) => match value.as_str() {
            Some(source) => Some(source),
            None => {
                issues.push(Issue { path: vec!["rootSource".into()], message: GENERIC.to_owned() });
                None
            }
        },
    };
    if let Some(source) = root_source {
        if source != "legacy" && source != "aggregated" {
            issues.push(Issue { path: vec!["rootSource".into()], message: GENERIC.to_owned() });
        }
    }

    // timeRange object {from,to} offset datetimes
    let time_range = match root.get("timeRange") {
        None => {
            issues.push(Issue { path: vec!["timeRange".into()], message: GENERIC.to_owned() });
            None
        }
        Some(Value::Object(tr)) => {
            push_strict(tr, &["from", "to"], &["timeRange"], &mut issues);
            let from = match tr.get("from") {
                Some(Value::String(s)) => parse_offset(s),
                _ => { issues.push(Issue { path: vec!["timeRange".into(), "from".into()], message: GENERIC.to_owned() }); None }
            };
            let to = match tr.get("to") {
                Some(Value::String(s)) => parse_offset(s),
                _ => { issues.push(Issue { path: vec!["timeRange".into(), "to".into()], message: GENERIC.to_owned() }); None }
            };
            match (from, to) { (Some(f), Some(t)) => Some((f, t)), _ => None }
        }
        Some(other) => {
            issues.push(Issue { path: vec!["timeRange".into()], message: GENERIC.to_owned() });
            let _ = other;
            None
        }
    };

    // where structural
    let where_obj = match root.get("where") {
        None => None,
        Some(w) => match w {
            Value::Object(wm) => {
                let op = wm.get("op").and_then(Value::as_str);
                match op {
                    Some(op) if is_predicate_op(op) => {
                        strict_predicate_keys(op, wm, &mut issues);
                        Some(w.clone())
                    }
                    _ => {
                        issues.push(Issue { path: vec!["where".into()], message: GENERIC.to_owned() });
                        None
                    }
                }
            }
            _ => {
                issues.push(Issue { path: vec!["where".into()], message: GENERIC.to_owned() });
                None
            }
        },
    };

    // group {by:["threadId"]}
    let group_present = match root.get("group") {
        None => false,
        Some(Value::Object(g)) => {
            push_strict(g, &["by"], &["group"], &mut issues);
            match g.get("by") {
                Some(Value::Array(by)) if by.len() == 1 => {
                    if by[0].as_str() != Some("threadId") {
                        issues.push(Issue { path: vec!["group".into(), "by".into(), "0".into()], message: GENERIC.to_owned() });
                    }
                }
                _ => issues.push(Issue { path: vec!["group".into(), "by".into()], message: GENERIC.to_owned() }),
            }
            true
        }
        Some(_) => {
            issues.push(Issue { path: vec!["group".into()], message: GENERIC.to_owned() });
            true
        }
    };

    // orderBy [{field,direction}]
    let mut order_field = "startedAt".to_owned();
    let mut order_direction = "desc".to_owned();
    let mut order_present = false;
    if let Some(Value::Array(ob)) = root.get("orderBy") {
        order_present = true;
        if ob.len() != 1 {
            issues.push(Issue { path: vec!["orderBy".into()], message: GENERIC.to_owned() });
        } else {
            match &ob[0] {
                Value::Object(oe) => {
                    push_strict(oe, &["field", "direction"], &["orderBy", "0"], &mut issues);
                    match oe.get("field").and_then(Value::as_str) {
                        Some("startedAt") | Some("endedAt") | Some("timeToFirstChunkMs") | Some("timeToFirstTokenMs") => order_field = oe["field"].as_str().unwrap_or("startedAt").to_owned(),
                        _ => issues.push(Issue { path: vec!["orderBy".into(), "0".into(), "field".into()], message: GENERIC.to_owned() }),
                    }
                    match oe.get("direction").and_then(Value::as_str) {
                        Some("asc") | Some("desc") => order_direction = oe["direction"].as_str().unwrap_or("desc").to_owned(),
                        _ => issues.push(Issue { path: vec!["orderBy".into(), "0".into(), "direction".into()], message: GENERIC.to_owned() }),
                    }
                }
                _ => issues.push(Issue { path: vec!["orderBy".into(), "0".into()], message: GENERIC.to_owned() }),
            }
        }
    }

    // page {limit?,after?}
    let mut limit: i64 = 100;
    let mut after_cursor: Option<String> = None;
    if let Some(Value::Object(page)) = root.get("page") {
        push_strict(page, &["limit", "after"], &["page"], &mut issues);
        if let Some(l) = page.get("limit") {
            match l {
                Value::Number(n) if n.as_i64().is_some_and(|v| (1..=1000).contains(&v)) => limit = n.as_i64().unwrap_or(100),
                _ => issues.push(Issue { path: vec!["page".into(), "limit".into()], message: GENERIC.to_owned() }),
            }
        }
        match page.get("after") {
            None | Some(Value::Null) => {}
            Some(Value::String(s)) if !s.is_empty() => after_cursor = Some(s.clone()),
            _ => issues.push(Issue { path: vec!["page".into(), "after".into()], message: GENERIC.to_owned() }),
        }
    }

    // pagination {page?,perPage?} coerce
    let mut pagination_present = false;
    if let Some(Value::Object(pag)) = root.get("pagination") {
        pagination_present = true;
        if let Some(p) = pag.get("page") {
            match coerce_int(p) {
                Some(v) if v >= 0 => {}
                _ => issues.push(Issue { path: vec!["pagination".into(), "page".into()], message: GENERIC.to_owned() }),
            }
        }
        if let Some(p) = pag.get("perPage") {
            match coerce_int(p) {
                Some(v) if (1..=100).contains(&v) => {}
                _ => issues.push(Issue { path: vec!["pagination".into(), "perPage".into()], message: GENERIC.to_owned() }),
            }
        }
    }

    // mode literal
    let mut mode_delta = false;
    if let Some(Value::String(m)) = root.get("mode") {
        if m == "delta" { mode_delta = true; } else { issues.push(Issue { path: vec!["mode".into()], message: GENERIC.to_owned() }); }
    }

    // top-level after / limit (delta only)
    let top_after = root.get("after");
    let top_limit = root.get("limit");
    if let Some(Value::String(s)) = top_after {
        if s.is_empty() { issues.push(Issue { path: vec!["after".into()], message: GENERIC.to_owned() }); }
    } else if top_after.is_some() {
        issues.push(Issue { path: vec!["after".into()], message: GENERIC.to_owned() });
    }
    if let Some(l) = top_limit {
        match coerce_int(l) {
            Some(v) if (1..=100).contains(&v) => {}
            _ => issues.push(Issue { path: vec!["limit".into()], message: GENERIC.to_owned() }),
        }
    }

    // unrecognized top-level keys
    push_unrecognized(&root, &mut issues);

    // superRefine
    if root_source == Some("aggregated") && mode_delta {
        issues.push(Issue { path: vec!["rootSource".into()], message: GENERIC.to_owned() });
    }
    if mode_delta {
        for field in ["page", "pagination", "group", "orderBy"] {
            if root.get(field).is_some() {
                issues.push(Issue { path: vec![field.into()], message: GENERIC.to_owned() });
            }
        }
    } else {
        for field in ["after", "limit"] {
            if root.get(field).is_some() {
                issues.push(Issue { path: vec![field.into()], message: GENERIC.to_owned() });
            }
        }
    }
    if root.get("page").is_some() && pagination_present {
        issues.push(Issue { path: vec!["pagination".into()], message: PAGINATION_CONFLICT.to_owned() });
    }
    if group_present && pagination_present {
        issues.push(Issue { path: vec!["pagination".into()], message: GROUP_PAGINATION.to_owned() });
    }

    if !issues.is_empty() {
        return Err(Rejection::Validation(issues));
    }

    // aggregated root unsupported (before planning)
    if root_source == Some("aggregated") {
        return Err(Rejection::Unsupported(AGGREGATED_ROOTS.to_owned()));
    }

    let (from_dt, to_dt) = time_range.unwrap();
    if from_dt >= to_dt {
        return Err(Rejection::Validation(vec![Issue { path: vec!["timeRange".into()], message: TIME_RANGE_ORDER.to_owned() }]));
    }
    let from_iso = from_dt.to_rfc3339_opts(SecondsFormat::Millis, true);
    let to_iso = to_dt.to_rfc3339_opts(SecondsFormat::Millis, true);

    if group_present && order_present {
        return Err(Rejection::Validation(vec![Issue { path: vec!["orderBy".into()], message: GROUP_ORDER.to_owned() }]));
    }

    // plan where with pinned indexed paths and depth bound
    let mut plan_issues: Vec<Issue> = Vec::new();
    let mut pred_path = vec!["where".to_owned()];
    let planned = where_obj.as_ref().and_then(|w| plan_predicate(w, &mut pred_path, &mut plan_issues, 0));
    if !plan_issues.is_empty() {
        return Err(Rejection::Validation(plan_issues));
    }

    // binding over normalized selection
    let mut material = serde_json::Map::new();
    material.insert("orderBy".into(), json!({"direction": order_direction, "field": order_field}));
    material.insert("result".into(), json!("traces"));
    material.insert("timeRange".into(), json!({"from": from_iso, "to": to_iso}));
    material.insert("rootSource".into(), json!(root_source.unwrap_or("traces")));
    material.insert("scope".into(), json!("local"));
    if let Some(p) = &planned {
        material.insert("where".into(), p.to_value());
    }
    let material_string = stable_stringify(&Value::Object(material));
    let binding = sha256_hex(&material_string);

    // cursor decode for keyset
    let mut cursor_sort = None;
    let mut cursor_trace = None;
    if let Some(raw) = after_cursor {
        let (sort_value, trace_id) = decode_cursor(&raw, &binding)?;
        // startedAt ordering requires a string sort value
        if !NUMERIC_SORT.contains(&order_field.as_str()) {
            let is_string = sort_value.is_string();
            if !is_string {
                return Err(Rejection::CursorMalformed);
            }
        }
        cursor_sort = sort_value.as_str().map(str::to_owned);
        cursor_trace = Some(trace_id);
    }

    // store support asserts
    if pagination_present {
        return Err(Rejection::Unsupported("Page pagination is not supported by this server".to_owned()));
    }
    if group_present {
        return Err(Rejection::Unsupported("Grouped trace queries are not supported by this server".to_owned()));
    }
    if mode_delta {
        return Err(Rejection::Unsupported("Delta trace queries are not supported by this server".to_owned()));
    }
    if order_field != "startedAt" || order_direction != "desc" {
        return Err(Rejection::Unsupported("Only startedAt-desc ordering is supported by this server".to_owned()));
    }
    let env_literal = match &planned {
        Some(Planned::Comparison { field, operator, value })
            if field == "environment" && operator == "eq" && value.is_string() =>
        {
            value.as_str().map(str::to_owned)
        }
        Some(_) => return Err(Rejection::Unsupported(NON_ENV_WHERE.to_owned())),
        None => None,
    };

    Ok(Plan {
        from_iso,
        to_iso,
        env_literal,
        limit,
        binding,
        cursor_sort,
        cursor_trace,
    })
}
fn push_strict(obj: &serde_json::Map<String, Value>, allowed: &[&str], path: &[&str], issues: &mut Vec<Issue>) {
    for key in obj.keys() {
        if !allowed.contains(&key.as_str()) {
            issues.push(Issue { path: path.iter().map(|s| s.to_string()).collect(), message: GENERIC.to_owned() });
            return;
        }
    }
}

fn push_unrecognized(root: &serde_json::Map<String, Value>, issues: &mut Vec<Issue>) {
    const ALLOWED: [&str; 10] = ["rootSource", "timeRange", "where", "group", "orderBy", "page", "pagination", "mode", "after", "limit"];
    for key in root.keys() {
        if !ALLOWED.contains(&key.as_str()) {
            issues.push(Issue { path: vec![], message: GENERIC.to_owned() });
            return;
        }
    }
}

fn is_predicate_op(op: &str) -> bool {
    matches!(op, "eq" | "ne" | "lt" | "lte" | "gt" | "gte" | "exists" | "notExists" | "in" | "notIn" | "includes" | "notIncludes" | "matches" | "notMatches" | "hasAllTokens" | "and" | "or" | "not" | "spans" | "scores" | "feedback")
}

fn strict_predicate_keys(op: &str, obj: &serde_json::Map<String, Value>, issues: &mut Vec<Issue>) {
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

fn parse_offset(s: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(s).ok().map(|dt| dt.with_timezone(&Utc))
}

fn json_type_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

fn coerce_int(value: &Value) -> Option<i64> {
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

fn plan_predicate(pred: &Value, path: &mut Vec<String>, issues: &mut Vec<Issue>, depth: u32) -> Option<Planned> {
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

fn stable_stringify(value: &Value) -> String {
    match value {
        Value::Null => "null".to_owned(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => format!("\"{}\"", js_escape(s)),
        Value::Array(items) => {
            let parts: Vec<String> = items.iter().map(stable_stringify).collect();
            format!("[{}]", parts.join(","))
        }
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let parts: Vec<String> = keys
                .iter()
                .map(|k| format!("\"{}\":{}", js_escape(k), stable_stringify(&map[*k])))
                .collect();
            format!("{{{}}}", parts.join(","))
        }
    }
}

fn js_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0C}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

fn sha256_hex(input: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(input.as_bytes());
    format!("{:x}", hasher.finalize())
}

fn encode_cursor(binding: &str, sort_value: Value, trace_id: &str) -> String {
    let envelope = json!({
        "version": 1,
        "binding": binding,
        "values": {"result": "traces", "sortValue": sort_value, "traceId": trace_id},
    });
    URL_SAFE_NO_PAD.encode(envelope.to_string().as_bytes())
}

fn decode_cursor(raw: &str, binding: &str) -> Result<(Value, String), Rejection> {
    let bytes = decode_base64url_lenient(raw).ok_or(Rejection::CursorMalformed)?;
    let value: Value = serde_json::from_slice(&bytes).map_err(|_| Rejection::CursorMalformed)?;
    let root = value.as_object().ok_or(Rejection::CursorMalformed)?;
    let mut keys: Vec<&str> = root.keys().map(String::as_str).collect();
    keys.sort();
    if keys != ["binding", "values", "version"] {
        return Err(Rejection::CursorMalformed);
    }
    if root.get("version").and_then(Value::as_i64) != Some(1) {
        return Err(Rejection::CursorMalformed);
    }
    let envelope_binding = root.get("binding").and_then(Value::as_str).ok_or(Rejection::CursorMalformed)?;
    if envelope_binding.len() != 64 {
        return Err(Rejection::CursorMalformed);
    }
    let values = root.get("values").and_then(Value::as_object).ok_or(Rejection::CursorMalformed)?;
    let result = values.get("result").and_then(Value::as_str).ok_or(Rejection::CursorMalformed)?;
    let mut vkeys: Vec<&str> = values.keys().map(String::as_str).collect();
    vkeys.sort();
    match result {
        "traces" => {
            if vkeys != ["result", "sortValue", "traceId"] {
                return Err(Rejection::CursorMalformed);
            }
            let sort_value = values.get("sortValue").cloned().ok_or(Rejection::CursorMalformed)?;
            let valid_sort = sort_value.is_null()
                || sort_value.is_number()
                || sort_value.as_str().and_then(parse_offset).is_some();
            if !valid_sort {
                return Err(Rejection::CursorMalformed);
            }
            let trace_id = values.get("traceId").and_then(Value::as_str).filter(|s| !s.is_empty()).ok_or(Rejection::CursorMalformed)?;
            if envelope_binding != binding || result != "traces" {
                return Err(Rejection::CursorConflict);
            }
            Ok((sort_value, trace_id.to_owned()))
        }
        "groups" | "threads" => {
            if vkeys != ["result", "threadId"] {
                return Err(Rejection::CursorMalformed);
            }
            let thread_id = values.get("threadId").and_then(Value::as_str).filter(|s| !s.is_empty()).ok_or(Rejection::CursorMalformed)?;
            if envelope_binding != binding {
                return Err(Rejection::CursorConflict);
            }
            // result != traces -> conflict handled by caller via sort check; return traces shape
            if result != "traces" {
                return Err(Rejection::CursorConflict);
            }
            Ok((Value::Null, thread_id.to_owned()))
        }
        _ => Err(Rejection::CursorMalformed),
    }
}

fn decode_base64url_lenient(raw: &str) -> Option<Vec<u8>> {
    let mut cleaned = String::with_capacity(raw.len());
    for c in raw.chars() {
        match c {
            'A'..='Z' | 'a'..='z' | '0'..='9' | '-' | '_' | '+' | '/' | '=' => cleaned.push(c),
            _ => {}
        }
    }
    let mut body = cleaned.trim_end_matches('=').to_string();
    if body.len() % 4 == 1 {
        body.pop();
    }
    let rem = body.len() % 4;
    if rem != 0 {
        for _ in 0..(4 - rem) {
            body.push('=');
        }
    }
    URL_SAFE.decode(body.as_bytes()).ok()
}

fn build_sql(plan: &Plan) -> String {
    let mut idx = 3usize;
    let mut env_conj = String::new();
    if plan.env_literal.is_some() {
        env_conj = format!(r#"      AND c."environment" = ${idx}"#);
        idx += 1;
    }
    let mut keyset = String::from("      WHERE TRUE");
    if plan.cursor_sort.is_some() && plan.cursor_trace.is_some() {
        let s = idx;
        let t = idx + 1;
        idx += 2;
        keyset = format!(
            r#"      WHERE ((c."startedAt" AT TIME ZONE 'UTC') < ${s}::timestamptz
             OR ((c."startedAt" AT TIME ZONE 'UTC') = ${s}::timestamptz AND c."traceId" > ${t}))"#
        );
    }
    let limit_idx = idx;
    format!(
        r#"WITH canon AS (
    SELECT DISTINCT ON (s."traceId") s.*
    FROM mastra_ai_spans s
    LEFT JOIN LATERAL (
        SELECT event.cursor_id
        FROM public.scarlett_span_changes event
        WHERE event.trace_id = s."traceId" AND event.span_id = s."spanId"
        ORDER BY event.cursor_id DESC LIMIT 1
    ) marker ON true
    WHERE s."parentSpanId" IS NULL
    ORDER BY s."traceId", marker.cursor_id DESC NULLS LAST, s."spanId"
), filtered AS (
    SELECT c.*, to_char((c."startedAt" AT TIME ZONE 'UTC') AT TIME ZONE 'UTC', {TO_CHAR_ISO}) AS "_sortAt"
    FROM canon c
    WHERE {SCOPE}
      AND c."endedAt" IS NOT NULL
      AND (c."startedAt" AT TIME ZONE 'UTC') >= $1::timestamptz
      AND (c."startedAt" AT TIME ZONE 'UTC') < $2::timestamptz
{env_conj}
), page AS (
    SELECT c.* FROM filtered c
{keyset}
    ORDER BY (c."startedAt" AT TIME ZONE 'UTC') DESC, c."traceId" ASC
    LIMIT ${limit_idx}::bigint
)
SELECT jsonb_build_object(
    'traceId', p."traceId",
    'rootSpanId', p."spanId",
    'name', p."name",
    'entityId', p."entityId",
    'parentSpanId', p."parentSpanId",
    'createdAt', to_char((p."startedAt" AT TIME ZONE 'UTC') AT TIME ZONE 'UTC', {TO_CHAR_MS}),
    'metadata', p."metadata",
    'inputPreview', p."inputPreview",
    'outputPreview', p."outputPreview",
    'errorPreview', p."errorPreview",
    '_inputRaw', p."inputPreview",
    '_outputRaw', p."outputPreview",
    '_errorRaw', p."errorPreview",
    '_inputPayload', p."input",
    '_outputPayload', p."output",
    '_errorPayload', p."error",
    'threadId', p."threadId",
    'resourceId', p."resourceId",
    'startedAt', to_char((p."startedAt" AT TIME ZONE 'UTC') AT TIME ZONE 'UTC', {TO_CHAR_MS}),
    'endedAt', CASE WHEN p."endedAt" IS NULL THEN NULL ELSE to_char((p."endedAt" AT TIME ZONE 'UTC') AT TIME ZONE 'UTC', {TO_CHAR_MS}) END,
    'entityName', p."entityName",
    'entityType', p."entityType",
    'environment', p."environment",
    'status', CASE WHEN p."error" IS NOT NULL THEN 'error' ELSE 'success' END,
    'timeToFirstChunkMs', p."timeToFirstChunkMs",
    'timeToFirstTokenMs', p."timeToFirstTokenMs",
    'outcome', p."outcome",
    'stopReason', p."stopReason",
    'stopReasonContext', p."stopReasonContext",
    '_sortAt', p."_sortAt"
) AS trace
FROM page p
ORDER BY p."startedAt" DESC, p."traceId" ASC"#
    )
}

fn timeout_payload() -> Value {
    json!({"code": "TRACE_QUERY_EXECUTION_TIMEOUT", "message": QUERY_TIMEOUT_MESSAGE})
}

fn is_statement_timeout(error: &sqlx::Error) -> bool {
    match error {
        sqlx::Error::Database(db) => {
            let code_is_57014 = db.code().is_some_and(|code| format!("{code}") == "57014");
            let message_is_timeout = db.message().to_lowercase().contains("statement timeout");
            code_is_57014 && message_is_timeout
        }
        _ => false,
    }
}

async fn run_query(pool: &sqlx::PgPool, plan: &Plan) -> Result<(StatusCode, Value), String> {
    // Acquire and mark close-on-drop before BEGIN so a connection cancelled
    // mid-BEGIN is discarded rather than returned to the pool dirty.
    let mut connection = pool.acquire().await.map_err(db)?;
    connection.close_on_drop();
    let mut transaction = connection.begin().await.map_err(db)?;
    let outcome = async {
        sqlx::query(SIGNAL_STATEMENT_TIMEOUT)
            .execute(&mut *transaction)
            .await?;
        fetch_query(&mut *transaction, plan).await
    }
    .await;
    let finalized = if outcome.is_ok() {
        transaction.commit().await
    } else {
        transaction.rollback().await
    };
    match outcome {
        Ok(response) => {
            finalized.map_err(db)?;
            Ok(response)
        }
        Err(error) => {
            if let Err(finalize_error) = finalized {
                tracing::warn!(%finalize_error, "Trace query transaction did not close cleanly");
            }
            if is_statement_timeout(&error) {
                return Ok((StatusCode::GATEWAY_TIMEOUT, timeout_payload()));
            }
            Err(error.to_string())
        }
    }
    // transaction then connection drop here; close_on_drop governs the connection.
}

async fn fetch_query(
    connection: &mut sqlx::postgres::PgConnection,
    plan: &Plan,
) -> Result<(StatusCode, Value), sqlx::Error> {
    let sql = build_sql(plan);
    let mut query = sqlx::query_scalar::<_, Value>(&sql);
    query = query.bind(&plan.from_iso).bind(&plan.to_iso);
    if let Some(lit) = &plan.env_literal {
        query = query.bind(lit);
    }
    if let (Some(sort), Some(trace)) = (&plan.cursor_sort, &plan.cursor_trace) {
        query = query.bind(sort).bind(trace);
    }
    query = query.bind(plan.limit + 1);
    // Each row is the single jsonb "trace" projection column.
    let rows: Vec<Value> = query.fetch_all(connection).await?;

    let limit = plan.limit.max(1) as usize;
    let mut next = None;
    if rows.len() > limit {
        let last = &rows[limit - 1];
        // Opaque continuation carries the full-precision micros sort key, not the
        // millisecond wire timestamp.
        let sort_value = last.get("_sortAt").cloned().unwrap_or(Value::Null);
        let trace_id = last.get("traceId").and_then(Value::as_str).unwrap_or("").to_owned();
        if !trace_id.is_empty() {
            next = Some(encode_cursor(&plan.binding, sort_value, &trace_id));
        }
    }
    let traces: Vec<Value> = rows
        .into_iter()
        .take(limit)
        .filter_map(|mut trace| {
            let Value::Object(map) = &mut trace else {
                return None;
            };
            // Read-side preview trim/fill pinned to Mastra preview-compat semantics.
            for (preview_key, raw_key, payload_key) in [
                ("inputPreview", "_inputRaw", "_inputPayload"),
                ("outputPreview", "_outputRaw", "_outputPayload"),
                ("errorPreview", "_errorRaw", "_errorPayload"),
            ] {
                let raw = map.remove(raw_key);
                let payload = map.remove(payload_key).unwrap_or(Value::Null);
                let computed = read_preview(raw.as_ref(), &payload);
                map.insert(preview_key.to_owned(), computed);
            }
            map.remove("_sortAt");
            if trace.is_object() {
                Some(trace)
            } else {
                None
            }
        })
        .collect();
    Ok((StatusCode::OK, json!({"traces": traces, "page": {"next": next}})))
}

/// Preview cap pinned to Mastra `PREVIEW_MAX_LENGTH` (observability-D7RNOAPx.js:1035).
const PREVIEW_MAX_LENGTH: usize = 100;
const PREVIEW_ELLIPSIS: char = '\u{2026}';

/// Pins Mastra `truncatePreview` (observability-D7RNOAPx.js:1036-1042): trim, empty to null,
/// cap at `max` UTF-16 code units with a high-surrogate-safe cut plus `…`.
fn truncate_preview(text: &str, max: usize) -> Option<String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    let units: Vec<u16> = trimmed.encode_utf16().collect();
    if units.len() <= max {
        return Some(trimmed.to_owned());
    }
    let end = if max > 0 && units[max - 1] >= 0xD800 && units[max - 1] <= 0xDBFF {
        max - 1
    } else {
        max
    };
    let head = String::from_utf16_lossy(&units[..end]);
    Some(format!("{head}{PREVIEW_ELLIPSIS}"))
}

fn is_message(value: &Value) -> bool {
    value.is_object() && value.get("role").and_then(Value::as_str).is_some()
}

/// Pins Mastra `textFromContent` (constants-CFWgIaqA.js:815-827).
fn text_from_content(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(parts) => {
            let joined: Vec<String> = parts
                .iter()
                .map(|part| match part {
                    Value::String(s) => s.clone(),
                    Value::Object(map)
                        if map.get("type").and_then(Value::as_str) == Some("text") =>
                    {
                        map.get("text").and_then(Value::as_str).unwrap_or("").to_owned()
                    }
                    _ => String::new(),
                })
                .filter(|part| !part.is_empty())
                .collect();
            joined.join(" ")
        }
        _ => String::new(),
    }
}

/// Pins Mastra `extractMessages` (constants-CFWgIaqA.js:809-813).
fn extract_messages(value: &Value) -> Option<&Vec<Value>> {
    let list = match value {
        Value::Object(map) if map.contains_key("messages") => &map["messages"],
        other => other,
    };
    match list {
        Value::Array(list) if list.iter().any(is_message) => Some(list),
        _ => None,
    }
}

/// Pins Mastra `lastMessageText` (constants-CFWgIaqA.js:840-848).
fn last_message_text(messages: &[Value], accept: impl Fn(&str) -> bool) -> Option<String> {
    for message in messages.iter().rev() {
        if !is_message(message) {
            continue;
        }
        let role = message.get("role").and_then(Value::as_str)?;
        if !accept(role) {
            continue;
        }
        let text = text_from_content(message.get("content").unwrap_or(&Value::Null)).trim().to_owned();
        if !text.is_empty() {
            return Some(text);
        }
    }
    None
}

/// Pins Mastra `signalText` (constants-CFWgIaqA.js:829-838).
fn signal_text(value: &Value) -> Option<String> {
    let map = value.as_object()?;
    if map.get("__isCreatedSignal").and_then(Value::as_bool) != Some(true) {
        return None;
    }
    if !map.contains_key("contents") {
        return None;
    }
    let text = text_from_content(&map["contents"]).trim().to_owned();
    let signal_type = map.get("type").and_then(Value::as_str);
    if signal_type == Some("user") || signal_type == Some("user-message") {
        return if text.is_empty() { None } else { Some(text) };
    }
    let tag_name = map.get("tagName").and_then(Value::as_str);
    let label = if tag_name == Some("skill") {
        map.get("attributes")
            .and_then(|attributes| attributes.get("name"))
            .and_then(Value::as_str)
            .map(|name| format!("Skill {name}"))
    } else {
        None
    };
    let label = label.or_else(|| tag_name.map(str::to_owned)).or_else(|| {
        signal_type.map(str::to_owned).or_else(|| Some("signal".to_owned()))
    })?;
    if text.is_empty() {
        Some(label)
    } else {
        Some(format!("{label}: {text}"))
    }
}

/// Pins Mastra `textField` (constants-CFWgIaqA.js:849-855).
fn text_field(value: &Value) -> Option<String> {
    for key in ["text", "message"] {
        if let Some(field) = value.get(key).and_then(Value::as_str) {
            if !field.trim().is_empty() {
                return Some(field.to_owned());
            }
        }
    }
    None
}

/// Pins Mastra `previewOf`/`buildPreview` (constants-CFWgIaqA.js:873-889).
fn build_preview(payload: &Value) -> Option<String> {
    if payload.is_null() {
        return None;
    }
    if let Some(text) = payload.as_str() {
        return truncate_preview(text, PREVIEW_MAX_LENGTH);
    }
    if let Some(messages) = extract_messages(payload) {
        let text = last_message_text(messages, |role| role == "user")
            .or_else(|| last_message_text(messages, |role| role != "system"));
        return text.and_then(|text| truncate_preview(&text, PREVIEW_MAX_LENGTH));
    }
    if payload.is_object() {
        if let Some(text) = signal_text(payload).or_else(|| text_field(payload)) {
            return truncate_preview(&text, PREVIEW_MAX_LENGTH);
        }
    }
    let serialized = serde_json::to_string(payload).ok()?;
    truncate_preview(&serialized, PREVIEW_MAX_LENGTH)
}

/// Pins Mastra `readPreview` supplied-then-fill semantics for trace rows
/// (pg/dist/index.js:18857-18868): a stored preview is trimmed (empty to null, no cap);
/// a missing preview is built from the payload column.
fn read_preview(raw: Option<&Value>, payload: &Value) -> Value {
    if let Some(raw) = raw.and_then(Value::as_str) {
        let trimmed = raw.trim();
        return if trimmed.is_empty() {
            Value::Null
        } else {
            Value::String(trimmed.to_owned())
        };
    }
    match build_preview(payload) {
        Some(text) if !text.is_empty() => Value::String(text),
        _ => Value::Null,
    }
}

fn db(error: sqlx::Error) -> String {
    error.to_string()
}
#[cfg(test)]
mod tests {
    use super::*;

    fn valid_body() -> Value {
        json!({
            "rootSource": "legacy",
            "timeRange": {"from": "2024-01-01T00:00:00.000Z", "to": "2024-01-02T00:00:00.000Z"},
        })
    }

    fn parse(body: &Value) -> Result<Plan, Rejection> {
        parse_query(Some(body.clone()))
    }

    #[test]
    fn binding_is_stable_for_identical_selection() {
        let first = parse(&valid_body()).expect("valid");
        let second = parse(&valid_body()).expect("valid");
        assert_eq!(first.binding, second.binding);
        assert_eq!(first.binding.len(), 64);
    }

    #[test]
    fn stable_stringify_sorts_object_keys() {
        assert_eq!(stable_stringify(&json!({"b": 1, "a": 2})), "{\"a\":2,\"b\":1}");
    }

    #[test]
    fn missing_root_reports_undefined_at_root_path() {
        let err = parse_query(None).expect_err("absent root");
        match err {
            Rejection::Validation(issues) => {
                assert_eq!(issues[0].path, Vec::<String>::new());
                assert_eq!(issues[0].message, ROOT_UNDEFINED);
            }
            other => panic!("expected validation, got {other:?}"),
        }
    }

    #[test]
    fn missing_time_range_reports_field_issue_first() {
        let err = parse_query(Some(json!({}))).expect_err("empty body invalid");
        match err {
            Rejection::Validation(issues) => {
                assert_eq!(issues[0].path, vec!["timeRange".to_owned()]);
                assert_eq!(issues[0].message, GENERIC);
            }
            other => panic!("expected validation, got {other:?}"),
        }
    }

    #[test]
    fn root_source_wrong_type_is_root_source_issue() {
        let mut body = valid_body();
        body["rootSource"] = json!(42);
        let err = parse(&body).expect_err("typed rootSource");
        match err {
            Rejection::Validation(issues) => {
                assert_eq!(issues[0].path, vec!["rootSource".to_owned()]);
                assert_eq!(issues[0].message, GENERIC);
            }
            other => panic!("expected validation, got {other:?}"),
        }
    }

    #[test]
    fn unrecognized_top_level_key_reports_root_path() {
        let mut body = valid_body();
        body.as_object_mut().unwrap().insert("bogus".into(), json!(1));
        let err = parse(&body).expect_err("unrecognized key");
        match err {
            Rejection::Validation(issues) => assert!(issues.iter().any(|i| i.path.is_empty())),
            other => panic!("expected validation, got {other:?}"),
        }
    }

    #[test]
    fn from_not_before_to_is_rejected() {
        let mut body = valid_body();
        body["timeRange"] = json!({"from": "2024-01-02T00:00:00.000Z", "to": "2024-01-01T00:00:00.000Z"});
        let err = parse(&body).expect_err("reversed range");
        match err {
            Rejection::Validation(issues) => {
                assert_eq!(issues[0].path, vec!["timeRange".to_owned()]);
                assert_eq!(issues[0].message, TIME_RANGE_ORDER);
            }
            other => panic!("expected validation, got {other:?}"),
        }
    }

    #[test]
    fn environment_equality_is_supported_and_cursor_round_trips() {
        let mut body = valid_body();
        body["where"] = json!({"op": "eq", "left": {"path": "environment"}, "right": {"literal": "prod"}});
        let plan = parse(&body).expect("env eq supported");
        assert_eq!(plan.env_literal.as_deref(), Some("prod"));

        let cursor = encode_cursor(&plan.binding, json!("2024-01-01T12:00:00.000Z"), "trace-1");
        body["page"] = json!({"after": cursor});
        let replayed = parse(&body).expect("cursor matches binding");
        assert_eq!(replayed.cursor_trace.as_deref(), Some("trace-1"));
        assert_eq!(replayed.cursor_sort.as_deref(), Some("2024-01-01T12:00:00.000Z"));
    }

    #[test]
    fn mismatched_cursor_binding_is_conflict() {
        let mut body = valid_body();
        body["where"] = json!({"op": "eq", "left": {"path": "environment"}, "right": {"literal": "prod"}});
        let plan = parse(&body).expect("env eq supported");
        let other_binding = sha256_hex("different-material");
        let cursor = encode_cursor(&other_binding, json!("2024-01-01T12:00:00.000Z"), "trace-1");
        body["page"] = json!({"after": cursor});
        let err = parse(&body).expect_err("binding mismatch");
        assert!(matches!(err, Rejection::CursorConflict));
        assert_eq!(plan.binding.len(), 64);
    }

    #[test]
    fn non_string_sort_value_for_started_at_is_malformed() {
        let mut body = valid_body();
        let plan = parse(&body).expect("valid");
        let cursor = encode_cursor(&plan.binding, json!(12345), "trace-1");
        body["page"] = json!({"after": cursor});
        let err = parse(&body).expect_err("numeric sort for startedAt");
        assert!(matches!(err, Rejection::CursorMalformed));
    }

    #[test]
    fn aggregated_root_is_unsupported() {
        let mut body = valid_body();
        body["rootSource"] = json!("aggregated");
        let err = parse(&body).expect_err("aggregated root");
        match err {
            Rejection::Unsupported(message) => assert_eq!(message, AGGREGATED_ROOTS),
            other => panic!("expected unsupported, got {other:?}"),
        }
    }

    #[test]
    fn valid_pinned_field_entity_name_is_unsupported_not_rejected() {
        let mut body = valid_body();
        body["where"] = json!({"op": "eq", "left": {"path": "entityName"}, "right": {"literal": "agent"}});
        let err = parse(&body).expect_err("entityName eq unsupported");
        match err {
            Rejection::Unsupported(message) => assert_eq!(message, NON_ENV_WHERE),
            other => panic!("expected unsupported, got {other:?}"),
        }
    }

    #[test]
    fn unrecognized_where_field_is_rejected_at_path() {
        let mut body = valid_body();
        body["where"] = json!({"op": "eq", "left": {"path": "bogusField"}, "right": {"literal": "x"}});
        let err = parse(&body).expect_err("unknown field");
        match err {
            Rejection::Validation(issues) => {
                assert_eq!(issues[0].path, vec!["where".to_owned(), "left".to_owned(), "path".to_owned()]);
                assert_eq!(issues[0].message, FIELD_NOT_ALLOWED);
            }
            other => panic!("expected validation, got {other:?}"),
        }
    }

    #[test]
    fn sql_fences_scope_in_canon_orders_outer_and_uses_utc_micro_precision() {
        let mut body = valid_body();
        body["where"] = json!({"op": "eq", "left": {"path": "environment"}, "right": {"literal": "prod"}});
        let plan = parse(&body).expect("env plan");
        body["page"] = json!({"after": encode_cursor(&plan.binding, json!("2024-01-01T12:00:00.123456Z"), "trace-a")});
        let plan = parse(&body).expect("cursor plan");
        let sql = build_sql(&plan);

        // canon selects the current root tenant-agnostically; scope fences the filtered set.
        assert!(sql.contains(r#"WHERE s."parentSpanId" IS NULL
    ORDER BY s."traceId""#));
        assert!(sql.contains(r#"FROM canon c
    WHERE ("organizationId" IS NULL OR "organizationId"='local') AND ("userId" IS NULL OR "userId"='local')
      AND c."endedAt" IS NOT NULL
      AND (c."startedAt" AT TIME ZONE 'UTC') >= $1::timestamptz"#));
        assert!(sql.contains("FROM page p\nORDER BY p.\"startedAt\" DESC, p.\"traceId\" ASC"));
        // wire timestamps are millisecond precision...
        assert!(sql.contains("'YYYY-MM-DD\"T\"HH24:MI:SS.MS\"Z\"'"));
        // ...while the opaque continuation carries full microsecond precision.
        assert!(sql.contains("'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"'"));
        assert!(sql.contains("AS \"_sortAt\""));
        assert!(sql.contains(r#"c."startedAt" AT TIME ZONE 'UTC') < $4::timestamptz"#));
        assert!(sql.contains(r#"c."startedAt" AT TIME ZONE 'UTC') = $4::timestamptz AND c."traceId" > $5"#));
    }

    #[test]
    fn base64url_round_trips_and_lenient_decode_ignores_junk() {
        let encoded = URL_SAFE_NO_PAD.encode(b"{\"version\":1}");
        assert_eq!(
            decode_base64url_lenient(&encoded).as_deref(),
            Some(b"{\"version\":1}".as_slice())
        );
        assert!(decode_base64url_lenient(&format!("!!{encoded}")).is_some());
    }

    // Synthetic read-side preview fixtures; no live DB/API/provider execution.
    #[test]
    fn stored_preview_is_trimmed_without_truncation() {
        let got = read_preview(Some(&json!("  hello world  ")), &Value::Null);
        assert_eq!(got, json!("hello world"));
        // The supplied branch does not cap length.
        let long = "x".repeat(150);
        let got = read_preview(Some(&json!(long.clone())), &Value::Null);
        assert_eq!(got, json!(long));
    }

    #[test]
    fn whitespace_only_stored_preview_is_null() {
        let got = read_preview(Some(&json!("   \t\n ")), &Value::Null);
        assert_eq!(got, Value::Null);
    }

    #[test]
    fn missing_preview_fills_from_string_payload_with_ellipsis() {
        let payload = json!("a".repeat(150));
        let got = read_preview(None, &payload);
        assert_eq!(got, json!(format!("{}…", "a".repeat(100))));
    }

    #[test]
    fn short_string_payload_preview_is_not_truncated() {
        let got = read_preview(None, &json!("short body"));
        assert_eq!(got, json!("short body"));
    }

    #[test]
    fn message_list_preview_uses_last_user_message() {
        let payload = json!({"messages": [
            {"role": "system", "content": "sys"},
            {"role": "user", "content": "first"},
            {"role": "user", "content": "  second  "}
        ]});
        let got = read_preview(None, &payload);
        assert_eq!(got, json!("second"));
    }

    #[test]
    fn message_list_falls_back_to_last_non_system_message() {
        let payload = json!({"messages": [
            {"role": "system", "content": "sys"},
            {"role": "assistant", "content": "assistant text"}
        ]});
        let got = read_preview(None, &payload);
        assert_eq!(got, json!("assistant text"));
    }

    #[test]
    fn object_text_field_preview_is_trimmed() {
        let got = read_preview(None, &json!({"text": "  body text  "}));
        assert_eq!(got, json!("body text"));
    }

    #[test]
    fn object_message_field_preview_used_when_text_absent() {
        let got = read_preview(None, &json!({"message": "msg body"}));
        assert_eq!(got, json!("msg body"));
    }

    #[test]
    fn signal_preview_is_labelled_by_tag() {
        let payload = json!({"__isCreatedSignal": true, "type": "tool", "tagName": "skill", "attributes": {"name": "search"}, "contents": "did thing"});
        let got = read_preview(None, &payload);
        assert_eq!(got, json!("Skill search: did thing"));
    }

    #[test]
    fn jsonb_payload_falls_back_to_compact_json() {
        let got = read_preview(None, &json!({"b": 1, "a": 2}));
        assert_eq!(got, json!("{\"b\":1,\"a\":2}"));
    }

    #[test]
    fn truncate_preview_cuts_before_high_surrogate() {
        // 99 ASCII chars then one astral char: UTF-16 index 99 is a high surrogate.
        let text = format!("{}😀", "a".repeat(99));
        let got = truncate_preview(&text, 100).expect("truncated");
        assert_eq!(got, format!("{}…", "a".repeat(99)));
    }

    #[test]
    fn truncate_preview_empty_after_trim_is_none() {
        assert_eq!(truncate_preview("   ", 100), None);
    }
}
