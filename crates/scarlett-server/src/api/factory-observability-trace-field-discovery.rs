#[cfg(test)]
#[path = "factory-observability-trace-field-discovery-tests.rs"]
mod tests;

use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use scarlett_runtime::js_date::parse_js_date;
use serde_json::{Value, json};
use sqlx::{Connection, PgPool, Row};
use tokio::sync::Semaphore;

use super::factory_js_text::is_whitespace;
use super::observability_numeric_aggregate::{STATEMENT_TIMEOUT_SQL, json_type_name};
use super::observability_scope::ObservabilityScope;
use super::observability_trace_query::normalize_path;
use super::observability_traces::completed_current_roots_where;

const DOMAIN_UNAVAILABLE: &str = "Observability storage domain is not available";
const QUERY_DEADLINE: std::time::Duration = std::time::Duration::from_secs(5);
const SEARCH_MAX_CHARS: usize = 256;
const PATH_MAX_BYTES: usize = 128;
const VALUE_MAX_BYTES: usize = 4096;
const LIMIT_DEFAULT: i64 = 25;
const LIMIT_MIN: i64 = 1;
const LIMIT_MAX: i64 = 100;

static ADMISSION: &Semaphore = &super::observability_analytics::OBSERVABILITY_ADMISSION;

#[derive(Debug, PartialEq)]
struct Issue {
    path: Vec<Value>,
    message: String,
}

fn issue(path: Vec<Value>, message: String) -> Issue {
    Issue { path, message }
}

fn unrecognized_message(keys: &[String]) -> String {
    if keys.len() == 1 {
        format!("Unrecognized key: \"{}\"", keys[0])
    } else {
        format!(
            "Unrecognized keys: {}",
            keys.iter()
                .map(|key| format!("\"{key}\""))
                .collect::<Vec<_>>()
                .join(", ")
        )
    }
}

fn received_name(value: Option<&Value>) -> String {
    match value {
        None => "undefined".to_string(),
        Some(value) => json_type_name(value).to_string(),
    }
}

fn js_trim(value: &str) -> String {
    value.trim_matches(is_whitespace).to_string()
}

fn strict_datetime(value: &str) -> Option<i64> {
    let bytes = value.as_bytes();
    if bytes.get(10) != Some(&b'T')
        || bytes.get(16) != Some(&b':')
        || !bytes.get(..4)?.iter().all(u8::is_ascii_digit)
        || !bytes.get(17..19)?.iter().all(u8::is_ascii_digit)
        || bytes.get(17..19)? == b"60"
        || !(value.ends_with('Z')
            || matches!(bytes.get(bytes.len().checked_sub(6)?), Some(b'+' | b'-')))
        || value
            .bytes()
            .any(|byte| byte.is_ascii_whitespace() || byte == b',')
    {
        return None;
    }
    Some(DateTime::parse_from_rfc3339(value).ok()?.timestamp_millis())
}

