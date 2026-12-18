use super::*;
use crate::units::observability_trace_query;

pub(super) fn parse_rows(root: &Map<String, Value>) -> Result<RowsPlan, Vec<Value>> {
    let mut issues = Vec::new();
    strict_keys(
        root,
        &["timeRange", "where", "orderBy", "page"],
        &[],
        &mut issues,
    );
    let mut range_mode = String::new();
    let mut range_field = "startedAt".to_owned();
    let mut from = String::new();
    let mut to = String::new();
    parse_row_range(
        root.get("timeRange"),
        &mut range_mode,
        &mut range_field,
        &mut from,
        &mut to,
        &mut issues,
    );
    let (order_field, order_direction) = parse_order(root.get("orderBy"), &mut issues);
    let page = parse_page(root.get("page"), MAX_ROWS, 25, false, &mut issues);
    let predicate = root
        .get("where")
        .map(|v| parse_row_predicate(v, &mut issues))
        .flatten();
    if !issues.is_empty() {
        return Err(issues);
    }
    let binding = rows_binding(
        &range_mode,
        &range_field,
        &from,
        &to,
        predicate.as_ref(),
        &order_field,
        &order_direction,
    );
    let cursor = match page.after.as_deref() {
        Some(raw) => match decode_rows_cursor(raw, &binding) {
            Ok(cursor) => Some(cursor),
            Err(conflict) => {
                return Err(vec![
                    json!({"code":"invalid_request","path":["page","after"],"message":if conflict {"Cursor does not match the normalized query"} else {"Invalid thread query cursor"}}),
                ]);
            }
        },
        None => None,
    };
    Ok(RowsPlan {
        range_mode,
        range_field,
        from,
        to,
        order_field,
        order_direction,
        page,
        predicate,
        cursor,
        binding,
    })
}

pub(super) fn parse_legacy(root: &Map<String, Value>) -> Result<LegacyPlan, Vec<Value>> {
    let mut issues = Vec::new();
    strict_keys(root, &["traces", "where", "page"], &[], &mut issues);
    let mut from = String::new();
    let mut to = String::new();
    let mut trace_predicate = None;
    match root.get("traces").and_then(Value::as_object) {
        Some(traces) => {
            strict_keys(
                traces,
                &["timeRange", "where"],
                &[json!("traces")],
                &mut issues,
            );
            parse_basic_range(
                traces.get("timeRange"),
                &["traces", "timeRange"],
                &mut from,
                &mut to,
                &mut issues,
            );
            if let Some(value) = traces.get("where") {
                match observability_trace_query::plan_aggregate_where(value) {
                    Ok(observability_trace_query::AggregateWhere::Root(plan)) => {
                        trace_predicate = Some(plan)
                    }
                    Ok(observability_trace_query::AggregateWhere::Related) => issues.push(issue(
                        vec!["traces".into(), "where".into()],
                        "The trace predicate is not supported by this server",
                    )),
                    Err(values) => issues.extend(values),
                }
            }
        }
        _ => issues.push(issue(vec!["traces".into()], BODY_ISSUE)),
    }
    let thread_predicate = root
        .get("where")
        .map(|v| parse_thread_predicate(v, &mut issues, &mut 0, 1))
        .flatten();
    if thread_predicate
        .as_ref()
        .is_some_and(|predicate| thread_predicate_nodes(predicate) > 100)
    {
        issues.push(issue(
            vec![json!("where")],
            "Predicates are limited to 100 nodes and 12 levels",
        ));
    }
    let page = parse_page(root.get("page"), MAX_LEGACY, 100, true, &mut issues);
    if !issues.is_empty() {
        return Err(issues);
    }
    let binding = legacy_binding(
        &from,
        &to,
        trace_predicate.as_ref(),
        thread_predicate.as_ref(),
    );
    let cursor = match page.after.as_deref() {
        Some(raw) => match decode_legacy_cursor(raw, &binding) {
            Ok(cursor) => Some(cursor),
            Err(conflict) => {
                return Err(vec![
                    json!({"code":"invalid_request","path":["page","after"],"message":if conflict {"Cursor does not match the normalized query"} else {"Invalid thread query cursor"}}),
                ]);
            }
        },
        None => None,
    };
    Ok(LegacyPlan {
        from,
        to,
        trace_predicate,
        thread_predicate,
        page,
        cursor,
        binding,
    })
}

