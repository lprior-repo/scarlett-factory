//! Zod-shaped schema validation, normalization, and planning for the root-only
//! aggregate request.
//!
//! Schema phase emits top-level "The trace aggregate query is invalid" with
//! ordinary issues carrying "The value does not match the trace-aggregate
//! request contract"; planner phase emits "The trace query is invalid" with
//! specific codes. The predicate node budget (100 nodes, 12 levels) is shared
//! across the `where` and `having` trees in parse order.
use super::super::observability_trace_query::{
    AggregateWhere, Planned, normalize_path, plan_aggregate_where, valid_predicate_leaf,
};
use axum::http::StatusCode;
use serde_json::{Value, json};
use std::collections::HashSet;

const SCHEMA_TOP: &str = "The trace aggregate query is invalid";
const PLAN_TOP: &str = "The trace query is invalid";
const GENERIC: &str = "The value does not match the trace-aggregate request contract";
const ROOT_UNDEFINED: &str = "Invalid input: expected object, received undefined";
const PREDICATE_COMPLEXITY: &str = "Predicates are limited to 100 nodes and 12 levels";
const DIMS_DISTINCT: &str = "Dimensions must be distinct";
const MEASURES_DISTINCT: &str = "Measures must be distinct";
const META_DIM: &str = "Metadata dimensions require one non-empty top-level key";
const META_MEASURE: &str = "countDistinct over metadata requires one non-empty top-level key";
const HAVING_FIELD: &str = "having may only reference requested measures or count";
const HAVING_LITERAL: &str = "Comparison literals in having must be finite numbers";
const HAVING_PRESENCE: &str = "Presence operators are not supported in having";
const ORDER_FIELD: &str =
    "orderBy must reference a requested measure, count, or a requested dimension";
const RELATED_UNSUPPORTED: &str = "Related record selectors are not supported by this server";
const DISTINCT_TARGET: &str = "The measure is not supported";

/// Fixed measure names accepted by the raw enum before normalization.
const FIXED_MEASURES: [&str; 38] = [
    "tokens.input.sum",
    "tokens.input.avg",
    "tokens.output.sum",
    "tokens.output.avg",
    "tokens.total.sum",
    "tokens.total.avg",
    "tokens.reasoning.sum",
    "tokens.reasoning.avg",
    "tokens.cached.sum",
    "tokens.cached.avg",
    "cost.sum",
    "cost.avg",
    "timeToFirstToken.min",
    "timeToFirstToken.max",
    "timeToFirstChunk.min",
    "timeToFirstChunk.max",
    "count",
    "errorCount",
    "errorRate",
    "duration.avg",
    "duration.min",
    "duration.max",
    "duration.p50",
    "duration.p90",
    "duration.p95",
    "duration.p99",
    "timeToFirstToken.avg",
    "timeToFirstToken.count",
    "timeToFirstToken.p50",
    "timeToFirstToken.p90",
    "timeToFirstToken.p95",
    "timeToFirstToken.p99",
    "timeToFirstChunk.avg",
    "timeToFirstChunk.count",
    "timeToFirstChunk.p50",
    "timeToFirstChunk.p90",
    "timeToFirstChunk.p95",
    "timeToFirstChunk.p99",
];

const ROOT_KEYS: [&str; 8] = [
    "timeRange",
    "where",
    "groupBy",
    "measures",
    "having",
    "orderBy",
    "limit",
    "interval",
];

const INTERVAL_WIDTHS: [(&str, i64); 5] = [
    ("1m", 60),
    ("5m", 300),
    ("15m", 900),
    ("1h", 3600),
    ("1d", 86400),
];

const YEAR_MS: i64 = 365 * 86_400_000;

