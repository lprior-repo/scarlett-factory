use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::{Value, json};
use sqlx::{PgPool, Row};

use super::factory_js_text::is_whitespace;
use super::{native_json, native_raw_json};
use super::observability_numeric_aggregate::STATEMENT_TIMEOUT_SQL;
use super::observability_traces::SCOPE;

const QUERY_DEADLINE: std::time::Duration = std::time::Duration::from_secs(5);
const MAX_SEARCH_LENGTH: usize = 256;
const MAX_PATH_BYTES: usize = 128;
const MAX_VALUE_BYTES: usize = 4096;
const DEFAULT_LIMIT: i64 = 25;
const DOMAIN_UNAVAILABLE: &str = "Observability storage domain is not available";

#[derive(Clone, Copy, Debug)]
pub struct DiscoveryCapabilities {
    pub discovery: bool,
    pub root_duration: bool,
    pub context_ids: bool,
    pub context_fields: bool,
    pub ttfc: bool,
    pub ttft: bool,
    pub root_span_fields: bool,
    pub root_entity_id: bool,
    pub outcome_fields: bool,
}

impl DiscoveryCapabilities {
    pub fn native() -> Self {
        Self {
            discovery: true,
            root_duration: true,
            context_ids: true,
            context_fields: true,
            ttfc: true,
            ttft: true,
            root_span_fields: true,
            root_entity_id: true,
            outcome_fields: true,
        }
    }

    fn context_field(&self, path: &str) -> bool {
        match path {
            "runId" | "sessionId" | "userId" | "organizationId" => self.context_ids,
            "requestId" | "serviceName" | "experimentId" => self.context_fields,
            _ => true,
        }
    }

    fn root_span_field(&self, path: &str) -> bool {
        match path {
            "name" | "spanType" => self.root_span_fields,
            "entityId" => self.root_entity_id,
            _ => true,
        }
    }
}

fn string_ops() -> Vec<&'static str> {
    vec!["eq", "ne", "in", "notIn", "exists", "notExists"]
}

fn ordered_ops() -> Vec<&'static str> {
    let mut ops = string_ops();
    ops.extend(["lt", "lte", "gt", "gte"]);
    ops
}

fn presence_ops() -> Vec<&'static str> {
    vec!["exists", "notExists"]
}

fn array_ops() -> Vec<&'static str> {
    vec!["includes", "notIncludes", "exists", "notExists"]
}

fn text_ops() -> Vec<&'static str> {
    let mut ops = string_ops();
    ops.extend(["matches", "notMatches"]);
    ops
}

#[derive(Clone, Copy, Debug)]
pub struct FieldDescriptor {
    pub path: &'static str,
    pub value_kind: &'static str,
    pub operators: &'static [&'static str],
    pub value_suggestions: bool,
}

const fn string_field(path: &'static str, value_suggestions: bool) -> FieldDescriptor {
    FieldDescriptor {
        path,
        value_kind: "string",
        operators: &["eq", "ne", "in", "notIn", "exists", "notExists"],
        value_suggestions,
    }
}

const fn ordered_field(path: &'static str, value_kind: &'static str) -> FieldDescriptor {
    FieldDescriptor {
        path,
        value_kind,
        operators: &[
            "eq", "ne", "in", "notIn", "exists", "notExists", "lt", "lte", "gt", "gte",
        ],
        value_suggestions: false,
    }
}

const fn presence_field(path: &'static str) -> FieldDescriptor {
    FieldDescriptor {
        path,
        value_kind: "presence",
        operators: &["exists", "notExists"],
        value_suggestions: false,
    }
}

const fn array_field(path: &'static str) -> FieldDescriptor {
    FieldDescriptor {
        path,
        value_kind: "array",
        operators: &["includes", "notIncludes", "exists", "notExists"],
        value_suggestions: true,
    }
}

const fn text_field(path: &'static str, value_suggestions: bool) -> FieldDescriptor {
    FieldDescriptor {
        path,
        value_kind: "string",
        operators: &[
            "eq", "ne", "in", "notIn", "exists", "notExists", "matches", "notMatches",
        ],
        value_suggestions,
    }
}

fn trace_fields() -> Vec<FieldDescriptor> {
    vec![
        string_field("traceId", false),
        string_field("threadId", false),
        string_field("resourceId", false),
        string_field("runId", false),
        string_field("sessionId", false),
        string_field("userId", false),
        string_field("organizationId", false),
        string_field("requestId", false),
        string_field("serviceName", false),
        string_field("experimentId", false),
        ordered_field("startedAt", "timestamp"),
        ordered_field("endedAt", "timestamp"),
        ordered_field("durationMs", "number"),
        ordered_field("ttfc", "number"),
        ordered_field("ttft", "number"),
        string_field("entityId", false),
        string_field("entityName", true),
        string_field("entityType", true),
        string_field("name", true),
        string_field("spanType", true),
        string_field("environment", true),
        string_field("status", true),
        string_field("outcome", true),
        string_field("stopReason", true),
        array_field("tags"),
    ]
}