fn parse_bound(
    root: &serde_json::Map<String, Value>,
    key: &str,
    issues: &mut Vec<Issue>,
) -> Option<DateTime<Utc>> {
    let value = match root.get(key) {
        Some(Value::String(text)) => text,
        other => {
            issues.push(issue(
                vec![Value::String("timeRange".into()), Value::String(key.into())],
                format!(
                    "Invalid input: expected string, received {}",
                    received_name(other)
                ),
            ));
            return None;
        }
    };
    let instant = strict_datetime(value).and_then(DateTime::from_timestamp_millis);
    if instant.is_none() {
        issues.push(issue(
            vec![Value::String("timeRange".into()), Value::String(key.into())],
            "Invalid ISO datetime".into(),
        ));
    }
    instant
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Scope {
    Trace,
    Spans,
    Scores,
    Feedback,
}

struct Plan {
    scope: Scope,
    search: Option<String>,
    limit: i64,
    path: Option<String>,
    from_iso: DateTime<Utc>,
    to_iso: DateTime<Utc>,
    metadata_key: Option<String>,
}

fn validate_discovery(parsed: Option<&Value>, values_route: bool) -> Result<Plan, Vec<Issue>> {
    let root = match parsed {
        None => {
            return Err(vec![issue(
                vec![],
                "Invalid input: expected object, received undefined".to_string(),
            )]);
        }
        Some(Value::Object(root)) => root,
        Some(other) => {
            return Err(vec![issue(
                vec![],
                format!(
                    "Invalid input: expected object, received {}",
                    json_type_name(other)
                ),
            )]);
        }
    };
    let mut issues: Vec<Issue> = Vec::new();
    let mut from_iso = None;
    let mut to_iso = None;
    match root.get("timeRange") {
        None => issues.push(issue(
            vec![Value::String("timeRange".into())],
            "Invalid input: expected object, received undefined".to_string(),
        )),
        Some(Value::Object(time_range)) => {
            let raw_from = time_range.get("from");
            let raw_to = time_range.get("to");
            from_iso = parse_bound(time_range, "from", &mut issues);
            to_iso = parse_bound(time_range, "to", &mut issues);
            let mut unknown: Vec<String> = Vec::new();
            for key in time_range.keys() {
                if key != "from" && key != "to" {
                    unknown.push(key.clone());
                }
            }
            if !unknown.is_empty() {
                issues.push(issue(
                    vec![Value::String("timeRange".into())],
                    unrecognized_message(&unknown),
                ));
            }
            if let (Some(from_text), Some(to_text)) = (
                raw_from.and_then(Value::as_str),
                raw_to.and_then(Value::as_str),
            ) && let (Some(from_instant), Some(to_instant)) =
                (parse_js_date(from_text), parse_js_date(to_text))
                && from_instant >= to_instant
            {
                issues.push(issue(
                    vec![Value::String("timeRange".into())],
                    "`from` must be earlier than `to`".into(),
                ));
            }
        }
        Some(other) => issues.push(issue(
            vec![Value::String("timeRange".into())],
            format!(
                "Invalid input: expected object, received {}",
                json_type_name(other)
            ),
        )),
    }
    let scope = match root.get("predicateScope") {
        Some(Value::String(text)) => {
            match text.as_str() {
                "trace" => Scope::Trace,
                "spans" => Scope::Spans,
                "scores" => Scope::Scores,
                "feedback" => Scope::Feedback,
                _ => {
                    issues.push(issue(vec![Value::String("predicateScope".into())], "Invalid option: expected one of \"trace\"|\"spans\"|\"scores\"|\"feedback\"".into()));
                    Scope::Trace
                }
            }
        }
        other => {
            issues.push(issue(
                vec![Value::String("predicateScope".into())],
                "Invalid option: expected one of \"trace\"|\"spans\"|\"scores\"|\"feedback\""
                    .to_string(),
            ));
            let _ = other;
            Scope::Trace
        }
    };
    let can_refine = !issues.iter().any(|issue| {
        issue.message.starts_with("Invalid input") || issue.message.starts_with("Invalid option")
    });
    let mut normalized_path: Option<String> = None;
    if values_route {
        match root.get("path") {
            Some(Value::String(text)) => {
                if text.is_empty() {
                    issues.push(issue(
                        vec![Value::String("path".into())],
                        "Too small: expected string to have >=1 characters".into(),
                    ));
                } else if text.len() > PATH_MAX_BYTES {
                    issues.push(issue(
                        vec![Value::String("path".into())],
                        "Predicate path is too large".into(),
                    ));
                }
                normalized_path = Some(normalize_path(text));
            }
            other => {
                issues.push(issue(
                    vec![Value::String("path".into())],
                    format!(
                        "Invalid input: expected string, received {}",
                        received_name(other)
                    ),
                ));
            }
        }
    }
    let search = match root.get("search") {
        None => None,
        Some(Value::String(text)) => {
            let trimmed = js_trim(text);
            if trimmed.chars().count() > SEARCH_MAX_CHARS {
                issues.push(issue(
                    vec![Value::String("search".into())],
                    "Too big: expected string to have <=256 characters".into(),
                ));
            }
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed)
            }
        }
        other => {
            issues.push(issue(
                vec![Value::String("search".into())],
                format!(
                    "Invalid input: expected string, received {}",
                    received_name(other)
                ),
            ));
            None
        }
    };
    let limit = match root.get("limit") {
        None => LIMIT_DEFAULT,
        Some(Value::Number(number)) => match number.as_i64().or_else(|| {
            let value = number.as_f64()?;
            (value.fract() == 0.0 && value.abs() <= 9_007_199_254_740_991.0).then_some(value as i64)
        }) {
            Some(value) => {
                if value < LIMIT_MIN {
                    issues.push(issue(
                        vec![Value::String("limit".into())],
                        "Too small: expected number to be >=1".into(),
                    ));
                } else if value > LIMIT_MAX {
                    issues.push(issue(
                        vec![Value::String("limit".into())],
                        "Too big: expected number to be <=100".into(),
                    ));
                }
                value
            }
            None => {
                issues.push(issue(
                    vec![Value::String("limit".into())],
                    "Invalid input: expected int, received number".into(),
                ));
                LIMIT_DEFAULT
            }
        },
        other => {
            issues.push(issue(
                vec![Value::String("limit".into())],
                format!(
                    "Invalid input: expected number, received {}",
                    received_name(other)
                ),
            ));
            LIMIT_DEFAULT
        }
    };
    let mut unknown: Vec<String> = Vec::new();
    for key in root.keys() {
        if !matches!(
            key.as_str(),
            "timeRange" | "predicateScope" | "search" | "limit"
        ) && !(values_route && key == "path")
        {
            unknown.push(key.clone());
        }
    }
    if !unknown.is_empty() {
        issues.push(issue(vec![], unrecognized_message(&unknown)));
    }
    let mut path: Option<String> = None;
    let mut metadata_key: Option<String> = None;
    if values_route
        && can_refine
        && normalized_path.is_some()
        && !issues
            .iter()
            .any(|issue| issue.message.starts_with("Invalid input"))
    {
        let normalized = normalized_path.unwrap_or_default();
        if !path_suggests(scope, &normalized) {
            issues.push(issue(
                vec![Value::String("path".into())],
                "Value suggestions are not available for this path".into(),
            ));
        } else if !normalized.is_empty() && normalized.len() <= PATH_MAX_BYTES {
            path = Some(normalized);
            if let Some(key) = path
                .as_deref()
                .and_then(|value| value.strip_prefix("metadata."))
                && !key.is_empty()
                && !key.contains('.')
            {
                metadata_key = Some(key.to_string());
            }
        }
    }
    if issues.is_empty() {
        let (from_iso, to_iso) = match (from_iso, to_iso) {
            (Some(from_iso), Some(to_iso)) => (from_iso, to_iso),
            _ => return Err(issues),
        };
        return Ok(Plan {
            scope,
            search,
            limit,
            path,
            from_iso,
            to_iso,
            metadata_key,
        });
    }
    Err(issues)
}

