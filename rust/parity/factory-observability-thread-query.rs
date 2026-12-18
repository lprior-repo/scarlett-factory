use axum::http::StatusCode;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use chrono::{DateTime, SecondsFormat};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use sqlx::{Connection, PgPool};

const BODY_ISSUE: &str = "The value does not match the thread-query request contract";
const MAX_ROWS: u64 = 100;
const MAX_LEGACY: u64 = 1000;
const MAX_CURSOR: usize = 8192;
const QUERY_DEADLINE: std::time::Duration = std::time::Duration::from_secs(5);
const STATEMENT_TIMEOUT_SQL: &str = "SELECT set_config('statement_timeout', LEAST(COALESCE(NULLIF(setting::int, 0), 4000), 4000)::text, true) FROM pg_settings WHERE name = 'statement_timeout'";
static ADMISSION: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);

#[cfg(test)]
#[path = "factory-observability-thread-query-tests.rs"]
mod tests;

const THREAD_FIELDS: [&str; 23] = [
    "threadId", "organizationId", "firstTraceId", "lastTraceId", "resourceId", "userId",
    "entityType", "entityId", "entityName", "entityVersionId", "runId", "sessionId",
    "requestId", "serviceName", "experimentId", "environment", "executionSource", "status",
    "startedAt", "endedAt", "traceCount", "timeToFirstChunkMs", "timeToFirstTokenMs",
];
const ROOTS_CTE: &str = r#"roots AS MATERIALIZED (
    SELECT current_root.* FROM (
        SELECT c.*, row_number() OVER (
            PARTITION BY c."traceId"
            ORDER BY marker.cursor_id DESC NULLS LAST, c."spanId" COLLATE "C"
        ) AS root_rank
        FROM public.mastra_ai_spans c
        LEFT JOIN LATERAL (
            SELECT event.cursor_id FROM public.scarlett_span_changes event
            WHERE event.trace_id = c."traceId" AND event.span_id = c."spanId"
            ORDER BY event.cursor_id DESC LIMIT 1
        ) marker ON true
        WHERE c."parentSpanId" IS NULL
    ) current_root
    WHERE current_root.root_rank = 1
      AND (current_root."organizationId" IS NULL OR current_root."organizationId" = 'local')
      AND (current_root."userId" IS NULL OR current_root."userId" = 'local')
)"#;

#[derive(Debug)]
enum ThreadPredicate {
    Boolean { operator: String, args: Vec<ThreadPredicate> },
    Not(Box<ThreadPredicate>),
    Traces { quantifier: String, predicate: super::observability_trace_query::Planned },
}

#[derive(Debug)]
enum RowPredicate {
    Compare { field: String, operator: String, value: Value },
    Membership { field: String, operator: String, values: Vec<Value> },
    Presence { field: String, operator: String },
    Boolean { operator: String, args: Vec<RowPredicate> },
    Not(Box<RowPredicate>),
}

struct RequestPage {
    limit: u64,
    after: Option<String>,
}

struct Cursor {
    thread_id: String,
    organization_id: Option<String>,
    sort_value: String,
}

pub(super) async fn handle(
    pool: &PgPool,
    body: Option<Value>,
    local: bool,
) -> Result<(StatusCode, Value), String> {
    if !local {
        return Ok((StatusCode::NOT_IMPLEMENTED, json!({"code":"TRACE_QUERY_UNSUPPORTED","message":"Thread queries require a newer observability storage adapter. Please upgrade."})));
    }
    let Some(Value::Object(root)) = body.as_ref() else {
        return Ok(validation_error("The thread query is invalid", vec![json!({"code":"invalid_request","path":[],"message":if body.is_none() {"Invalid input: expected object, received undefined"} else {"Invalid input: expected object"}})]));
    };
    if root.contains_key("timeRange") {
        query_rows(pool, root).await
    } else {
        query_legacy(pool, root).await
    }
}

async fn query_rows(pool: &PgPool, root: &Map<String, Value>) -> Result<(StatusCode, Value), String> {
    let plan = match parse_rows(root) {
        Ok(plan) => plan,
        Err(issues) => return Ok(query_error("The thread query is invalid", issues)),
    };
    let Ok(_permit) = ADMISSION.try_acquire() else {
        return Ok((StatusCode::SERVICE_UNAVAILABLE, json!({"code":"TRACE_QUERY_RESOURCE_LIMIT","message":"The query exceeded its resource limits"})));
    };
    let (sql, binds) = build_rows_sql(&plan);
    let rows = match tokio::time::timeout(QUERY_DEADLINE, fetch_page(pool, &sql, &binds)).await {
        Err(_) => return Ok((StatusCode::GATEWAY_TIMEOUT, json!({"code":"TRACE_QUERY_EXECUTION_TIMEOUT","message":"The query exceeded the database execution timeout"}))),
        Ok(Err(error)) => return Err(error),
        Ok(Ok(rows)) => rows,
    };
    let has_more = rows.len() > plan.page.limit as usize;
    let mut page_rows = rows.into_iter().take(plan.page.limit as usize).collect::<Vec<_>>();
    for row in &mut page_rows {
        if let Some(object) = row.as_object_mut() {
            for (field, raw, payload) in [
                ("inputPreview", "_inputRaw", "_inputPayload"),
                ("outputPreview", "_outputRaw", "_outputPayload"),
                ("errorPreview", "_errorRaw", "_errorPayload"),
            ] {
                let raw_value = object.remove(raw);
                let payload_value = object.remove(payload).unwrap_or(Value::Null);
                object.insert(field.to_owned(), super::observability_trace_query::preview::read_preview(raw_value.as_ref(), &payload_value));
            }
        }
    }
    let next = if has_more {
        page_rows.last().and_then(|row| cursor_for_row(row, &plan.binding, plan.order_field))
    } else {
        None
    };
    Ok((StatusCode::OK, json!({"threads":page_rows,"page":{"next":next}})))
}

async fn query_legacy(pool: &PgPool, root: &Map<String, Value>) -> Result<(StatusCode, Value), String> {
    let plan = match parse_legacy(root) {
        Ok(plan) => plan,
        Err(issues) => return Ok(query_error("The trace query is invalid", issues)),
    };
    let Ok(_permit) = ADMISSION.try_acquire() else {
        return Ok((StatusCode::SERVICE_UNAVAILABLE, json!({"code":"TRACE_QUERY_RESOURCE_LIMIT","message":"The query exceeded its resource limits"})));
    };
    let (sql, binds) = build_legacy_sql(&plan);
    let rows = match tokio::time::timeout(QUERY_DEADLINE, fetch_page(pool, &sql, &binds)).await {
        Err(_) => return Ok((StatusCode::GATEWAY_TIMEOUT, json!({"code":"TRACE_QUERY_EXECUTION_TIMEOUT","message":"The query exceeded the database execution timeout"}))),
        Ok(Err(error)) => return Err(error),
        Ok(Ok(rows)) => rows,
    };
    let has_more = rows.len() > plan.page.limit as usize;
    let page_rows = rows.into_iter().take(plan.page.limit as usize).collect::<Vec<_>>();
    let next = if has_more {
        page_rows.last().and_then(|row| row.get("threadId").and_then(Value::as_str))
            .and_then(|thread_id| encode_legacy_cursor(&plan.binding, thread_id))
    } else {
        None
    };
    Ok((StatusCode::OK, json!({"threads":page_rows,"page":{"next":next}})))
}