fn span_fields() -> Vec<FieldDescriptor> {
    vec![
        text_field("name", true),
        string_field("spanType", true),
        string_field("model", true),
        string_field("provider", true),
        ordered_field("startedAt", "timestamp"),
        ordered_field("endedAt", "timestamp"),
        ordered_field("durationMs", "number"),
        ordered_field("ttfc", "number"),
        ordered_field("ttft", "number"),
        string_field("status", true),
        string_field("outcome", true),
        string_field("stopReason", true),
        presence_field("error"),
        string_field("entityType", true),
        string_field("entityId", false),
        string_field("entityName", true),
        string_field("entityVersionId", false),
        string_field("parentEntityVersionId", false),
        string_field("rootEntityVersionId", false),
        string_field("runId", false),
        string_field("sessionId", false),
        string_field("userId", false),
        string_field("organizationId", false),
        string_field("requestId", false),
        string_field("serviceName", false),
        string_field("experimentId", false),
    ]
}

fn score_fields() -> Vec<FieldDescriptor> {
    vec![
        string_field("scorerId", true),
        string_field("scorerVersion", true),
        string_field("scoreSource", true),
        ordered_field("score", "number"),
        ordered_field("timestamp", "timestamp"),
        presence_field("spanId"),
        string_field("entityVersionId", false),
        string_field("parentEntityVersionId", false),
        string_field("rootEntityVersionId", false),
    ]
}

fn feedback_fields() -> Vec<FieldDescriptor> {
    vec![
        string_field("feedbackType", true),
        string_field("feedbackSource", true),
        string_field("feedbackUserId", false),
        string_field("sourceId", false),
        string_field("entityVersionId", false),
        string_field("parentEntityVersionId", false),
        string_field("rootEntityVersionId", false),
        ordered_field("value", "stringOrNumber"),
        ordered_field("timestamp", "timestamp"),
        text_field("comment", false),
    ]
}

pub fn field_descriptors(predicate_scope: &str) -> Vec<FieldDescriptor> {
    match predicate_scope {
        "trace" => trace_fields(),
        "spans" => span_fields(),
        "scores" => score_fields(),
        "feedback" => feedback_fields(),
        _ => Vec::new(),
    }
}

fn js_trim(text: &str) -> &str {
    text.trim_matches(is_whitespace)
}

pub fn normalize_trace_query_path(path: &str) -> String {
    let trimmed = path.trim();
    let unwrapped = extract_template(trimmed).unwrap_or_else(|| path.to_owned());
    let normalized = unwrapped.trim().to_owned();
    if let Some(prefix_index) = normalized.find("metadata.") {
        if prefix_index == 0 {
            return format!("metadata.{}", &unwrapped[9..]);
        }
    }
    normalized
}

fn extract_template(trimmed: &str) -> Option<String> {
    let rest = rest_start(trimmed, "${")?;
    let inner_end = rest.find('}')?;
    let inner = &rest[..inner_end];
    if inner.is_empty() || inner.contains('}') {
        return None;
    }
    Some(inner.to_owned())
}

fn rest_start(text: &str, prefix: &str) -> Option<&str> {
    text.strip_prefix(prefix)
}

fn is_trace_query_metadata_path(path: &str) -> bool {
    if !path.starts_with("metadata.") {
        return false;
    }
    if path.len() > MAX_PATH_BYTES {
        return false;
    }
    let key = &path[9..];
    if key.is_empty() || key.contains('.') {
        return false;
    }
    true
}

fn is_trace_query_metadata_rule(path: &str) -> bool {
    path.starts_with("metadata.")
}

fn get_trace_query_field_rule(
    predicate_scope: &str,
    path: &str,
) -> Option<FieldDescriptor> {
    if predicate_scope == "trace" && is_trace_query_metadata_path(path) {
        return Some(FieldDescriptor {
            path: "",
            value_kind: "string",
            operators: &["eq", "ne", "in", "notIn", "exists", "notExists"],
            value_suggestions: true,
        });
    }
    field_descriptors(predicate_scope)
        .into_iter()
        .find(|field| field.path == path)
}

fn is_trace_query_value_suggestions_path(predicate_scope: &str, path: &str) -> bool {
    let normalized = normalize_trace_query_path(path);
    get_trace_query_field_rule(predicate_scope, &normalized)
        .map(|field| field.value_suggestions)
        .unwrap_or(false)
}