#[derive(Debug, Clone)]
pub(super) enum Dim {
    Column(&'static str),
    Status,
    ExecutionSource,
    Metadata(String),
}

impl Dim {
    pub(in crate::units::factory_observability_trace_aggregate) fn display(&self) -> String {
        match self {
            Dim::Column(column) => (*column).to_owned(),
            Dim::Status => "status".to_owned(),
            Dim::ExecutionSource => "executionSource".to_owned(),
            Dim::Metadata(key) => format!("metadata.{key}"),
        }
    }
}

#[derive(Debug, Clone)]
pub(super) enum Measure {
    Count,
    ErrorCount,
    ErrorRate,
    Duration(DurationStat),
    Token(TokenStat),
    Chunk(TokenStat),
    CountDistinct(DistinctTarget),
    Usage,
}

#[derive(Debug, Clone, Copy)]
pub(super) enum DurationStat {
    Avg,
    Min,
    Max,
    P50,
    P90,
    P95,
    P99,
}

#[derive(Debug, Clone, Copy)]
pub(super) enum TokenStat {
    Avg,
    Min,
    Max,
    Count,
    P50,
    P90,
    P95,
    P99,
}

#[derive(Debug, Clone)]
pub(super) enum DistinctTarget {
    /// Index into the plan's selected dimensions (reuses the dN projection).
    Dim(usize),
    /// Dimension registered for counting without being selected as a group key.
    Field(Dim),
    TraceId,
}

#[derive(Debug, Clone)]
pub(super) enum Order {
    Measure(usize),
    Count,
    Dim(usize),
}

#[derive(Debug)]
pub(super) struct Plan {
    pub from_ms: i64,
    pub to_ms: i64,
    pub width_s: Option<i64>,
    pub limit: i64,
    pub dims: Vec<Dim>,
    pub measures: Vec<Measure>,
    /// Normalized display name per measure, parallel to `measures`.
    pub measure_names: Vec<String>,
    pub having: Option<Value>,
    pub order: Order,
    pub order_desc: bool,
    pub where_tree: Option<Planned>,
    pub unsupported: Option<String>,
}

pub(super) enum Rejection {
    Schema(Vec<Value>),
    Plan(Vec<Value>),
}

impl Rejection {
    pub(super) fn response(self) -> (StatusCode, Value) {
        let (top, issues) = match self {
            Rejection::Schema(issues) => (SCHEMA_TOP, issues),
            Rejection::Plan(issues) => (PLAN_TOP, issues),
        };
        (
            StatusCode::UNPROCESSABLE_ENTITY,
            json!({"code":"TRACE_QUERY_INVALID","message":top,"issues":issues}),
        )
    }
}

fn issue(code: &str, path: Vec<Value>, message: &str) -> Value {
    json!({"code":code,"path":path,"message":message})
}

fn generic(path: Vec<Value>) -> Value {
    issue("invalid_request", path, GENERIC)
}

/// Schema-phase early-return helper: schema rejections carry no planner issues.
fn finish(result: Result<Plan, Rejection>) -> Result<Plan, Rejection> {
    result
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

pub(super) fn normalize_measure_reference(raw: &str) -> String {
    let path = normalize_path(raw);
    match path.strip_prefix("countDistinct.") {
        Some(field) => format!("countDistinct.{}", normalize_path(field)),
        None => path,
    }
}

fn parse_offset(s: &str) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(s)
        .ok()
        .map(|dt| dt.timestamp_millis())
}

pub(super) fn validate_request(parsed: Option<Value>) -> Result<Plan, Rejection> {
    let root = match parsed {
        None => {
            return Err(Rejection::Schema(vec![issue(
                "invalid_request",
                vec![],
                ROOT_UNDEFINED,
            )]));
        }
        Some(Value::Object(root)) => root,
        Some(other) => {
            return Err(Rejection::Schema(vec![issue(
                "invalid_request",
                vec![],
                &format!(
                    "Invalid input: expected object, received {}",
                    json_type_name(&other)
                ),
            )]));
        }
    };

    // ---- Schema phase ----------------------------------------------------
    let mut schema: Vec<Value> = Vec::new();
    let has_unknown_key = root.keys().any(|key| !ROOT_KEYS.contains(&key.as_str()));

    let window = match root.get("timeRange") {
        None => {
            schema.push(generic(vec!["timeRange".into()]));
            None
        }
        Some(Value::Object(tr)) => {
            for key in tr.keys() {
                if key != "from" && key != "to" {
                    schema.push(generic(vec!["timeRange".into()]));
                }
            }
            let from = match tr
                .get("from")
                .and_then(Value::as_str)
                .and_then(parse_offset)
            {
                Some(ms) => ms,
                None => {
                    schema.push(generic(vec!["timeRange".into(), "from".into()]));
                    return finish(Err(Rejection::Schema(schema)));
                }
            };
            let to = match tr.get("to").and_then(Value::as_str).and_then(parse_offset) {
                Some(ms) => ms,
                None => {
                    schema.push(generic(vec!["timeRange".into(), "to".into()]));
                    return finish(Err(Rejection::Schema(schema)));
                }
            };
            if from >= to {
                schema.push(generic(vec!["timeRange".into()]));
                None
            } else if to - from > YEAR_MS {
                schema.push(generic(vec!["timeRange".into()]));
                None
            } else {
                Some((from, to))
            }
        }
        Some(_) => {
            schema.push(generic(vec!["timeRange".into()]));
            None
        }
    };

    // Predicate structural validation shares one node budget across both trees.
    let mut nodes: u32 = 0;
    if let Some(tree) = root.get("where") {
        let mut path = vec!["where".into()];
        if let Err(node_issue) = validate_node(tree, &mut path, 1, &mut nodes, "where") {
            schema.push(node_issue);
        }
    }

    // measures: required, non-empty array, raw enum, raw duplicates.
    let measures_raw: Vec<String> = match root.get("measures") {
        None => {
            schema.push(generic(vec!["measures".into()]));
            Vec::new()
        }
        Some(Value::Array(items)) if items.is_empty() => {
            schema.push(generic(vec!["measures".into()]));
            Vec::new()
        }
        Some(Value::Array(items)) => {
            let mut seen = HashSet::new();
            let mut duplicate = false;
            let mut out = Vec::with_capacity(items.len());
            let before = schema.len();
            for (index, item) in items.iter().enumerate() {
                let Some(text) = item.as_str() else {
                    schema.push(generic(vec!["measures".into(), index.into()]));
                    continue;
                };
                if text.len() > 128 {
                    schema.push(generic(vec!["measures".into(), index.into()]));
                    continue;
                }
                duplicate |= !seen.insert(text);
                let fixed = FIXED_MEASURES.contains(&text);
                let distinct = text.starts_with("countDistinct.")
                    && text["countDistinct.".len()..].chars().count() > 0;
                if !fixed && !distinct {
                    schema.push(generic(vec!["measures".into(), index.into()]));
                    continue;
                }
                out.push(text.to_owned());
            }
            if duplicate && schema.len() == before {
                schema.push(generic(vec!["measures".into()]));
            }
            out
        }
        Some(_) => {
            schema.push(generic(vec!["measures".into()]));
            Vec::new()
        }
    };

    // groupBy: optional array, at most two, raw duplicates fail refinement.
    let dims_raw: Vec<String> = match root.get("groupBy") {
        None => Vec::new(),
        Some(Value::Array(items)) => {
            if items.len() > 2 {
                schema.push(generic(vec!["groupBy".into()]));
                Vec::new()
            } else {
                let mut seen: Vec<String> = Vec::new();
                let mut out = Vec::with_capacity(items.len());
                for (index, item) in items.iter().enumerate() {
                    let Some(text) = item.as_str() else {
                        schema.push(generic(vec!["groupBy".into(), index.into()]));
                        continue;
                    };
                    if text.len() > 128 {
                        schema.push(generic(vec!["groupBy".into(), index.into()]));
                        continue;
                    }
                    if seen.iter().any(|previous| previous == text) {
                        schema.push(generic(vec!["groupBy".into()]));
                        continue;
                    }
                    seen.push(text.to_owned());
                    if text.is_empty() {
                        schema.push(generic(vec!["groupBy".into(), index.into()]));
                        continue;
                    }
                    out.push(normalize_path(text));
                }
                out
            }
        }
        Some(_) => {
            schema.push(generic(vec!["groupBy".into()]));
            Vec::new()
        }
    };

    // having: optional predicate with the same op/shape rules as where.
    let having_tree = match root.get("having") {
        None => None,
        Some(tree) => {
            let mut path = vec!["having".into()];
            if let Err(node_issue) = validate_node(tree, &mut path, 1, &mut nodes, "having") {
                schema.push(node_issue);
                None
            } else {
                Some(tree.clone())
            }
        }
    };

    // orderBy: optional complete {field,direction}.
    let order_raw = match root.get("orderBy") {
        None => None,
        Some(Value::Object(ob)) => {
            for key in ob.keys() {
                if key != "field" && key != "direction" {
                    schema.push(generic(vec!["orderBy".into()]));
                }
            }
            let field = ob.get("field").and_then(Value::as_str);
            let direction = ob.get("direction").and_then(Value::as_str);
            let field = match field {
                Some(field) if !field.is_empty() && field.len() <= 128 => field.to_owned(),
                _ => {
                    schema.push(generic(vec!["orderBy".into(), "field".into()]));
                    return finish(Err(Rejection::Schema(schema)));
                }
            };
            let desc = match direction {
                Some("asc") => false,
                Some("desc") => true,
                _ => {
                    schema.push(generic(vec!["orderBy".into(), "direction".into()]));
                    return finish(Err(Rejection::Schema(schema)));
                }
            };
            Some((field, desc))
        }
        Some(_) => {
            schema.push(generic(vec!["orderBy".into()]));
            None
        }
    };

    // limit: integer 1..=1000, default 100.
    let limit = match root.get("limit") {
        None => 100i64,
        Some(Value::Number(number)) => match number.as_f64() {
            Some(value) if value.fract() == 0.0 && (1.0..=1000.0).contains(&value) => value as i64,
            _ => {
                schema.push(generic(vec!["limit".into()]));
                100
            }
        },
        Some(_) => {
            schema.push(generic(vec!["limit".into()]));
            100
        }
    };

    // interval: optional enum.
    let width_s = match root.get("interval") {
        None => None,
        Some(Value::String(text)) => match INTERVAL_WIDTHS.iter().find(|(name, _)| name == text) {
            Some((_, width)) => Some(*width),
            None => {
                schema.push(generic(vec!["interval".into()]));
                None
            }
        },
        Some(_) => {
            schema.push(generic(vec!["interval".into()]));
            None
        }
    };

    if has_unknown_key {
        schema.push(generic(vec![]));
    }
    if !schema.is_empty() {
        return Err(Rejection::Schema(schema));
    }

    // ---- Planner phase ---------------------------------------------------
    let Some((from_ms, to_ms)) = window else {
        // Window issues were schema-phase; unreachable when schema is empty.
        return Err(Rejection::Schema(vec![generic(vec!["timeRange".into()])]));
    };

    let mut plan_issues: Vec<Value> = Vec::new();

    // where: related selectors are outside the root-only slice; field/op/token
    // planning emits native issues at the predicate leaf paths.
    let mut unsupported = None;
    let mut where_tree = None;
    if let Some(tree) = root.get("where") {
        match plan_aggregate_where(tree) {
            Ok(AggregateWhere::Root(plan)) => where_tree = Some(plan),
            Ok(AggregateWhere::Related) => unsupported = Some(RELATED_UNSUPPORTED.to_owned()),
            Err(issues) => plan_issues.extend(issues),
        }
    }

    // Bucket bounds: too_many_buckets first, then too_many_rows.
    if let Some(width) = width_s {
        let width_ms = width * 1000;
        let buckets = (to_ms - 1).div_euclid(width_ms) - from_ms.div_euclid(width_ms) + 1;
        if buckets > 1000 {
            let smallest = INTERVAL_WIDTHS
                .iter()
                .find(|(_, w)| {
                    let wm = w * 1000;
                    (to_ms - 1).div_euclid(wm) - from_ms.div_euclid(wm) + 1 <= 1000
                })
                .map(|(name, _)| *name)
                .unwrap_or("1d");
            plan_issues.push(issue(
                "too_many_buckets",
                vec!["interval".into()],
                &format!("The interval produces more than 1000 buckets; the smallest permitted interval is {smallest}"),
            ));
        } else if limit * buckets > 10_000 {
            plan_issues.push(issue(
                "too_many_rows",
                vec!["limit".into()],
                "limit × buckets cannot exceed 10000 rows; lower limit or widen interval",
            ));
        }
    }

    let mut dims: Vec<Dim> = Vec::new();
    let mut dim_displays: Vec<String> = Vec::new();
    for (index, normalized) in dims_raw.iter().enumerate() {
        if dim_displays.iter().any(|seen| seen == normalized) {
            plan_issues.push(issue(
                "invalid_request",
                vec!["groupBy".into(), index.into()],
                DIMS_DISTINCT,
            ));
            continue;
        }
        dim_displays.push(normalized.clone());
        match normalized.strip_prefix("metadata.") {
            Some(key) if !key.is_empty() && !key.contains('.') => {
                dims.push(Dim::Metadata(key.to_owned()))
            }
            Some(_) => plan_issues.push(issue(
                "invalid_metadata_key",
                vec!["groupBy".into(), index.into()],
                META_DIM,
            )),
            None => match normalized.as_str() {
                "status" => dims.push(Dim::Status),
                "executionSource" => dims.push(Dim::ExecutionSource),
                column => match static_column(column) {
                    Some(column) => dims.push(Dim::Column(column)),
                    None => plan_issues.push(issue(
                        "field_not_allowed",
                        vec!["groupBy".into(), index.into()],
                        "The field cannot be used as a dimension",
                    )),
                },
            },
        }
    }

    let mut measures: Vec<Measure> = Vec::new();
    let mut measure_names: Vec<String> = Vec::new();
    let mut normalized_names = HashSet::new();
    for (index, raw) in measures_raw.iter().enumerate() {
        let display = normalize_measure_reference(raw);
        if normalized_names.contains(&display) {
            plan_issues.push(issue(
                "invalid_request",
                vec!["measures".into(), index.into()],
                MEASURES_DISTINCT,
            ));
            continue;
        }
        let measure = if let Some(suffix) = display.strip_prefix("countDistinct.") {
            measure_target(suffix, &dim_displays, index, &mut plan_issues)
                .map(Measure::CountDistinct)
        } else {
            parse_measure(&display)
        };
        if let Some(measure) = measure {
            if matches!(measure, Measure::Usage) {
                unsupported.get_or_insert_with(|| {
                    "Token and cost measures are not supported by this server".into()
                });
            }
            normalized_names.insert(display.clone());
            measure_names.push(display);
            measures.push(measure);
        }
    }

    // having: resolve measure paths, finite literals, presence rejection.
    let having_resolved = having_tree.as_ref().and_then(|tree| {
        if plan_having(tree, &measure_names, &mut plan_issues) {
            Some(tree.clone())
        } else {
            None
        }
    });

    // orderBy resolution; absent orderBy defaults to count desc.
    let (order, order_desc) = match order_raw {
        Some((field, desc)) => {
            let normalized = normalize_measure_reference(&field);
            if normalized == "count" {
                (Order::Count, desc)
            } else if let Some(index) = measure_names.iter().position(|name| name == &normalized) {
                (Order::Measure(index), desc)
            } else if let Some(index) = dim_displays.iter().position(|name| name == &normalized) {
                (Order::Dim(index), desc)
            } else {
                plan_issues.push(issue(
                    "field_not_allowed",
                    vec!["orderBy".into(), "field".into()],
                    ORDER_FIELD,
                ));
                (Order::Count, desc)
            }
        }
        None => (Order::Count, true),
    };

    if !plan_issues.is_empty() {
        return Err(Rejection::Plan(plan_issues));
    }

    Ok(Plan {
        from_ms,
        to_ms,
        width_s,
        limit,
        dims,
        measures,
        measure_names,
        having: having_resolved,
        order,
        order_desc,
        where_tree,
        unsupported,
    })
}

/// Static native column name for a registered dimension display name.
fn static_column(display: &str) -> Option<&'static str> {
    match display {
        "entityType" => Some("entityType"),
        "entityName" => Some("entityName"),
        "name" => Some("name"),
        "spanType" => Some("spanType"),
        "entityId" => Some("entityId"),
        "environment" => Some("environment"),
        "outcome" => Some("outcome"),
        "stopReason" => Some("stopReason"),
        "serviceName" => Some("serviceName"),
        "threadId" => Some("threadId"),
        "resourceId" => Some("resourceId"),
        "userId" => Some("userId"),
        "sessionId" => Some("sessionId"),
        "organizationId" => Some("organizationId"),
        "experimentId" => Some("experimentId"),
        _ => None,
    }
}