struct RowsPlan {
    range_mode: String,
    range_field: String,
    from: String,
    to: String,
    order_field: String,
    order_direction: String,
    page: RequestPage,
    predicate: Option<RowPredicate>,
    cursor: Option<Cursor>,
    binding: String,
}

struct LegacyPlan {
    from: String,
    to: String,
    trace_predicate: Option<super::observability_trace_query::Planned>,
    thread_predicate: Option<ThreadPredicate>,
    page: RequestPage,
    cursor: Option<String>,
    binding: String,
}

fn parse_rows(root: &Map<String, Value>) -> Result<RowsPlan, Vec<Value>> {
    let mut issues = Vec::new();
    strict_keys(root, &["timeRange", "where", "orderBy", "page"], &[], &mut issues);
    let mut range_mode = String::new();
    let mut range_field = "startedAt".to_owned();
    let mut from = String::new();
    let mut to = String::new();
    parse_row_range(root.get("timeRange"), &mut range_mode, &mut range_field, &mut from, &mut to, &mut issues);
    let (order_field, order_direction) = parse_order(root.get("orderBy"), &mut issues);
    let page = parse_page(root.get("page"), MAX_ROWS, 25, false, &mut issues);
    let predicate = root.get("where").map(|v| parse_row_predicate(v, &mut issues)).flatten();
    if !issues.is_empty() { return Err(issues); }
    let binding = rows_binding(&range_mode, &range_field, &from, &to, predicate.as_ref(), &order_field, &order_direction);
    let cursor = match page.after.as_deref() {
        Some(raw) => match decode_rows_cursor(raw, &binding) {
            Ok(cursor) => Some(cursor),
            Err(conflict) => return Err(vec![json!({"code":"invalid_request","path":["page","after"],"message":if conflict {"Cursor does not match the normalized query"} else {"Invalid thread query cursor"}})]),
        },
        None => None,
    };
    Ok(RowsPlan { range_mode, range_field, from, to, order_field, order_direction, page, predicate, cursor, binding })
}

fn parse_legacy(root: &Map<String, Value>) -> Result<LegacyPlan, Vec<Value>> {
    let mut issues = Vec::new();
    strict_keys(root, &["traces", "where", "page"], &[], &mut issues);
    let mut from = String::new();
    let mut to = String::new();
    let mut trace_predicate = None;
    match root.get("traces").and_then(Value::as_object) {
        Some(traces) => {
            strict_keys(traces, &["timeRange", "where"], &["traces"], &mut issues);
            parse_basic_range(traces.get("timeRange"), &["traces", "timeRange"], &mut from, &mut to, &mut issues);
            if let Some(value) = traces.get("where") {
                match super::observability_trace_query::plan_aggregate_where(value) {
                    Ok(super::observability_trace_query::AggregateWhere::Root(plan)) => trace_predicate = Some(plan),
                    Ok(super::observability_trace_query::AggregateWhere::Related) => issues.push(issue(vec!["traces".into(), "where".into()], "The trace predicate is not supported by this server")),
                    Err(values) => issues.extend(values),
                }
            }
        }
        _ => issues.push(issue(vec!["traces".into()], BODY_ISSUE)),
    }
    let thread_predicate = root.get("where").map(|v| parse_thread_predicate(v, &mut issues, &mut 0, 1)).flatten();
    if thread_predicate.as_ref().is_some_and(|predicate| thread_predicate_nodes(predicate) > 100) {
        issues.push(issue(vec![json!("where")], "Predicates are limited to 100 nodes and 12 levels"));
    }
    let page = parse_page(root.get("page"), MAX_LEGACY, 100, true, &mut issues);
    if !issues.is_empty() { return Err(issues); }
    let binding = legacy_binding(&from, &to, trace_predicate.as_ref(), thread_predicate.as_ref());
    let cursor = match page.after.as_deref() {
        Some(raw) => match decode_legacy_cursor(raw, &binding) {
            Ok(cursor) => Some(cursor),
            Err(conflict) => return Err(vec![json!({"code":"invalid_request","path":["page","after"],"message":if conflict {"Cursor does not match the normalized query"} else {"Invalid thread query cursor"}})]),
        },
        None => None,
    };
    Ok(LegacyPlan { from, to, trace_predicate, thread_predicate, page, cursor, binding })
}

fn parse_row_range(
    value: Option<&Value>, mode: &mut String, field: &mut String, from: &mut String, to: &mut String,
    issues: &mut Vec<Value>,
) {
    let Some(selector) = value.and_then(Value::as_object) else { issues.push(issue(vec!["timeRange".into()], BODY_ISSUE)); return; };
    if selector.len() != 1 { issues.push(issue(vec!["timeRange".into()], BODY_ISSUE)); return; }
    if selector.get("traces").is_some_and(|value| !value.is_object()) { issues.push(issue(vec![json!("timeRange"),json!("traces")], BODY_ISSUE)); return; }
    if let Some(traces) = selector.get("traces") {
        *mode = "traces".to_owned();
        parse_basic_range(Some(traces), &["timeRange", "traces"], from, to, issues);
    } else if let Some(threads) = selector.get("threads").and_then(Value::as_object) {
        *mode = "threads".to_owned();
        strict_keys(threads, &["from", "to", "field"], &["timeRange", "threads"], issues);
        *field = match threads.get("field").and_then(Value::as_str) {
            Some("startedAt") => "startedAt".to_owned(), Some("endedAt") => "endedAt".to_owned(),
            _ => { issues.push(issue(vec![json!("timeRange"),json!("threads"),json!("field")], BODY_ISSUE)); "endedAt".to_owned() }
        };
        parse_range_bounds(threads, &[json!("timeRange"),json!("threads")], from, to, issues);
    } else { issues.push(issue(vec!["timeRange".into()], BODY_ISSUE)); }
}

fn parse_basic_range(value: Option<&Value>, path: &[&str], from: &mut String, to: &mut String, issues: &mut Vec<Value>) {
    let Some(object) = value.and_then(Value::as_object) else { issues.push(issue(path.iter().map(|s|json!(s)).collect(), BODY_ISSUE)); return; };
    strict_keys(object, &["from", "to"], &path.iter().map(|s|json!(s)).collect::<Vec<_>>(), issues);
    parse_range_bounds(object, &path.iter().map(|s|json!(s)).collect::<Vec<_>>(), from, to, issues);
}