fn canonical_fields(
    predicate_scope: &str,
    search: Option<&str>,
    caps: &DiscoveryCapabilities,
) -> Vec<Value> {
    let normalized_search = search
        .map(|value| js_trim(value).to_lowercase())
        .filter(|value| !value.is_empty());
    field_descriptors(predicate_scope)
        .into_iter()
        .filter(|field| {
            if let Some(needle) = normalized_search.as_deref() {
                if !field.path.to_lowercase().contains(needle) {
                    return false;
                }
            }
            true
        })
        .filter(|field| {
            predicate_scope != "trace"
                || field.path != "durationMs"
                || caps.root_duration
        })
        .filter(|field| caps.context_field(field.path))
        .filter(|field| field.path != "timeToFirstChunkMs" || caps.ttfc)
        .filter(|field| field.path != "timeToFirstTokenMs" || caps.ttft)
        .filter(|field| {
            predicate_scope != "trace" || caps.root_span_field(field.path)
        })
        .filter(|field| {
            !is_outcome_field(field.path) || caps.outcome_fields
        })
        .map(|field| {
            json!({
                "path": field.path,
                "valueKind": field.value_kind,
                "operators": field.operators,
                "valueSuggestions": field.value_suggestions,
            })
        })
        .collect()
}

fn is_outcome_field(path: &str) -> bool {
    matches!(path, "outcome" | "stopReason")
}
#[derive(Clone, Debug)]
pub struct Plan {
    pub from_iso: String,
    pub to_iso: String,
    pub predicate_scope: String,
    pub path: Option<String>,
    pub search: Option<String>,
    pub limit: i64,
}

#[derive(Clone, Debug)]
pub struct ValidationIssue {
    pub code: &'static str,
    pub path: Vec<Value>,
    pub message: String,
}

fn type_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(number) => {
            if number.is_i64() || number.is_u64() {
                "number"
            } else {
                "number"
            }
        }
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

fn received(value: &Value) -> &'static str {
    type_name(value)
}

fn unrecognized_keys_message(keys: &[String]) -> String {
    if keys.len() == 1 {
        format!("Unrecognized key: \"{}\"", keys[0])
    } else {
        format!("Unrecognized keys: {}", keys.iter().map(|key| format!("\"{}\"", key)).collect::<Vec<_>>().join(", "))
    }
}

fn check_unrecognized_keys<F>(obj: &serde_json::Map<String, Value>, allowed: &[&str], report: F)
where
    F: FnOnce(Vec<String>),
{
    let extra: Vec<String> = obj
        .keys()
        .filter(|key| !allowed.contains(&key.as_str()))
        .cloned()
        .collect();
    if !extra.is_empty() {
        report(extra);
    }
}

fn validate_time_range(obj: &serde_json::Map<String, Value>, issues: &mut Vec<ValidationIssue>) -> Option<(String, String)> {
    let value = match obj.get("timeRange") {
        Some(value) => value,
        None => {
            issues.push(ValidationIssue {
                code: "invalid_request",
                path: vec![json!("timeRange")],
                message: "Invalid input: expected object, received undefined".to_owned(),
            });
            return None;
        }
    };
    let range = match value {
        Value::Object(range) => range,
        other => {
            issues.push(ValidationIssue {
                code: "invalid_request",
                path: vec![json!("timeRange")],
                message: format!("Invalid input: expected object, received {}", received(other)),
            });
            return None;
        }
    };
    let mut from_iso: Option<String> = None;
    let mut to_iso: Option<String> = None;
    for key in ["from", "to"] {
        let field = match range.get(key) {
            Some(field) => field,
            None => {
                issues.push(ValidationIssue {
                    code: "invalid_request",
                    path: vec![json!("timeRange"), json!(key)],
                    message: "Invalid input: expected string, received undefined".to_owned(),
                });
                continue;
            }
        };
        let text = match field {
            Value::String(text) => text.as_str(),
            other => {
                issues.push(ValidationIssue {
                    code: "invalid_request",
                    path: vec![json!("timeRange"), json!(key)],
                    message: format!("Invalid input: expected string, received {}", received(other)),
                });
                continue;
            }
        };
        match DateTime::parse_from_rfc3339(text) {
            Ok(parsed) => {
                let iso = parsed.with_timezone(&Utc).to_rfc3339_opts(SecondsFormat::Millis, true);
                if key == "from" {
                    from_iso = Some(iso);
                } else {
                    to_iso = Some(iso);
                }
            }
            Err(_) => {
                issues.push(ValidationIssue {
                    code: "invalid_request",
                    path: vec![json!("timeRange"), json!(key)],
                    message: "Invalid ISO datetime".to_owned(),
                });
            }
        }
    }
    if let (Some(from), Some(to)) = (from_iso.as_deref(), to_iso.as_deref()) {
        if let (Ok(from_parsed), Ok(to_parsed)) = (
            DateTime::parse_from_rfc3339(from),
            DateTime::parse_from_rfc3339(to),
        ) {
            if from_parsed >= to_parsed {
                issues.push(ValidationIssue {
                    code: "invalid_request",
                    path: vec![json!("timeRange")],
                    message: "`from` must be earlier than `to`".to_owned(),
                });
            }
        }
    }
    check_unrecognized_keys(range, &["from", "to"], |keys| {
        issues.push(ValidationIssue {
            code: "invalid_request",
            path: vec![json!("timeRange")],
            message: unrecognized_keys_message(&keys),
        });
    });
    match (from_iso, to_iso) {
        (Some(from), Some(to)) => Some((from, to)),
        _ => None,
    }
}

