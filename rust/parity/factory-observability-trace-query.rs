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
//!
//! Cohesive siblings: `predicate` (where validation/planning), `preview`
//! (read-side trim/fill), `cursor` (keyset envelope + stable binding hash),
//! `sql` (canon query construction), `tests` (synthetic fixtures).
#[path = "factory-observability-trace-query/cursor.rs"]
mod cursor;
#[path = "factory-observability-trace-query/group.rs"]
mod group;
#[path = "factory-observability-trace-query/predicate.rs"]
mod predicate;
#[path = "factory-observability-trace-query/preview.rs"]
mod preview;
#[path = "factory-observability-trace-query/sql.rs"]
mod sql;
#[cfg(test)]
#[path = "factory-observability-trace-query/tests.rs"]
mod tests;

use super::factory_js_text::is_whitespace;
use super::observability_numeric_aggregate::STATEMENT_TIMEOUT_SQL;
use axum::http::StatusCode;
use chrono::{DateTime, SecondsFormat, Utc};
use cursor::{CursorKind, decode_cursor, encode_cursor, sha256_hex, stable_stringify};
use futures_util::TryStreamExt;
use group::{build_group_sql, continuation_fits, render_groups};
use predicate::{coerce_int, json_type_name, plan_predicate, validate_predicate};
use preview::read_preview;
use serde_json::{Value, json};
use sql::{build_sql, is_statement_timeout, timeout_payload};
use sqlx::Connection;

const DOMAIN_UNAVAILABLE: &str = "Observability storage domain is not available";
const QUERY_DEADLINE: std::time::Duration = std::time::Duration::from_secs(5);
const MAX_TRACE_BYTES: usize = 8 * 1024 * 1024;
const ROOT_UNDEFINED: &str = "Invalid input: expected object, received undefined";
static ADMISSION: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
const GENERIC: &str = "The value does not match the trace-query request contract";
const PAGINATION_CONFLICT: &str = "Trace queries cannot combine keyset and page pagination";
const GROUP_PAGINATION: &str = "Grouped trace queries do not support page pagination";
const AGGREGATED_ROOTS: &str = "Aggregated trace roots are not supported by this server";
const NON_ENV_WHERE: &str = "The trace predicate is not supported by this server";
const TIME_RANGE_ORDER: &str = "`from` must be earlier than `to`";
const GROUP_ORDER: &str = "Grouped trace queries use fixed threadId ordering";
const NUMERIC_SORT: [&str; 2] = ["timeToFirstChunkMs", "timeToFirstTokenMs"];

#[derive(Debug)]
struct Issue {
    path: Vec<Value>,
    code: &'static str,
    message: String,
}

#[derive(Debug)]
pub(super) enum AggregateWhere {
    Root(Planned),
    Related,
}

pub(super) fn plan_aggregate_where(predicate: &Value) -> Result<AggregateWhere, Vec<Value>> {
    let mut issues = Vec::new();
    let mut path = vec!["where".into()];
    validate_predicate(predicate, &mut issues);
    if issues.is_empty() {
        let mut nodes = 0;
        let plan = plan_predicate(
            predicate,
            &mut path,
            &mut issues,
            "trace",
            false,
            1,
            &mut nodes,
        );
        if issues.is_empty()
            && let Some(plan) = plan
        {
            return Ok(
                if plan.has_relation() && !spans_relation_executable(&plan) {
                    AggregateWhere::Related
                } else {
                    AggregateWhere::Root(plan)
                },
            );
        }
    }
    if issues.is_empty() {
        issues.push(Issue {
            path,
            code: "invalid_request",
            message: "Invalid trace predicate".into(),
        });
    }
    Err(issues
        .into_iter()
        .map(|i| json!({"path":i.path,"code":i.code,"message":i.message}))
        .collect())
}