fn parse_range_bounds(object: &Map<String, Value>, path: &[Value], from: &mut String, to: &mut String, issues: &mut Vec<Value>) {
    *from = parse_timestamp(object.get("from"), &path_with(path, "from"), issues);
    *to = parse_timestamp(object.get("to"), &path_with(path, "to"), issues);
    if let (Ok(start), Ok(end)) = (DateTime::parse_from_rfc3339(from), DateTime::parse_from_rfc3339(to)) {
        if start >= end { issues.push(json!({"code":"invalid_time_range","path":path,"message":"The time range must be positive"})); }
    }
}

fn parse_timestamp(value: Option<&Value>, path: &[Value], issues: &mut Vec<Value>) -> String {
    let Some(text) = value.and_then(Value::as_str) else { issues.push(issue(path.to_vec(), BODY_ISSUE)); return String::new(); };
    match DateTime::parse_from_rfc3339(text) {
        Ok(dt) => dt.to_utc().to_rfc3339_opts(SecondsFormat::Millis, true),
        Err(_) => { issues.push(issue(path.to_vec(), BODY_ISSUE)); String::new() }
    }
}

fn parse_order(value: Option<&Value>, issues: &mut Vec<Value>) -> (String, String) {
    let Some(value) = value else { return ("endedAt".to_owned(), "desc".to_owned()); };
    let Some(items) = value.as_array().filter(|items| items.len() == 1) else { issues.push(issue(vec!["orderBy".into()], BODY_ISSUE)); return ("endedAt".to_owned(), "desc".to_owned()); };
    let Some(item) = items.first().and_then(Value::as_object) else { issues.push(issue(vec!["orderBy".into(),0.into()], BODY_ISSUE)); return ("endedAt".to_owned(), "desc".to_owned()); };
    strict_keys(item, &["field", "direction"], &[json!("orderBy"),json!(0)], issues);
    let field = match item.get("field").and_then(Value::as_str) { Some("startedAt") => "startedAt", Some("endedAt") => "endedAt", _ => { issues.push(issue(vec![json!("orderBy"),json!(0),json!("field")],BODY_ISSUE)); "endedAt" } };
    let direction = match item.get("direction").and_then(Value::as_str) { Some("asc") => "asc", Some("desc") => "desc", _ => { issues.push(issue(vec![json!("orderBy"),json!(0),json!("direction")],BODY_ISSUE)); "desc" } };
    (field.to_owned(), direction.to_owned())
}

fn parse_page(value: Option<&Value>, maximum: u64, default: u64, nullable_after: bool, issues: &mut Vec<Value>) -> RequestPage {
    let Some(value) = value else { return RequestPage { limit: default, after: None }; };
    let Some(page) = value.as_object() else { issues.push(issue(vec!["page".into()], BODY_ISSUE)); return RequestPage { limit: default, after: None }; };
    strict_keys(page, &["limit", "after"], &[json!("page")], issues);
    let limit = match page.get("limit") {
        None => default,
        Some(Value::Number(n)) if n.as_f64().is_some_and(f64::is_finite) && n.as_f64().is_some_and(|n| n.fract() == 0.0) => n.as_u64().filter(|n| (1..=maximum).contains(n)).unwrap_or_else(|| { issues.push(issue(vec![json!("page"),json!("limit")],BODY_ISSUE)); default }),
        Some(_) => { issues.push(issue(vec![json!("page"),json!("limit")],BODY_ISSUE)); default }
    };
    let after = match page.get("after") {
        None => None,
        Some(Value::Null) if nullable_after => None,
        Some(Value::String(s)) if !s.is_empty() && s.len() <= MAX_CURSOR => Some(s.clone()),
        _ => { issues.push(issue(vec![json!("page"),json!("after")],BODY_ISSUE)); None }
    };
    RequestPage { limit, after }
}

fn parse_row_predicate(value: &Value, issues: &mut Vec<Value>) -> Option<RowPredicate> {
    let mut nodes = 0_u32;
    parse_row_node(value, issues, &mut nodes, 1)
}

fn parse_row_node(value: &Value, issues: &mut Vec<Value>, nodes: &mut u32, depth: u32) -> Option<RowPredicate> {
    *nodes += 1;
    if depth > 12 || *nodes > 100 { issues.push(issue(vec!["where".into()], "Predicates are limited to 100 nodes and 12 levels")); return None; }
    let Some(object) = value.as_object() else { issues.push(issue(vec!["where".into()], BODY_ISSUE)); return None; };
    let op = object.get("op").and_then(Value::as_str).unwrap_or("");
    if matches!(op, "and" | "or") {
        strict_keys(object, &["op","args"], &[json!("where")], issues);
        let Some(args) = object.get("args").and_then(Value::as_array).filter(|args| !args.is_empty()) else { issues.push(issue(vec![json!("where"),json!("args")],BODY_ISSUE)); return None; };
        let planned = args.iter().filter_map(|arg| parse_row_node(arg, issues, nodes, depth+1)).collect();
        return Some(RowPredicate::Boolean { operator: op.to_owned(), args: planned });
    }
    if op == "not" {
        strict_keys(object, &["op","arg"], &[json!("where")], issues);
        return object.get("arg").and_then(|arg| parse_row_node(arg, issues, nodes, depth+1)).map(|arg| RowPredicate::Not(Box::new(arg)));
    }
    let (field, operator, value) = if matches!(op, "eq"|"ne"|"lt"|"lte"|"gt"|"gte") {
        strict_keys(object, &["op","left","right"], &[json!("where")], issues);
        let field = path_operand(object.get("left"));
        let value = literal_operand(object.get("right"));
        match (field, value) { (Some(field),Some(value)) => (field,op.to_owned(),value), _ => { issues.push(issue(vec![json!("where")],BODY_ISSUE)); return None; } }
    } else if matches!(op, "in"|"notIn") {
        strict_keys(object, &["op","value","set"], &[json!("where")], issues);
        let field = path_operand(object.get("value"));
        let set = object.get("set").and_then(Value::as_array).filter(|set| !set.is_empty() && set.len() <= 100);
        match (field,set) { (Some(field),Some(values)) if values.iter().all(|v| v.is_string() || v.is_number()) => {
            let values = values.clone();
            if values.iter().any(|v| v.is_string() != values[0].is_string()) { issues.push(issue(vec![json!("where"),json!("set")],"Membership values must be homogeneous and match the selected field type")); return None; }
            if !field_valid(&field, op, values.first()) { issues.push(issue(vec![json!("where"),json!("value"),json!("path")],"The predicate field or operator is not allowed here")); return None; }
            return Some(RowPredicate::Membership { field, operator:op.to_owned(), values });
        }, _ => { issues.push(issue(vec![json!("where")],BODY_ISSUE)); return None; } }
    } else if matches!(op,"exists"|"notExists") {
        strict_keys(object, &["op","path"], &[json!("where")], issues);
        let Some(field) = object.get("path").and_then(Value::as_str).map(super::observability_trace_query::normalize_path) else { issues.push(issue(vec![json!("where"),json!("path")],BODY_ISSUE)); return None; };
        if !field_valid(&field,op,None) { issues.push(issue(vec![json!("where"),json!("path")],"The predicate field or operator is not allowed here")); return None; }
        return Some(RowPredicate::Presence { field, operator:op.to_owned() });
    } else { issues.push(issue(vec![json!("where"),json!("op")],BODY_ISSUE)); return None; };
    let field = super::observability_trace_query::normalize_path(&field);
    if !field_valid(&field,&operator,Some(&value)) { issues.push(issue(vec![json!("where"),json!("left"),json!("path")],"The predicate field or operator is not allowed here")); return None; }
    let value = if matches!(field.as_str(),"startedAt"|"endedAt") {
        DateTime::parse_from_rfc3339(value.as_str().unwrap_or_default())
            .map(|timestamp| json!(timestamp.to_utc().to_rfc3339_opts(SecondsFormat::Millis, true)))
            .unwrap_or(value)
    } else { value };
    Some(RowPredicate::Compare { field, operator, value })
}