fn validate_predicate_scope(obj: &serde_json::Map<String, Value>, issues: &mut Vec<ValidationIssue>) -> Option<String> {
    let value = match obj.get("predicateScope") {
        Some(value) => value,
        None => {
            issues.push(ValidationIssue {
                code: "invalid_request",
                path: vec![json!("predicateScope")],
                message: "Invalid option: expected one of \"trace\"|\"spans\"|\"scores\"|\"feedback\"".to_owned(),
            });
            return None;
        }
    };
    match value {
        Value::String(text) if matches!(text.as_str(), "trace" | "spans" | "scores" | "feedback") => {
            Some(text.clone())
        }
        _ => {
            issues.push(ValidationIssue {
                code: "invalid_request",
                path: vec![json!("predicateScope")],
                message: "Invalid option: expected one of \"trace\"|\"spans\"|\"scores\"|\"feedback\"".to_owned(),
            });
            None
        }
    }
}

fn validate_search(obj: &serde_json::Map<String, Value>, issues: &mut Vec<ValidationIssue>) -> Option<String> {
    let value = match obj.get("search") {
        Some(value) => value,
        None => return None,
    };
    match value {
        Value::String(text) => {
            if text.chars().count() > MAX_SEARCH_LENGTH {
                issues.push(ValidationIssue {
                    code: "invalid_request",
                    path: vec![json!("search")],
                    message: format!("Too big: expected string to have <=256 characters"),
                });
                None
            } else {
                Some(text.clone())
            }
        }
        other => {
            issues.push(ValidationIssue {
                code: "invalid_request",
                path: vec![json!("search")],
                message: format!("Invalid input: expected string, received {}", received(other)),
            });
            None
        }
    }
}

fn validate_limit(obj: &serde_json::Map<String, Value>, issues: &mut Vec<ValidationIssue>) -> i64 {
    let value = match obj.get("limit") {
        Some(value) => value,
        None => return DEFAULT_LIMIT,
    };
    match value {
        Value::Number(number) => {
            if !number.is_i64() && !number.is_u64() {
                issues.push(ValidationIssue {
                    code: "invalid_request",
                    path: vec![json!("limit")],
                    message: "Invalid input: expected int, received number".to_owned(),
                });
                return DEFAULT_LIMIT;
            }
            let as_i64 = number.as_i64().unwrap_or(i64::MAX);
            if as_i64 < 1 {
                issues.push(ValidationIssue {
                    code: "invalid_request",
                    path: vec![json!("limit")],
                    message: "Too small: expected number to be >=1".to_owned(),
                });
                return DEFAULT_LIMIT;
            }
            if as_i64 > 100 {
                issues.push(ValidationIssue {
                    code: "invalid_request",
                    path: vec![json!("limit")],
                    message: "Too big: expected number to be <=100".to_owned(),
                });
                return DEFAULT_LIMIT;
            }
            as_i64
        }
        other => {
            issues.push(ValidationIssue {
                code: "invalid_request",
                path: vec![json!("limit")],
                message: format!("Invalid input: expected number, received {}", received(other)),
            });
            DEFAULT_LIMIT
        }
    }
}

fn validate_path(
    obj: &serde_json::Map<String, Value>,
    predicate_scope: Option<&str>,
    issues: &mut Vec<ValidationIssue>,
) -> Option<String> {
    let value = match obj.get("path") {
        Some(value) => value,
        None => return None,
    };
    let text = match value {
        Value::String(text) => text.as_str(),
        other => {
            issues.push(ValidationIssue {
                code: "invalid_request",
                path: vec![json!("path")],
                message: format!("Invalid input: expected string, received {}", received(other)),
            });
            return None;
        }
    };
    if text.is_empty() {
        issues.push(ValidationIssue {
            code: "invalid_request",
            path: vec![json!("path")],
            message: "Too small: expected string to have >=1 characters".to_owned(),
        });
        return None;
    }
    if text.len() > MAX_PATH_BYTES {
        issues.push(ValidationIssue {
            code: "invalid_request",
            path: vec![json!("path")],
            message: "Predicate path is too large".to_owned(),
        });
        return None;
    }
    if let Some(scope) = predicate_scope {
        if !is_trace_query_value_suggestions_path(scope, text) {
            issues.push(ValidationIssue {
                code: "invalid_request",
                path: vec![json!("path")],
                message: "Value suggestions are not available for this path".to_owned(),
            });
            return None;
        }
    }
    Some(text.to_owned())
}