#[derive(Clone, Copy)]
enum Kind {
    String,
    Text,
    Number,
    Timestamp,
    StringOrNumber,
    Presence,
    Array,
}

impl Kind {
    fn value_kind(self) -> &'static str {
        match self {
            Kind::String | Kind::Text => "string",
            Kind::StringOrNumber => "stringOrNumber",
            Kind::Number => "number",
            Kind::Timestamp => "timestamp",
            Kind::Presence => "presence",
            Kind::Array => "array",
        }
    }

    fn operators(self) -> &'static [&'static str] {
        match self {
            Kind::String => &["eq", "ne", "in", "notIn", "exists", "notExists"],
            Kind::Text => &[
                "eq",
                "ne",
                "in",
                "notIn",
                "exists",
                "notExists",
                "matches",
                "notMatches",
            ],
            Kind::Number | Kind::Timestamp | Kind::StringOrNumber => &[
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
            ],
            Kind::Presence => &["exists", "notExists"],
            Kind::Array => &["includes", "notIncludes", "exists", "notExists"],
        }
    }
}

const STRING_OPS: &[&str] = &["eq", "ne", "in", "notIn", "exists", "notExists"];

const TRACE_FIELDS: &[(&str, Kind, bool)] = &[
    ("traceId", Kind::String, false),
    ("threadId", Kind::String, false),
    ("resourceId", Kind::String, false),
    ("runId", Kind::String, false),
    ("sessionId", Kind::String, false),
    ("userId", Kind::String, false),
    ("organizationId", Kind::String, false),
    ("requestId", Kind::String, false),
    ("serviceName", Kind::String, false),
    ("experimentId", Kind::String, false),
    ("startedAt", Kind::Timestamp, false),
    ("endedAt", Kind::Timestamp, false),
    ("durationMs", Kind::Number, false),
    ("timeToFirstChunkMs", Kind::Number, false),
    ("timeToFirstTokenMs", Kind::Number, false),
    ("entityId", Kind::String, false),
    ("entityName", Kind::String, true),
    ("entityType", Kind::String, true),
    ("name", Kind::String, true),
    ("spanType", Kind::String, true),
    ("environment", Kind::String, true),
    ("status", Kind::String, true),
    ("outcome", Kind::String, true),
    ("stopReason", Kind::String, true),
    ("tags", Kind::Array, true),
];