fn path_operand(value: Option<&Value>) -> Option<String> { value?.as_object()?.get("path")?.as_str().map(str::to_owned) }
fn literal_operand(value: Option<&Value>) -> Option<Value> { let literal = value?.as_object()?.get("literal")?; (literal.is_string() || literal.is_number()).then(|| literal.clone()) }

fn field_valid(field: &str, operator: &str, value: Option<&Value>) -> bool {
    if !THREAD_FIELDS.contains(&field) { return false; }
    let string_field = !matches!(field,"startedAt"|"endedAt"|"traceCount"|"timeToFirstChunkMs"|"timeToFirstTokenMs");
    let number_field = matches!(field,"traceCount"|"timeToFirstChunkMs"|"timeToFirstTokenMs");
    let allowed = match operator {
        "eq"|"ne" => true,
        "in"|"notIn" => true,
        "exists"|"notExists" => false,
        "lt"|"lte"|"gt"|"gte" => !string_field,
        _ => false,
    };
    let type_ok = value.is_none_or(|v| {
        if number_field { v.as_f64().is_some_and(f64::is_finite) }
        else if matches!(field,"startedAt"|"endedAt") { v.as_str().is_some_and(|s| DateTime::parse_from_rfc3339(s).is_ok()) }
        else { v.is_string() }
    });
    allowed && type_ok
}

fn parse_thread_predicate(value: &Value, issues: &mut Vec<Value>, nodes: &mut u32, depth: u32) -> Option<ThreadPredicate> {
    *nodes += 1;
    if depth > 12 || *nodes > 100 { issues.push(issue(vec!["where".into()],"Predicates are limited to 100 nodes and 12 levels")); return None; }
    let Some(object) = value.as_object() else { issues.push(issue(vec!["where".into()],BODY_ISSUE)); return None; };
    match object.get("op").and_then(Value::as_str) {
        Some(op @ ("and"|"or")) => {
            strict_keys(object,&["op","args"],&[json!("where")],issues);
            let Some(args) = object.get("args").and_then(Value::as_array).filter(|v| !v.is_empty()) else { issues.push(issue(vec![json!("where"),json!("args")],BODY_ISSUE)); return None; };
            Some(ThreadPredicate::Boolean { operator:op.to_owned(), args:args.iter().filter_map(|v|parse_thread_predicate(v,issues,nodes,depth+1)).collect() })
        }
        Some("not") => {
            strict_keys(object,&["op","arg"],&[json!("where")],issues);
            object.get("arg").and_then(|v|parse_thread_predicate(v,issues,nodes,depth+1)).map(|v|ThreadPredicate::Not(Box::new(v)))
        }
        _ if object.len()==1 && object.contains_key("traces") => {
            let Some(clause) = object.get("traces").and_then(Value::as_object) else { issues.push(issue(vec![json!("where"),json!("traces")],BODY_ISSUE)); return None; };
            if clause.len()!=1 { issues.push(issue(vec![json!("where"),json!("traces")],BODY_ISSUE)); return None; }
            let (quantifier, predicate) = clause.iter().next()?;
            if !matches!(quantifier.as_str(),"some"|"none") { issues.push(issue(vec![json!("where"),json!("traces")],BODY_ISSUE)); return None; }
            let mut nested_nodes = 0_u32;
            if predicate_complexity(predicate, &mut nested_nodes, depth + 1) {
                issues.push(issue(vec![json!("where")],"Predicates are limited to 100 nodes and 12 levels"));
                return None;
            }
            *nodes = nodes.saturating_add(nested_nodes);
            if *nodes > 100 {
                issues.push(issue(vec![json!("where")],"Predicates are limited to 100 nodes and 12 levels"));
                return None;
            }
            match super::observability_trace_query::plan_aggregate_where(predicate) {
                Ok(super::observability_trace_query::AggregateWhere::Root(plan)) => Some(ThreadPredicate::Traces { quantifier:quantifier.clone(), predicate:plan }),
                Ok(super::observability_trace_query::AggregateWhere::Related) => { issues.push(issue(vec![json!("where"),json!("traces"),json!(quantifier)],"The trace predicate is not supported by this server")); None }
                Err(values) => { issues.extend(values); None }
            }
        }
        _ => { issues.push(issue(vec![json!("where")],BODY_ISSUE)); None }
    }
}

fn predicate_complexity(value: &Value, nodes: &mut u32, depth: u32) -> bool {
    *nodes += 1;
    if depth > 12 || *nodes > 100 { return true; }
    let Some(object) = value.as_object() else { return false; };
    if let Some(args) = object.get("args").and_then(Value::as_array) {
        for arg in args { if predicate_complexity(arg, nodes, depth + 1) { return true; } }
    }
    if let Some(arg) = object.get("arg") { return predicate_complexity(arg, nodes, depth + 1); }
    for collection in ["spans", "scores", "feedback"] {
        if let Some(clause) = object.get(collection).and_then(Value::as_object) {
            for nested in clause.values() { if predicate_complexity(nested, nodes, depth + 1) { return true; } }
        }
    }
    false
}

fn thread_predicate_nodes(predicate: &ThreadPredicate) -> u32 {
    match predicate {
        ThreadPredicate::Boolean { args, .. } => 1 + args.iter().map(thread_predicate_nodes).sum::<u32>(),
        ThreadPredicate::Not(inner) => 1 + thread_predicate_nodes(inner),
        ThreadPredicate::Traces { .. } => 1,
    }
}