pub fn validate(parsed: Option<Value>, is_values: bool) -> Result<Plan, Vec<ValidationIssue>> {
    let mut issues: Vec<ValidationIssue> = Vec::new();
    let input = match parsed {
        Some(value) => value,
        None => {
            return Err(vec![ValidationIssue {
                code: "invalid_request",
                path: vec![],
                message: "Invalid input: expected object, received undefined".to_owned(),
            }]);
        }
    };
    let obj = match input {
        Value::Object(obj) => obj,
        other => {
            return Err(vec![ValidationIssue {
                code: "invalid_request",
                path: vec![],
                message: format!("Invalid input: expected object, received {}", received(other)),
            }]);
        }
    };
    let time_range = validate_time_range(&obj, &mut issues);
    let predicate_scope = validate_predicate_scope(&obj, &mut issues);
    let search = validate_search(&obj, &mut issues);
    let limit = validate_limit(&obj, &mut issues);
    let path = if is_values {
        validate_path(&obj, predicate_scope.as_deref(), &mut issues)
    } else {
        None
    };
    let allowed: &[&str] = if is_values {
        &["timeRange", "predicateScope", "search", "limit", "path"]
    } else {
        &["timeRange", "predicateScope", "search", "limit"]
    };
    check_unrecognized_keys(&obj, allowed, |keys| {
        issues.push(ValidationIssue {
            code: "invalid_request",
            path: vec![],
            message: unrecognized_keys_message(&keys),
        });
    });
    if !issues.is_empty() {
        return Err(issues);
    }
    let (from_iso, to_iso) = time_range.unwrap();
    let predicate_scope = predicate_scope.unwrap();
    Ok(Plan {
        from_iso,
        to_iso,
        predicate_scope,
        path,
        search,
        limit,
    })
}

fn root_scope_cte() -> String {
    format!(
        "root_scope AS MATERIALIZED (SELECT * FROM public.mastra_ai_spans c WHERE c.\"parentSpanId\" IS NULL AND {SCOPE} AND c.\"endedAt\" IS NOT NULL AND c.\"startedAt\" >= ($1::timestamptz AT TIME ZONE 'UTC') AND c.\"startedAt\" < ($2::timestamptz AT TIME ZONE 'UTC') AND c.\"spanId\" = (SELECT root.\"spanId\" FROM public.mastra_ai_spans root LEFT JOIN LATERAL (SELECT event.cursor_id FROM public.scarlett_span_changes event WHERE event.trace_id=root.\"traceId\" AND event.span_id=root.\"spanId\" ORDER BY event.cursor_id DESC LIMIT 1) marker ON true WHERE root.\"traceId\"=c.\"traceId\" AND root.\"parentSpanId\" IS NULL ORDER BY marker.cursor_id DESC NULLS LAST, root.\"spanId\" LIMIT 1))"
    )
}

fn current_spans_cte() -> String {
    format!(
        "current_spans AS (SELECT s.* FROM public.mastra_ai_spans s WHERE s.\"traceId\" IS NOT NULL AND s.\"traceId\" IN (SELECT \"traceId\" FROM root_scope) AND {SCOPE})"
    )
}

fn current_events_cte(kind: &str) -> String {
    format!(
        "current_{kind} AS (SELECT s.payload FROM scarlett_observability_events s WHERE s.kind='{kind}' AND s.payload->>'traceId' IS NOT NULL AND s.payload->>'traceId' IN (SELECT \"traceId\" FROM root_scope) AND COALESCE(s.payload->>'organizationId','local')='local' AND COALESCE(s.payload->>'userId','local')='local')"
    )
}

pub fn observed_fields_sql(plan: &Plan) -> String {
    let has_search = plan.search.is_some();
    let limit_placeholder = if has_search { 4 } else { 3 };
    let search_clause = if has_search {
        " AND strpos(lower('metadata.'||entry.key),lower($3))>0".to_owned()
    } else {
        String::new()
    };
    format!(
        "WITH {root} SELECT 'metadata.' || entry.key AS path, count(*)::bigint AS occurrences FROM root_scope r CROSS JOIN LATERAL jsonb_each(CASE WHEN jsonb_typeof(r.\"metadata\")='object' THEN r.\"metadata\" ELSE '{{}}'::jsonb END) entry WHERE jsonb_typeof(entry.value)='string' AND btrim(entry.value #>> '{{}}')<>'' AND entry.key<>'' AND strpos(entry.key,'.')=0 AND octet_length('metadata.'||entry.key)<={max} AND octet_length(entry.value #>> '{{}}')<={maxv}{search} GROUP BY entry.key ORDER BY occurrences DESC, ('metadata.'||entry.key) COLLATE \"C\" ASC LIMIT ${limit}",
        root = root_scope_cte(),
        max = MAX_PATH_BYTES,
        maxv = MAX_VALUE_BYTES,
        search = search_clause,
        limit = limit_placeholder,
    )
}