const SPANS_FIELDS: &[(&str, Kind, bool)] = &[
    ("name", Kind::Text, true),
    ("spanType", Kind::String, true),
    ("model", Kind::String, true),
    ("provider", Kind::String, true),
    ("startedAt", Kind::Timestamp, false),
    ("endedAt", Kind::Timestamp, false),
    ("durationMs", Kind::Number, false),
    ("timeToFirstChunkMs", Kind::Number, false),
    ("timeToFirstTokenMs", Kind::Number, false),
    ("status", Kind::String, true),
    ("outcome", Kind::String, true),
    ("stopReason", Kind::String, true),
    ("error", Kind::Presence, false),
    ("entityType", Kind::String, true),
    ("entityId", Kind::String, false),
    ("entityName", Kind::String, true),
    ("entityVersionId", Kind::String, false),
    ("parentEntityVersionId", Kind::String, false),
    ("rootEntityVersionId", Kind::String, false),
    ("runId", Kind::String, false),
    ("sessionId", Kind::String, false),
    ("userId", Kind::String, false),
    ("organizationId", Kind::String, false),
    ("requestId", Kind::String, false),
    ("serviceName", Kind::String, false),
    ("experimentId", Kind::String, false),
];

const SCORES_FIELDS: &[(&str, Kind, bool)] = &[
    ("scorerId", Kind::String, true),
    ("scorerVersion", Kind::String, true),
    ("scoreSource", Kind::String, true),
    ("score", Kind::Number, false),
    ("timestamp", Kind::Timestamp, false),
    ("spanId", Kind::Presence, false),
    ("entityVersionId", Kind::String, false),
    ("parentEntityVersionId", Kind::String, false),
    ("rootEntityVersionId", Kind::String, false),
];

const FEEDBACK_FIELDS: &[(&str, Kind, bool)] = &[
    ("feedbackType", Kind::String, true),
    ("feedbackSource", Kind::String, true),
    ("feedbackUserId", Kind::String, false),
    ("sourceId", Kind::String, false),
    ("entityVersionId", Kind::String, false),
    ("parentEntityVersionId", Kind::String, false),
    ("rootEntityVersionId", Kind::String, false),
    ("value", Kind::StringOrNumber, false),
    ("timestamp", Kind::Timestamp, false),
    ("comment", Kind::Text, false),
];

fn scope_fields(scope: Scope) -> &'static [(&'static str, Kind, bool)] {
    match scope {
        Scope::Trace => TRACE_FIELDS,
        Scope::Spans => SPANS_FIELDS,
        Scope::Scores => SCORES_FIELDS,
        Scope::Feedback => FEEDBACK_FIELDS,
    }
}

fn is_trace_metadata_path(normalized: &str) -> bool {
    let Some(key) = normalized.strip_prefix("metadata.") else {
        return false;
    };
    !key.is_empty() && !key.contains('.') && normalized.len() <= PATH_MAX_BYTES
}

fn path_suggests(scope: Scope, normalized: &str) -> bool {
    if scope == Scope::Trace {
        return is_trace_metadata_path(normalized)
            || TRACE_FIELDS
                .iter()
                .any(|(path, _, suggests)| *suggests && *path == normalized);
    }
    scope_fields(scope)
        .iter()
        .any(|(path, _, suggests)| *suggests && *path == normalized)
}