fn parse_row_range(
    value: Option<&Value>,
    mode: &mut String,
    field: &mut String,
    from: &mut String,
    to: &mut String,
    issues: &mut Vec<Value>,
) {
    let Some(selector) = value.and_then(Value::as_object) else {
        issues.push(issue(vec!["timeRange".into()], BODY_ISSUE));
        return;
    };
    if selector.len() != 1 {
        issues.push(issue(vec!["timeRange".into()], BODY_ISSUE));
        return;
    }
    if selector
        .get("traces")
        .is_some_and(|value| !value.is_object())
    {
        issues.push(issue(vec![json!("timeRange"), json!("traces")], BODY_ISSUE));
        return;
    }
    if let Some(traces) = selector.get("traces") {
        *mode = "traces".to_owned();
        parse_basic_range(Some(traces), &["timeRange"], from, to, issues);
    } else if let Some(threads) = selector.get("threads").and_then(Value::as_object) {
        *mode = "threads".to_owned();
        strict_keys(
            threads,
            &["from", "to", "field"],
            &[json!("timeRange"), json!("threads")],
            issues,
        );
        *field = match threads.get("field").and_then(Value::as_str) {
            Some("startedAt") => "startedAt".to_owned(),
            Some("endedAt") => "endedAt".to_owned(),
            _ => {
                issues.push(issue(
                    vec![json!("timeRange"), json!("threads"), json!("field")],
                    BODY_ISSUE,
                ));
                "endedAt".to_owned()
            }
        };
        parse_range_bounds(
            threads,
            &[json!("timeRange"), json!("threads")],
            from,
            to,
            issues,
        );
    } else {
        issues.push(issue(vec!["timeRange".into()], BODY_ISSUE));
    }
}

fn parse_basic_range(
    value: Option<&Value>,
    path: &[&str],
    from: &mut String,
    to: &mut String,
    issues: &mut Vec<Value>,
) {
    let Some(object) = value.and_then(Value::as_object) else {
        issues.push(issue(path.iter().map(|s| json!(s)).collect(), BODY_ISSUE));
        return;
    };
    strict_keys(
        object,
        &["from", "to"],
        &path.iter().map(|s| json!(s)).collect::<Vec<_>>(),
        issues,
    );
    parse_range_bounds(
        object,
        &path.iter().map(|s| json!(s)).collect::<Vec<_>>(),
        from,
        to,
        issues,
    );
}

fn parse_range_bounds(
    object: &Map<String, Value>,
    path: &[Value],
    from: &mut String,
    to: &mut String,
    issues: &mut Vec<Value>,
) {
    *from = parse_timestamp(object.get("from"), &path_with(path, "from"), issues);
    *to = parse_timestamp(object.get("to"), &path_with(path, "to"), issues);
    if let (Ok(start), Ok(end)) = (
        DateTime::parse_from_rfc3339(from),
        DateTime::parse_from_rfc3339(to),
    ) {
        if start >= end {
            issues.push(json!({"code":"invalid_time_range","path":path,"message":"The time range must be positive"}));
        }
    }
}

fn parse_timestamp(value: Option<&Value>, path: &[Value], issues: &mut Vec<Value>) -> String {
    let Some(text) = value.and_then(Value::as_str) else {
        issues.push(issue(path.to_vec(), BODY_ISSUE));
        return String::new();
    };
    match DateTime::parse_from_rfc3339(text) {
        Ok(dt) => dt.to_utc().to_rfc3339_opts(SecondsFormat::Millis, true),
        Err(_) => {
            issues.push(issue(path.to_vec(), BODY_ISSUE));
            String::new()
        }
    }
}