pub(super) use predicate::normalize_path;
pub(super) use predicate::valid_leaf as valid_predicate_leaf;
pub(crate) use sql::RELATED_SCOPE;
pub(crate) use sql::compile_root;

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
    planned: Option<Planned>,
    limit: i64,
    binding: String,
    grouped: bool,
    cursor_sort: Option<String>,
    cursor_trace: Option<String>,
    cursor_thread: Option<String>,
}

#[derive(Debug)]
pub(super) enum Planned {
    Comparison {
        field: String,
        operator: String,
        value: Value,
    },
    Presence {
        field: String,
        operator: String,
    },
    Membership {
        field: String,
        operator: String,
        values: Vec<Value>,
    },
    Text {
        field: String,
        operator: String,
        value: Value,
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

/// The native route executes exact environment equality at the root and the
/// same-span relation allowlist below; anything else valid stays a 501.
const SPAN_EXEC_FIELDS: [&str; 5] = ["name", "spanType", "status", "model", "provider"];

fn predicate_executable(planned: &Planned) -> bool {
    match planned {
        Planned::Comparison {
            field,
            operator,
            value,
        } => field == "environment" && operator == "eq" && value.is_string(),
        Planned::Relation {
            collection,
            predicate,
            ..
        } => collection == "spans" && span_child_executable(predicate),
        Planned::Boolean { args, .. } => args.iter().all(predicate_executable),
        Planned::Not(inner) => predicate_executable(inner),
        Planned::Membership { .. } | Planned::Presence { .. } | Planned::Text { .. } => false,
    }
}

fn spans_relation_executable(planned: &Planned) -> bool {
    match planned {
        Planned::Relation {
            collection,
            predicate,
            ..
        } => collection == "spans" && span_child_executable(predicate),
        Planned::Boolean { args, .. } => args.iter().all(spans_relation_executable),
        Planned::Not(inner) => spans_relation_executable(inner),
        _ => true,
    }
}

fn span_child_executable(planned: &Planned) -> bool {
    match planned {
        Planned::Comparison {
            field,
            operator,
            value,
        } => {
            SPAN_EXEC_FIELDS.contains(&field.as_str())
                && matches!(operator.as_str(), "eq" | "ne")
                && value.is_string()
        }
        Planned::Membership {
            field,
            operator,
            values,
            ..
        } => {
            SPAN_EXEC_FIELDS.contains(&field.as_str())
                && matches!(operator.as_str(), "in" | "notIn")
                && values.iter().all(Value::is_string)
        }
        Planned::Presence { field, operator } => {
            (field == "error" || SPAN_EXEC_FIELDS.contains(&field.as_str()))
                && matches!(operator.as_str(), "exists" | "notExists")
        }
        Planned::Boolean { args, .. } => args.iter().all(span_child_executable),
        Planned::Not(inner) => span_child_executable(inner),
        Planned::Relation { .. } | Planned::Text { .. } => false,
    }
}

impl Planned {
    fn has_relation(&self) -> bool {
        match self {
            Self::Relation { .. } => true,
            Self::Boolean { args, .. } => args.iter().any(Self::has_relation),
            Self::Not(inner) => inner.has_relation(),
            _ => false,
        }
    }

    fn to_value(&self) -> Value {
        match self {
            Planned::Comparison {
                field,
                operator,
                value,
            } => json!({
                "type": "comparison", "field": field, "operator": operator, "value": value,
            }),
            Planned::Presence { field, operator } => json!({
                "type": "presence", "field": field, "operator": operator,
            }),
            Planned::Membership {
                field,
                operator,
                values,
            } => json!({
                "type": "membership", "field": field, "operator": operator, "values": values,
            }),
            Planned::Text {
                field,
                operator,
                value,
            } => json!({
                "type": "text", "field": field, "operator": operator, "value": value,
            }),
            Planned::Boolean { operator, args } => json!({
                "type": "boolean", "operator": operator, "args": args.iter().map(Planned::to_value).collect::<Vec<_>>(),
            }),
            Planned::Not(inner) => json!({"type": "not", "arg": inner.to_value()}),
            Planned::Relation {
                collection,
                quantifier,
                predicate,
            } => json!({
                "type": "relation", "collection": collection, "quantifier": quantifier,
                "predicate": predicate.to_value(),
            }),
        }
    }
}

pub(super) enum Reply {
    Json(StatusCode, Value),
    Encoded(Vec<u8>),
}

fn resource_limit() -> Reply {
    Reply::Json(
        StatusCode::SERVICE_UNAVAILABLE,
        json!({"code":"TRACE_QUERY_RESOURCE_LIMIT","message":"The query exceeded its resource limits"}),
    )
}

pub(super) async fn handle(
    pool: &sqlx::PgPool,
    parsed: Option<Value>,
    local: bool,
) -> Result<Reply, String> {
    match parse_query(parsed.as_ref()) {
        Err(Rejection::Validation(issues)) => Ok(Reply::Json(
            StatusCode::UNPROCESSABLE_ENTITY,
            json!({
                "code":"TRACE_QUERY_INVALID",
                "message":"The trace query is invalid",
                "issues": issues.into_iter().map(|issue| json!({
                    "code":issue.code,"path":issue.path,"message":issue.message,
                })).collect::<Vec<_>>(),
            }),
        )),
        Err(Rejection::CursorMalformed) => Ok(Reply::Json(
            StatusCode::BAD_REQUEST,
            json!({"code":"TRACE_QUERY_CURSOR_MALFORMED","message":"The query cursor is malformed"}),
        )),
        Err(Rejection::CursorConflict) => Ok(Reply::Json(
            StatusCode::CONFLICT,
            json!({"code":"TRACE_QUERY_CURSOR_CONFLICT","message":"The cursor does not match the query"}),
        )),
        Err(Rejection::Unsupported(message)) => Ok(Reply::Json(
            StatusCode::NOT_IMPLEMENTED,
            json!({"code":"TRACE_QUERY_UNSUPPORTED","message":message}),
        )),
        Ok(plan) => {
            if !local {
                return Ok(Reply::Json(
                    StatusCode::NOT_IMPLEMENTED,
                    json!({"error": DOMAIN_UNAVAILABLE}),
                ));
            }
            let Ok(_permit) = ADMISSION.try_acquire() else {
                return Ok(Reply::Json(
                    StatusCode::SERVICE_UNAVAILABLE,
                    json!({"error":"Trace query is busy"}),
                ));
            };
            match tokio::time::timeout(QUERY_DEADLINE, run_query(pool, &plan)).await {
                Ok(Ok(page)) => {
                    let rendered = if plan.grouped {
                        let rendered = render_groups(page, &plan.binding);
                        if let Some(token) = rendered
                            .get("page")
                            .and_then(|page| page.get("next"))
                            .and_then(Value::as_str)
                            && !continuation_fits(parsed.as_ref(), token)
                        {
                            return Ok(resource_limit());
                        }
                        rendered
                    } else {
                        render_page(page, &plan.binding)?
                    };
                    encode_page(&rendered)
                }
                Ok(Err(ReadFailure::Budget)) => Ok(resource_limit()),
                Ok(Err(ReadFailure::Database(error))) if !is_statement_timeout(&error) => {
                    Err(error.to_string())
                }
                _ => Ok(Reply::Json(StatusCode::GATEWAY_TIMEOUT, timeout_payload())),
            }
        }
    }
}

fn parse_query(parsed: Option<&Value>) -> Result<Plan, Rejection> {
    let root_value = match parsed {
        Some(value) => value,
        None => {
            return Err(Rejection::Validation(vec![Issue {
                code: "invalid_request",
                path: vec![],
                message: ROOT_UNDEFINED.to_owned(),
            }]));
        }
    };
    let root = match root_value {
        Value::Object(root) => root,
        other => {
            return Err(Rejection::Validation(vec![Issue {
                code: "invalid_request",
                path: vec![],
                message: format!(
                    "Invalid input: expected object, received {}",
                    json_type_name(&other)
                ),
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
                issues.push(Issue {
                    code: "invalid_request",
                    path: vec!["rootSource".into()],
                    message: GENERIC.to_owned(),
                });
                None
            }
        },
    };
    if let Some(source) = root_source {
        if source != "legacy" && source != "aggregated" {
            issues.push(Issue {
                code: "invalid_request",
                path: vec!["rootSource".into()],
                message: GENERIC.to_owned(),
            });
        }
    }

    // timeRange object {from,to} offset datetimes
    let time_range = match root.get("timeRange") {
        None => {
            issues.push(Issue {
                code: "invalid_request",
                path: vec!["timeRange".into()],
                message: GENERIC.to_owned(),
            });
            None
        }
        Some(Value::Object(tr)) => {
            push_strict(tr, &["from", "to"], &["timeRange".into()], &mut issues);
            let from = parse_time_bound(tr, "from", &mut issues);
            let to = parse_time_bound(tr, "to", &mut issues);
            from.zip(to)
        }
        Some(other) => {
            issues.push(Issue {
                code: "invalid_request",
                path: vec!["timeRange".into()],
                message: GENERIC.to_owned(),
            });
            let _ = other;
            None
        }
    };

    let where_obj = root.get("where");
    if let Some(predicate) = where_obj {
        validate_predicate(predicate, &mut issues);
    }

    // group {by:["threadId"]}
    let group_present = match root.get("group") {
        None => false,
        Some(Value::Object(g)) => {
            push_strict(g, &["by"], &["group".into()], &mut issues);
            match g.get("by") {
                Some(Value::Array(by)) if by.len() == 1 => {
                    if by[0].as_str() != Some("threadId") {
                        issues.push(Issue {
                            code: "invalid_request",
                            path: vec!["group".into(), "by".into(), 0.into()],
                            message: GENERIC.to_owned(),
                        });
                    }
                }
                _ => issues.push(Issue {
                    code: "invalid_request",
                    path: vec!["group".into(), "by".into()],
                    message: GENERIC.to_owned(),
                }),
            }
            true
        }
        Some(_) => {
            issues.push(Issue {
                code: "invalid_request",
                path: vec!["group".into()],
                message: GENERIC.to_owned(),
            });
            true
        }
    };

    // orderBy [{field,direction}]
    require_type(&root, "orderBy", "array", &mut issues);
    let mut order_field = "startedAt".to_owned();
    let mut order_direction = "desc".to_owned();
    let mut order_present = false;
    if let Some(Value::Array(ob)) = root.get("orderBy") {
        order_present = true;
        if ob.len() != 1 {
            issues.push(Issue {
                code: "invalid_request",
                path: vec!["orderBy".into()],
                message: GENERIC.to_owned(),
            });
        } else {
            match &ob[0] {
                Value::Object(oe) => {
                    push_strict(
                        oe,
                        &["field", "direction"],
                        &["orderBy".into(), 0.into()],
                        &mut issues,
                    );
                    match oe.get("field").and_then(Value::as_str) {
                        Some("startedAt")
                        | Some("endedAt")
                        | Some("timeToFirstChunkMs")
                        | Some("timeToFirstTokenMs") => {
                            order_field = oe["field"].as_str().unwrap_or("startedAt").to_owned()
                        }
                        _ => issues.push(Issue {
                            code: "invalid_request",
                            path: vec!["orderBy".into(), 0.into(), "field".into()],
                            message: GENERIC.to_owned(),
                        }),
                    }
                    match oe.get("direction").and_then(Value::as_str) {
                        Some("asc") | Some("desc") => {
                            order_direction = oe["direction"].as_str().unwrap_or("desc").to_owned()
                        }
                        _ => issues.push(Issue {
                            code: "invalid_request",
                            path: vec!["orderBy".into(), 0.into(), "direction".into()],
                            message: GENERIC.to_owned(),
                        }),
                    }
                }
                _ => issues.push(Issue {
                    code: "invalid_request",
                    path: vec!["orderBy".into(), 0.into()],
                    message: GENERIC.to_owned(),
                }),
            }
        }
    }

    // page {limit?,after?}
    require_type(&root, "page", "object", &mut issues);
    let mut limit: i64 = 100;
    let mut after_cursor: Option<String> = None;
    if let Some(Value::Object(page)) = root.get("page") {
        push_strict(page, &["limit", "after"], &["page".into()], &mut issues);
        if let Some(l) = page.get("limit") {
            match l {
                Value::Number(n) => match n.as_f64() {
                    Some(n) if n.fract() == 0.0 && (1.0..=1000.0).contains(&n) => limit = n as i64,
                    _ => issues.push(Issue {
                        code: "invalid_request",
                        path: vec!["page".into(), "limit".into()],
                        message: GENERIC.to_owned(),
                    }),
                },
                _ => issues.push(Issue {
                    code: "invalid_request",
                    path: vec!["page".into(), "limit".into()],
                    message: GENERIC.to_owned(),
                }),
            }
        }
        match page.get("after") {
            None | Some(Value::Null) => {}
            Some(Value::String(s)) if !s.is_empty() => after_cursor = Some(s.clone()),
            _ => issues.push(Issue {
                code: "invalid_request",
                path: vec!["page".into(), "after".into()],
                message: GENERIC.to_owned(),
            }),
        }
    }

    // pagination {page?,perPage?} coerce
    require_type(&root, "pagination", "object", &mut issues);
    let mut pagination_present = false;
    if let Some(Value::Object(pag)) = root.get("pagination") {
        pagination_present = true;
        if let Some(p) = pag.get("page") {
            match coerce_int(p) {
                Some(v) if v >= 0 => {}
                _ => issues.push(Issue {
                    code: "invalid_request",
                    path: vec!["pagination".into(), "page".into()],
                    message: GENERIC.to_owned(),
                }),
            }
        }
        if let Some(p) = pag.get("perPage") {
            match coerce_int(p) {
                Some(v) if (1..=100).contains(&v) => {}
                _ => issues.push(Issue {
                    code: "invalid_request",
                    path: vec!["pagination".into(), "perPage".into()],
                    message: GENERIC.to_owned(),
                }),
            }
        }
    }

    // mode literal
    require_type(&root, "mode", "string", &mut issues);
    let mut mode_delta = false;
    if let Some(Value::String(m)) = root.get("mode") {
        if m == "delta" {
            mode_delta = true;
        } else {
            issues.push(Issue {
                code: "invalid_request",
                path: vec!["mode".into()],
                message: GENERIC.to_owned(),
            });
        }
    }

    // top-level after / limit (delta only)
    let top_after = root.get("after");
    let top_limit = root.get("limit");
    if let Some(Value::String(s)) = top_after {
        if s.is_empty() {
            issues.push(Issue {
                code: "invalid_request",
                path: vec!["after".into()],
                message: GENERIC.to_owned(),
            });
        }
    } else if top_after.is_some() {
        issues.push(Issue {
            code: "invalid_request",
            path: vec!["after".into()],
            message: GENERIC.to_owned(),
        });
    }
    if let Some(l) = top_limit {
        match coerce_int(l) {
            Some(v) if (1..=100).contains(&v) => {}
            _ => issues.push(Issue {
                code: "invalid_request",
                path: vec!["limit".into()],
                message: GENERIC.to_owned(),
            }),
        }
    }

    // unrecognized top-level keys
    push_unrecognized(&root, &mut issues);

    // superRefine
    if root_source == Some("aggregated") && mode_delta {
        issues.push(Issue {
            code: "invalid_request",
            path: vec!["rootSource".into()],
            message: GENERIC.to_owned(),
        });
    }
    if mode_delta {
        for field in ["page", "pagination", "group", "orderBy"] {
            if root.get(field).is_some() {
                issues.push(Issue {
                    code: "invalid_request",
                    path: vec![field.into()],
                    message: GENERIC.to_owned(),
                });
            }
        }
    } else {
        for field in ["after", "limit"] {
            if root.get(field).is_some() {
                issues.push(Issue {
                    code: "invalid_request",
                    path: vec![field.into()],
                    message: GENERIC.to_owned(),
                });
            }
        }
    }
    if root.get("page").is_some() && pagination_present {
        issues.push(Issue {
            code: "invalid_request",
            path: vec!["pagination".into()],
            message: PAGINATION_CONFLICT.to_owned(),
        });
    }
    if group_present && pagination_present {
        issues.push(Issue {
            code: "invalid_request",
            path: vec!["pagination".into()],
            message: GROUP_PAGINATION.to_owned(),
        });
    }

    if !issues.is_empty() {
        return Err(Rejection::Validation(issues));
    }

    // aggregated root unsupported (before planning)
    if root_source == Some("aggregated") {
        return Err(Rejection::Unsupported(AGGREGATED_ROOTS.to_owned()));
    }

    let Some((from_dt, to_dt)) = time_range else {
        return Err(Rejection::Validation(vec![Issue {
            code: "invalid_request",
            path: vec!["timeRange".into()],
            message: GENERIC.to_owned(),
        }]));
    };
    if from_dt.timestamp_millis() >= to_dt.timestamp_millis() {
        return Err(Rejection::Validation(vec![Issue {
            code: "invalid_time_range",
            path: vec!["timeRange".into()],
            message: TIME_RANGE_ORDER.to_owned(),
        }]));
    }
    let from_iso = from_dt.to_rfc3339_opts(SecondsFormat::Millis, true);
    let to_iso = to_dt.to_rfc3339_opts(SecondsFormat::Millis, true);

    if group_present && order_present {
        return Err(Rejection::Validation(vec![Issue {
            code: "group_order_not_supported",
            path: vec!["orderBy".into()],
            message: GROUP_ORDER.to_owned(),
        }]));
    }

    // plan where with pinned indexed paths and depth bound
    let mut plan_issues: Vec<Issue> = Vec::new();
    let mut pred_path = vec!["where".into()];
    let mut pred_nodes = 0u32;
    let planned = where_obj.and_then(|w| {
        plan_predicate(
            w,
            &mut pred_path,
            &mut plan_issues,
            "trace",
            false,
            1,
            &mut pred_nodes,
        )
    });
    if !plan_issues.is_empty() {
        return Err(Rejection::Validation(plan_issues));
    }
    if where_obj.is_some() && planned.is_none() {
        return Err(Rejection::Unsupported(NON_ENV_WHERE.to_owned()));
    }

    // binding over normalized selection
    let mut material = serde_json::Map::new();
    if group_present {
        material.insert(
            "orderBy".into(),
            json!({"direction": "asc", "field": "threadId"}),
        );
        material.insert("result".into(), json!("groups"));
    } else {
        material.insert(
            "orderBy".into(),
            json!({"direction": order_direction, "field": order_field}),
        );
        material.insert("result".into(), json!("traces"));
    }
    material.insert("timeRange".into(), json!({"from": from_iso, "to": to_iso}));
    material.insert("scope".into(), json!("local"));
    if let Some(p) = &planned {
        material.insert("where".into(), p.to_value());
    }
    let material_string = stable_stringify(&Value::Object(material));
    let binding = sha256_hex(&material_string);

    // cursor decode for keyset
    let mut cursor_sort = None;
    let mut cursor_trace = None;
    let mut cursor_thread = None;
    if let Some(raw) = after_cursor {
        let expected = if group_present { "groups" } else { "traces" };
        match decode_cursor(&raw, &binding, expected)? {
            CursorKind::Traces {
                sort_value,
                trace_id,
            } => {
                if !NUMERIC_SORT.contains(&order_field.as_str()) && !sort_value.is_string() {
                    return Err(Rejection::CursorMalformed);
                }
                cursor_sort = sort_value.as_str().map(str::to_owned);
                cursor_trace = Some(trace_id);
            }
            CursorKind::Groups { thread_id } => cursor_thread = Some(thread_id),
        }
    }

    // store support asserts
    if pagination_present {
        return Err(Rejection::Unsupported(
            "Page pagination is not supported by this server".to_owned(),
        ));
    }
    if mode_delta {
        return Err(Rejection::Unsupported(
            "Delta trace queries are not supported by this server".to_owned(),
        ));
    }
    if order_field != "startedAt" || order_direction != "desc" {
        return Err(Rejection::Unsupported(
            "Only startedAt-desc ordering is supported by this server".to_owned(),
        ));
    }
    if planned
        .as_ref()
        .is_some_and(|predicate| !predicate_executable(predicate))
    {
        return Err(Rejection::Unsupported(NON_ENV_WHERE.to_owned()));
    }
    Ok(Plan {
        from_iso,
        to_iso,
        planned,
        limit,
        binding,
        grouped: group_present,
        cursor_sort,
        cursor_trace,
        cursor_thread,
    })
}

fn parse_time_bound(
    range: &serde_json::Map<String, Value>,
    key: &str,
    issues: &mut Vec<Issue>,
) -> Option<DateTime<Utc>> {
    let value = range.get(key);
    let bound = value.and_then(Value::as_str).and_then(parse_offset);
    if bound.is_none() {
        let message = match value {
            Some(Value::String(_)) => "Invalid ISO datetime".to_owned(),
            _ => invalid_type("string", value),
        };
        issues.push(Issue {
            code: "invalid_request",
            path: vec!["timeRange".into(), key.into()],
            message,
        });
    }
    bound
}

fn invalid_type(expected: &str, actual: Option<&Value>) -> String {
    let actual = actual.map(json_type_name).unwrap_or("undefined");
    format!("Invalid input: expected {expected}, received {actual}")
}

fn require_type(
    object: &serde_json::Map<String, Value>,
    key: &str,
    expected: &str,
    issues: &mut Vec<Issue>,
) {
    if let Some(value) = object
        .get(key)
        .filter(|value| json_type_name(value) != expected)
    {
        issues.push(Issue {
            code: "invalid_request",
            path: vec![key.into()],
            message: invalid_type(expected, Some(value)),
        });
    }
}

fn push_strict(
    obj: &serde_json::Map<String, Value>,
    allowed: &[&str],
    path: &[Value],
    issues: &mut Vec<Issue>,
) {
    for key in obj.keys() {
        if !allowed.contains(&key.as_str()) {
            issues.push(Issue {
                code: "invalid_request",
                path: path.to_vec(),
                message: GENERIC.to_owned(),
            });
            return;
        }
    }
}

fn push_unrecognized(root: &serde_json::Map<String, Value>, issues: &mut Vec<Issue>) {
    const ALLOWED: [&str; 10] = [
        "rootSource",
        "timeRange",
        "where",
        "group",
        "orderBy",
        "page",
        "pagination",
        "mode",
        "after",
        "limit",
    ];
    for key in root.keys() {
        if !ALLOWED.contains(&key.as_str()) {
            issues.push(Issue {
                code: "invalid_request",
                path: vec![],
                message: GENERIC.to_owned(),
            });
            return;
        }
    }
}

pub(super) fn parse_offset(s: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(s)
        .ok()
        .map(|dt| dt.with_timezone(&Utc))
}

#[derive(Debug)]
enum ReadFailure {
    Database(sqlx::Error),
    Budget,
}

impl From<sqlx::Error> for ReadFailure {
    fn from(error: sqlx::Error) -> Self {
        Self::Database(error)
    }
}

fn js_trim(text: &str) -> &str {
    text.trim_matches(is_whitespace)
}

struct TracePage {
    rows: Vec<String>,
    has_more: bool,
}

async fn run_query(pool: &sqlx::PgPool, plan: &Plan) -> Result<TracePage, ReadFailure> {
    // Acquire and mark close-on-drop before BEGIN so a connection cancelled
    // mid-BEGIN is discarded rather than returned to the pool dirty.
    let mut connection = pool.acquire().await?;
    connection.close_on_drop();
    let mut transaction = connection.begin_with("BEGIN READ ONLY").await?;
    let outcome = async {
        sqlx::query(STATEMENT_TIMEOUT_SQL)
            .execute(&mut *transaction)
            .await?;
        fetch_query(&mut *transaction, plan).await
    }
    .await;
    match transaction.rollback().await {
        Ok(()) => connection.return_to_pool().await,
        Err(error) => {
            tracing::warn!(%error, "Trace query transaction did not close cleanly");
            return outcome.and(Err(ReadFailure::Database(error)));
        }
    }
    outcome
}

async fn fetch_query(
    connection: &mut sqlx::postgres::PgConnection,
    plan: &Plan,
) -> Result<TracePage, ReadFailure> {
    let (sql, plan_binds) = if plan.grouped {
        build_group_sql(plan)
    } else {
        build_sql(plan)
    };
    let mut query = sqlx::query_as::<_, (bool, Option<String>)>(&sql);
    query = query.bind(&plan.from_iso).bind(&plan.to_iso);
    for value in &plan_binds {
        query = match value {
            Value::String(text) => query.bind(text),
            Value::Number(number) => query.bind(number.as_f64().unwrap_or_default()),
            Value::Bool(flag) => query.bind(flag),
            other => query.bind(other),
        };
    }
    if let (Some(sort), Some(trace)) = (&plan.cursor_sort, &plan.cursor_trace) {
        query = query.bind(sort).bind(trace);
    }
    query = query.bind(plan.limit + 1);
    let mut stream = query.fetch(connection);
    let mut bytes = 0;
    let mut page = TracePage {
        rows: Vec::new(),
        has_more: false,
    };
    while let Some((lookahead, row)) = stream.try_next().await? {
        if lookahead {
            page.has_more = true;
            continue;
        }
        let row = row.ok_or(ReadFailure::Budget)?;
        bytes += row.len();
        if bytes > MAX_TRACE_BYTES {
            return Err(ReadFailure::Budget);
        }
        page.rows.push(row);
    }
    Ok(page)
}

fn render_page(page: TracePage, binding: &str) -> Result<Value, String> {
    let mut traces = Vec::with_capacity(page.rows.len());
    let mut next = None;
    let row_count = page.rows.len();
    for (index, row) in page.rows.into_iter().enumerate() {
        let mut trace: serde_json::Map<String, Value> =
            serde_json::from_str(&row).map_err(|error| error.to_string())?;
        let sort = trace.remove("_sortAt");
        if page.has_more && index + 1 == row_count {
            let trace_id = trace
                .get("traceId")
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty());
            if let Some((trace_id, sort)) = trace_id.zip(sort) {
                next = Some(encode_cursor(binding, sort, trace_id));
            }
        }
        for (key, raw, payload) in [
            ("inputPreview", "_inputRaw", "_inputPayload"),
            ("outputPreview", "_outputRaw", "_outputPayload"),
            ("errorPreview", "_errorRaw", "_errorPayload"),
        ] {
            let raw = trace.remove(raw);
            let payload = trace.remove(payload).unwrap_or(Value::Null);
            trace.insert(key.to_owned(), read_preview(raw.as_ref(), &payload));
        }
        traces.push(trace);
    }
    Ok(json!({"traces": traces, "page": {"next": next}}))
}

fn encode_page(page: &Value) -> Result<Reply, String> {
    struct CappedBody(Vec<u8>);
    impl std::io::Write for CappedBody {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            if bytes.len() > MAX_TRACE_BYTES - self.0.len() {
                return Err(std::io::Error::from(std::io::ErrorKind::FileTooLarge));
            }
            self.0.extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    let mut body = CappedBody(Vec::new());
    match serde_json::to_writer(&mut body, page) {
        Ok(()) => Ok(Reply::Encoded(body.0)),
        Err(error) if error.io_error_kind() == Some(std::io::ErrorKind::FileTooLarge) => {
            Ok(resource_limit())
        }
        Err(error) => Err(error.to_string()),
    }
}