fn canonical_fields(scope: Scope, search: Option<&str>) -> Vec<Value> {
    let needle = search.map(|text| text.to_lowercase());
    scope_fields(scope)
        .iter()
        .filter(|(path, _, _)| {
            needle
                .as_ref()
                .is_none_or(|needle| path.to_lowercase().contains(needle))
        })
        .map(|(path, kind, suggests)| {
            json!({
                "path": path,
                "valueKind": kind.value_kind(),
                "operators": kind.operators(),
                "valueSuggestions": suggests,
            })
        })
        .collect()
}

const AGGREGATE_DIMENSIONS: &[&str] = &[
    "entityType",
    "entityName",
    "name",
    "spanType",
    "entityId",
    "environment",
    "status",
    "outcome",
    "stopReason",
    "serviceName",
    "executionSource",
    "threadId",
    "resourceId",
    "userId",
    "sessionId",
    "organizationId",
    "experimentId",
];

fn aggregate_block() -> Value {
    let dimensions: Vec<Value> = AGGREGATE_DIMENSIONS
        .iter()
        .map(|name| json!({"path": name, "valueKind": "string"}))
        .collect();
    let mut measures: Vec<Value> = vec![json!({
        "name": "count",
        "kind": "count",
        "unit": "count",
        "approximate": false,
    })];
    for stat in ["avg", "min", "max", "p50", "p90", "p95", "p99"] {
        measures.push(json!({
            "name": format!("duration.{stat}"),
            "kind": "duration",
            "statistic": stat,
            "unit": "milliseconds",
            "approximate": stat.starts_with('p'),
        }));
    }
    measures.push(
        json!({"name": "errorCount", "kind": "error", "unit": "count", "approximate": false}),
    );
    measures
        .push(json!({"name": "errorRate", "kind": "error", "unit": "ratio", "approximate": false}));
    for token in ["input", "output", "total", "reasoning", "cached"] {
        for stat in ["sum", "avg"] {
            measures.push(json!({
                "name": format!("tokens.{token}.{stat}"),
                "kind": "tokens",
                "statistic": stat,
                "unit": "tokens",
                "approximate": false,
            }));
        }
    }
    measures.push(json!({"name": "cost.sum", "kind": "cost", "statistic": "sum", "unit": "currency", "approximate": false}));
    measures.push(json!({"name": "cost.avg", "kind": "cost", "statistic": "avg", "unit": "currency", "approximate": false}));
    for base in ["timeToFirstToken", "timeToFirstChunk"] {
        for stat in ["avg", "min", "max", "p50", "p90", "p95", "p99", "count"] {
            let unit = if stat == "count" {
                "count"
            } else {
                "milliseconds"
            };
            let approximate = stat.starts_with('p');
            measures.push(json!({
                "name": format!("{base}.{stat}"),
                "kind": base,
                "statistic": stat,
                "unit": unit,
                "approximate": approximate,
            }));
        }
    }
    json!({"dimensions": dimensions, "measures": measures})
}

const JS_TRIM_CHARS: &str = r"U&'\0009\000A\000B\000C\000D\0020\00A0\1680\2000\2001\2002\2003\2004\2005\2006\2007\2008\2009\200A\2028\2029\202F\205F\3000\FEFF'";

fn field_expr(scope: Scope, path: &str, alias: &str) -> String {
    match (scope, path) {
        (Scope::Scores, "scoreSource") => format!(
            "COALESCE({alias}.\"payload\" ->> 'scoreSource', {alias}.\"payload\" ->> 'source')"
        ),
        (Scope::Feedback, "feedbackSource") => format!(
            "COALESCE({alias}.\"payload\" ->> 'feedbackSource', {alias}.\"payload\" ->> 'source', '')"
        ),
        (Scope::Scores | Scope::Feedback, _) => {
            format!("{alias}.\"payload\" ->> '{path}'")
        }
        (Scope::Spans, "model" | "provider") => format!(
            "COALESCE({alias}.\"{path}\", CASE WHEN jsonb_typeof({alias}.\"attributes\" -> '{path}') = 'string' THEN {alias}.\"attributes\" ->> '{path}' END)"
        ),
        (_, "status") => {
            format!("CASE WHEN {alias}.\"error\" IS NOT NULL THEN 'error' ELSE 'success' END")
        }
        (_, "durationMs") => format!(
            "EXTRACT(EPOCH FROM ({alias}.\"endedAt\" - {alias}.\"startedAt\"))::numeric * 1000"
        ),
        _ => format!("{alias}.\"{path}\""),
    }
}