fn parse_order(value: Option<&Value>, issues: &mut Vec<Value>) -> (String, String) {
    let Some(value) = value else {
        return ("endedAt".to_owned(), "desc".to_owned());
    };
    let Some(items) = value.as_array().filter(|items| items.len() == 1) else {
        issues.push(issue(vec!["orderBy".into()], BODY_ISSUE));
        return ("endedAt".to_owned(), "desc".to_owned());
    };
    let Some(item) = items.first().and_then(Value::as_object) else {
        issues.push(issue(vec!["orderBy".into(), 0.into()], BODY_ISSUE));
        return ("endedAt".to_owned(), "desc".to_owned());
    };
    strict_keys(
        item,
        &["field", "direction"],
        &[json!("orderBy"), json!(0)],
        issues,
    );
    let field = match item.get("field").and_then(Value::as_str) {
        Some("startedAt") => "startedAt",
        Some("endedAt") => "endedAt",
        _ => {
            issues.push(issue(
                vec![json!("orderBy"), json!(0), json!("field")],
                BODY_ISSUE,
            ));
            "endedAt"
        }
    };
    let direction = match item.get("direction").and_then(Value::as_str) {
        Some("asc") => "asc",
        Some("desc") => "desc",
        _ => {
            issues.push(issue(
                vec![json!("orderBy"), json!(0), json!("direction")],
                BODY_ISSUE,
            ));
            "desc"
        }
    };
    (field.to_owned(), direction.to_owned())
}

fn parse_page(
    value: Option<&Value>,
    maximum: u64,
    default: u64,
    nullable_after: bool,
    issues: &mut Vec<Value>,
) -> RequestPage {
    let Some(value) = value else {
        return RequestPage {
            limit: default,
            after: None,
        };
    };
    let Some(page) = value.as_object() else {
        issues.push(issue(vec!["page".into()], BODY_ISSUE));
        return RequestPage {
            limit: default,
            after: None,
        };
    };
    strict_keys(page, &["limit", "after"], &[json!("page")], issues);
    let limit = match page.get("limit") {
        None => default,
        Some(Value::Number(n))
            if n.as_f64().is_some_and(f64::is_finite)
                && n.as_f64().is_some_and(|n| n.fract() == 0.0) =>
        {
            n.as_u64()
                .filter(|n| (1..=maximum).contains(n))
                .unwrap_or_else(|| {
                    issues.push(issue(vec![json!("page"), json!("limit")], BODY_ISSUE));
                    default
                })
        }
        Some(_) => {
            issues.push(issue(vec![json!("page"), json!("limit")], BODY_ISSUE));
            default
        }
    };
    let after = match page.get("after") {
        None => None,
        Some(Value::Null) if nullable_after => None,
        Some(Value::String(s)) if !s.is_empty() && s.len() <= MAX_CURSOR => Some(s.clone()),
        _ => {
            issues.push(issue(vec![json!("page"), json!("after")], BODY_ISSUE));
            None
        }
    };
    RequestPage { limit, after }
}

fn parse_row_predicate(value: &Value, issues: &mut Vec<Value>) -> Option<RowPredicate> {
    let mut nodes = 0_u32;
    parse_row_node(value, issues, &mut nodes, 1)
}