fn value_expr(scope: &str, path: &str) -> Option<String> {
    match (scope, path) {
        ("trace", "entityName") => Some("r.\"entityName\"".to_owned()),
        ("trace", "entityType") => Some("r.\"entityType\"".to_owned()),
        ("trace", "name") => Some("r.\"name\"".to_owned()),
        ("trace", "spanType") => Some("r.\"spanType\"".to_owned()),
        ("trace", "environment") => Some("r.\"environment\"".to_owned()),
        ("trace", "outcome") => Some("r.\"outcome\"".to_owned()),
        ("trace", "stopReason") => Some("r.\"stopReason\"".to_owned()),
        ("trace", "status") => Some("CASE WHEN r.\"error\" IS NOT NULL THEN 'error' ELSE 'success' END".to_owned()),
        ("spans", "name") => Some("s.\"name\"".to_owned()),
        ("spans", "spanType") => Some("s.\"spanType\"".to_owned()),
        ("spans", "model") => Some("s.\"model\"".to_owned()),
        ("spans", "provider") => Some("s.\"provider\"".to_owned()),
        ("spans", "outcome") => Some("s.\"outcome\"".to_owned()),
        ("spans", "stopReason") => Some("s.\"stopReason\"".to_owned()),
        ("spans", "entityType") => Some("s.\"entityType\"".to_owned()),
        ("spans", "entityName") => Some("s.\"entityName\"".to_owned()),
        ("spans", "status") => Some("CASE WHEN s.\"error\" IS NOT NULL THEN 'error' ELSE 'success' END".to_owned()),
        ("scores", "scorerId") => Some("s.payload->>'scorerId'".to_owned()),
        ("scores", "scorerVersion") => Some("s.payload->>'scorerVersion'".to_owned()),
        ("scores", "scoreSource") => Some("s.payload->>'scoreSource'".to_owned()),
        ("feedback", "feedbackType") => Some("s.payload->>'feedbackType'".to_owned()),
        ("feedback", "feedbackSource") => Some("s.payload->>'feedbackSource'".to_owned()),
        _ => None,
    }
}

struct ValuesSql {
    sql: String,
    metadata_key: Option<String>,
}

pub fn values_sql(plan: &Plan) -> ValuesSql {
    let scope = plan.predicate_scope.as_str();
    let path = plan.path.as_deref().unwrap_or("");
    let has_search = plan.search.is_some();
    let mut ctes: Vec<String> = vec![root_scope_cte()];
    let source: String;
    let mut metadata_key: Option<String> = None;
    let mut limit_offset = 0usize;
    if scope == "trace" {
        source = "root_scope r".to_owned();
    } else {
        match scope {
            "spans" => {
                ctes.push(current_spans_cte());
                source = "current_spans s".to_owned();
            }
            "scores" => {
                ctes.push(current_events_cte("scores"));
                source = "current_scores s".to_owned();
            }
            "feedback" => {
                ctes.push(current_events_cte("feedback"));
                source = "current_feedback s".to_owned();
            }
            _ => source = "root_scope r".to_owned(),
        }
    }
    let extracted: String = if scope == "trace" && path == "tags" {
        "extracted AS (SELECT value FROM (SELECT DISTINCT r.\"traceId\", jsonb_array_elements_text(r.\"tags\") AS value FROM root_scope r WHERE jsonb_typeof(r.\"tags\")='array') t)".to_owned()
    } else if scope == "trace" && path.starts_with("metadata.") {
        metadata_key = Some(path[9..].to_owned());
        limit_offset = 1;
        "extracted AS (SELECT COALESCE(CASE WHEN jsonb_typeof(r.\"metadata\"->>$3)='string' THEN NULLIF(btrim(r.\"metadata\"->>$3),'') END)::text AS value FROM root_scope r)".to_owned()
    } else if let Some(expr) = value_expr(scope, path) {
        format!("extracted AS (SELECT {expr}::text AS value FROM {source})")
    } else {
        "extracted AS (SELECT NULL::text AS value FROM root_scope r WHERE false)".to_owned()
    };
    let mut placeholder = 3usize + limit_offset;
    let search_clause = if has_search {
        let clause = format!(" AND strpos(lower(value),lower(${placeholder}))>0");
        placeholder += 1;
        clause
    } else {
        String::new()
    };
    let limit_placeholder = placeholder;
    let sql = format!(
        "WITH {ctes}, {extracted} SELECT value, count(*)::bigint AS count FROM extracted WHERE value IS NOT NULL AND octet_length(value)<={maxv}{search} GROUP BY value ORDER BY count DESC, value COLLATE \"C\" ASC LIMIT ${limit}",
        ctes = ctes.join(", "),
        extracted = extracted,
        maxv = MAX_VALUE_BYTES,
        search = search_clause,
        limit = limit_placeholder,
    );
    ValuesSql { sql, metadata_key }
}