fn observed_query(plan: &Plan, scope: &ObservabilityScope) -> (String, Vec<Value>) {
    let roots = completed_current_roots_where(scope);
    let mut sql = format!(
        "WITH root_scope AS (SELECT c.* FROM public.scarlett_ai_spans c WHERE {roots})\nSELECT 'metadata.' || entry.key AS path, count(*)::bigint AS occurrences\nFROM root_scope r\nCROSS JOIN LATERAL jsonb_each(CASE WHEN jsonb_typeof(r.\"metadata\") = 'object' THEN r.\"metadata\" ELSE '{{}}'::jsonb END) entry\nWHERE jsonb_typeof(entry.value) = 'string'\n  AND btrim(entry.value #>> '{{}}', {JS_TRIM_CHARS}) <> ''\n  AND entry.key <> ''\n  AND strpos(entry.key, '.') = 0\n  AND octet_length('metadata.' || entry.key) <= {PATH_MAX_BYTES}\n  AND octet_length(entry.value #>> '{{}}') <= {VALUE_MAX_BYTES}",
    );
    let mut binds: Vec<Value> = Vec::with_capacity(3);
    if let Some(search) = &plan.search {
        sql.push_str("\n  AND strpos(lower('metadata.' || entry.key), lower($");
        binds.push(search.clone().into());
        sql.push_str(format!("{})", binds.len() + 2).as_str());
        sql.push_str(") > 0");
    }
    sql.push_str("\nGROUP BY entry.key\nORDER BY occurrences DESC, ('metadata.' || entry.key) COLLATE \"C\" ASC\nLIMIT $");
    binds.push((plan.limit + 1).into());
    sql.push_str(&(binds.len() + 2).to_string());
    (sql, binds)
}

fn values_query(plan: &Plan, scope: &ObservabilityScope) -> (String, Vec<Value>) {
    let root_predicate = completed_current_roots_where(scope);
    let roots = format!(
        "root_scope AS (SELECT c.* FROM public.scarlett_ai_spans c WHERE {root_predicate})",
    );
    let related_scope = scope.span_predicate("s.");
    let baseline_condition = scope.event_predicate("s.");
    let mut binds: Vec<Value> = Vec::with_capacity(3);
    let path = plan.path.as_deref().unwrap_or("name");
    let extract = match plan.scope {
        Scope::Trace if path == "tags" => format!(
            "SELECT value FROM (SELECT DISTINCT r.\"traceId\", NULLIF(btrim(tag #>> '{{}}', {JS_TRIM_CHARS}), '') AS value FROM root_scope r CROSS JOIN LATERAL jsonb_array_elements(CASE WHEN jsonb_typeof(r.\"tags\") = 'array' THEN r.\"tags\" ELSE '[]'::jsonb END) tag WHERE jsonb_typeof(tag) = 'string') t"
        ),
        Scope::Trace if let Some(key) = &plan.metadata_key => {
            binds.push(key.as_str().into());
            let key_bind = format!("${}", binds.len() + 2);
            format!(
                "SELECT CASE WHEN jsonb_typeof(r.\"metadata\" -> {key_bind}) = 'string' THEN NULLIF(btrim(r.\"metadata\" ->> {key_bind}, {JS_TRIM_CHARS}), '') END::text AS value FROM root_scope r"
            )
        }
        Scope::Trace => format!(
            "SELECT {}::text AS value FROM root_scope r",
            field_expr(plan.scope, path, "r")
        ),
        Scope::Spans => format!(
            "SELECT {}::text AS value FROM public.scarlett_ai_spans s WHERE s.\"traceId\" IN (SELECT \"traceId\" FROM root_scope) AND {related_scope}",
            field_expr(plan.scope, path, "s")
        ),
        Scope::Scores | Scope::Feedback => {
            let kind = if plan.scope == Scope::Scores {
                "score"
            } else {
                "feedback"
            };
            let expr = field_expr(plan.scope, path, "s");
            format!(
                "SELECT {expr}::text AS value FROM scarlett_observability_events s WHERE s.\"kind\" = '{kind}' AND {baseline_condition} AND s.\"payload\" ->> 'traceId' IN (SELECT \"traceId\" FROM root_scope)"
            )
        }
    };
    let mut sql = format!(
        "WITH {roots}\nSELECT value, count(*)::bigint AS count\nFROM ({extract}) discovered\nWHERE value IS NOT NULL\n  AND octet_length(value) <= {VALUE_MAX_BYTES}"
    );
    if let Some(search) = &plan.search {
        sql.push_str("\n  AND strpos(lower(value), lower($");
        binds.push(search.clone().into());
        sql.push_str(format!("{})", binds.len() + 2).as_str());
        sql.push_str(") > 0");
    }
    sql.push_str("\nGROUP BY value\nORDER BY count DESC, value COLLATE \"C\" ASC\nLIMIT $");
    binds.push((plan.limit + 1).into());
    sql.push_str(&(binds.len() + 2).to_string());
    (sql, binds)
}