fn build_rows_sql(plan: &RowsPlan) -> (String, Vec<Value>) {
    let mut binds = vec![json!(plan.from),json!(plan.to)];
    let mut idx = 3;
    let range_column = row_expr(&plan.range_field, "q");
    let mut where_clause = if plan.range_mode == "traces" {
        " AND q.\"inWindow\"".to_owned()
    } else {
        format!(" AND {range_column} >= ($1::timestamptz AT TIME ZONE 'UTC') AND {range_column} < ($2::timestamptz AT TIME ZONE 'UTC')")
    };
    if let Some(predicate) = &plan.predicate {
        where_clause.push_str(&format!(" AND ({})", compile_row_predicate(predicate,"q",&mut idx,&mut binds)));
    }
    let (cursor_sql, cursor_binds) = rows_cursor_clause(plan, &mut idx);
    binds.extend(cursor_binds);
    let limit_index = idx;
    binds.push(json!(plan.page.limit + 1));
    let direction = if plan.order_direction == "asc" { "ASC" } else { "DESC" };
    let sort = if plan.order_field == "startedAt" { "rowStartedAt" } else { "rowEndedAt" };
    let range_mode = plan.range_mode.as_str();
    let range_field = if plan.range_field == "startedAt" { "rowStartedAt" } else { "rowEndedAt" };
    let sql = format!(r#"WITH {ROOTS_CTE}, scoped_roots AS (
        SELECT r.* FROM roots r WHERE r."endedAt" IS NOT NULL AND r."threadId" IS NOT NULL
    ), ranked AS (
        SELECT r.*,
          first_value(r."startedAt") OVER first_order AS "rowStartedAt",
          last_value(r."endedAt") OVER last_order AS "rowEndedAt",
          count(*) OVER population AS "rowTraceCount",
          first_value(r."traceId") OVER first_order AS "firstTraceId",
          first_value(r."traceId") OVER last_order AS "lastTraceId",
          first_value(r."resourceId") OVER first_order AS "rowResourceId",
          first_value(r."userId") OVER first_order AS "rowUserId",
          first_value(r."entityType") OVER first_order AS "rowEntityType",
          first_value(r."entityId") OVER first_order AS "rowEntityId",
          first_value(r."entityName") OVER first_order AS "rowEntityName",
          first_value(r."entityVersionId") OVER first_order AS "rowEntityVersionId",
          first_value(r."runId") OVER first_order AS "rowRunId",
          first_value(r."sessionId") OVER first_order AS "rowSessionId",
          first_value(r."requestId") OVER first_order AS "rowRequestId",
          first_value(r."serviceName") OVER first_order AS "rowServiceName",
          first_value(r."experimentId") OVER first_order AS "rowExperimentId",
          first_value(r."environment") OVER first_order AS "rowEnvironment",
          first_value(r.source) OVER first_order AS "rowExecutionSource",
          first_value(CASE WHEN r."spanType" = 'agent_run' THEN r."timeToFirstChunkMs" END) OVER first_order AS "rowTimeToFirstChunkMs",
          first_value(CASE WHEN r."spanType" = 'agent_run' THEN r."timeToFirstTokenMs" END) OVER first_order AS "rowTimeToFirstTokenMs",
          first_value(r."inputPreview") OVER first_order AS "rowInputPreview",
          first_value(r.input) OVER first_order AS "rowInput",
          first_value(r."outputPreview") OVER last_order AS "rowOutputPreview",
          first_value(r.output) OVER last_order AS "rowOutput",
          first_value(r."errorPreview") OVER last_order AS "rowErrorPreview",
          first_value(r.error) OVER last_order AS "rowError",
          first_value(CASE WHEN r."error" IS NULL THEN 'success' ELSE 'error' END) OVER last_order AS "rowStatus",
          bool_or(r."startedAt" >= ($1::timestamptz AT TIME ZONE 'UTC') AND r."startedAt" < ($2::timestamptz AT TIME ZONE 'UTC')) OVER population AS "inWindow",
          row_number() OVER first_order AS rank
        FROM scoped_roots r
        WINDOW population AS (PARTITION BY r."organizationId", r."threadId" ROWS BETWEEN UNBOUNDED PRECEDING AND UNBOUNDED FOLLOWING),
          first_order AS (PARTITION BY r."organizationId", r."threadId" ORDER BY r."startedAt",r."traceId" COLLATE "C" ROWS BETWEEN UNBOUNDED PRECEDING AND UNBOUNDED FOLLOWING),
          last_order AS (PARTITION BY r."organizationId", r."threadId" ORDER BY r."startedAt" DESC,r."traceId" COLLATE "C" DESC ROWS BETWEEN UNBOUNDED PRECEDING AND UNBOUNDED FOLLOWING)
    ), thread_rows AS (SELECT * FROM ranked WHERE rank=1),
    filtered AS (SELECT q.* FROM thread_rows q WHERE (CASE WHEN '{range_mode}'='traces' THEN q."inWindow" ELSE q."row{range_field}" >= ($1::timestamptz AT TIME ZONE 'UTC') AND q."row{range_field}" < ($2::timestamptz AT TIME ZONE 'UTC') END){where_clause}{cursor_sql}
        ORDER BY q."row{sort}" {direction} NULLS LAST, q."organizationId" COLLATE "C" ASC NULLS LAST, q."threadId" COLLATE "C" ASC LIMIT ${limit_index}::double precision::bigint)
    SELECT jsonb_build_object(
      'organizationId',f."organizationId",'threadId',f."threadId",'firstTraceId',f."firstTraceId",'lastTraceId',f."lastTraceId",
      'resourceId',f."rowResourceId",'userId',f."rowUserId",'entityType',f."rowEntityType",'entityId',f."rowEntityId",'entityName',f."rowEntityName",
      'entityVersionId',f."rowEntityVersionId",'runId',f."rowRunId",'sessionId',f."rowSessionId",'requestId',f."rowRequestId",'serviceName',f."rowServiceName",
      'experimentId',f."rowExperimentId",'environment',f."rowEnvironment",'executionSource',f."rowExecutionSource",'status',f."rowStatus",
      'startedAt',to_char(f."rowStartedAt",'YYYY-MM-DD\"T\"HH24:MI:SS.MS\"Z\"'),
      'endedAt',to_char(f."rowEndedAt",'YYYY-MM-DD\"T\"HH24:MI:SS.MS\"Z\"'),
      'timeToFirstChunkMs',f."rowTimeToFirstChunkMs",'timeToFirstTokenMs',f."rowTimeToFirstTokenMs",
      '_inputRaw',f."rowInputPreview",'_inputPayload',f."rowInput",'_outputRaw',f."rowOutputPreview",'_outputPayload',f."rowOutput",
      '_errorRaw',f."rowErrorPreview",'_errorPayload',f."rowError",'traceCount',f."rowTraceCount")
    FROM filtered f ORDER BY f."row{sort}" {direction} NULLS LAST, f."organizationId" COLLATE "C" ASC NULLS LAST, f."threadId" COLLATE "C" ASC"#);
    (sql,binds)
}