fn is_statement_timeout(err: &sqlx::Error) -> bool {
    if let sqlx::Error::Database(db) = err {
        if db.code().as_deref() == Some("57014") {
            return true;
        }
        let message = db.message();
        return message.contains("statement timeout");
    }
    false
}

fn is_resource_limit(err: &sqlx::Error) -> bool {
    if let sqlx::Error::Database(db) = err {
        return matches!(db.code().as_deref(), Some("53200") | Some("53400"));
    }
    false
}

fn timeout_payload() -> Value {
    json!({
        "code": "TRACE_QUERY_EXECUTION_TIMEOUT",
        "message": "The query exceeded its execution timeout",
    })
}

fn resource_limit_payload() -> Value {
    json!({
        "code": "TRACE_QUERY_RESOURCE_LIMIT",
        "message": "The query exceeded its resource limits",
    })
}

enum QueryError {
    Timeout,
    ResourceLimit,
    Other(String),
}

async fn run_query(pool: &PgPool, sql: &str, binds: &[String], limit_plus_one: i64) -> Result<Value, QueryError> {
    let result = tokio::time::timeout(QUERY_DEADLINE, execute_query(pool, sql, binds, limit_plus_one)).await;
    match result {
        Ok(inner) => inner,
        Err(_) => Err(QueryError::Timeout),
    }
}

async fn execute_query(pool: &PgPool, sql: &str, binds: &[String], limit_plus_one: i64) -> Result<Value, QueryError> {
    let mut connection = pool.acquire().await.map_err(|e| QueryError::Other(e.to_string()))?;
    let mut transaction = connection.begin_with("BEGIN READ ONLY").await.map_err(|e| QueryError::Other(e.to_string()))?;
    sqlx::query(STATEMENT_TIMEOUT_SQL)
        .execute(&mut *transaction)
        .await
        .map_err(|e| QueryError::Other(e.to_string()))?;
    let mut query = sqlx::query(sql);
    for bind in binds {
        query = query.bind(bind.as_str());
    }
    query = query.bind(limit_plus_one);
    let rows = query.fetch_all(&mut *transaction).await.map_err(|e| {
        if is_statement_timeout(&e) {
            QueryError::Timeout
        } else if is_resource_limit(&e) {
            QueryError::ResourceLimit
        } else {
            QueryError::Other(e.to_string())
        }
    })?;
    let _ = sqlx::query("ROLLBACK").execute(&mut *transaction).await;
    let mut out = Vec::new();
    for row in rows.iter() {
        let columns = row.columns();
        let mut record = serde_json::Map::new();
        for (index, column) in columns.iter().enumerate() {
            let name = column.name();
            let value: Option<String> = row.try_get(index).ok();
            record.insert(name.to_owned(), value.map(Value::String).unwrap_or(Value::Null));
        }
        out.push(Value::Object(record));
    }
    Ok(Value::Array(out))
}

fn fields_response(canonical: Vec<Value>, observed: Vec<Value>, truncated: bool) -> Value {
    json!({
        "canonicalFields": canonical,
        "observedFields": observed,
        "observedFieldsTruncated": truncated,
    })
}

fn values_response(values: Vec<Value>, truncated: bool) -> Value {
    json!({
        "values": values,
        "valuesTruncated": truncated,
    })
}

fn validation_response(issues: Vec<ValidationIssue>) -> Value {
    json!({
        "code": "TRACE_QUERY_INVALID",
        "message": "The trace query is invalid",
        "issues": issues
            .into_iter()
            .map(|issue| json!({
                "code": issue.code,
                "path": issue.path,
                "message": issue.message,
            }))
            .collect::<Vec<_>>(),
    })
}

fn error_response(code: &str, message: &str) -> Value {
    json!({
        "code": code,
        "message": message,
    })
}