async fn run_fields(
    pool: &PgPool,
    plan: &Plan,
    scope: &ObservabilityScope,
) -> Result<Value, sqlx::Error> {
    let canonical = canonical_fields(plan.scope, plan.search.as_deref());
    if plan.scope != Scope::Trace {
        return Ok(json!({
            "canonicalFields": canonical,
            "observedFields": [],
            "observedFieldsTruncated": false,
        }));
    }
    let (sql, binds) = observed_query(plan, scope);
    let rows = fetch(pool, plan, &sql, &binds).await?;
    let observed: Vec<Value> = rows
        .into_iter()
        .map(|row| {
            let path: String = row.try_get("path")?;
            let occurrences: i64 = row.try_get("occurrences")?;
            Ok(json!({
                "path": path,
                "valueKind": "string",
                "operators": STRING_OPS,
                "valueSuggestions": true,
                "occurrences": occurrences,
            }))
        })
        .collect::<Result<_, sqlx::Error>>()?;
    let truncated = observed.len() > plan.limit as usize;
    let observed: Vec<Value> = observed.into_iter().take(plan.limit as usize).collect();
    Ok(json!({
        "canonicalFields": canonical,
        "observedFields": observed,
        "observedFieldsTruncated": truncated,
        "aggregate": aggregate_block(),
    }))
}

async fn run_values(
    pool: &PgPool,
    plan: &Plan,
    scope: &ObservabilityScope,
) -> Result<Value, sqlx::Error> {
    let (sql, binds) = values_query(plan, scope);
    let rows = fetch(pool, plan, &sql, &binds).await?;
    let values: Vec<Value> = rows
        .into_iter()
        .map(|row| {
            let value: String = row.try_get("value")?;
            let count: i64 = row.try_get("count")?;
            Ok(json!({"value": value, "count": count}))
        })
        .collect::<Result<_, sqlx::Error>>()?;
    let truncated = values.len() > plan.limit as usize;
    let values: Vec<Value> = values.into_iter().take(plan.limit as usize).collect();
    Ok(json!({"values": values, "valuesTruncated": truncated}))
}

async fn fetch(
    pool: &PgPool,
    plan: &Plan,
    sql: &str,
    binds: &[Value],
) -> Result<Vec<sqlx::postgres::PgRow>, sqlx::Error> {
    let mut connection = pool.acquire().await?;
    connection.close_on_drop();
    let mut transaction = connection.begin_with("BEGIN READ ONLY").await?;
    let outcome = async {
        sqlx::query(STATEMENT_TIMEOUT_SQL)
            .execute(&mut *transaction)
            .await?;
        let mut query = sqlx::query(sql).bind(plan.from_iso).bind(plan.to_iso);
        for bind in binds {
            query = match bind {
                Value::String(text) => query.bind(text.as_str()),
                Value::Number(number) if number.is_i64() => query.bind(number.as_i64()),
                _ => return Err(sqlx::Error::Protocol("invalid trace discovery bind".into())),
            };
        }
        query.fetch_all(&mut *transaction).await
    }
    .await;
    match transaction.rollback().await {
        Ok(()) => connection.return_to_pool().await,
        Err(error) => return outcome.and(Err(error)),
    }
    outcome
}