fn measure_target(
    suffix: &str,
    dim_displays: &[String],
    index: usize,
    issues: &mut Vec<Value>,
) -> Option<DistinctTarget> {
    if suffix == "traceId" {
        return Some(DistinctTarget::TraceId);
    }
    if let Some(key) = suffix.strip_prefix("metadata.") {
        if key.is_empty() || key.contains('.') || suffix.len() > 128 {
            issues.push(issue(
                "invalid_metadata_key",
                vec!["measures".into(), index.into()],
                META_MEASURE,
            ));
            return None;
        }
        return Some(match dim_displays.iter().position(|name| name == suffix) {
            Some(i) => DistinctTarget::Dim(i),
            None => DistinctTarget::Field(Dim::Metadata(key.to_owned())),
        });
    }
    let field = match suffix {
        "status" => Some(Dim::Status),
        "executionSource" => Some(Dim::ExecutionSource),
        column => static_column(column).map(Dim::Column),
    };
    if let Some(field) = field {
        return Some(match dim_displays.iter().position(|name| name == suffix) {
            Some(i) => DistinctTarget::Dim(i),
            None => DistinctTarget::Field(field),
        });
    }
    issues.push(issue(
        "field_not_allowed",
        vec!["measures".into(), index.into()],
        DISTINCT_TARGET,
    ));
    None
}