pub async fn handle(
    pool: &PgPool,
    headers: &HeaderMap,
    is_values: bool,
    parsed: Option<Value>,
    caps: &DiscoveryCapabilities,
    local: bool,
) -> Response {
    let plan = match validate(parsed, is_values) {
        Ok(plan) => plan,
        Err(issues) => {
            return native_json(StatusCode::UNPROCESSABLE_ENTITY, validation_response(issues), headers);
        }
    };
    if !local {
        return native_json(StatusCode::SERVICE_UNAVAILABLE, error_response("SERVICE_UNAVAILABLE", DOMAIN_UNAVAILABLE), headers);
    }
    if !caps.discovery {
        return native_json(
            StatusCode::NOT_IMPLEMENTED,
            error_response("TRACE_QUERY_DISCOVERY_UNSUPPORTED", "Trace query discovery is not supported by the configured observability store"),
            headers,
        );
    }
    if is_values {
        let path = plan.path.as_deref().unwrap_or("");
        if plan.predicate_scope == "trace" && !caps.root_span_field(path) {
            return native_json(
                StatusCode::UNPROCESSABLE_ENTITY,
                json!({
                    "code": "TRACE_QUERY_INVALID",
                    "message": "The trace query is invalid",
                    "issues": [{
                        "code": "field_not_allowed",
                        "path": [json!("path")],
                        "message": format!("Root span {path} requires an updated storage adapter with trace-query root span field support."),
                    }],
                }),
                headers,
            );
        }
        if matches!(path, "outcome" | "stopReason") && !caps.outcome_fields {
            return native_json(
                StatusCode::NOT_IMPLEMENTED,
                error_response("TRACE_QUERY_OUTCOME_UNSUPPORTED", "Outcome and stop reason trace fields are not supported by the configured observability store"),
                headers,
            );
        }
    }
    if is_values {
        let built = values_sql(&plan);
        let mut binds: Vec<String> = vec![plan.from_iso.clone(), plan.to_iso.clone()];
        if let Some(key) = built.metadata_key.as_ref() {
            binds.push(key.clone());
        }
        if let Some(search) = plan.search.as_ref() {
            binds.push(search.clone());
        }
        match run_query(pool, &built.sql, &binds, plan.limit + 1).await {
            Ok(rows) => {
                let truncated = rows.len() as i64 > plan.limit;
                let values: Vec<Value> = rows
                    .iter()
                    .take(plan.limit as usize)
                    .map(|row| {
                        json!({
                            "value": row.get("value").cloned().unwrap_or(Value::Null),
                            "count": row.get("count").cloned().unwrap_or(Value::Null),
                        })
                    })
                    .collect();
                let payload = values_response(values, truncated);
                let mut body = String::new();
                mastra_contracts::js_json::write_js_value(&payload, &mut body);
                return native_raw_json(StatusCode::OK, body, headers);
            }
            Err(QueryError::Timeout) => {
                return native_json(StatusCode::GATEWAY_TIMEOUT, timeout_payload(), headers);
            }
            Err(QueryError::ResourceLimit) => {
                return native_json(StatusCode::SERVICE_UNAVAILABLE, resource_limit_payload(), headers);
            }
            Err(QueryError::Other(message)) => {
                return native_json(StatusCode::INTERNAL_SERVER_ERROR, error_response("TRACE_QUERY_EXECUTION_FAILED", &message), headers);
            }
        }
    }
    let sql = observed_fields_sql(&plan);
    let mut binds: Vec<String> = vec![plan.from_iso.clone(), plan.to_iso.clone()];
    if let Some(search) = plan.search.as_ref() {
        binds.push(search.clone());
    }
    let observed_rows = match run_query(pool, &sql, &binds, plan.limit + 1).await {
        Ok(rows) => rows,
        Err(QueryError::Timeout) => {
            return native_json(StatusCode::GATEWAY_TIMEOUT, timeout_payload(), headers);
        }
        Err(QueryError::ResourceLimit) => {
            return native_json(StatusCode::SERVICE_UNAVAILABLE, resource_limit_payload(), headers);
        }
        Err(QueryError::Other(message)) => {
            return native_json(StatusCode::INTERNAL_SERVER_ERROR, error_response("TRACE_QUERY_EXECUTION_FAILED", &message), headers);
        }
    };
    let canonical = canonical_fields(&plan.predicate_scope, plan.search.as_deref(), caps);
    let observed: Vec<Value> = if plan.predicate_scope == "trace" {
        let truncated = observed_rows.len() as i64 > plan.limit;
        observed_rows
            .iter()
            .take(plan.limit as usize)
            .map(|row| {
                json!({
                    "path": row.get("path").cloned().unwrap_or(Value::Null),
                    "valueKind": "string",
                    "operators": string_ops(),
                    "valueSuggestions": true,
                    "occurrences": row.get("occurrences").cloned().unwrap_or(Value::Null),
                })
            })
            .collect()
    } else {
        Vec::new()
    };
    let truncated = plan.predicate_scope == "trace" && observed_rows.len() as i64 > plan.limit;
    let payload = fields_response(canonical, observed, truncated);
    let mut body = String::new();
    mastra_contracts::js_json::write_js_value(&payload, &mut body);
    native_raw_json(StatusCode::OK, body, headers)
}