fn resource_payload() -> Value {
    json!({"code": "TRACE_QUERY_RESOURCE_LIMIT", "message": "The query exceeded its resource limit"})
}

fn timeout_payload() -> Value {
    json!({
        "code": "TRACE_QUERY_EXECUTION_TIMEOUT",
        "message": "The query exceeded its execution timeout",
    })
}

pub(super) async fn handle(
    pool: &PgPool,
    parsed: Option<Value>,
    path: &str,
    local: bool,
    scope: &ObservabilityScope,
) -> Result<super::observability_analytics::AdmissionReply<(StatusCode, Value)>, String> {
    let values_route = path.ends_with("/values");
    let plan = match validate_discovery(parsed.as_ref(), values_route) {
        Ok(plan) => plan,
        Err(issues) => {
            let issues: Vec<Value> = issues
                .into_iter()
                .map(|issue| {
                    json!({
                        "code": "invalid_request",
                        "path": issue.path,
                        "message": issue.message,
                    })
                })
                .collect();
            return Ok(super::observability_analytics::AdmissionReply::Complete((
                StatusCode::UNPROCESSABLE_ENTITY,
                json!({
                    "code": "TRACE_QUERY_INVALID",
                    "message": "The trace query is invalid",
                    "issues": issues,
                }),
            )));
        }
    };
    if !local {
        return Ok(super::observability_analytics::AdmissionReply::Complete((
            StatusCode::NOT_IMPLEMENTED,
            json!({"code": "TRACE_QUERY_DISCOVERY_UNSUPPORTED", "message": DOMAIN_UNAVAILABLE}),
        )));
    }
    let Ok((_permit, deadline)) =
        super::observability_analytics::wait_for_admission(ADMISSION, QUERY_DEADLINE).await
    else {
        return Ok(super::observability_analytics::AdmissionReply::Busy((
            StatusCode::SERVICE_UNAVAILABLE,
            resource_payload(),
        )));
    };
    let outcome = tokio::time::timeout_at(deadline, async {
        if values_route {
            run_values(pool, &plan, scope).await
        } else {
            run_fields(pool, &plan, scope).await
        }
    })
    .await;
    match outcome {
        Ok(Ok(payload)) => Ok(super::observability_analytics::AdmissionReply::Complete((
            StatusCode::OK,
            payload,
        ))),
        Ok(Err(error)) => {
            if is_discovery_statement_timeout(&error) {
                return Ok(super::observability_analytics::AdmissionReply::Complete((
                    StatusCode::GATEWAY_TIMEOUT,
                    timeout_payload(),
                )));
            }
            if is_resource_limit(&error) {
                return Ok(super::observability_analytics::AdmissionReply::Complete((
                    StatusCode::SERVICE_UNAVAILABLE,
                    resource_payload(),
                )));
            }
            Err(error.to_string())
        }
        Err(_) => Ok(super::observability_analytics::AdmissionReply::Complete((
            StatusCode::GATEWAY_TIMEOUT,
            timeout_payload(),
        ))),
    }
}

fn is_discovery_statement_timeout(error: &sqlx::Error) -> bool {
    match error {
        sqlx::Error::Database(db) => {
            db.code().is_some_and(|code| format!("{code}") == "57014")
                && db.message().to_lowercase().contains("statement timeout")
        }
        _ => false,
    }
}

fn is_resource_limit(error: &sqlx::Error) -> bool {
    match error {
        sqlx::Error::Database(db) => db
            .code()
            .is_some_and(|code| matches!(format!("{code}").as_str(), "53200" | "53400")),
        _ => false,
    }
}