fn parse_measure(display: &str) -> Option<Measure> {
    let stat = |suffix: &str| match suffix {
        "avg" => Some(DurationStat::Avg),
        "min" => Some(DurationStat::Min),
        "max" => Some(DurationStat::Max),
        "p50" => Some(DurationStat::P50),
        "p90" => Some(DurationStat::P90),
        "p95" => Some(DurationStat::P95),
        "p99" => Some(DurationStat::P99),
        _ => None,
    };
    if let Some(rest) = display.strip_prefix("duration.") {
        return stat(rest).map(Measure::Duration);
    }
    if let Some(rest) = display.strip_prefix("timeToFirstToken.") {
        return token_stat(rest).map(Measure::Token);
    }
    if let Some(rest) = display.strip_prefix("timeToFirstChunk.") {
        return token_stat(rest).map(Measure::Chunk);
    }
    match display {
        "count" => Some(Measure::Count),
        "errorCount" => Some(Measure::ErrorCount),
        "errorRate" => Some(Measure::ErrorRate),
        name if name.starts_with("tokens.") || name.starts_with("cost.") => Some(Measure::Usage),
        _ => None,
    }
}

fn token_stat(suffix: &str) -> Option<TokenStat> {
    match suffix {
        "avg" => Some(TokenStat::Avg),
        "min" => Some(TokenStat::Min),
        "max" => Some(TokenStat::Max),
        "count" => Some(TokenStat::Count),
        "p50" => Some(TokenStat::P50),
        "p90" => Some(TokenStat::P90),
        "p95" => Some(TokenStat::P95),
        "p99" => Some(TokenStat::P99),
        _ => None,
    }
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

fn validate_node(
    predicate: &Value,
    path: &mut Vec<Value>,
    depth: u32,
    nodes: &mut u32,
    root_label: &str,
) -> Result<(), Value> {
    *nodes += 1;
    if depth > 12 || *nodes > 100 {
        return Err(issue(
            "predicate_too_complex",
            path.clone(),
            PREDICATE_COMPLEXITY,
        ));
    }
    let invalid = || generic(vec![root_label.into()]);
    let object = predicate.as_object().ok_or_else(invalid)?;
    if let Some((collection, quantifier, child)) = relation_child(object) {
        if root_label != "where" {
            return Err(invalid());
        }
        path.extend([collection.into(), quantifier.into()]);
        let result = validate_node(child, path, depth + 1, nodes, "related");
        path.truncate(path.len() - 2);
        return result.map_err(|error| {
            if error["code"] == "predicate_too_complex" {
                error
            } else {
                invalid()
            }
        });
    }
    match object.get("op").and_then(Value::as_str) {
        Some("and" | "or") if object.len() == 2 => {
            let args = object
                .get("args")
                .and_then(Value::as_array)
                .ok_or_else(invalid)?;
            if args.is_empty() {
                return Err(invalid());
            }
            path.push("args".into());
            for (index, arg) in args.iter().enumerate() {
                path.push(index.into());
                validate_node(arg, path, depth + 1, nodes, root_label)?;
                path.pop();
            }
            path.pop();
            Ok(())
        }
        Some("not") if object.len() == 2 => {
            let arg = object.get("arg").ok_or_else(invalid)?;
            path.push("arg".into());
            validate_node(arg, path, depth + 1, nodes, root_label)?;
            path.pop();
            Ok(())
        }
        Some(op) if valid_predicate_leaf(op, object) => Ok(()),
        _ => Err(invalid()),
    }
}

fn plan_having(tree: &Value, measure_names: &[String], issues: &mut Vec<Value>) -> bool {
    let before = issues.len();
    plan_having_node(tree, measure_names, &["having".into()], issues);
    issues.len() == before
}

fn plan_having_node(tree: &Value, names: &[String], path: &[Value], issues: &mut Vec<Value>) {
    let op = tree["op"].as_str().unwrap_or_default();
    let at = |parts: &[Value]| [path, parts].concat();
    let named = |value: &Value| {
        value
            .as_str()
            .map(normalize_measure_reference)
            .is_some_and(|name| name == "count" || names.contains(&name))
    };
    let finite = |value: &Value| value.as_f64().is_some_and(f64::is_finite);
    let error = match op {
        "and" | "or" => {
            if let Some(args) = tree["args"].as_array() {
                for (i, arg) in args.iter().enumerate() {
                    plan_having_node(arg, names, &at(&["args".into(), i.into()]), issues);
                }
            }
            None
        }
        "not" => {
            plan_having_node(&tree["arg"], names, &at(&["arg".into()]), issues);
            None
        }
        "exists" | "notExists" => Some(issue(
            "operator_not_allowed",
            at(&["op".into()]),
            HAVING_PRESENCE,
        )),
        "includes" | "notIncludes" => Some(issue(
            "operator_not_allowed",
            at(&["op".into()]),
            "Array containment operators are not supported in having; measures are scalar",
        )),
        "matches" | "notMatches" | "hasAllTokens" => Some(issue(
            "operator_not_allowed",
            at(&["op".into()]),
            "Text operators are not supported in having; measures are numeric",
        )),
        "in" | "notIn" => {
            if tree["value"].get("path").is_none() {
                Some(issue(
                    "invalid_operands",
                    at(&["value".into()]),
                    "Membership predicates in having require a requested measure name",
                ))
            } else if !named(&tree["value"]["path"]) {
                Some(issue(
                    "field_not_allowed",
                    at(&["value".into(), "path".into()]),
                    HAVING_FIELD,
                ))
            } else if !tree["set"]
                .as_array()
                .is_some_and(|set| set.iter().all(finite))
            {
                Some(issue(
                    "invalid_literal",
                    at(&["set".into()]),
                    "Membership values in having must be finite numbers",
                ))
            } else {
                None
            }
        }
        _ => {
            if tree["left"].get("path").is_none() || tree["right"].get("literal").is_none() {
                Some(issue(
                    "invalid_operands",
                    path.to_vec(),
                    "Comparison predicates in having require a measure on the left and a literal on the right",
                ))
            } else if !named(&tree["left"]["path"]) {
                Some(issue(
                    "field_not_allowed",
                    at(&["left".into(), "path".into()]),
                    HAVING_FIELD,
                ))
            } else if !finite(&tree["right"]["literal"]) {
                Some(issue(
                    "invalid_literal",
                    at(&["right".into(), "literal".into()]),
                    HAVING_LITERAL,
                ))
            } else {
                None
            }
        }
    };
    issues.extend(error);
}