fn rows_cursor_clause(plan: &RowsPlan, idx: &mut usize) -> (String, Vec<Value>) {
    let Some(cursor) = &plan.cursor else { return (String::new(),Vec::new()); };
    let time_idx = *idx;
    *idx += 1;
    let mut binds = vec![json!(cursor.sort_value)];
    let key_after = if let Some(organization_id) = &cursor.organization_id {
        let organization_idx = *idx;
        *idx += 1;
        binds.push(json!(organization_id));
        let thread_idx = *idx;
        *idx += 1;
        binds.push(json!(cursor.thread_id));
        format!("(q.\"organizationId\" IS NULL OR q.\"organizationId\" COLLATE \"C\" > ${organization_idx} OR (q.\"organizationId\" = ${organization_idx} AND q.\"threadId\" COLLATE \"C\" > ${thread_idx}))")
    } else {
        let thread_idx = *idx;
        *idx += 1;
        binds.push(json!(cursor.thread_id));
        format!("(q.\"organizationId\" IS NULL AND q.\"threadId\" COLLATE \"C\" > ${thread_idx})")
    };
    let time_cmp = if plan.order_direction == "asc" { ">" } else { "<" };
    let sort_column = row_expr(&plan.order_field, "q");
    let clause = format!(" AND ({sort_column} {time_cmp} (${time_idx}::text::timestamptz AT TIME ZONE 'UTC') OR ({sort_column} = (${time_idx}::text::timestamptz AT TIME ZONE 'UTC') AND {key_after}))");
    (clause, binds)
}

fn build_legacy_sql(plan: &LegacyPlan) -> (String, Vec<Value>) {
    let mut binds = vec![json!(plan.from),json!(plan.to)];
    let mut idx=3;
    let trace_filter = plan.trace_predicate.as_ref().map(|p|super::observability_trace_query::compile_root(p,"c",&mut idx,&mut binds)).unwrap_or_else(|| "TRUE".to_owned());
    let thread_filter = plan.thread_predicate.as_ref().map(|p|compile_thread_predicate(p,"t",&mut idx,&mut binds)).unwrap_or_else(|| "TRUE".to_owned());
    let (cursor_sql,cursor_binds)=legacy_cursor_clause(plan,&mut idx);
    binds.extend(cursor_binds);
    let limit_index=idx;
    binds.push(json!(plan.page.limit+1));
    let sql=format!(r#"WITH {ROOTS_CTE}, eligible_roots AS MATERIALIZED (
      SELECT c.* FROM roots c
      WHERE c."endedAt" IS NOT NULL
        AND c."startedAt" >= ($1::timestamptz AT TIME ZONE 'UTC') AND c."startedAt" < ($2::timestamptz AT TIME ZONE 'UTC')
        AND c."threadId" IS NOT NULL AND ({trace_filter})
    ), thread_ids AS (
      SELECT t."threadId" COLLATE "C" AS "threadId" FROM eligible_roots t GROUP BY t."threadId" COLLATE "C"
    ), qualified AS (
      SELECT t."threadId" FROM thread_ids t WHERE ({thread_filter})
    )
    SELECT jsonb_build_object('threadId',q."threadId") FROM qualified q
    WHERE true {cursor_sql} ORDER BY q."threadId" COLLATE "C" ASC LIMIT ${limit_index}::double precision::bigint"#);
    (sql,binds)
}

fn compile_thread_predicate(predicate: &ThreadPredicate, alias: &str, idx: &mut usize, binds: &mut Vec<Value>) -> String {
    match predicate {
        ThreadPredicate::Boolean { operator,args } => {
            let joiner=if operator=="and" {" AND "} else {" OR "};
            args.iter().map(|arg|format!("({})",compile_thread_predicate(arg,alias,idx,binds))).collect::<Vec<_>>().join(joiner)
        }
        ThreadPredicate::Not(inner) => format!("NOT ({})",compile_thread_predicate(inner,alias,idx,binds)),
        ThreadPredicate::Traces { quantifier,predicate } => {
            let child=super::observability_trace_query::compile_root(predicate,"s",idx,binds);
            let exists=format!("EXISTS (SELECT 1 FROM eligible_roots s WHERE s.\"threadId\" COLLATE \"C\"={alias}.\"threadId\" COLLATE \"C\" AND ({child}))");
            if quantifier=="none" {format!("NOT {exists}")} else {exists}
        }
    }
}

fn compile_row_predicate(predicate: &RowPredicate, alias: &str, idx: &mut usize, binds: &mut Vec<Value>) -> String {
    match predicate {
        RowPredicate::Compare {field,operator,value} => {
            let expr=row_expr(field,alias);
            let raw=bind(value,idx,binds);
            let placeholder=if matches!(field.as_str(),"startedAt"|"endedAt") {format!("({raw}::text::timestamptz AT TIME ZONE 'UTC')")} else if value.is_string() {format!("{raw}::text")} else {format!("{raw}::double precision")};
            let cmp=match operator.as_str(){"ne"=>"<>","lt"=>"<","lte"=>"<=","gt"=>">","gte"=>">=",_=>"="};
            if operator=="ne" {format!("({expr} IS NULL OR {expr} {cmp} {placeholder})")} else {format!("({expr} IS NOT NULL AND {expr} {cmp} {placeholder})")}
        }
        RowPredicate::Membership {field,operator,values} => {
            let expr=row_expr(field,alias);
            let placeholders=values.iter().map(|value| {
                let raw=bind(value,idx,binds);
                if matches!(field.as_str(),"startedAt"|"endedAt") {format!("({raw}::text::timestamptz AT TIME ZONE 'UTC')")} else if value.is_string() {format!("{raw}::text")} else {format!("{raw}::double precision")}
            }).collect::<Vec<_>>().join(",");
            if operator=="notIn" {format!("({expr} IS NULL OR {expr} NOT IN ({placeholders}))")} else {format!("({expr} IS NOT NULL AND {expr} IN ({placeholders}))")}
        }
        RowPredicate::Presence {field,operator} => {let expr=row_expr(field,alias);if operator=="exists" {format!("{expr} IS NOT NULL")} else {format!("{expr} IS NULL")}}
        RowPredicate::Boolean {operator,args} => {let joiner=if operator=="and" {" AND "} else {" OR "};args.iter().map(|arg|format!("({})",compile_row_predicate(arg,alias,idx,binds))).collect::<Vec<_>>().join(joiner)}
        RowPredicate::Not(inner) => format!("NOT ({})",compile_row_predicate(inner,alias,idx,binds)),
    }
}