fn parse_row_node(
    value: &Value,
    issues: &mut Vec<Value>,
    nodes: &mut u32,
    depth: u32,
) -> Option<RowPredicate> {
    *nodes += 1;
    if depth > 12 || *nodes > 100 {
        issues.push(issue(
            vec!["where".into()],
            "Predicates are limited to 100 nodes and 12 levels",
        ));
        return None;
    }
    let Some(object) = value.as_object() else {
        issues.push(issue(vec!["where".into()], BODY_ISSUE));
        return None;
    };
    let op = object.get("op").and_then(Value::as_str).unwrap_or("");
    if matches!(op, "and" | "or") {
        strict_keys(object, &["op", "args"], &[json!("where")], issues);
        let Some(args) = object
            .get("args")
            .and_then(Value::as_array)
            .filter(|args| !args.is_empty())
        else {
            issues.push(issue(vec![json!("where"), json!("args")], BODY_ISSUE));
            return None;
        };
        let planned = args
            .iter()
            .filter_map(|arg| parse_row_node(arg, issues, nodes, depth + 1))
            .collect();
        return Some(RowPredicate::Boolean {
            operator: op.to_owned(),
            args: planned,
        });
    }
    if op == "not" {
        strict_keys(object, &["op", "arg"], &[json!("where")], issues);
        return object
            .get("arg")
            .and_then(|arg| parse_row_node(arg, issues, nodes, depth + 1))
            .map(|arg| RowPredicate::Not(Box::new(arg)));
    }
    let (field, operator, value) = if matches!(op, "eq" | "ne" | "lt" | "lte" | "gt" | "gte") {
        strict_keys(object, &["op", "left", "right"], &[json!("where")], issues);
        let field = path_operand(object.get("left"));
        let value = literal_operand(object.get("right"));
        match (field, value) {
            (Some(field), Some(value)) => (field, op.to_owned(), value),
            _ => {
                issues.push(issue(vec![json!("where")], BODY_ISSUE));
                return None;
            }
        }
    } else if matches!(op, "in" | "notIn") {
        strict_keys(object, &["op", "value", "set"], &[json!("where")], issues);
        let field = path_operand(object.get("value"));
        let set = object
            .get("set")
            .and_then(Value::as_array)
            .filter(|set| !set.is_empty() && set.len() <= 100);
        match (field, set) {
            (Some(field), Some(values))
                if values.iter().all(|v| v.is_string() || v.is_number()) =>
            {
                let values = values.clone();
                if values
                    .iter()
                    .any(|v| v.is_string() != values[0].is_string())
                {
                    issues.push(issue(
                        vec![json!("where"), json!("set")],
                        "Membership values must be homogeneous and match the selected field type",
                    ));
                    return None;
                }
                if !field_valid(&field, op, values.first()) {
                    issues.push(issue(
                        vec![json!("where"), json!("value"), json!("path")],
                        "The predicate field or operator is not allowed here",
                    ));
                    return None;
                }
                return Some(RowPredicate::Membership {
                    field,
                    operator: op.to_owned(),
                    values,
                });
            }
            _ => {
                issues.push(issue(vec![json!("where")], BODY_ISSUE));
                return None;
            }
        }
    } else if matches!(op, "exists" | "notExists") {
        strict_keys(object, &["op", "path"], &[json!("where")], issues);
        let Some(field) = object
            .get("path")
            .and_then(Value::as_str)
            .map(observability_trace_query::normalize_path)
        else {
            issues.push(issue(vec![json!("where"), json!("path")], BODY_ISSUE));
            return None;
        };
        if !field_valid(&field, op, None) {
            issues.push(issue(
                vec![json!("where"), json!("path")],
                "The predicate field or operator is not allowed here",
            ));
            return None;
        }
        return Some(RowPredicate::Presence {
            field,
            operator: op.to_owned(),
        });
    } else {
        issues.push(issue(vec![json!("where"), json!("op")], BODY_ISSUE));
        return None;
    };
    let field = observability_trace_query::normalize_path(&field);
    if !field_valid(&field, &operator, Some(&value)) {
        issues.push(issue(
            vec![json!("where"), json!("left"), json!("path")],
            "The predicate field or operator is not allowed here",
        ));
        return None;
    }
    let value = if matches!(field.as_str(), "startedAt" | "endedAt") {
        DateTime::parse_from_rfc3339(value.as_str().unwrap_or_default())
            .map(|timestamp| {
                json!(
                    timestamp
                        .to_utc()
                        .to_rfc3339_opts(SecondsFormat::Millis, true)
                )
            })
            .unwrap_or(value)
    } else {
        value
    };
    Some(RowPredicate::Compare {
        field,
        operator,
        value,
    })
}

fn path_operand(value: Option<&Value>) -> Option<String> {
    value?.as_object()?.get("path")?.as_str().map(str::to_owned)
}
fn literal_operand(value: Option<&Value>) -> Option<Value> {
    let literal = value?.as_object()?.get("literal")?;
    (literal.is_string() || literal.is_number()).then(|| literal.clone())
}

fn field_valid(field: &str, operator: &str, value: Option<&Value>) -> bool {
    if !THREAD_FIELDS.contains(&field) {
        return false;
    }
    let string_field = !matches!(
        field,
        "startedAt" | "endedAt" | "traceCount" | "timeToFirstChunkMs" | "timeToFirstTokenMs"
    );
    let number_field = matches!(
        field,
        "traceCount" | "timeToFirstChunkMs" | "timeToFirstTokenMs"
    );
    let allowed = match operator {
        "eq" | "ne" => true,
        "in" | "notIn" => true,
        "exists" | "notExists" => false,
        "lt" | "lte" | "gt" | "gte" => !string_field,
        _ => false,
    };
    let type_ok = value.is_none_or(|v| {
        if number_field {
            v.as_f64().is_some_and(f64::is_finite)
        } else if matches!(field, "startedAt" | "endedAt") {
            v.as_str()
                .is_some_and(|s| DateTime::parse_from_rfc3339(s).is_ok())
        } else {
            v.is_string()
        }
    });
    allowed && type_ok
}