fn row_expr(field: &str, alias: &str) -> String {
    match field {
        "organizationId" => format!("{alias}.\"organizationId\""),
        "status" => format!("{alias}.\"rowStatus\""),
        "startedAt" => format!("{alias}.\"rowStartedAt\""),
        "endedAt" => format!("{alias}.\"rowEndedAt\""),
        "traceCount" => format!("{alias}.\"rowTraceCount\""),
        "timeToFirstChunkMs" => format!("{alias}.\"rowTimeToFirstChunkMs\""),
        "timeToFirstTokenMs" => format!("{alias}.\"rowTimeToFirstTokenMs\""),
        "resourceId"|"userId"|"entityType"|"entityId"|"entityName"|"entityVersionId"|"runId"|"sessionId"|"requestId"|"serviceName"|"experimentId"|"environment"|"executionSource" => format!("{alias}.\"row{field}\""),
        _ => format!("{alias}.\"{field}\""),
    }
}

fn legacy_cursor_clause(plan: &LegacyPlan, idx: &mut usize) -> (String,Vec<Value>) {
    let Some(cursor)=&plan.cursor else {return (String::new(),Vec::new());};
    let placeholder=format!("${idx}::text COLLATE \"C\"");
    *idx+=1;
    (format!(" AND q.\"threadId\" COLLATE \"C\" > {placeholder}"),vec![json!(cursor)])
}

fn bind(value: &Value, idx: &mut usize, binds: &mut Vec<Value>) -> String { let placeholder=format!("${idx}");*idx+=1;binds.push(value.clone());placeholder }

async fn fetch_page(pool: &PgPool, sql: &str, binds: &[Value]) -> Result<Vec<Value>, String> {
    let mut connection = pool.acquire().await.map_err(|error|error.to_string())?;
    connection.close_on_drop();
    let mut transaction = connection.begin_with("BEGIN READ ONLY").await.map_err(|error|error.to_string())?;
    let outcome = async {
        sqlx::query(STATEMENT_TIMEOUT_SQL).execute(&mut *transaction).await.map_err(|error|error.to_string())?;
        let mut query=sqlx::query_scalar::<_,Value>(sql);
        for value in binds {
            query=match value {
                Value::String(text) => query.bind(text.clone()),
                Value::Number(number) => query.bind(number.as_f64().unwrap_or_default()),
                Value::Bool(flag) => query.bind(*flag),
                other => query.bind(other.clone()),
            };
        }
        query.fetch_all(&mut *transaction).await.map_err(|error|error.to_string())
    }.await;
    match transaction.rollback().await {
        Ok(()) if outcome.is_ok() => connection.return_to_pool().await,
        Ok(()) => {},
        Err(error) => return Err(error.to_string()),
    }
    outcome
}

fn cursor_for_row(row: &Value, binding: &str, field: &str) -> Option<String> {
    let org=row.get("organizationId")?;
    let organization_id=if org.is_null(){None}else{Some(org.as_str()?.to_owned())};
    let thread_id=row.get("threadId")?.as_str()?.to_owned();
    let sort_value=row.get(field)?.as_str()?.to_owned();
    encode_rows_cursor(binding,&Cursor{thread_id,organization_id,sort_value})
}

fn encode_rows_cursor(binding: &str, cursor: &Cursor) -> Option<String> {
    let value=json!({"version":1,"result":"threadRows","binding":binding,"values":{"organizationId":cursor.organization_id,"threadId":cursor.thread_id,"sortValue":cursor.sort_value}});
    encode_value(&value)
}

fn encode_legacy_cursor(binding: &str, thread_id: &str) -> Option<String> {
    encode_value(&json!({"version":1,"binding":binding,"values":{"result":"threads","threadId":thread_id}}))
}

fn decode_rows_cursor(raw: &str, binding: &str) -> Result<Cursor,bool> {
    let value=decode_value(raw).ok_or(false)?;
    if !has_exact_keys(&value, &["version", "result", "binding", "values"])
        || value.get("version").and_then(Value::as_u64)!=Some(1)
        || value.get("result").and_then(Value::as_str)!=Some("threadRows")
        || !value.get("binding").and_then(Value::as_str).is_some_and(|s| s.len()==64 && s.bytes().all(|byte| byte.is_ascii_hexdigit()))
    {return Err(false);}
    if value.get("binding").and_then(Value::as_str)!=Some(binding) {return Err(true);}
    let values=value.get("values").and_then(Value::as_object).ok_or(false)?;
    if !has_exact_keys(&Value::Object(values.clone()), &["organizationId", "threadId", "sortValue"]) {return Err(false);}
    let org=values.get("organizationId").ok_or(false)?;
    let organization_id=if org.is_null(){None}else{Some(org.as_str().ok_or(false)?.to_owned())};
    let thread_id=values.get("threadId").and_then(Value::as_str).filter(|s|!s.is_empty() && s.len()<=512).ok_or(false)?.to_owned();
    let sort_value=values.get("sortValue").and_then(Value::as_str).ok_or(false)?.to_owned();
    if DateTime::parse_from_rfc3339(&sort_value).is_err(){return Err(false);}
    Ok(Cursor{thread_id,organization_id,sort_value})
}

fn decode_legacy_cursor(raw: &str, binding: &str) -> Result<String,bool> {
    let value=decode_value(raw).ok_or(false)?;
    if !has_exact_keys(&value, &["version", "binding", "values"])
        || value.get("version").and_then(Value::as_u64)!=Some(1)
        || value.pointer("/values/result").and_then(Value::as_str)!=Some("threads")
        || !value.get("binding").and_then(Value::as_str).is_some_and(|s| s.len()==64 && s.bytes().all(|byte| byte.is_ascii_hexdigit()))
    {return Err(false);}
    if value.get("binding").and_then(Value::as_str)!=Some(binding) {return Err(true);}
    let values=value.get("values").ok_or(false)?;
    if !has_exact_keys(values, &["result", "threadId"]) {return Err(false);}
    values.get("threadId").and_then(Value::as_str).filter(|s|!s.is_empty() && s.len()<=512).map(str::to_owned).ok_or(false)
}

fn has_exact_keys(value: &Value, expected: &[&str]) -> bool {
    value.as_object().is_some_and(|object| object.len()==expected.len() && expected.iter().all(|key|object.contains_key(*key)))
}

fn decode_value(raw: &str) -> Option<Value> {
    if raw.len()>MAX_CURSOR || !raw.bytes().all(|byte|byte.is_ascii_alphanumeric()||byte==b'_'||byte==b'-') {return None;}
    let decoded=URL_SAFE_NO_PAD.decode(raw).ok()?;
    serde_json::from_slice(&decoded).ok()
}

fn encode_value(value: &Value) -> Option<String> {
    let encoded=URL_SAFE_NO_PAD.encode(serde_json::to_vec(value).ok()?);
    (encoded.len()<=MAX_CURSOR).then_some(encoded)
}

fn rows_binding(mode: &str, field: &str, from: &str, to: &str, predicate: Option<&RowPredicate>, order_field: &str, order_direction: &str) -> String {
    let mut material = json!({
        "version":1,"result":"threadRows",
        "timeRange":{"mode":mode,"field":field,"from":from,"to":to},
        "orderBy":{"field":order_field,"direction":order_direction},
    });
    if let (Some(predicate), Some(object)) = (predicate, material.as_object_mut()) {
        object.insert("where".to_owned(), predicate.to_value());
    }
    digest(&material)
}

fn legacy_binding(from: &str, to: &str, traces: Option<&super::observability_trace_query::Planned>, predicate: Option<&ThreadPredicate>) -> String {
    let mut material = json!({
        "result":"threads",
        "traces":{"timeRange":{"from":from,"to":to}},
        "where":null,
        "orderBy":{"field":"threadId","direction":"asc"},
    });
    if let Some(object) = material.as_object_mut() {
        if let Some(traces) = traces {
            object.get_mut("traces").and_then(Value::as_object_mut)
                .expect("traces object is created above")
                .insert("where".to_owned(), trace_predicate_value(traces));
        }
        if let Some(predicate) = predicate {
            object.insert("where".to_owned(), thread_predicate_value(predicate));
        } else {
            object.remove("where");
        }
    }
    digest(&material)
}

impl RowPredicate {
    fn to_value(&self) -> Value {
        match self {
            RowPredicate::Compare { field, operator, value } => json!({"type":"comparison","field":field,"operator":operator,"value":value}),
            RowPredicate::Membership { field, operator, values } => json!({"type":"membership","field":field,"operator":operator,"values":values}),
            RowPredicate::Presence { field, operator } => json!({"type":"presence","field":field,"operator":operator}),
            RowPredicate::Boolean { operator, args } => json!({"type":"boolean","operator":operator,"args":args.iter().map(RowPredicate::to_value).collect::<Vec<_>>()}),
            RowPredicate::Not(inner) => json!({"type":"not","arg":inner.to_value()}),
        }
    }
}

fn thread_predicate_value(predicate: &ThreadPredicate) -> Value {
    match predicate {
        ThreadPredicate::Boolean { operator, args } => json!({"type":"boolean","operator":operator,"args":args.iter().map(thread_predicate_value).collect::<Vec<_>>()}),
        ThreadPredicate::Not(inner) => json!({"type":"not","arg":thread_predicate_value(inner)}),
        ThreadPredicate::Traces { quantifier, predicate } => json!({"type":"relation","collection":"traces","quantifier":quantifier,"predicate":trace_predicate_value(predicate)}),
    }
}

fn trace_predicate_value(predicate: &super::observability_trace_query::Planned) -> Value {
    use super::observability_trace_query::Planned;
    match predicate {
        Planned::Comparison { field, operator, value } => json!({"type":"comparison","field":field,"operator":operator,"value":value}),
        Planned::Presence { field, operator } => json!({"type":"presence","field":field,"operator":operator}),
        Planned::Membership { field, operator, values } => json!({"type":"membership","field":field,"operator":operator,"values":values}),
        Planned::Text { field, operator, value } => json!({"type":"text","field":field,"operator":operator,"value":value}),
        Planned::Boolean { operator, args } => json!({"type":"boolean","operator":operator,"args":args.iter().map(trace_predicate_value).collect::<Vec<_>>()}),
        Planned::Not(inner) => json!({"type":"not","arg":trace_predicate_value(inner)}),
        Planned::Relation { collection, quantifier, predicate } => json!({"type":"relation","collection":collection,"quantifier":quantifier,"predicate":trace_predicate_value(predicate)}),
    }
}

fn trace_predicate_request_value(predicate: &super::observability_trace_query::Planned) -> Value {
    use super::observability_trace_query::Planned;
    match predicate {
        Planned::Comparison { field, operator, value } => json!({"op":operator,"left":{"path":field},"right":{"literal":value}}),
        Planned::Presence { field, operator } => json!({"op":operator,"path":field}),
        Planned::Membership { field, operator, values } => json!({"op":operator,"value":{"path":field},"set":values}),
        Planned::Text { field, operator, value } => json!({"op":operator,"left":{"path":field},"right":{"literal":value}}),
        Planned::Boolean { operator, args } => json!({"op":operator,"args":args.iter().map(trace_predicate_request_value).collect::<Vec<_>>()}),
        Planned::Not(inner) => json!({"op":"not","arg":trace_predicate_request_value(inner)}),
        Planned::Relation { collection, quantifier, predicate } => json!({(collection):{(quantifier):trace_predicate_request_value(predicate)}}),
    }
}

fn digest(value: &Value) -> String {
    let mut hasher=Sha256::new();
    hasher.update(stable_stringify(value).as_bytes());
    format!("{:x}",hasher.finalize())
}

fn stable_stringify(value: &Value) -> String {
    match value {
        Value::Null => "null".to_owned(),
        Value::Bool(value) => value.to_string(),
        Value::Number(value) => value.to_string(),
        Value::String(value) => serde_json::to_string(value).unwrap_or_else(|_| "\"\"".to_owned()),
        Value::Array(values) => format!("[{}]", values.iter().map(stable_stringify).collect::<Vec<_>>().join(",")),
        Value::Object(values) => {
            let mut keys=values.keys().collect::<Vec<_>>();
            keys.sort();
            format!("{{{}}}", keys.into_iter().map(|key| format!("{}:{}",serde_json::to_string(key).unwrap_or_default(),stable_stringify(&values[key]))).collect::<Vec<_>>().join(","))
        }
    }
}

fn query_error(message: &str, issues: Vec<Value>) -> (StatusCode,Value) {
    if let Some(cursor_issue)=issues.iter().find(|issue| issue.get("path")==Some(&json!(["page","after"]))) {
        let conflict=cursor_issue.get("message").and_then(Value::as_str)==Some("Cursor does not match the normalized query");
        let code=if conflict {"TRACE_QUERY_CURSOR_CONFLICT"} else {"TRACE_QUERY_CURSOR_MALFORMED"};
        let text=if conflict {"The cursor does not match the query"} else {"The query cursor is malformed"};
        return (if conflict {StatusCode::CONFLICT} else {StatusCode::BAD_REQUEST},json!({"code":code,"message":text}));
    }
    validation_error(message,issues)
}

fn validation_error(message: &str, issues: Vec<Value>) -> (StatusCode,Value) {
    (StatusCode::UNPROCESSABLE_ENTITY,json!({"code":"TRACE_QUERY_INVALID","message":message,"issues":issues}))
}

fn issue(path: Vec<Value>, message: &str) -> Value { json!({"code":"invalid_request","path":path,"message":message}) }

fn path_with(path: &[Value], tail: &str) -> Vec<Value> { let mut out=path.to_vec();out.push(json!(tail));out }

fn strict_keys(object: &Map<String,Value>, allowed: &[&str], path: &[Value], issues: &mut Vec<Value>) {
    for key in object.keys().filter(|key|!allowed.contains(&key.as_str())) { let mut at=path.to_vec();at.push(json!(key));issues.push(issue(at,"Unrecognized key")); }
}