fn parse_thread_predicate(
    value: &Value,
    issues: &mut Vec<Value>,
    nodes: &mut u32,
    depth: u32,
) -> Option<ThreadPredicate> {
    *nodes += 1;
    if depth > 12 || *nodes > 100 {
        issues.push(issue(
            vec!["where".into()],
            "Predicates are limited to 100 nodes and 12 levels",
        ));
        return None;
    }
    let Some(object) = value.as_object() else {
        issues.push(issue(vec!["where".into()], BODY_ISSUE));
        return None;
    };
    match object.get("op").and_then(Value::as_str) {
        Some(op @ ("and" | "or")) => {
            strict_keys(object, &["op", "args"], &[json!("where")], issues);
            let Some(args) = object
                .get("args")
                .and_then(Value::as_array)
                .filter(|v| !v.is_empty())
            else {
                issues.push(issue(vec![json!("where"), json!("args")], BODY_ISSUE));
                return None;
            };
            Some(ThreadPredicate::Boolean {
                operator: op.to_owned(),
                args: args
                    .iter()
                    .filter_map(|v| parse_thread_predicate(v, issues, nodes, depth + 1))
                    .collect(),
            })
        }
        Some("not") => {
            strict_keys(object, &["op", "arg"], &[json!("where")], issues);
            object
                .get("arg")
                .and_then(|v| parse_thread_predicate(v, issues, nodes, depth + 1))
                .map(|v| ThreadPredicate::Not(Box::new(v)))
        }
        _ if object.len() == 1 && object.contains_key("traces") => {
            let Some(clause) = object.get("traces").and_then(Value::as_object) else {
                issues.push(issue(vec![json!("where"), json!("traces")], BODY_ISSUE));
                return None;
            };
            if clause.len() != 1 {
                issues.push(issue(vec![json!("where"), json!("traces")], BODY_ISSUE));
                return None;
            }
            let (quantifier, predicate) = clause.iter().next()?;
            if !matches!(quantifier.as_str(), "some" | "none") {
                issues.push(issue(vec![json!("where"), json!("traces")], BODY_ISSUE));
                return None;
            }
            let mut nested_nodes = 0_u32;
            if predicate_complexity(predicate, &mut nested_nodes, depth + 1) {
                issues.push(issue(
                    vec![json!("where")],
                    "Predicates are limited to 100 nodes and 12 levels",
                ));
                return None;
            }
            match observability_trace_query::plan_aggregate_where(predicate) {
                Ok(observability_trace_query::AggregateWhere::Root(plan)) => {
                    Some(ThreadPredicate::Traces {
                        quantifier: quantifier.clone(),
                        predicate: plan,
                    })
                }
                Ok(observability_trace_query::AggregateWhere::Related) => {
                    issues.push(issue(
                        vec![json!("where"), json!("traces"), json!(quantifier)],
                        "The trace predicate is not supported by this server",
                    ));
                    None
                }
                Err(values) => {
                    issues.extend(values);
                    None
                }
            }
        }
        _ => {
            issues.push(issue(vec![json!("where")], BODY_ISSUE));
            None
        }
    }
}

fn predicate_complexity(value: &Value, nodes: &mut u32, depth: u32) -> bool {
    *nodes += 1;
    if depth > 12 || *nodes > 100 {
        return true;
    }
    let Some(object) = value.as_object() else {
        return false;
    };
    if let Some(args) = object.get("args").and_then(Value::as_array) {
        for arg in args {
            if predicate_complexity(arg, nodes, depth + 1) {
                return true;
            }
        }
    }
    if let Some(arg) = object.get("arg") {
        return predicate_complexity(arg, nodes, depth + 1);
    }
    for collection in ["spans", "scores", "feedback"] {
        if let Some(clause) = object.get(collection).and_then(Value::as_object) {
            for nested in clause.values() {
                if predicate_complexity(nested, nodes, depth + 1) {
                    return true;
                }
            }
        }
    }
    false
}

fn thread_predicate_nodes(predicate: &ThreadPredicate) -> u32 {
    match predicate {
        ThreadPredicate::Boolean { args, .. } => {
            1 + args.iter().map(thread_predicate_nodes).sum::<u32>()
        }
        ThreadPredicate::Not(inner) => 1 + thread_predicate_nodes(inner),
        ThreadPredicate::Traces { .. } => 1,
    }
}
